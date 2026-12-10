use crate::common;

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    path::{Path, PathBuf},
};

use capsule_runtime::{
    capability_policy_from_runtime_manifest, launch_session, stage_session, ArtifactRequest,
    StageRequest,
};
use murmur_artifact::{load_runtime_manifest, ArtifactRuntime, ContainmentClass, LocalRegistry};
use serde_json::Value;
use tempfile::TempDir;

const DRIVER_NAME: &str = "local/murmur-driver-anthropic";
const DRIVER_VERSION: &str = "0.1.4";

fn fixture_path(relative: &str) -> PathBuf {
    common::fixture_path(relative)
}

fn end_turn_server(text: &str) -> common::ScriptedServer {
    common::ScriptedServer::start(vec![serde_json::json!({
        "id": "msg_1",
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": [{"type": "text", "text": text}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 1, "output_tokens": 1}
    })
    .to_string()])
}

fn setup_agent_project(endpoint: &str) -> (TempDir, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let artifacts = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    let driver_artifact = common::create_driver_artifact(
        artifacts.path(),
        DRIVER_NAME,
        DRIVER_VERSION,
        &fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
    );
    common::publish_local(&home, &driver_artifact).success();

    fs::write(
        project.path().join("murmur.yaml"),
        format!(
            "name: a2a-agent\nversion: 0.1.0\nartifacts:\n  - name: {DRIVER_NAME}\n    version: {DRIVER_VERSION}\n    runtime: driver\n    gateway:\n      endpoint: {endpoint}\n      api_key: test-key\ncapabilities:\n  network:\n    allow:\n      - {endpoint}\n  shell:\n    allow:\n      - bash\ninference:\n  transport: http\n  model: test-model\n  driver:\n    artifact: {DRIVER_NAME}\n"
        ),
    )
    .unwrap();

    (home, project.keep().join("murmur.yaml"))
}

