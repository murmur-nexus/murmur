//! `lifecycle.max_running`: a `queue` + `sleep` session runs tasks of different contexts at once,
//! one task of a context at a time, and a default session still runs one task at a time.
//!
//! Every test drives a real `mur run` against a provider that answers each connection on a thread
//! of its own and holds a request until the test releases it, so a test can see a second request
//! arrive while the first is still unanswered.

use std::{
    collections::HashMap,
    fs,
    io::Write,
    net::TcpListener,
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Condvar, Mutex},
    thread,
    time::{Duration, Instant},
};

use serde_json::{json, Value};
use tempfile::TempDir;

use crate::common::{
    self,
    door_capsule::{agent_project, driver_home, end_turn, returning_immediately, rpc, MurRun},
};

/// How long any wait in this file lasts before it fails the test.
const WAIT: Duration = Duration::from_secs(90);

/// The lifecycle every capsule here runs: a queue that sleeps, with each context's history kept.
const LIFECYCLE: &str = "lifecycle:\n  task_acceptance: queue\n  after_task: sleep\n  \
                         queue_depth: 8\n  conversation: threaded\n";

/// One scripted answer: its status, its body, and the gate it waits on.
struct Reply {
    status: u16,
    body: String,
    /// The gate this answer waits on, until [`HoldingProvider::release`] opens it.
    gate: Option<&'static str>,
    /// Whether the head goes out before the gate is waited on, holding back only the body.
    head_first: bool,
}

/// Answered at once.
fn ok(body: String) -> Reply {
    Reply {
        status: 200,
        body,
        gate: None,
        head_first: false,
    }
}

/// Answered once `gate` opens.
fn held(gate: &'static str, body: String) -> Reply {
    Reply {
        gate: Some(gate),
        ..ok(body)
    }
}

/// An error `status` of `error_type` whose head goes out at once and whose body waits for `gate`.
fn error_until(status: u16, error_type: &str, gate: &'static str) -> Reply {
    Reply {
        status,
        body: json!({"type": "error", "error": {"type": error_type, "message": "refused"}})
            .to_string(),
        gate: Some(gate),
        head_first: true,
    }
}

/// What [`HoldingProvider`] shares with its connection threads.
#[derive(Default)]
struct Script {
    /// The markers a request is matched on, each with the replies it is answered with, in order.
    replies: HashMap<String, Vec<Reply>>,
    /// Every request body each marker matched, in arrival order.
    requests: HashMap<String, Vec<String>>,
    /// The gates [`HoldingProvider::release`] opened.
    open: Vec<&'static str>,
}

/// A provider that answers each connection on its own thread. A request belongs to the marker
/// that appears last in its body, which is the newest user message's; its arrival is reported on
/// [`Self::arrivals`] once its head is sent or about to be, and a gated reply waits for the test
/// to release its gate.
struct HoldingProvider {
    endpoint: String,
    script: Arc<(Mutex<Script>, Condvar)>,
    arrivals: mpsc::Receiver<(String, Instant)>,
}

