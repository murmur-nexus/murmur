//! `murmur.MarkDelivered`: a client says how much of the last reply the person heard, and every
//! reader of the conversation record, the next model request included, sees only that much.
//!
//! Each case stages a threaded queue capsule in this process against a loopback provider, talks to
//! its real door, and reads the record under the process's scratch `HOME`.

use crate::common;
use crate::common::door_capsule::{agent_project, driver_home, launch_door, rpc, trace_events};

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use serde_json::{json, Value};
use tempfile::TempDir;

/// The lifecycle every capsule here declares: one conversation per context, reloaded by each task.
const THREADED_QUEUE_YAML: &str =
    "lifecycle:\n  conversation: threaded\n  task_acceptance: queue\n  \
     after_task: sleep\n  queue_depth: 8\n";

/// What a cancelled turn's own record line says, whatever it streamed.
const CANCELED_TURN_TEXT: &str = "[the person cancelled this task before the model replied]";

/// What the driver receives after the delivered text of a marked reply.
const MARKER: &str = "[interrupted by the person here]";

const REPLY: &str = "First open settings. Then pick Privacy. Then turn it off.";

// ── A loopback provider ───────────────────────────────────────────────────────

/// How the provider answers one request.
enum Answer {
    /// A whole JSON body.
    Json(String),
    /// A `text/event-stream` reply whose first events are written and flushed, after which the
    /// connection is held open until the client drops it.
    StreamThenHold(String),
    /// A whole JSON body, written only once the sender of the paired channel sends or goes away.
    Held(String, mpsc::Receiver<()>),
}

/// A provider answering each request on a thread of its own, recording every request body as it
/// arrives.
struct Provider {
    endpoint: String,
    requests: Arc<Mutex<Vec<Value>>>,
}

impl Provider {
    fn start(answer: impl FnMut(usize) -> Answer + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let answer = Arc::new(Mutex::new(answer));
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let Some(request) = common::recording_upstream::read_request(&mut stream) else {
                    continue;
                };
                let body: Value =
                    serde_json::from_slice(&request.body).unwrap_or_else(|_| json!({}));
                let index = {
                    let mut recorded = recorded.lock().unwrap();
                    recorded.push(body);
                    recorded.len() - 1
                };
                let reply = (answer.lock().unwrap())(index);
                thread::spawn(move || write_answer(&mut stream, reply));
            }
        });
        Self { endpoint, requests }
    }

    fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }
}

fn write_answer(stream: &mut TcpStream, answer: Answer) {
    let json = |stream: &mut TcpStream, body: &str| {
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.flush();
    };
    match answer {
        Answer::Json(body) => json(stream, &body),
        Answer::Held(body, release) => {
            let _ = release.recv_timeout(Duration::from_secs(240));
            json(stream, &body);
        }
        Answer::StreamThenHold(events) => {
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                 transfer-encoding: chunked\r\nconnection: close\r\n\r\n{:x}\r\n{events}\r\n",
                events.len()
            );
            let _ = stream.flush();
            // Held until the driver's cancelled call drops the connection.
            stream.set_read_timeout(Some(Duration::from_secs(240))).ok();
            let mut sink = [0u8; 256];
            while matches!(stream.read(&mut sink), Ok(read) if read > 0) {}
        }
    }
}

/// An anthropic `end_turn` reply saying `text`.
fn end_turn(text: &str) -> Answer {
    Answer::Json(common::door_capsule::end_turn(1, text))
}

/// The opening events of a streamed anthropic reply whose text so far is `text`.
fn streamed_start(text: &str) -> Answer {
    let events = [
        (
            "message_start",
            json!({"type": "message_start", "message": {"id": "msg_s", "type": "message", "role": "assistant", "content": [], "model": "test-model", "stop_reason": Value::Null, "usage": {"input_tokens": 1, "output_tokens": 1}}}),
        ),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}),
        ),
    ];
    Answer::StreamThenHold(
        events
            .iter()
            .map(|(event, data)| format!("event: {event}\ndata: {data}\n\n"))
            .collect(),
    )
}