fn stage_agent(home: &TempDir, manifest_path: &Path) -> capsule_runtime::StagedSession {
    let runtime_manifest = load_runtime_manifest(manifest_path).unwrap();
    let mut allowlisted_tools = std::collections::HashSet::new();
    let mut requested_artifacts = Vec::new();

    for artifact in &runtime_manifest.artifacts {
        if matches!(artifact.runtime, ArtifactRuntime::Tool) {
            allowlisted_tools.insert(artifact.name.clone());
        }
        requested_artifacts.push(ArtifactRequest {
            name: artifact.name.clone(),
            version: artifact.version.clone(),
            runtime: artifact.runtime.clone(),
            source: artifact.source.clone(),
            on_overflow: artifact.on_overflow,
            config: artifact.config.clone(),
            gateway: artifact.gateway.clone(),
            capabilities: artifact.capabilities.clone(),
        });
    }

    let local_registry = LocalRegistry::new(home.path().join(".murmur").join("artifacts"));
    common::process_home();
    stage_session(
        std::sync::Arc::new(local_registry),
        StageRequest {
            code_mode: None,
            source_supply: None,
            expected_workdir_identity: None,
            parent_workdir_snapshot: None,
            session_deadline: None,
            manifest_file: None,
            credentials_file: None,
            manifest_dir: manifest_path.parent().unwrap().to_path_buf(),
            capsule_name: runtime_manifest.name.clone(),
            capsule_version: runtime_manifest.version.clone(),
            capsule_artifact: None,
            capsule_component_bytes: Vec::new(),
            artifacts: requested_artifacts,
            allowlisted_tools,
            lock_expectations: None,
            capability_policy: capability_policy_from_runtime_manifest(&runtime_manifest),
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
            lifecycle: None,
            lifecycle_override: None,
            trace: None,
            workdir: None,
            bind_addr: "127.0.0.1".to_string(),
            internal_port: None,
            declared_containment_floor: ContainmentClass::Advisory,
            exports: runtime_manifest.exports.clone(),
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

/// Send an HTTP POST with a JSON body; return the parsed JSON response body.
fn http_post_json(addr: &str, path: &str, body: &str) -> Value {
    http_post_json_with_headers(addr, path, body, &[])
}

/// The same POST with extra request headers, for the two provenance headers the peer door reads.
fn http_post_json_with_headers(
    addr: &str,
    path: &str,
    body: &str,
    headers: &[(&str, &str)],
) -> Value {
    let mut stream = TcpStream::connect(addr).expect("should connect");
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nA2A-Version: 1.0\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str(&format!("\r\n{body}"));
    stream.write_all(request.as_bytes()).unwrap();
    stream.flush().unwrap();

    let mut reader = BufReader::new(&stream);
    // Skip headers
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line.trim().is_empty() {
            break;
        }
    }
    let mut response_body = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap() == 0 {
            break;
        }
        response_body.push_str(&line);
    }
    serde_json::from_str(&response_body)
        .unwrap_or_else(|_| serde_json::json!({"_raw": response_body}))
}

#[test]
fn a2a_message_send_starts_agent_loop_and_returns_submitted() {
    if common::skip_without_host_support("a2a_message_send_starts_agent_loop_and_returns_submitted")
    {
        return;
    }
    let server = end_turn_server("A2A task complete");
    let (home, manifest_path) = setup_agent_project(&server.endpoint);

    // Stage WITHOUT writing task.md (A2A path)
    let staged = stage_agent(&home, &manifest_path);

    let (url_tx, url_rx) = std::sync::mpsc::channel::<String>();
    let handle = std::thread::spawn(move || {
        launch_session(staged, move |url| {
            let _ = url_tx.send(url.to_string());
        })
        .expect("launch should succeed")
    });
    let capsule_url = url_rx
        .recv_timeout(common::CAPSULE_URL_WAIT)
        .expect("timed out waiting for capsule_url");

    // Send A2A SendMessage
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "SendMessage",
        "params": {
            "configuration": {"returnImmediately": true},
            "message": {
                "messageId": "test-msg-1",
                "role": "ROLE_USER",
                "parts": [{"text": "echo hello from A2A", "mediaType": "text/plain"}]
            }
        }
    })
    .to_string();

    let response = http_post_json(&capsule_url, "/", &body);

    // Verify JSON-RPC 2.0 structure and submitted state
    assert_eq!(
        response["jsonrpc"], "2.0",
        "response should be JSON-RPC 2.0; got: {response}"
    );
    assert!(
        response["error"].is_null(),
        "should have no error; got: {response}"
    );
    let task = &response["result"]["task"];
    assert!(
        task["id"].as_str().map(|s| !s.is_empty()).unwrap_or(false),
        "task id should be present; got: {response}"
    );
    assert_eq!(
        task["status"]["state"], "TASK_STATE_SUBMITTED",
        "task state should be submitted; got: {response}"
    );

    let task_id = task["id"].as_str().unwrap().to_string();

    // Wait for agent to complete
    let launched = handle.join().expect("launch thread should not panic");

    // Agent ran and produced output
    let result = fs::read_to_string(launched.records_dir.join("out/result.txt"))
        .expect("result.txt should exist");
    assert!(
        result.contains("A2A task complete"),
        "agent should have responded with the end_turn text; got: {result}"
    );

    // Server is shut down by now; can't query GetTask after completion.
    // Verify via trace.jsonl instead.
    let trace_content =
        fs::read_to_string(launched.records_dir.join("trace.jsonl")).unwrap_or_default();
    assert!(
        trace_content.contains("a2a_task_received"),
        "trace should contain a2a_task_received event; got:\n{trace_content}"
    );
    assert!(
        trace_content.contains(&task_id),
        "trace should contain the task_id; got:\n{trace_content}"
    );
}

