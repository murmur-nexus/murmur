//! A panic in `mur` while it serves a guest's host call fails the task that made the call, with
//! the panic's message masked, and the session goes on; a panic anywhere else still ends the
//! process by `SIGABRT`. The panic is injected with the debug build's
//! `MURMUR_DEBUG_HOST_CALL_PANIC`.

use crate::common;

use std::{
    fs,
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
    let artifact = common::create_tool_artifact_with_auth(
        artifacts,
        PROBE,
        PROBE_VERSION,
        &common::fixture_path("gateway-probe/tool/gateway-probe.wasm"),
        "upstream_auth:\n  header: Authorization\n  value: \"Bearer {key}\"\n",
    );
    common::publish_local(home, &artifact).success();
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

/// Every `trace.jsonl` under `root`.
fn traces_under(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && !path.is_symlink() {
                dirs.push(path);
            } else if path.file_name().is_some_and(|name| name == "trace.jsonl") {
                found.push(path);
            }
        }
    }
    found
}

/// A process-transport capsule's bridged tool call whose `wasi:http` request panics in `mur`:
/// the task fails on it with one `task_failed` of cause `host_call_panic`, and `mur run` ends by
/// itself.
#[test]
fn a_panicking_host_call_under_a_bridged_call_fails_the_task() {
    if common::skip_without_host_support(
        "a_panicking_host_call_under_a_bridged_call_fails_the_task",
    ) {
        return;
    }
    const PROCESS_DRIVER: &str = "local/fixture-process-driver";
    let home = driver_home();
    let artifacts = tempfile::tempdir().unwrap();
    publish_probe(&home, artifacts.path());
    let driver = common::create_driver_artifact_with_auth(
        artifacts.path(),
        PROCESS_DRIVER,
        PROBE_VERSION,
        &common::fixture_path("process-driver/tool/process-driver.wasm"),
        "",
    );
    common::publish_local(&home, &driver).success();
    let tool = murmur_artifact::tool_name_of(PROBE);
    let upstream = common::ScriptedServer::start(Vec::new());
    let project = tempfile::tempdir().unwrap();
    let harness = common::write_fake_harness(
        &project.path().join("harness.sh"),
        &format!(
            "export FIXTURE_HARNESS_PROFILE=bridge-call\nexport FIXTURE_BRIDGE_CALL_TOOL='{tool}'\n\
             export FIXTURE_BRIDGE_CALL_ARGS='{{}}'\n"
        ),
    );
    let manifest = project.path().join("murmur.yaml");
    fs::write(
        &manifest,
        format!(
            "name: bridged-capsule\nversion: 0.1.0\nartifacts:\n  - name: {PROCESS_DRIVER}\n    \
             version: {PROBE_VERSION}\n    runtime: driver\n  - name: {PROBE}\n    version: \
             {PROBE_VERSION}\n    runtime: tool\n    gateway:\n      endpoint: {}/v1\n      \
             api_key: {}\ncapabilities:\n  env:\n    allow: [HOME, PATH, \
             FIXTURE_HARNESS_PROFILE]\n\
             inference:\n  transport: process\n  driver:\n    artifact: {PROCESS_DRIVER}\n  \
             command: {}\n",
            upstream.endpoint,
            fake_key(),
            harness.display()
        ),
    )
    .unwrap();
    let workdir = project.path().join("workdir");
    fs::create_dir_all(&workdir).unwrap();
    let output = Command::new(assert_cmd::cargo::cargo_bin("mur"))
        .args(["run", "--manifest"])
        .arg(&manifest)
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
    assert_eq!(output.status.signal(), None, "{stdout}\n{stderr}");
    assert!(!output.status.success(), "{stdout}\n{stderr}");
    let records = common::parse_records_from_stdout(&stdout);
    let lines = trace_lines(&records.join("trace.jsonl"));
    let failed: Vec<&Value> = lines
        .iter()
        .filter(|line| line["event_type"] == "task_failed")
        .collect();
    assert_eq!(failed.len(), 1, "{failed:#?}\n{stderr}");
    assert_eq!(failed[0]["cause"], "host_call_panic", "{}", failed[0]);
    assert!(
        failed[0]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("injected panic") && reason.contains(tool)),
        "{}",
        failed[0]
    );
    let end = lines
        .iter()
        .find(|line| line["event_type"] == "task_end")
        .unwrap_or_else(|| panic!("no task_end\n{stderr}"));
    assert_eq!(end["exit_status"], "failed", "{end}");
    assert!(upstream.requests().is_empty());
}

/// A script capsule's root whose registry call panics in `mur`: the run fails with one
/// `E-RUN-007` and a `session_end` of `failed`, and `mur run` ends by itself.
#[test]
fn a_panicking_host_call_of_a_script_capsules_root_fails_the_run() {
    const ECHO_TOOL: &str = "local/echo-tool";
    let home = tempfile::tempdir().unwrap();
    let artifacts = tempfile::tempdir().unwrap();
    let echo = common::create_tool_artifact(
        artifacts.path(),
        ECHO_TOOL,
        PROBE_VERSION,
        &common::fixture_path("run/components/echo-tool.wasm"),
    );
    common::publish_local(&home, &echo).success();
    let project = tempfile::tempdir().unwrap();
    let manifest = project.path().join("murmur.yaml");
    fs::write(
        &manifest,
        format!(
            "name: script-capsule\nversion: 0.1.0\nartifacts:\n  - name: {ECHO_TOOL}\n    \
             version: {PROBE_VERSION}\n"
        ),
    )
    .unwrap();
    fs::copy(
        common::fixture_path("run/components/capsule-allowlisted.wasm"),
        project.path().join("capsule.wasm"),
    )
    .unwrap();
    let output = Command::new(assert_cmd::cargo::cargo_bin("mur"))
        .args(["run", "--manifest"])
        .arg(&manifest)
        .arg("--verbose")
        .current_dir(project.path())
        .env("HOME", home.path())
        .env_remove(capsule_runtime::DOOR_TOKEN_ENV)
        .env(TRIGGER_ENV, "capsule:injected panic")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let context = format!("stdout:\n{stdout}\nstderr:\n{stderr}");
    assert_eq!(output.status.signal(), None, "{context}");
    assert!(!output.status.success(), "{context}");
    let errors: Vec<&str> = stderr
        .lines()
        .filter(|line| line.starts_with("error["))
        .collect();
    assert_eq!(errors.len(), 1, "{context}");
    assert!(
        errors[0].starts_with("error[E-RUN-007]") && errors[0].contains("injected panic"),
        "{context}"
    );
    // A failed script run prints no startup block, so its trace is found under the scratch HOME.
    let traces = traces_under(home.path());
    assert_eq!(traces.len(), 1, "{traces:?}\n{context}");
    let ends: Vec<Value> = trace_lines(&traces[0])
        .into_iter()
        .filter(|line| line["event_type"] == "session_end")
        .collect();
    assert_eq!(ends.len(), 1, "{context}");
    assert_eq!(ends[0]["exit_status"], "failed", "{}", ends[0]);
}
