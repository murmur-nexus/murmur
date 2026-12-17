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

/// What [`HoldingProvider`] shares with its connection threads.
#[derive(Default)]
struct Script {
    /// The markers a request is matched on, each with the replies it is answered with, in order.
    replies: HashMap<String, Vec<String>>,
    /// Markers whose next request waits until [`HoldingProvider::release`].
    held: HashMap<String, bool>,
}

/// A provider that answers each connection on its own thread. A request belongs to the marker
/// that appears last in its body, which is the newest user message's; its arrival is reported on
/// [`Self::arrivals`], and when its marker is held it is answered only once the test releases it.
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
                    let _ = arrived_tx.send((marker.clone(), Instant::now()));
                    let deadline = Instant::now() + WAIT;
                    while guard.held.get(&marker) == Some(&true) && Instant::now() < deadline {
                        guard = released
                            .wait_timeout(guard, Duration::from_millis(200))
                            .unwrap()
                            .0;
                    }
                    let reply = guard
                        .replies
                        .get_mut(&marker)
                        .filter(|replies| !replies.is_empty())
                        .map(|replies| replies.remove(0))
                        .unwrap_or_else(|| end_turn(99, "unscripted"));
                    drop(guard);
                    let _ = stream.write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                             content-length: {}\r\nconnection: close\r\n\r\n{reply}",
                            reply.len()
                        )
                        .as_bytes(),
                    );
                });
            }
        });
        Self {
            endpoint,
            script,
            arrivals,
        }
    }

    /// Answers requests for `marker` with `replies`, in order, holding the first until
    /// [`Self::release`] when `hold` is set.
    fn script(&self, marker: &str, replies: Vec<String>, hold: bool) {
        let mut guard = self.script.0.lock().unwrap();
        guard.replies.insert(marker.to_string(), replies);
        guard.held.insert(marker.to_string(), hold);
    }

    fn release(&self, marker: &str) {
        self.script
            .0
            .lock()
            .unwrap()
            .held
            .insert(marker.to_string(), false);
        self.script.1.notify_all();
    }

    /// Waits for the next request to arrive and returns its marker.
    fn next_arrival(&self) -> String {
        self.arrivals
            .recv_timeout(WAIT)
            .expect("no request reached the provider")
            .0
    }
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

/// A project running `LIFECYCLE` plus `extra_lifecycle` against `endpoint`, with `artifacts` and
/// its `capabilities` additions spliced in.
fn queue_project(endpoint: &str, extra_lifecycle: &str) -> TempDir {
    agent_project(
        endpoint,
        "parallel-agent",
        "",
        &format!("{LIFECYCLE}{extra_lifecycle}"),
    )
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
/// context's task is held, and a second task of the first context waits for the first to end;
/// every line of that trace names its task and context. Without the key the session stays serial
/// and its trace keeps the keys it always had.
#[test]
fn two_contexts_overlap_only_when_max_running_allows() {
    for parallel in [true, false] {
        let provider = HoldingProvider::start();
        provider.script("mark-A1", vec![end_turn(1, "answer A1")], true);
        provider.script("mark-B1", vec![end_turn(2, "answer B1")], false);
        provider.script("mark-A2", vec![end_turn(3, "answer A2")], false);
        let home = driver_home();
        let project = queue_project(
            &provider.endpoint,
            if parallel { "  max_running: 2\n" } else { "" },
        );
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
            assert_eq!(provider.next_arrival(), "mark-B1", "B1 waited for A1");
            wait_state(&url, &b1, "TASK_STATE_COMPLETED");
            assert_eq!(state(&url, &a1), "TASK_STATE_WORKING");
            let a2 = send(&url, "ctx-alpha", "m-a2", "mark-A2");
            provider.release("mark-A1");
            wait_state(&url, &a1, "TASK_STATE_COMPLETED");
            assert_eq!(provider.next_arrival(), "mark-A2");
            wait_state(&url, &a2, "TASK_STATE_COMPLETED");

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
            let contexts: HashMap<String, String> = trace
                .iter()
                .filter(|line| line["event_type"] == "task_start")
                .map(|line| {
                    (
                        line["task_id"].as_str().unwrap().to_string(),
                        line["context_id"].as_str().unwrap().to_string(),
                    )
                })
                .collect();
            for line in &trace {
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
            let alpha = conversation_text(home.path(), "ctx-alpha");
            let beta = conversation_text(home.path(), "ctx-beta");
            let a1_at = alpha.find("mark-A1").expect("A1 is in ctx-alpha's record");
            let a2_at = alpha.find("mark-A2").expect("A2 is in ctx-alpha's record");
            assert!(a1_at < a2_at, "ctx-alpha's record is out of order");
            assert!(!alpha.contains("mark-B1"), "ctx-alpha holds B1");
            assert!(beta.contains("mark-B1"), "B1 is in ctx-beta's record");
            assert!(!beta.contains("mark-A"), "ctx-beta holds an A task");
        } else {
            provider.release("mark-A1");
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
    let ask = json!({
        "id": "msg_ask", "type": "message", "role": "assistant", "model": "test-model",
        "content": [{"type": "tool_use", "id": "call_1", "name": "request-input-tool",
            "input": {"data": "which colour?"}}],
        "stop_reason": "tool_use", "usage": {"input_tokens": 1, "output_tokens": 1}
    })
    .to_string();
    provider.script("mark-A1", vec![ask, end_turn(2, "answer A1")], false);
    provider.script("mark-B1", vec![end_turn(3, "answer B1")], false);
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
/// it, still completes.
#[test]
fn cancelling_one_task_leaves_the_other_running() {
    let provider = HoldingProvider::start();
    provider.script("mark-A1", vec![end_turn(1, "answer A1")], true);
    provider.script("mark-B1", vec![end_turn(2, "answer B1")], true);
    let home = driver_home();
    let project = queue_project(&provider.endpoint, "  max_running: 2\n");
    let run = MurRun::start(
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
    provider.release("mark-B1");
    wait_state(&url, &b1, "TASK_STATE_COMPLETED");
    provider.release("mark-A1");
}