#[test]
fn a2a_second_message_send_is_rejected() {
    if common::skip_without_host_support("a2a_second_message_send_is_rejected") {
        return;
    }
    // Use a two-response server so the session takes at least two round-trips,
    // giving us time to send a second SendMessage while the loop is running.
    let server = common::ScriptedServer::start(vec![serde_json::json!({
        "id": "msg_1",
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": [{"type": "text", "text": "done"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 1, "output_tokens": 1}
    })
    .to_string()]);
    let (home, manifest_path) = setup_agent_project(&server.endpoint);

    let staged = stage_agent(&home, &manifest_path);

    let (url_tx, url_rx) = std::sync::mpsc::channel::<String>();
    let handle = std::thread::spawn(move || {
        launch_session(staged, move |url| {
            let _ = url_tx.send(url.to_string());
        })
        .expect("launch should succeed")
    });
    let capsule_url = url_rx
        .recv_timeout(common::CAPSULE_URL_WAIT)
        .expect("timed out waiting for capsule_url");

    let first_body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "SendMessage",
        "params": {
            "configuration": {"returnImmediately": true},
            "message": {
                "messageId": "msg-first",
                "role": "ROLE_USER",
                "parts": [{"text": "first task", "mediaType": "text/plain"}]
            }
        }
    })
    .to_string();

    let first_response = http_post_json(&capsule_url, "/", &first_body);
    assert_eq!(
        first_response["result"]["task"]["status"]["state"], "TASK_STATE_SUBMITTED",
        "first SendMessage should be submitted; got: {first_response}"
    );

    // Second SendMessage must be rejected
    let second_body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "SendMessage",
        "params": {
            "configuration": {"returnImmediately": true},
            "message": {
                "messageId": "msg-second",
                "role": "ROLE_USER",
                "parts": [{"text": "should be rejected", "mediaType": "text/plain"}]
            }
        }
    })
    .to_string();

    let second_response = http_post_json(&capsule_url, "/", &second_body);
    assert_eq!(
        second_response["result"]["task"]["status"]["state"], "TASK_STATE_REJECTED",
        "second SendMessage should be rejected; got: {second_response}"
    );

    handle.join().expect("launch thread should not panic");
}

/// The single `task_start` line a completed session wrote to the trace in `records_dir`.
fn task_start_line(records_dir: &Path) -> Value {
    let trace =
        fs::read_to_string(records_dir.join("trace.jsonl")).expect("trace.jsonl should exist");
    trace
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|event| event["event_type"] == "task_start")
        .unwrap_or_else(|| panic!("no task_start event in:\n{trace}"))
}

/// Launch a capsule, POST one `SendMessage` carrying `headers`, and return its `task_start`.
///
/// The capsule consents to peer tasks, so that a `peer` claim reaches classification rather than
/// the door's consent refusal: `peer_tasks.rs` covers a capsule that does not.
fn task_start_for_inbound_message(headers: &[(&str, &str)]) -> Value {
    let server = end_turn_server("provenance probe done");
    let (home, manifest_path) = setup_agent_project(&server.endpoint);
    common::consent_to_peer_tasks(&manifest_path);
    let staged = stage_agent(&home, &manifest_path);

    let (url_tx, url_rx) = std::sync::mpsc::channel::<String>();
    let handle = std::thread::spawn(move || {
        launch_session(staged, move |url| {
            let _ = url_tx.send(url.to_string());
        })
        .expect("launch should succeed")
    });
    let capsule_url = url_rx
        .recv_timeout(common::CAPSULE_URL_WAIT)
        .expect("timed out waiting for capsule_url");

    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "SendMessage",
        "params": {
            "configuration": {"returnImmediately": true},
            "message": {
                "messageId": "provenance-msg",
                "role": "ROLE_USER",
                "parts": [{"text": "classify me", "mediaType": "text/plain"}]
            }
        }
    })
    .to_string();
    let response = http_post_json_with_headers(&capsule_url, "/", &body, headers);
    assert_eq!(
        response["result"]["task"]["status"]["state"], "TASK_STATE_SUBMITTED",
        "an origin claim must not change the JSON-RPC response; got: {response}"
    );

    let launched = handle.join().expect("launch thread should not panic");
    task_start_line(&launched.records_dir)
}

/// A local `mur run` is a person handing the capsule an instruction, so `user` / `trusted` —
/// and `source` keeps saying which door it came through.
#[test]
fn task_md_task_start_records_user_and_trusted() {
    if common::skip_without_host_support("task_md_task_start_records_user_and_trusted") {
        return;
    }
    let server = end_turn_server("task.md provenance");
    let (home, manifest_path) = setup_agent_project(&server.endpoint);

    let staged = stage_agent(&home, &manifest_path);
    fs::write(
        staged.accessible_workdir.join("task.md"),
        "Run the fallback task",
    )
    .unwrap();

    let launched = launch_session(staged, |_| {}).expect("launch with task.md should succeed");

    let event = task_start_line(&launched.records_dir);
    assert_eq!(event["origin"], "user", "got: {event}");
    assert_eq!(event["trust"], "trusted", "got: {event}");
    assert_eq!(event["source"], "task_md", "got: {event}");
    assert!(
        event["context_id"].as_str().is_some_and(|c| !c.is_empty()),
        "context_id should still be written; got: {event}"
    );
    assert!(
        event["message_parts_bytes"].as_u64().is_some_and(|b| b > 0),
        "message_parts_bytes should still be written; got: {event}"
    );
}

