//! A panic in `mur` while it serves a guest's host call fails the task that made the call, with
//! the panic's message masked, and the session goes on; a panic anywhere else still ends the
//! process by `SIGABRT`. The panic is injected with the debug build's
//! `MURMUR_DEBUG_HOST_CALL_PANIC`.

use crate::common;

use std::{
    fs,
    io::Write,
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use capsule_runtime::secret_mask::MARKER;
use common::door_capsule::{
    driver_home, end_turn, files_containing, message, returning_immediately, rpc, wait_completed,
    MurRun, DRIVER_NAME, DRIVER_VERSION, QUEUE_SLEEP_YAML,
};
use common::stream::{of_task, stream_message};
use serde_json::{json, Value};
use tempfile::TempDir;

const TRIGGER_ENV: &str = "MURMUR_DEBUG_HOST_CALL_PANIC";
const PROBE: &str = "local/gateway-probe";
const PROBE_VERSION: &str = "0.1.0";

/// A fake gateway key made at run time, long enough to be a registered credential.
fn fake_key() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("hcp-key-{}-{nanos}", std::process::id())
}

/// An agent capsule against `endpoint` keyed by `key`, with `artifacts_extra` appended to its
/// artifact list and `extra` at top level.
fn project(endpoint: &str, key: &str, artifacts_extra: &str, extra: &str) -> TempDir {
    let project = tempfile::tempdir().unwrap();
    fs::write(
        project.path().join("murmur.yaml"),
        format!(
            "name: host-call-panic\nversion: 0.1.0\n\
             artifacts:\n  - name: {DRIVER_NAME}\n    version: {DRIVER_VERSION}\n    runtime: driver\n    \
             gateway:\n      endpoint: {endpoint}\n      api_key: {key}\n{artifacts_extra}\
             inference:\n  transport: http\n  model: test-model\n  driver:\n    artifact: {DRIVER_NAME}\n\
             {extra}"
        ),
    )
    .unwrap();
    project
}