// ── The capsule ───────────────────────────────────────────────────────────────

struct Capsule {
    url: String,
    records_dir: PathBuf,
    /// The record store: the capsule's name.
    name: String,
    _home: TempDir,
    _project: TempDir,
}

impl Capsule {
    /// A threaded queue capsule named `name` against `provider`, with `extra` at its top level.
    fn launch(provider: &Provider, name: &str, extra: &str) -> Self {
        let home = driver_home();
        let project = agent_project(
            &provider.endpoint,
            name,
            "",
            &format!("{THREADED_QUEUE_YAML}{extra}"),
        );
        let staged = stage(&home, &project.path().join("murmur.yaml"));
        let records_dir = staged.records_dir.clone();
        Self {
            url: launch_door(staged),
            records_dir,
            name: name.to_string(),
            _home: home,
            _project: project,
        }
    }

    fn record_path(&self, context_id: &str) -> PathBuf {
        common::process_home()
            .join(".murmur/conversations")
            .join(&self.name)
            .join(context_id)
            .join("conversation.jsonl")
    }

    fn record(&self, context_id: &str) -> String {
        std::fs::read_to_string(self.record_path(context_id)).unwrap_or_default()
    }

    fn marks_traced(&self) -> usize {
        trace_events(&self.records_dir)
            .iter()
            .filter(|event| event["event_type"] == "delivery_marked")
            .count()
    }

    /// Sends `text` in `context_id` and returns the task's id once the door has accepted it.
    fn send(&self, context_id: &str, text: &str) -> String {
        let params = json!({
            "message": {"messageId": format!("m-{text}"), "role": "ROLE_USER", "contextId": context_id,
                "parts": [{"text": text, "mediaType": "text/plain"}]},
            "configuration": {"returnImmediately": true},
        });
        let sent = rpc(&self.url, None, "SendMessage", params).json();
        sent["result"]["task"]["id"]
            .as_str()
            .unwrap_or_else(|| panic!("the door accepted no task: {sent}"))
            .to_string()
    }