/// A message with no origin claim carries third-party text as far as the runtime knows.
#[test]
fn inbound_message_without_headers_is_an_untrusted_event() {
    if common::skip_without_host_support("inbound_message_without_headers_is_an_untrusted_event") {
        return;
    }
    let event = task_start_for_inbound_message(&[]);
    assert_eq!(event["origin"], "event", "got: {event}");
    assert_eq!(event["trust"], "untrusted", "got: {event}");
    assert_eq!(event["source"], "a2a", "got: {event}");
}

/// The case the whole classification exists for: untrust survives the hop.
#[test]
fn inbound_untrusted_peer_message_stays_untrusted() {
    if common::skip_without_host_support("inbound_untrusted_peer_message_stays_untrusted") {
        return;
    }
    let event = task_start_for_inbound_message(&[
        ("x-murmur-task-origin", "peer"),
        ("x-murmur-task-trust", "untrusted"),
    ]);
    assert_eq!(event["origin"], "peer", "got: {event}");
    assert_eq!(event["trust"], "untrusted", "got: {event}");
    assert_eq!(event["source"], "a2a", "got: {event}");
}

/// The receiver inherits rather than hard-coding a constant.
#[test]
fn inbound_trusted_peer_message_stays_trusted() {
    if common::skip_without_host_support("inbound_trusted_peer_message_stays_trusted") {
        return;
    }
    let event = task_start_for_inbound_message(&[
        ("x-murmur-task-origin", "peer"),
        ("x-murmur-task-trust", "trusted"),
    ]);
    assert_eq!(event["origin"], "peer", "got: {event}");
    assert_eq!(event["trust"], "trusted", "got: {event}");
}

/// An absent claim is not a trusted one.
#[test]
fn inbound_peer_message_without_a_trust_header_is_untrusted() {
    if common::skip_without_host_support("inbound_peer_message_without_a_trust_header_is_untrusted")
    {
        return;
    }
    let event = task_start_for_inbound_message(&[("x-murmur-task-origin", "peer")]);
    assert_eq!(event["origin"], "peer", "got: {event}");
    assert_eq!(event["trust"], "untrusted", "got: {event}");
}

/// `system` is enqueued by the runtime for itself and never arrives over the peer door, so a
/// caller claiming it is classified as what it actually is: an untyped inbound event.
#[test]
fn inbound_claim_to_a_locally_only_origin_is_refused() {
    if common::skip_without_host_support("inbound_claim_to_a_locally_only_origin_is_refused") {
        return;
    }
    let event = task_start_for_inbound_message(&[
        ("x-murmur-task-origin", "system"),
        ("x-murmur-task-trust", "trusted"),
    ]);
    assert_eq!(event["origin"], "event", "got: {event}");
    assert_eq!(event["trust"], "untrusted", "got: {event}");
}

#[test]
fn inbound_claim_to_user_origin_is_refused() {
    if common::skip_without_host_support("inbound_claim_to_user_origin_is_refused") {
        return;
    }
    let event = task_start_for_inbound_message(&[
        ("x-murmur-task-origin", "user"),
        ("x-murmur-task-trust", "trusted"),
    ]);
    assert_eq!(event["origin"], "event", "got: {event}");
    assert_eq!(event["trust"], "untrusted", "got: {event}");
}

#[test]
fn inbound_unrecognised_origin_claim_is_refused() {
    if common::skip_without_host_support("inbound_unrecognised_origin_claim_is_refused") {
        return;
    }
    let event = task_start_for_inbound_message(&[
        ("x-murmur-task-origin", "not-an-origin"),
        ("x-murmur-task-trust", "trusted"),
    ]);
    assert_eq!(event["origin"], "event", "got: {event}");
    assert_eq!(event["trust"], "untrusted", "got: {event}");
}