fn trace_lines(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// The trace's lines once one `task_end` for `task_id` is in it.
fn trace_through_task_end(path: &Path, task_id: &str) -> Vec<Value> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let lines = trace_lines(path);
        if lines
            .iter()
            .any(|line| line["event_type"] == "task_end" && line["task_id"] == task_id)
        {
            return lines;
        }
        assert!(
            Instant::now() < deadline,
            "no task_end for {task_id}: {lines:#?}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

/// Asserts that `status` names the panic cause and the injected text, with the key masked.
fn assert_panic_status(status: &str, key: &str) {
    assert!(
        status.contains("host_call_panic")
            && status.contains("injected panic")
            && status.contains(MARKER),
        "{status}"
    );
    assert!(!status.contains(key), "{status}");
}

/// The model request panics in `mur`: the task fails with the masked panic message on its stream,
/// `GetTask` and its one `task_failed`, and the same `mur run` then completes the next task.
#[test]
fn a_panicking_model_call_fails_its_task_and_the_next_task_completes() {
    let key = fake_key();
    let home = driver_home();
    let server = common::ScriptedServer::start(vec![end_turn(1, "the second task's answer")]);
    let project = project(&server.endpoint, &key, "", QUEUE_SLEEP_YAML);
    let trigger = format!("http:injected panic {key}");
    let mut run = MurRun::start(
        home.path(),
        &project.path().join("murmur.yaml"),
        true,
        &[],
        &[(TRIGGER_ENV, &trigger)],
    );
    let url = run.url();
    let pid = run.child.id();
    let trace = PathBuf::from(run.startup["records_dir"].as_str().unwrap()).join("trace.jsonl");

    let (response, events) = stream_message(&url, None, message("m-1", "first"), false);
    assert_eq!(response.status, 200, "{response:?}");
    let first = events
        .iter()
        .find_map(|event| event.task_id())
        .expect("the stream names its task")
        .to_string();
    let last = *of_task(&events, &first).last().unwrap();
    assert!(last.is_terminal_status(), "{}", last.label());
    assert_eq!(last.state(), Some("TASK_STATE_FAILED"));
    assert_panic_status(last.status_text().unwrap(), &key);

    let task = rpc(&url, None, "GetTask", json!({"id": first})).json();
    assert_eq!(
        task["result"]["status"]["state"], "TASK_STATE_FAILED",
        "{task}"
    );
    assert_panic_status(
        task["result"]["status"]["message"]["parts"][0]["text"]
            .as_str()
            .unwrap(),
        &key,
    );

    let lines = trace_through_task_end(&trace, &first);
    let failed: Vec<&Value> = lines
        .iter()
        .filter(|line| line["event_type"] == "task_failed")
        .collect();
    assert_eq!(failed.len(), 1, "{failed:#?}");
    assert_eq!(failed[0]["task_id"], first.as_str());
    assert_eq!(failed[0]["cause"], "host_call_panic");
    let at = |event: &str| {
        lines
            .iter()
            .position(|line| line["event_type"] == event && line["task_id"] == first.as_str())
            .unwrap()
    };
    assert!(at("task_failed") < at("task_end"));
    assert_eq!(lines[at("task_end")]["exit_status"], "failed");

    // The same process takes the next task and completes it.
    assert!(run.child.try_wait().unwrap().is_none(), "mur run ended");
    let sent = rpc(
        &url,
        None,
        "SendMessage",
        returning_immediately(message("m-2", "second")),
    );
    let second = sent.json()["result"]["task"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{sent:?}"))
        .to_string();
    let done = wait_completed(&url, None, &second);
    assert_eq!(
        done["result"]["artifacts"][0]["parts"][0]["text"], "the second task's answer",
        "{done}"
    );
    assert_eq!(run.child.id(), pid);
    assert!(run.child.try_wait().unwrap().is_none(), "mur run ended");
    assert_eq!(server.requests().len(), 1, "{:?}", server.requests());

    let records = common::records_root(home.path());
    assert!(
        files_containing(&records, &key).is_empty(),
        "the key is recorded"
    );
    let stderr = run.stderr();
    assert!(stderr.contains("injected panic"), "{stderr}");
    assert!(!stderr.contains(&key), "{stderr}");
    assert!(!stderr.contains("panicked at"), "{stderr}");
}

/// A panic outside every host-call scope still ends `mur run` by `SIGABRT`.
#[test]
fn a_panic_outside_a_host_call_still_aborts_the_process() {
    let home = driver_home();
    let server = common::ScriptedServer::start(vec![end_turn(1, "never")]);
    let project = project(&server.endpoint, &fake_key(), "", QUEUE_SLEEP_YAML);
    let mut run = MurRun::start(
        home.path(),
        &project.path().join("murmur.yaml"),
        true,
        &[],
        &[(TRIGGER_ENV, "unscoped:injected unscoped panic")],
    );
    let _ = rpc(
        &run.url(),
        None,
        "SendMessage",
        returning_immediately(message("m-1", "first")),
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = run.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "mur run is still running");
        thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(status.signal(), Some(libc::SIGABRT), "{status:?}");
}

/// Publishes the `gateway-probe` fixture tool into `home`, its upstream key read from a gateway.
fn publish_probe(home: &TempDir, artifacts: &Path) {
    use zip::{
        write::{FileOptions, SimpleFileOptions},
        CompressionMethod, ZipWriter,
    };
    let wasm = fs::read(common::fixture_path(
        "gateway-probe/tool/gateway-probe.wasm",
    ))
    .unwrap();
    let name = murmur_artifact::tool_name_of(PROBE);
    let manifest = format!(
        "name: {name}\nversion: {PROBE_VERSION}\nruntime: wasm\nupstream_auth:\n  header: \
         Authorization\n  value: \"Bearer {{key}}\"\n"
    );
    let path = artifacts.join(format!("{name}-{PROBE_VERSION}.mur.zip"));
    let mut zip = ZipWriter::new(fs::File::create(&path).unwrap());
    let options: SimpleFileOptions =
        FileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file("murmur.yaml", options).unwrap();
    zip.write_all(manifest.as_bytes()).unwrap();
    zip.start_file("tool.wasm", options).unwrap();
    zip.write_all(&wasm).unwrap();
    zip.finish().unwrap();
    common::publish_local(home, &path).success();
}

/// A tool's `wasi:http` request panics in `mur`: the task fails on it, and the model is never
/// asked again with the failure as a tool result.
#[test]
fn a_panicking_tool_host_call_fails_the_task_without_another_turn() {
    let home = driver_home();
    let artifacts = tempfile::tempdir().unwrap();
    publish_probe(&home, artifacts.path());
    let tool = murmur_artifact::tool_name_of(PROBE);
    let tool_use = json!({
        "id": "msg_1",
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": [{"type": "tool_use", "id": "toolu_probe", "name": tool, "input": {}}],
        "stop_reason": "tool_use",
        "usage": {"input_tokens": 1, "output_tokens": 1}
    })
    .to_string();
    let server = common::ScriptedServer::start(vec![tool_use, end_turn(2, "probed")]);
    let upstream = common::ScriptedServer::start(Vec::new());
    let probe = format!(
        "  - name: {PROBE}\n    version: {PROBE_VERSION}\n    runtime: tool\n    gateway:\n      \
         endpoint: {}/v1\n      api_key: {}\n",
        upstream.endpoint,
        fake_key()
    );
    let project = project(&server.endpoint, &fake_key(), &probe, "");
    let workdir = project.path().join("workdir");
    fs::create_dir_all(&workdir).unwrap();
    let output = Command::new(assert_cmd::cargo::cargo_bin("mur"))
        .args(["run", "--manifest"])
        .arg(project.path().join("murmur.yaml"))
        .arg("--workdir")
        .arg(&workdir)
        .args(["--task", "probe", "--verbose"])
        .current_dir(project.path())
        .env("HOME", home.path())
        .env_remove(capsule_runtime::DOOR_TOKEN_ENV)
        .env(TRIGGER_ENV, format!("http@{tool}:injected panic"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stdout}\n{stderr}");
    let records = common::parse_records_from_stdout(&stdout);
    let lines = trace_lines(&records.join("trace.jsonl"));
    let failed: Vec<&Value> = lines
        .iter()
        .filter(|line| line["event_type"] == "task_failed")
        .collect();
    assert_eq!(failed.len(), 1, "{failed:#?}\n{stderr}");
    assert_eq!(failed[0]["cause"], "host_call_panic");
    assert!(
        failed[0]["reason"].as_str().unwrap().contains(tool),
        "{}",
        failed[0]
    );
    assert_eq!(server.requests().len(), 1, "{:?}", server.requests());
    assert!(upstream.requests().is_empty());
}