    fn wait_state(&self, task_id: &str, state: &str) {
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            let task = rpc(&self.url, None, "GetTask", json!({"id": task_id})).json();
            if task["result"]["status"]["state"] == state {
                return;
            }
            assert!(Instant::now() < deadline, "never reached {state}: {task}");
            thread::sleep(Duration::from_millis(100));
        }
    }

    /// One task in `context_id`, run to completion.
    fn complete(&self, context_id: &str, text: &str) -> String {
        let task_id = self.send(context_id, text);
        self.wait_state(&task_id, "TASK_STATE_COMPLETED");
        task_id
    }

    fn mark(&self, context_id: &str, task_id: &str, delivered: &str) -> Value {
        self.mark_params(
            json!({"contextId": context_id, "taskId": task_id, "delivered": delivered}),
        )
    }

    fn mark_params(&self, params: Value) -> Value {
        rpc(&self.url, None, "murmur.MarkDelivered", params).json()
    }

    /// The `mur conversation show --json` view of `context_id`'s messages.
    fn shown(&self, context_id: &str) -> Vec<Value> {
        let output = common::door_capsule::mur(&common::process_home(), &[])
            .args([
                "conversation",
                "show",
                context_id,
                "--record",
                &self.name,
                "--json",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let shown: Value = serde_json::from_slice(&output.stdout).unwrap();
        shown["messages"].as_array().cloned().unwrap_or_default()
    }
}

/// Stages the capsule `manifest` describes, with its own `context:` and `lifecycle:` blocks.
fn stage(home: &TempDir, manifest: &Path) -> capsule_runtime::StagedSession {
    let runtime_manifest = murmur_artifact::load_runtime_manifest(manifest).unwrap();
    common::process_home();
    let artifacts = runtime_manifest
        .artifacts
        .iter()
        .map(|artifact| capsule_runtime::ArtifactRequest {
            name: artifact.name.clone(),
            version: artifact.version.clone(),
            runtime: artifact.runtime.clone(),
            source: artifact.source.clone(),
            on_overflow: artifact.on_overflow,
            config: artifact.config.clone(),
            gateway: artifact.gateway.clone(),
            capabilities: artifact.capabilities.clone(),
        })
        .collect();
    capsule_runtime::stage_session(
        Arc::new(murmur_artifact::LocalRegistry::new(
            home.path().join(".murmur").join("artifacts"),
        )),
        capsule_runtime::StageRequest {
            code_mode: None,
            source_supply: None,
            expected_workdir_identity: None,
            parent_workdir_snapshot: None,
            session_deadline: None,
            manifest_file: None,
            credentials_file: None,
            manifest_dir: manifest.parent().unwrap().to_path_buf(),
            capsule_name: runtime_manifest.name.clone(),
            capsule_version: runtime_manifest.version.clone(),
            capsule_artifact: None,
            capsule_component_bytes: Vec::new(),
            artifacts,
            allowlisted_tools: Default::default(),
            lock_expectations: None,
            capability_policy: capsule_runtime::capability_policy_from_runtime_manifest(
                &runtime_manifest,
            ),
            inference: runtime_manifest.inference.clone(),
            system_prompt_overridden: false,
            context: runtime_manifest.context.clone(),
            context_id: None,
            resume: None,
            forget_session: false,
            otel_endpoint: None,
            eval_config_json: None,
            case_id: None,
            dataset_id: None,
            lifecycle: runtime_manifest.lifecycle.clone(),
            lifecycle_override: None,
            trace: None,
            workdir: None,
            bind_addr: "127.0.0.1".to_string(),
            internal_port: None,
            declared_containment_floor: murmur_artifact::ContainmentClass::Advisory,
            exports: None,
            control: None,
            door_authentication: None,
            door_key_file: None,
            spawn_grant: None,
            machine_tokens_per_day: None,
            formation_id: None,
            formation_member: None,
        },
    )
    .unwrap()
}

/// Every record line of `raw`, parsed.
fn lines(raw: &str) -> Vec<Value> {
    raw.lines()
        .map(|line| serde_json::from_str(line).expect("every record line is JSON"))
        .collect()
}

/// The assistant messages a provider request carried, as the driver wired them.
fn assistant_texts(request: &Value) -> Vec<Value> {
    request["messages"]
        .as_array()
        .unwrap_or_else(|| panic!("a request carries messages: {request}"))
        .iter()
        .filter(|message| message["role"] == "assistant")
        .map(|message| message["content"].clone())
        .collect()
}

// ── A completed reply ─────────────────────────────────────────────────────────

/// A mark appends one line, every reader sees the reply cut to what was heard, the next request
/// carries the cut text and the marker and nothing else of the reply, and repeating the mark
/// changes nothing.
#[test]
fn a_marked_reply_reads_as_delivered_everywhere_and_a_repeat_changes_nothing() {
    let provider = Provider::start(|index| match index {
        0 => end_turn(REPLY),
        _ => end_turn("Understood."),
    });
    let capsule = Capsule::launch(&provider, "mark-completed", "");
    let context = "ctx_s1";
    let task = capsule.complete(context, "how do I turn it off");
    let before = capsule.record(context);
    let reply_line = lines(&before)
        .into_iter()
        .rfind(|line| line["role"] == "assistant")
        .expect("the reply is recorded");

    let marked = capsule.mark(context, &task, "First  open\nsettings.");
    assert_eq!(
        marked["result"],
        json!({
            "contextId": context,
            "taskId": task,
            "messageId": reply_line["id"],
            "delivered": "First open settings.",
            "marked": true,
        }),
        "{marked}"
    );

    let after = capsule.record(context);
    assert!(after.starts_with(&before), "the record is only appended to");
    let added = lines(&after[before.len()..]);
    assert_eq!(added.len(), 1, "{after}");
    assert_eq!(added[0]["type"], "murmur.delivery");
    assert_eq!(added[0]["message_id"], reply_line["id"]);
    assert_eq!(added[0]["delivered"], "First open settings.");
    assert_eq!(added[0]["undelivered"], REPLY);
    let event = trace_events(&capsule.records_dir)
        .into_iter()
        .find(|event| event["event_type"] == "delivery_marked")
        .expect("the mark is traced");
    for (key, expected) in [
        ("task_id", json!(task)),
        ("context_id", json!(context)),
        ("message_id", reply_line["id"].clone()),
        ("delivered_chars", json!("First open settings.".len())),
        ("reply_chars", json!(REPLY.len())),
        ("turn_canceled", json!(false)),
        ("caller", json!("public")),
    ] {
        assert_eq!(event[key], expected, "{key}: {event}");
    }

    let shown = capsule.shown(context);
    let shown_reply = shown
        .iter()
        .find(|message| message["id"] == reply_line["id"])
        .expect("show lists the reply");
    assert_eq!(
        shown_reply["content"],
        json!([{"type": "text", "text": "First open settings."}])
    );
    assert_eq!(shown_reply["interrupted"], true);
    assert_eq!(shown_reply["undelivered"], REPLY);

    // The same words, in the same or different whitespace, are the mark already there.
    for delivered in ["First  open\nsettings.", " First open   settings. "] {
        let repeated = capsule.mark(context, &task, delivered);
        assert_eq!(repeated["result"]["marked"], false, "{repeated}");
        assert_eq!(repeated["result"]["delivered"], "First open settings.");
    }
    assert_eq!(capsule.record(context), after);
    assert_eq!(capsule.marks_traced(), 1);

    capsule.complete(context, "and then");
    let requests = provider.requests();
    let next = requests.last().unwrap();
    assert_eq!(
        assistant_texts(next),
        [json!([{"type": "text", "text": format!("First open settings.\n\n{MARKER}")}])],
        "{next}"
    );
    let wired = next.to_string();
    assert!(!wired.contains("Then pick Privacy"), "{wired}");
    assert!(!wired.contains("\"interrupted\""), "{wired}");
    assert!(!wired.contains("\"undelivered\""), "{wired}");
}

// ── A cancelled turn ──────────────────────────────────────────────────────────

/// Starts `text` in `context_id` as a streaming task and returns its id once the door has
/// streamed the provider's text, which is when its turn is mid-stream.
fn stream_until_text(capsule: &Capsule, context_id: &str, text: &str) -> (String, TcpStream) {
    let body = json!({
        "jsonrpc": "2.0", "id": 1, "method": "SendStreamingMessage",
        "params": {"message": {"messageId": format!("m-{text}"), "role": "ROLE_USER",
            "contextId": context_id, "parts": [{"text": text, "mediaType": "text/plain"}]}},
    })
    .to_string();
    let (extension_header, extension) = common::stream::extensions_header();
    let stream = TcpStream::connect(&capsule.url).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(90))).ok();
    write!(
        &stream,
        "POST / HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nA2A-Version: 1.0\r\n\
         {extension_header}: {extension}\r\nAccept: text/event-stream\r\nContent-Length: {}\r\n\r\n{body}",
        capsule.url,
        body.len()
    )
    .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut task_id: Option<String> = None;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).expect("the stream stays open");
        assert!(read > 0, "the stream closed before any text");
        let Some(data) = line.trim_end().strip_prefix("data: ") else {
            continue;
        };
        let event = common::stream::Event {
            id: None,
            json: serde_json::from_str(data).unwrap(),
        };
        if task_id.is_none() {
            task_id = event.task_id().map(str::to_string);
        }
        if event.kind() == "text" {
            return (task_id.expect("the stream opened with its task"), stream);
        }
    }
}