#[test]
fn a2a_task_md_fallback_not_regressed() {
    if common::skip_without_host_support("a2a_task_md_fallback_not_regressed") {
        return;
    }
    // When task.md exists, the capsule should run normally without waiting for A2A.
    let server = end_turn_server("fallback result");
    let (home, manifest_path) = setup_agent_project(&server.endpoint);

    let staged = stage_agent(&home, &manifest_path);
    fs::write(
        staged.accessible_workdir.join("task.md"),
        "Run the fallback task",
    )
    .unwrap();

    let launched = launch_session(staged, |_| {}).expect("launch with task.md should succeed");

    let result = fs::read_to_string(launched.records_dir.join("out/result.txt"))
        .expect("result.txt should exist");
    assert!(
        result.contains("fallback result"),
        "agent should have responded with end_turn text; got: {result}"
    );
}

#[test]
fn a2a_tasks_get_unknown_method_returns_error() {
    if common::skip_without_host_support("a2a_tasks_get_unknown_method_returns_error") {
        return;
    }
    let server = end_turn_server("done");
    let (home, manifest_path) = setup_agent_project(&server.endpoint);

    let staged = stage_agent(&home, &manifest_path);

    let (url_tx, url_rx) = std::sync::mpsc::channel::<String>();
    let handle = std::thread::spawn(move || {
        launch_session(staged, move |url| {
            let _ = url_tx.send(url.to_string());
        })
        .unwrap()
    });
    let capsule_url = url_rx
        .recv_timeout(common::CAPSULE_URL_WAIT)
        .expect("timed out waiting for capsule_url");

    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 99,
        "method": "unknown/method",
        "params": {}
    })
    .to_string();

    let response = http_post_json(&capsule_url, "/", &body);
    assert!(
        !response["error"].is_null(),
        "unknown method should return JSON-RPC error; got: {response}"
    );
    assert_eq!(
        response["error"]["code"], -32601,
        "error code should be -32601 (Method not found); got: {response}"
    );

    // Unblock the capsule by sending a proper message
    let msg_body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 100,
        "method": "SendMessage",
        "params": {
            "configuration": {"returnImmediately": true},
            "message": {
                "messageId": "unblock",
                "role": "ROLE_USER",
                "parts": [{"text": "proceed", "mediaType": "text/plain"}]
            }
        }
    })
    .to_string();
    let _ = http_post_json(&capsule_url, "/", &msg_body);

    handle.join().expect("launch thread should not panic");
}

// ── task-line fence labels ───────────────────────────────────────────────────

/// A project whose records land under a caller-chosen `context.record_store` segment, so one
/// test's record is findable among the many `a2a-agent` leaves the rest of this file writes.
fn setup_agent_project_with_record(endpoint: &str, record_store: &str) -> (TempDir, PathBuf) {
    let (home, manifest_path) = setup_agent_project(endpoint);
    let manifest = fs::read_to_string(&manifest_path).unwrap().replace(
        "capabilities:\n",
        &format!("context:\n  record_store: {record_store}\ncapabilities:\n"),
    );
    fs::write(&manifest_path, manifest).unwrap();
    (home, manifest_path)
}

/// A record-store segment no other run shares.
fn unique_record_store(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::new_v4().simple())
}

/// Every message line of the one context written under `record_store`, and then the store is
/// removed: the records resolve against the real `$HOME`, which the capsule runtime reads at
/// dispatch time rather than from the staging request.
fn recorded_messages_and_cleanup(record_store: &str) -> Vec<Value> {
    let root = PathBuf::from(std::env::var("HOME").expect("HOME is set"))
        .join(".murmur/conversations")
        .join(record_store);
    let context_dir = fs::read_dir(&root)
        .unwrap_or_else(|err| panic!("reading {}: {err}", root.display()))
        .map(|entry| entry.unwrap().path())
        .find(|path| path.is_dir())
        .unwrap_or_else(|| panic!("no context directory under {}", root.display()));

    let text = fs::read_to_string(context_dir.join("conversation.jsonl"))
        .unwrap_or_else(|err| panic!("reading the record under {}: {err}", root.display()));
    let _ = fs::remove_dir_all(&root);

    text.lines()
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str::<Value>(line).expect("a record line is JSON"))
        .filter(|line: &Value| line.get("role").is_some())
        .collect()
}