impl HoldingProvider {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let script: Arc<(Mutex<Script>, Condvar)> = Arc::default();
        let (arrived_tx, arrivals) = mpsc::channel();
        let shared = Arc::clone(&script);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let script = Arc::clone(&shared);
                let arrived_tx = arrived_tx.clone();
                thread::spawn(move || {
                    let Some(request) = common::recording_upstream::read_request(&mut stream)
                    else {
                        return;
                    };
                    let body = request.body_text();
                    let (lock, released) = &*script;
                    let mut guard = lock.lock().unwrap();
                    let marker = guard
                        .replies
                        .keys()
                        .filter_map(|marker| body.rfind(marker.as_str()).map(|at| (at, marker)))
                        .max()
                        .map(|(_, marker)| marker.clone())
                        .unwrap_or_default();
                    guard.requests.entry(marker.clone()).or_default().push(body);
                    let reply = guard
                        .replies
                        .get_mut(&marker)
                        .filter(|replies| !replies.is_empty())
                        .map(|replies| replies.remove(0))
                        .unwrap_or_else(|| ok(end_turn(99, "unscripted")));
                    let reason = match reply.status {
                        401 => "Unauthorized",
                        429 => "Too Many Requests",
                        _ => "OK",
                    };
                    let head = format!(
                        "HTTP/1.1 {} {reason}\r\ncontent-type: application/json\r\n\
                         retry-after-ms: 10\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        reply.status,
                        reply.body.len()
                    );
                    if reply.head_first {
                        drop(guard);
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.flush();
                        guard = lock.lock().unwrap();
                    }
                    let _ = arrived_tx.send((marker, Instant::now()));
                    let deadline = Instant::now() + WAIT;
                    while reply.gate.is_some_and(|gate| !guard.open.contains(&gate))
                        && Instant::now() < deadline
                    {
                        guard = released
                            .wait_timeout(guard, Duration::from_millis(200))
                            .unwrap()
                            .0;
                    }
                    drop(guard);
                    if !reply.head_first {
                        let _ = stream.write_all(head.as_bytes());
                    }
                    let _ = stream.write_all(reply.body.as_bytes());
                });
            }
        });
        Self {
            endpoint,
            script,
            arrivals,
        }
    }

    /// Answers requests for `marker` with `replies`, in order.
    fn script(&self, marker: &str, replies: Vec<Reply>) {
        let mut guard = self.script.0.lock().unwrap();
        guard.replies.insert(marker.to_string(), replies);
    }

    /// Opens `gate`: every reply waiting on it, now or later, is sent.
    fn release(&self, gate: &'static str) {
        self.script.0.lock().unwrap().open.push(gate);
        self.script.1.notify_all();
    }

    /// Waits for the next request to arrive and returns its marker.
    fn next_arrival(&self) -> String {
        self.arrivals
            .recv_timeout(WAIT)
            .expect("no request reached the provider")
            .0
    }

    /// Every request body `marker` matched so far, in arrival order.
    fn requests(&self, marker: &str) -> Vec<String> {
        let guard = self.script.0.lock().unwrap();
        guard.requests.get(marker).cloned().unwrap_or_default()
    }
}

/// An assistant turn calling `name` with `input` as call `id`.
fn tool_use(n: usize, id: &str, name: &str, input: Value) -> String {
    json!({
        "id": format!("msg_{n}"), "type": "message", "role": "assistant", "model": "test-model",
        "content": [{"type": "tool_use", "id": id, "name": name, "input": input}],
        "stop_reason": "tool_use", "usage": {"input_tokens": 1, "output_tokens": 1}
    })
    .to_string()
}

/// The JSON object the `tool_result` for call `id` in a request `body` carries, inside the fence
/// that marks it untrusted.
fn tool_result(body: &str, id: &str) -> Value {
    fn find<'a>(value: &'a Value, id: &str) -> Option<&'a Value> {
        match value {
            Value::Object(map) if map.get("tool_use_id") == Some(&json!(id)) => map.get("content"),
            Value::Object(map) => map.values().find_map(|value| find(value, id)),
            Value::Array(items) => items.iter().find_map(|value| find(value, id)),
            _ => None,
        }
    }
    let request: Value = serde_json::from_str(body).unwrap();
    let content = find(&request, id).unwrap_or_else(|| panic!("no result for {id} in {body}"));
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks[0]["text"].as_str().unwrap_or_default().to_string(),
        other => panic!("unexpected result content {other}"),
    };
    let object = text
        .find('{')
        .zip(text.rfind('}'))
        .map(|(start, end)| &text[start..=end])
        .unwrap_or_else(|| panic!("no JSON object in {text}"));
    serde_json::from_str(object).unwrap_or_else(|error| panic!("{error}: {text}"))
}

/// `SendMessage` returning once accepted, with `text` in context `context`; returns the task id.
fn send(url: &str, context: &str, id: &str, text: &str) -> String {
    let mut params = json!({"message": {"messageId": id, "role": "ROLE_USER", "contextId": context,
        "parts": [{"text": text, "mediaType": "text/plain"}]}});
    params = returning_immediately(params);
    let sent = rpc(url, None, "SendMessage", params);
    assert_eq!(sent.status, 200, "{sent:?}");
    let task = sent.json();
    task["result"]["task"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("no task id in {task}"))
        .to_string()
}