/// A turn cancelled mid-stream keeps its record line and is marked against what it streamed; a
/// cancelled turn marked as unheard goes to the model as the marker alone.
#[test]
fn a_cancelled_turn_is_marked_against_what_it_streamed() {
    let streamed = "Here is the plan: step one, ";
    let provider = Provider::start(move |index| match index {
        0 => streamed_start(streamed),
        1 => streamed_start("Second attempt, "),
        _ => end_turn("Done."),
    });
    let capsule = Capsule::launch(&provider, "mark-canceled", "");
    let context = "ctx_s3";

    let (first, stream) = stream_until_text(&capsule, context, "plan it");
    let canceled = rpc(&capsule.url, None, "CancelTask", json!({"id": first})).json();
    assert_eq!(canceled["result"]["status"]["state"], "TASK_STATE_CANCELED");
    drop(stream);
    capsule.wait_state(&first, "TASK_STATE_CANCELED");
    let before = capsule.record(context);
    let placeholder = lines(&before)
        .into_iter()
        .rfind(|line| line["role"] == "assistant")
        .expect("the cancelled turn is recorded");
    assert_eq!(placeholder["canceled"], true);
    assert_eq!(placeholder["content"][0]["text"], CANCELED_TURN_TEXT);

    let marked = capsule.mark(context, &first, "Here is the plan:");
    assert_eq!(marked["result"]["marked"], true, "{marked}");
    assert_eq!(marked["result"]["delivered"], "Here is the plan:");
    let after = capsule.record(context);
    assert!(
        after.starts_with(&before),
        "the cancelled line is left as it was"
    );
    let added = lines(&after[before.len()..]);
    assert_eq!(added[0]["undelivered"], streamed, "{after}");
    assert!(
        trace_events(&capsule.records_dir)
            .iter()
            .any(|event| event["event_type"] == "delivery_marked" && event["turn_canceled"] == true),
        "the cancelled turn's mark says so"
    );

    let shown = capsule.shown(context);
    let shown_turn = shown
        .iter()
        .find(|message| message["id"] == placeholder["id"])
        .expect("show lists the cancelled turn");
    assert_eq!(shown_turn["content"][0]["text"], "Here is the plan:");
    assert_eq!(shown_turn["canceled"], true);
    assert_eq!(shown_turn["interrupted"], true);

    let (second, stream) = stream_until_text(&capsule, context, "again");
    rpc(&capsule.url, None, "CancelTask", json!({"id": second}));
    drop(stream);
    capsule.wait_state(&second, "TASK_STATE_CANCELED");
    let unheard = capsule.mark(context, &second, "");
    assert_eq!(unheard["result"]["marked"], true, "{unheard}");
    assert_eq!(unheard["result"]["delivered"], "");

    capsule.complete(context, "carry on");
    let requests = provider.requests();
    let next = requests.last().unwrap();
    assert_eq!(
        assistant_texts(next),
        [
            json!([{"type": "text", "text": format!("Here is the plan:\n\n{MARKER}")}]),
            json!([{"type": "text", "text": MARKER}]),
        ],
        "{next}"
    );
    assert!(!next.to_string().contains("step one"), "{next}");
}