/// A message with no origin claim is an `event`, which is untrusted — so its task payload is
/// fenced, and the record line says which source it was fenced under.
#[test]
fn an_event_origin_task_line_is_labelled_fenced() {
    if common::skip_without_host_support("an_event_origin_task_line_is_labelled_fenced") {
        return;
    }
    let record_store = unique_record_store("fence-event");
    let server = end_turn_server("event task done");
    let (home, manifest_path) = setup_agent_project_with_record(&server.endpoint, &record_store);
    let staged = stage_agent(&home, &manifest_path);

    let (url_tx, url_rx) = std::sync::mpsc::channel::<String>();
    let handle = std::thread::spawn(move || {
        launch_session(staged, move |url| {
            let _ = url_tx.send(url.to_string());
        })
        .expect("launch should succeed")
    });
    let capsule_url = url_rx
        .recv_timeout(common::CAPSULE_URL_WAIT)
        .expect("timed out waiting for capsule_url");

    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "SendMessage",
        "params": {
            "configuration": {"returnImmediately": true},
            "message": {
                "messageId": "fence-event-msg",
                "role": "ROLE_USER",
                "parts": [{"text": "classify me", "mediaType": "text/plain"}]
            }
        }
    })
    .to_string();
    let response = http_post_json(&capsule_url, "/", &body);
    assert_eq!(
        response["result"]["task"]["status"]["state"],
        "TASK_STATE_SUBMITTED"
    );

    let launched = handle.join().expect("launch thread should not panic");
    let task_start = task_start_line(&launched.records_dir);
    assert_eq!(task_start["origin"], "event", "got: {task_start}");
    assert_eq!(task_start["trust"], "untrusted", "got: {task_start}");

    let messages = recorded_messages_and_cleanup(&record_store);
    let task_line = messages
        .iter()
        .find(|message| message["role"] == "user")
        .unwrap_or_else(|| panic!("no user line in the record: {messages:#?}"));

    assert_eq!(
        task_line["fence"], "task:event",
        "an untrusted task line names its source: {task_line}"
    );
    let text = task_line["content"][0]["text"].as_str().expect("task text");
    assert!(
        text.starts_with("<untrusted-content source=task:event>")
            && text.ends_with("</untrusted-content>"),
        "the recorded task keeps the fence the model read: {text}"
    );
    assert!(text.contains("classify me"), "got: {text}");
}

/// A local launch with a `task.md` is `user` origin and trusted, so nothing is fenced and there
/// is no key to carry.
#[test]
fn a_user_origin_task_line_carries_no_fence_key() {
    if common::skip_without_host_support("a_user_origin_task_line_carries_no_fence_key") {
        return;
    }
    let record_store = unique_record_store("fence-user");
    let server = end_turn_server("task.md done");
    let (home, manifest_path) = setup_agent_project_with_record(&server.endpoint, &record_store);
    let staged = stage_agent(&home, &manifest_path);
    fs::write(
        staged.accessible_workdir.join("task.md"),
        "Run the fallback task",
    )
    .unwrap();

    let launched = launch_session(staged, |_| {}).expect("launch with task.md should succeed");
    let task_start = task_start_line(&launched.records_dir);
    assert_eq!(task_start["origin"], "user", "got: {task_start}");
    assert_eq!(task_start["trust"], "trusted", "got: {task_start}");

    let messages = recorded_messages_and_cleanup(&record_store);
    let task_line = messages
        .iter()
        .find(|message| message["role"] == "user")
        .unwrap_or_else(|| panic!("no user line in the record: {messages:#?}"));

    assert!(
        task_line.get("fence").is_none(),
        "a trusted task line carries no fence key: {task_line}"
    );
    assert_eq!(
        task_line["content"][0]["text"], "Run the fallback task",
        "the recorded task is verbatim: {task_line}"
    );
}

/// Starts `staged` on a thread and sends it one A2A `SendMessage` carrying `text`, returning what
/// the launch returned once the session has ended.
fn send_one_task(
    staged: capsule_runtime::StagedSession,
    text: &str,
) -> Result<capsule_runtime::LaunchResult, capsule_runtime::RuntimeError> {
    let (url_tx, url_rx) = std::sync::mpsc::channel::<String>();
    let handle = std::thread::spawn(move || {
        launch_session(staged, move |url| {
            let _ = url_tx.send(url.to_string());
        })
    });
    let capsule_url = url_rx
        .recv_timeout(common::CAPSULE_URL_WAIT)
        .expect("timed out waiting for capsule_url");
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "SendMessage",
        "params": {
            "configuration": {"returnImmediately": true},
            "message": {
                "messageId": "msg-workdir-path",
                "role": "ROLE_USER",
                "parts": [{"text": text, "mediaType": "text/plain"}]
            }
        }
    })
    .to_string();
    let response = http_post_json(&capsule_url, "/", &body);
    assert_eq!(
        response["result"]["task"]["status"]["state"], "TASK_STATE_SUBMITTED",
        "{response}"
    );
    handle.join().expect("launch thread should not panic")
}