/// The task's state, as `GetTask` reports it.
fn state(url: &str, task_id: &str) -> String {
    let task = rpc(url, None, "GetTask", json!({"id": task_id})).json();
    task["result"]["status"]["state"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// Polls `GetTask` until `task_id` is in `wanted`.
fn wait_state(url: &str, task_id: &str, wanted: &str) {
    let deadline = Instant::now() + WAIT;
    loop {
        let now = state(url, task_id);
        if now == wanted {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{task_id} stayed {now}, never {wanted}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

/// Polls `GetTask` until `task_id` is completed, failed or canceled, and returns that state.
fn wait_ended(url: &str, task_id: &str) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        let now = state(url, task_id);
        if matches!(
            now.as_str(),
            "TASK_STATE_COMPLETED" | "TASK_STATE_FAILED" | "TASK_STATE_CANCELED"
        ) {
            return now;
        }
        assert!(Instant::now() < deadline, "{task_id} stayed {now}");
        thread::sleep(Duration::from_millis(50));
    }
}

/// A project running `LIFECYCLE` plus `extra_lifecycle` against `endpoint`.
fn queue_project(endpoint: &str, extra_lifecycle: &str) -> TempDir {
    agent_project(
        endpoint,
        "parallel-agent",
        "",
        &format!("{LIFECYCLE}{extra_lifecycle}"),
    )
}

/// [`queue_project`] that may also call `session-status` and submit a plan whose one step reads
/// the `notes` skill.
fn tooled_project(endpoint: &str, extra_lifecycle: &str) -> TempDir {
    let project = agent_project(
        endpoint,
        "parallel-agent",
        "  plan:\n    submit: true\n  session_status:\n    read: true\n",
        &format!("{LIFECYCLE}{extra_lifecycle}"),
    );
    let skill = project.path().join("skills").join("notes");
    fs::create_dir_all(&skill).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: notes\ndescription: Notes for a plan step.\n---\n# Notes\n",
    )
    .unwrap();
    let manifest = project.path().join("murmur.yaml");
    let yaml = fs::read_to_string(&manifest).unwrap().replacen(
        "capabilities:",
        "  - name: notes\n    source: ./skills/notes/SKILL.md\n    runtime: skill\ncapabilities:",
        1,
    );
    fs::write(&manifest, yaml).unwrap();
    project
}

/// Stops the session with `mur stop` and returns its trace, once its `session_end` is written.
fn stop_and_read_trace(home: &Path, project: &Path, run: &mut MurRun) -> Vec<Value> {
    let session_id = run.session_id();
    let stopped = common::door_capsule::mur(home, &[])
        .args(["stop", &session_id])
        .output()
        .unwrap();
    assert!(
        stopped.status.success(),
        "mur stop failed: {}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    let deadline = Instant::now() + WAIT;
    while run.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the session never exited");
        thread::sleep(Duration::from_millis(50));
    }
    let records = common::session_records_dir(home, &project.join("workdir"), &session_id);
    common::door_capsule::trace_events(&records)
}

/// The index of the first trace line of `event_type` naming `task_id`.
fn line_of(trace: &[Value], event_type: &str, task_id: &str) -> usize {
    trace
        .iter()
        .position(|line| line["event_type"] == event_type && line["task_id"] == task_id)
        .unwrap_or_else(|| panic!("no {event_type} for {task_id}"))
}

/// Asserts that every line of `trace` but `session_start` and `session_end` names a task and that
/// task's context: the one its `task_start` names, or, for a task that never started, the one
/// `unstarted` gives it.
fn assert_every_line_names_its_task(trace: &[Value], unstarted: &[(&str, &str)]) {
    let mut contexts: HashMap<String, String> = trace
        .iter()
        .filter(|line| line["event_type"] == "task_start")
        .map(|line| {
            (
                line["task_id"].as_str().unwrap().to_string(),
                line["context_id"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    for (task, context) in unstarted {
        contexts.insert(task.to_string(), context.to_string());
    }
    for line in trace {
        let event_type = line["event_type"].as_str().unwrap_or_default();
        if matches!(event_type, "session_start" | "session_end") {
            continue;
        }
        let task_id = line["task_id"]
            .as_str()
            .unwrap_or_else(|| panic!("no task_id on {line}"));
        let context = contexts
            .get(task_id)
            .unwrap_or_else(|| panic!("{task_id} never started: {line}"));
        assert_eq!(line["context_id"], context.as_str(), "{line}");
    }
}

/// The text of the conversation record of `context` under `home`.
fn conversation_text(home: &Path, context: &str) -> String {
    fs::read_to_string(
        home.join(".murmur")
            .join("conversations")
            .join("parallel-agent")
            .join(context)
            .join("conversation.jsonl"),
    )
    .unwrap_or_else(|error| panic!("no conversation record for {context}: {error}"))
}

/// With `max_running: 2`, a task of a second context reaches the provider while the first
/// context's task is held, and a second task of the first context waits for the first to end.
/// Every line of that trace names its task and context, the lines a `session-status` call and a
/// plan write included, and the `session-status` a task calls while another runs reports its own
/// task. Without the key the session stays serial and `session_start` has no `max_running`.
#[test]
fn two_contexts_overlap_only_when_max_running_allows() {
    for parallel in [true, false] {
        let provider = HoldingProvider::start();
        let home = driver_home();
        let extra = if parallel { "  max_running: 2\n" } else { "" };
        let project = if parallel {
            tooled_project(&provider.endpoint, extra)
        } else {
            queue_project(&provider.endpoint, extra)
        };
        if parallel {
            let plan = json!({"plan": {"id": "p1", "steps": [{"id": "a", "tool": "notes"}]}});
            provider.script(
                "mark-A1",
                vec![
                    held(
                        "a-first",
                        tool_use(1, "call_status_a", "session-status", json!({})),
                    ),
                    ok(tool_use(2, "call_plan_a", "submit-plan", plan)),
                    held("a-last", end_turn(3, "answer A1")),
                ],
            );
            provider.script(
                "mark-B1",
                vec![
                    ok(tool_use(4, "call_status_b1", "session-status", json!({}))),
                    ok(tool_use(5, "call_status_b2", "session-status", json!({}))),
                    held("b-last", end_turn(6, "answer B1")),
                ],
            );
        } else {
            provider.script("mark-A1", vec![held("a-last", end_turn(1, "answer A1"))]);
            provider.script("mark-B1", vec![ok(end_turn(2, "answer B1"))]);
        }
        provider.script("mark-A2", vec![ok(end_turn(7, "answer A2"))]);
        let mut run = MurRun::start(
            home.path(),
            &project.path().join("murmur.yaml"),
            true,
            &[],
            &[],
        );
        let url = run.url();

        let a1 = send(&url, "ctx-alpha", "m-a1", "mark-A1");
        assert_eq!(provider.next_arrival(), "mark-A1");
        let b1 = send(&url, "ctx-beta", "m-b1", "mark-B1");
        if parallel {
            // B1 runs two turns and is held on its third while A1's first request is held.
            for _ in 0..3 {
                assert_eq!(provider.next_arrival(), "mark-B1", "B1 waited for A1");
            }
            assert_eq!(state(&url, &a1), "TASK_STATE_WORKING");
            let a2 = send(&url, "ctx-alpha", "m-a2", "mark-A2");
            // A1 calls session-status and submits a plan while B1 is running.
            provider.release("a-first");
            assert_eq!(provider.next_arrival(), "mark-A1");
            assert_eq!(provider.next_arrival(), "mark-A1");
            provider.release("b-last");
            wait_state(&url, &b1, "TASK_STATE_COMPLETED");
            assert_eq!(state(&url, &a1), "TASK_STATE_WORKING");
            provider.release("a-last");
            wait_state(&url, &a1, "TASK_STATE_COMPLETED");
            assert_eq!(provider.next_arrival(), "mark-A2");
            wait_state(&url, &a2, "TASK_STATE_COMPLETED");

            let a1_requests = provider.requests("mark-A1");
            let status = tool_result(&a1_requests[1], "call_status_a");
            assert_eq!(status["turns"]["used"], 1, "A1's own turns: {status}");

            let trace = stop_and_read_trace(home.path(), project.path(), &mut run);
            assert!(
                line_of(&trace, "task_end", &a1) < line_of(&trace, "task_start", &a2),
                "A2 started before A1 ended"
            );
            assert!(
                line_of(&trace, "task_start", &b1) < line_of(&trace, "task_end", &a1),
                "B1 did not start while A1 ran"
            );
            let session_start = &trace[0];
            assert_eq!(session_start["event_type"], "session_start");
            assert_eq!(session_start["max_running"], 2, "{session_start}");
            assert_every_line_names_its_task(&trace, &[]);
            let tasks_of = |event_type: &str| -> Vec<&str> {
                trace
                    .iter()
                    .filter(|line| line["event_type"] == event_type)
                    .filter_map(|line| line["task_id"].as_str())
                    .collect()
            };
            let mut status_tasks = tasks_of("session_status");
            status_tasks.sort_unstable();
            let mut expected = vec![a1.as_str(), b1.as_str(), b1.as_str()];
            expected.sort_unstable();
            assert_eq!(status_tasks, expected, "session_status lines");
            let plan_tasks = tasks_of("plan_start");
            assert_eq!(plan_tasks, [a1.as_str()], "plan_start lines");
            let alpha = conversation_text(home.path(), "ctx-alpha");
            let beta = conversation_text(home.path(), "ctx-beta");
            let a1_at = alpha.find("mark-A1").expect("A1 is in ctx-alpha's record");
            let a2_at = alpha.find("mark-A2").expect("A2 is in ctx-alpha's record");
            assert!(a1_at < a2_at, "ctx-alpha's record is out of order");
            assert!(!alpha.contains("mark-B1"), "ctx-alpha holds B1");
            assert!(beta.contains("mark-B1"), "B1 is in ctx-beta's record");
            assert!(!beta.contains("mark-A"), "ctx-beta holds an A task");
        } else {
            provider.release("a-last");
            wait_state(&url, &a1, "TASK_STATE_COMPLETED");
            assert_eq!(provider.next_arrival(), "mark-B1");
            wait_state(&url, &b1, "TASK_STATE_COMPLETED");
            let trace = stop_and_read_trace(home.path(), project.path(), &mut run);
            assert!(
                line_of(&trace, "task_end", &a1) < line_of(&trace, "task_start", &b1),
                "B1 started while A1 ran without max_running"
            );
            assert!(trace[0].get("max_running").is_none(), "{}", trace[0]);
        }
    }
}

/// A call answered `429` is retried on its own outcome, though another context's call went
/// through the same gateway while it waited for the body.
#[test]
fn a_rate_limited_call_is_retried_while_another_context_runs() {
    let provider = HoldingProvider::start();
    provider.script(
        "mark-A1",
        vec![
            error_until(429, "rate_limit_error", "a-body"),
            ok(end_turn(1, "answer A1")),
        ],
    );
    provider.script("mark-B1", vec![ok(end_turn(2, "answer B1"))]);
    let home = driver_home();
    let project = queue_project(&provider.endpoint, "  max_running: 2\n");
    let mut run = MurRun::start(
        home.path(),
        &project.path().join("murmur.yaml"),
        true,
        &[],
        &[],
    );
    let url = run.url();

    let a1 = send(&url, "ctx-alpha", "m-a1", "mark-A1");
    assert_eq!(provider.next_arrival(), "mark-A1");
    let b1 = send(&url, "ctx-beta", "m-b1", "mark-B1");
    assert_eq!(provider.next_arrival(), "mark-B1");
    wait_state(&url, &b1, "TASK_STATE_COMPLETED");
    provider.release("a-body");
    let ended = wait_ended(&url, &a1);
    assert_eq!(ended, "TASK_STATE_COMPLETED", "A1's 429 was not retried");
    assert_eq!(provider.requests("mark-A1").len(), 2);

    let trace = stop_and_read_trace(home.path(), project.path(), &mut run);
    let retries = trace
        .iter()
        .filter(|line| line["event_type"] == "inference_retry" && line["task_id"] == a1.as_str())
        .count();
    assert_eq!(retries, 1);
}

/// The lines a session writes about a task from outside it name that task and its context: the
/// `shell_completed` of a background command that finished after its task ended, the
/// `shell_abandoned` of one still running at stop, and the `task_canceled` of a task cancelled
/// while queued and of one still queued at stop.
#[test]
fn lines_about_a_task_written_outside_it_name_the_task() {
    let provider = HoldingProvider::start();
    provider.script(
        "mark-A1",
        vec![
            ok(tool_use(1, "call_short", "sleep", json!({"command": "3"}))),
            ok(end_turn(2, "started")),
            ok(end_turn(3, "saw the completion")),
        ],
    );
    provider.script(
        "mark-B1",
        vec![
            ok(tool_use(4, "call_long", "sleep", json!({"command": "61"}))),
            held("b-last", end_turn(5, "answer B1")),
        ],
    );
    let home = driver_home();
    let project = agent_project(
        &provider.endpoint,
        "parallel-agent",
        "  shell:\n    allow:\n      - sleep\n",
        &format!("{LIFECYCLE}  max_running: 2\n  shell_grace_secs: 1\n"),
    );
    let mut run = MurRun::start(
        home.path(),
        &project.path().join("murmur.yaml"),
        true,
        &[],
        &[],
    );
    let url = run.url();

    // B1 leaves a command running and is held; B2 and B3 queue behind it in its context.
    let b1 = send(&url, "ctx-beta", "m-b1", "mark-B1");
    assert_eq!(provider.next_arrival(), "mark-B1");
    assert_eq!(provider.next_arrival(), "mark-B1");
    let b2 = send(&url, "ctx-beta", "m-b2", "mark-B2");
    let b3 = send(&url, "ctx-beta", "m-b3", "mark-B3");
    let canceled = rpc(&url, None, "CancelTask", json!({"id": b2}));
    assert_eq!(canceled.status, 200, "{canceled:?}");
    wait_state(&url, &b2, "TASK_STATE_CANCELED");

    // A1 ends before its command does; the completion arrives as a task of its context.
    let a1 = send(&url, "ctx-alpha", "m-a1", "mark-A1");
    assert_eq!(provider.next_arrival(), "mark-A1");
    assert_eq!(provider.next_arrival(), "mark-A1");
    wait_state(&url, &a1, "TASK_STATE_COMPLETED");
    assert_eq!(provider.next_arrival(), "mark-A1", "the completion task");
    assert_eq!(state(&url, &b3), "TASK_STATE_SUBMITTED");

    let trace = stop_and_read_trace(home.path(), project.path(), &mut run);
    provider.release("b-last");
    let named = |event_type: &str, task: &str| {
        trace
            .iter()
            .any(|line| line["event_type"] == event_type && line["task_id"] == task)
    };
    assert!(named("shell_completed", &a1), "A1's command completion");
    assert!(named("shell_abandoned", &b1), "B1's command left running");
    assert!(named("task_canceled", &b2), "B2 cancelled while queued");
    assert!(named("task_canceled", &b3), "B3 still queued at stop");
    assert_every_line_names_its_task(&trace, &[(&b2, "ctx-beta"), (&b3, "ctx-beta")]);
}

/// Two tasks whose requests are both refused with `401` while both are in flight each fail as a
/// credential rejection: one task's report does not use up the other's.
#[test]
fn concurrent_credential_rejections_each_fail_their_own_task() {
    let provider = HoldingProvider::start();
    provider.script(
        "mark-A1",
        vec![error_until(401, "authentication_error", "bodies")],
    );
    provider.script(
        "mark-B1",
        vec![error_until(401, "authentication_error", "bodies")],
    );
    let home = driver_home();
    let project = queue_project(&provider.endpoint, "  max_running: 2\n");
    let mut run = MurRun::start(
        home.path(),
        &project.path().join("murmur.yaml"),
        true,
        &[],
        &[],
    );
    let url = run.url();
    let records = common::session_records_dir(
        home.path(),
        &project.path().join("workdir"),
        &run.session_id(),
    );

    let a1 = send(&url, "ctx-alpha", "m-a1", "mark-A1");
    let b1 = send(&url, "ctx-beta", "m-b1", "mark-B1");
    let deadline = Instant::now() + WAIT;
    loop {
        let rejected = common::door_capsule::trace_events(&records)
            .iter()
            .filter(|line| {
                line["event_type"] == "inference_credential" && line["change"] == "rejected"
            })
            .count();
        if rejected == 2 {
            break;
        }
        assert!(Instant::now() < deadline, "{rejected} rejections recorded");
        thread::sleep(Duration::from_millis(50));
    }
    provider.release("bodies");
    assert_eq!(wait_ended(&url, &a1), "TASK_STATE_FAILED");
    assert_eq!(wait_ended(&url, &b1), "TASK_STATE_FAILED");

    let trace = stop_and_read_trace(home.path(), project.path(), &mut run);
    for task in [&a1, &b1] {
        let failed = &trace[line_of(&trace, "task_failed", task)];
        assert_eq!(failed["cause"], "credential_rejected", "{failed}");
    }
}

/// With two tasks running, a panic in `mur` serving a host call of a tool task A called fails A
/// alone, with cause `host_call_panic`, though task B opened and closed its own attempt meanwhile;
/// B completes and the session goes on. The panic is injected with the debug build's
/// `MURMUR_DEBUG_HOST_CALL_PANIC`.
#[cfg(debug_assertions)]
#[test]
fn a_panicking_host_call_fails_only_the_task_whose_attempt_made_it() {
    const PROBE: &str = "local/gateway-probe";
    let provider = HoldingProvider::start();
    let tool = murmur_artifact::tool_name_of(PROBE);
    provider.script(
        "mark-A1",
        vec![
            held("a", tool_use(1, "toolu_probe", tool, json!({}))),
            ok(end_turn(2, "answer A1")),
        ],
    );
    provider.script("mark-B1", vec![ok(end_turn(3, "answer B1"))]);
    let home = driver_home();
    let artifacts = tempfile::tempdir().unwrap();
    let probe = common::create_tool_artifact_with_auth(
        artifacts.path(),
        PROBE,
        "0.1.0",
        &common::fixture_path("gateway-probe/tool/gateway-probe.wasm"),
        "upstream_auth:\n  header: Authorization\n  value: \"Bearer {key}\"\n",
    );
    common::publish_local(&home, &probe).success();
    // Never reached: the panic comes before the request leaves `mur`.
    let upstream = common::ScriptedServer::start(Vec::new());
    let project = queue_project(&provider.endpoint, "  max_running: 2\n");
    let manifest = project.path().join("murmur.yaml");
    let yaml = fs::read_to_string(&manifest).unwrap().replacen(
        "capabilities:",
        &format!(
            "  - name: {PROBE}\n    version: 0.1.0\n    runtime: tool\n    gateway:\n      \
             endpoint: {}/v1\n      api_key: probe-key-{}\ncapabilities:",
            upstream.endpoint,
            std::process::id()
        ),
        1,
    );
    fs::write(&manifest, yaml).unwrap();
    let trigger = format!("http@{tool}:injected panic");
    let mut run = MurRun::start(
        home.path(),
        &manifest,
        true,
        &[],
        &[("MURMUR_DEBUG_HOST_CALL_PANIC", &trigger)],
    );
    let url = run.url();

    let a1 = send(&url, "ctx-alpha", "m-a1", "mark-A1");
    assert_eq!(provider.next_arrival(), "mark-A1");
    let b1 = send(&url, "ctx-beta", "m-b1", "mark-B1");
    wait_state(&url, &b1, "TASK_STATE_COMPLETED");
    provider.release("a");
    assert_eq!(
        wait_ended(&url, &a1),
        "TASK_STATE_FAILED",
        "{}",
        run.stderr()
    );
    let task = rpc(&url, None, "GetTask", json!({"id": a1})).json();
    let status = task["result"]["status"]["message"]["parts"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        status.starts_with("task failed (host_call_panic):"),
        "{task}"
    );
    assert!(run.child.try_wait().unwrap().is_none(), "{}", run.stderr());
    assert_eq!(state(&url, &b1), "TASK_STATE_COMPLETED");

    let trace = stop_and_read_trace(home.path(), project.path(), &mut run);
    let failed: Vec<&Value> = trace
        .iter()
        .filter(|line| line["event_type"] == "task_failed")
        .collect();
    assert_eq!(failed.len(), 1, "{failed:#?}");
    assert_eq!(failed[0]["task_id"], a1.as_str(), "{}", failed[0]);
    assert_eq!(failed[0]["cause"], "host_call_panic", "{}", failed[0]);
    assert!(upstream.requests().is_empty());
}

/// The `request-input-tool` fixture, published into `home` as `local/request-input-tool`.
fn publish_request_input_tool(home: &TempDir) {
    let artifacts = tempfile::tempdir().unwrap();
    let path: PathBuf = artifacts.path().join("request-input-tool-0.1.0.mur.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("murmur.yaml", options).unwrap();
    zip.write_all(b"name: request-input-tool\nversion: 0.1.0\nruntime: wasm\n")
        .unwrap();
    zip.start_file("tool.wasm", options).unwrap();
    zip.write_all(
        &fs::read(common::fixture_path(
            "input-required/tool/request-input-tool.wasm",
        ))
        .unwrap(),
    )
    .unwrap();
    zip.finish().unwrap();
    common::publish_local(home, &path).success();
}

/// A task waiting for a person's input holds only its own context: a task of another context
/// runs to completion meanwhile, and the waiting task completes once answered.
#[test]
fn a_task_waiting_for_input_does_not_hold_another_context() {
    let provider = HoldingProvider::start();
    let question = json!({"data": "which colour?"});
    let ask = tool_use(1, "call_1", "request-input-tool", question);
    provider.script("mark-A1", vec![ok(ask), ok(end_turn(2, "answer A1"))]);
    provider.script("mark-B1", vec![ok(end_turn(3, "answer B1"))]);
    let home = driver_home();
    publish_request_input_tool(&home);
    let project = agent_project(
        &provider.endpoint,
        "parallel-agent",
        "",
        &format!("{LIFECYCLE}  max_running: 2\n"),
    );
    let manifest = project.path().join("murmur.yaml");
    let yaml = fs::read_to_string(&manifest).unwrap().replacen(
        "capabilities:",
        "  - name: local/request-input-tool\n    version: 0.1.0\n    runtime: tool\ncapabilities:",
        1,
    );
    fs::write(&manifest, yaml).unwrap();
    let run = MurRun::start(home.path(), &manifest, true, &[], &[]);
    let url = run.url();

    let a1 = send(&url, "ctx-alpha", "m-a1", "mark-A1");
    wait_state(&url, &a1, "TASK_STATE_INPUT_REQUIRED");
    let b1 = send(&url, "ctx-beta", "m-b1", "mark-B1");
    wait_state(&url, &b1, "TASK_STATE_COMPLETED");
    assert_eq!(state(&url, &a1), "TASK_STATE_INPUT_REQUIRED");

    let reply = json!({"message": {"messageId": "m-a1-reply", "role": "ROLE_USER",
        "taskId": a1, "contextId": "ctx-alpha", "parts": [{"text": "blue"}]}});
    let answered = rpc(&url, None, "SendMessage", returning_immediately(reply));
    assert_eq!(answered.status, 200, "{answered:?}");
    wait_state(&url, &a1, "TASK_STATE_COMPLETED");
}

/// Cancelling one running task ends only that task: the other context's task, running beside
/// it, still completes with its own ending and makes no request beyond its scripted one.
#[test]
fn cancelling_one_task_leaves_the_other_running() {
    let provider = HoldingProvider::start();
    provider.script("mark-A1", vec![held("a-last", end_turn(1, "answer A1"))]);
    provider.script("mark-B1", vec![held("b-last", end_turn(2, "answer B1"))]);
    let home = driver_home();
    let project = queue_project(&provider.endpoint, "  max_running: 2\n");
    let mut run = MurRun::start(
        home.path(),
        &project.path().join("murmur.yaml"),
        true,
        &[],
        &[],
    );
    let url = run.url();

    let a1 = send(&url, "ctx-alpha", "m-a1", "mark-A1");
    let b1 = send(&url, "ctx-beta", "m-b1", "mark-B1");
    let mut arrived = [provider.next_arrival(), provider.next_arrival()];
    arrived.sort();
    assert_eq!(arrived, ["mark-A1", "mark-B1"]);

    let canceled = rpc(&url, None, "CancelTask", json!({"id": a1}));
    assert_eq!(canceled.status, 200, "{canceled:?}");
    wait_state(&url, &a1, "TASK_STATE_CANCELED");
    assert_eq!(state(&url, &b1), "TASK_STATE_WORKING");
    provider.release("b-last");
    wait_state(&url, &b1, "TASK_STATE_COMPLETED");
    provider.release("a-last");

    let trace = stop_and_read_trace(home.path(), project.path(), &mut run);
    let b1_end = &trace[line_of(&trace, "task_end", &b1)];
    assert_eq!(b1_end["exit_status"], "ok", "{b1_end}");
    assert!(
        !trace
            .iter()
            .any(|line| line["event_type"] == "task_canceled" && line["task_id"] == b1.as_str()),
        "B1 has a cancel line"
    );
    assert_eq!(
        trace[line_of(&trace, "task_end", &a1)]["exit_status"],
        "canceled"
    );
    assert_eq!(provider.requests("mark-B1").len(), 1);
}