// ── Refusals ──────────────────────────────────────────────────────────────────

/// A refused mark: its name, the capsule and context whose record must stay unchanged, the
/// params sent, and the error code and `ErrorInfo` reason expected.
type RefusalCase<'a> = (&'a str, &'a Capsule, &'a str, Value, i64, Option<&'a str>);

/// Every refusal answers its code and reason, and leaves the record and the trace as they were.
#[test]
fn every_refusal_changes_nothing() {
    let (arrived_tx, arrived_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let mut release_rx = Some(release_rx);
    let provider = Provider::start(move |index| {
        if index == 6 {
            let _ = arrived_tx.send(());
            Answer::Held(
                common::door_capsule::end_turn(1, "late"),
                release_rx.take().unwrap(),
            )
        } else {
            end_turn(REPLY)
        }
    });
    let capsule = Capsule::launch(&provider, "mark-refusals", "");

    let not_a_prefix = capsule.complete("ctx_a", "one");
    let marked_twice = capsule.complete("ctx_b", "one");
    assert_eq!(
        capsule.mark("ctx_b", &marked_twice, "First")["result"]["marked"],
        true
    );
    let superseded = capsule.complete("ctx_c", "one");
    capsule.complete("ctx_c", "two");
    let queued_behind = capsule.complete("ctx_e", "one");
    let followed = capsule.complete("ctx_d", "one");
    capsule.send("ctx_d", "two");
    arrived_rx
        .recv_timeout(Duration::from_secs(90))
        .expect("the second task in ctx_d reaches the provider");
    // Queued behind the held task, so nothing of it is in ctx_e's record yet.
    let waiting = capsule.send("ctx_e", "waiting");
    capsule.wait_state(&waiting, "TASK_STATE_SUBMITTED");

    let off_provider = Provider::start(|_| end_turn(REPLY));
    let off = Capsule::launch(
        &off_provider,
        "mark-record-off",
        "context:\n  record: off\n",
    );
    let unrecorded = off.complete("ctx_off", "one");

    let cases: Vec<RefusalCase> = vec![
        (
            "not a prefix",
            &capsule,
            "ctx_a",
            json!({"contextId": "ctx_a", "taskId": not_a_prefix, "delivered": "Then pick"}),
            -31003,
            Some("DELIVERED_NOT_A_PREFIX"),
        ),
        (
            "a newer reply in the context",
            &capsule,
            "ctx_c",
            json!({"contextId": "ctx_c", "taskId": superseded, "delivered": "First"}),
            -31004,
            Some("NOT_THE_LAST_REPLY"),
        ),
        (
            "a task in the context still running",
            &capsule,
            "ctx_d",
            json!({"contextId": "ctx_d", "taskId": followed, "delivered": "First"}),
            -31005,
            Some("REPLY_HAS_NEWER_MESSAGE"),
        ),
        (
            "a task in the context queued",
            &capsule,
            "ctx_e",
            json!({"contextId": "ctx_e", "taskId": queued_behind, "delivered": "First"}),
            -31005,
            Some("REPLY_HAS_NEWER_MESSAGE"),
        ),
        (
            "a different second mark",
            &capsule,
            "ctx_b",
            json!({"contextId": "ctx_b", "taskId": marked_twice, "delivered": "First open"}),
            -31006,
            Some("REPLY_ALREADY_MARKED"),
        ),
        (
            "no record kept",
            &off,
            "ctx_off",
            json!({"contextId": "ctx_off", "taskId": unrecorded, "delivered": "First"}),
            -31007,
            Some("CONVERSATION_NOT_RECORDED"),
        ),
        (
            "an unknown task",
            &capsule,
            "ctx_a",
            json!({"contextId": "ctx_a", "taskId": "tsk_unknown", "delivered": "First"}),
            -32001,
            Some("TASK_NOT_FOUND"),
        ),
        (
            "a task named with another context",
            &capsule,
            "ctx_a",
            json!({"contextId": "ctx_b", "taskId": not_a_prefix, "delivered": "First"}),
            -32001,
            Some("TASK_NOT_FOUND"),
        ),
        (
            "delivered missing",
            &capsule,
            "ctx_a",
            json!({"contextId": "ctx_a", "taskId": not_a_prefix}),
            -32602,
            None,
        ),
    ];
    for (name, target, context, params, code, reason) in cases {
        let record = target.record(context);
        let traced = target.marks_traced();
        let answer = target.mark_params(params);
        assert_eq!(answer["error"]["code"], code, "{name}: {answer}");
        if let Some(reason) = reason {
            assert_eq!(
                answer["error"]["data"][0]["reason"], reason,
                "{name}: {answer}"
            );
        }
        assert_eq!(target.record(context), record, "{name}");
        assert_eq!(target.marks_traced(), traced, "{name}");
    }
    assert!(
        !common::process_home()
            .join(".murmur/conversations/mark-record-off")
            .exists(),
        "a capsule that keeps no record writes none"
    );
    let _ = release_tx.send(());
}