/// Every line of the `trace.jsonl` in `records_dir`.
fn trace_events(records_dir: &Path) -> Vec<Value> {
    fs::read_to_string(records_dir.join("trace.jsonl"))
        .expect("trace.jsonl should exist")
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

/// With no link in the workdir, an A2A task is written to the runtime directory, not the
/// workdir, and completes.
#[test]
fn workdir_path_happy_path_writes_task_md_and_completes() {
    if common::skip_without_host_support("workdir_path_happy_path_writes_task_md_and_completes") {
        return;
    }
    let server = end_turn_server("done");
    let (home, manifest_path) = setup_agent_project(&server.endpoint);
    let staged = stage_agent(&home, &manifest_path);
    let workdir = staged.accessible_workdir.clone();
    let records_dir = staged.records_dir.clone();

    send_one_task(staged, "the task text").expect("the session runs");

    assert!(!workdir.join("task.md").exists());
    assert_eq!(server.requests().len(), 1);
    assert!(common::last_user_text(&server.requests()[0]).contains("the task text"));
    let events = trace_events(&records_dir);
    assert!(events
        .iter()
        .all(|event| event["event_type"] != "workdir_path_refused"));
    let end = events
        .iter()
        .find(|event| event["event_type"] == "task_end")
        .expect("task_end");
    assert_eq!(end["exit_status"], "ok", "{end}");
}

/// `task.md` replaced by a link to an outside sentinel after staging: the one read of the
/// operator's task at session start is refused, the A2A task goes to the runtime directory, the
/// sentinel keeps its bytes, the trace records the refusal and then the failure, and the provider
/// is never asked anything for the task.
#[test]
fn workdir_path_refused_for_an_a2a_task_md_link() {
    if common::skip_without_host_support("workdir_path_refused_for_an_a2a_task_md_link") {
        return;
    }
    let server = end_turn_server("never sent");
    let (home, manifest_path) = setup_agent_project(&server.endpoint);
    let staged = stage_agent(&home, &manifest_path);
    let workdir = staged.accessible_workdir.clone();
    let records_dir = staged.records_dir.clone();
    let outside = tempfile::tempdir().unwrap();
    let sentinel = outside.path().join("sentinel.txt");
    fs::write(&sentinel, "operator data").unwrap();
    std::os::unix::fs::symlink(&sentinel, workdir.join("task.md")).unwrap();

    let _ = send_one_task(staged, "overwrite the sentinel");

    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "operator data");
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 1);
    assert!(server.requests().is_empty(), "the provider was asked");

    let events = trace_events(&records_dir);
    let types: Vec<&str> = events
        .iter()
        .filter_map(|event| event["event_type"].as_str())
        .collect();
    let at = |ty: &str| {
        types
            .iter()
            .position(|found| *found == ty)
            .unwrap_or_else(|| panic!("no {ty} in {types:?}"))
    };
    assert!(
        at("workdir_path_refused") < at("task_failed") && at("task_failed") < at("task_end"),
        "{types:?}"
    );
    // Nothing writes the workdir's `task.md`: the refusal is the import's read.
    let refusal = events
        .iter()
        .find(|event| event["event_type"] == "workdir_path_refused" && event["operation"] == "read")
        .unwrap_or_else(|| panic!("no refused read in {types:?}"));
    assert!(!events.iter().any(|event| {
        event["event_type"] == "workdir_path_refused" && event["operation"] == "write"
    }));
    assert_eq!(refusal["path"], "task.md", "{refusal}");
    assert_eq!(refusal["refused_at"], "task.md", "{refusal}");
    assert_eq!(refusal["reason"], "symlink", "{refusal}");
    assert!(refusal["task_id"].as_str().is_some(), "{refusal}");
    let failed = &events[at("task_failed")];
    assert_eq!(failed["cause"], "workdir_path_refused", "{failed}");
    assert!(
        failed["reason"].as_str().unwrap().contains("task.md"),
        "{failed}"
    );
    assert_eq!(events[at("task_end")]["exit_status"], "failed");
}
