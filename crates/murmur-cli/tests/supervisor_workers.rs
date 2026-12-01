//! `MURMUR_SUPERVISOR_WORKERS` sets the async worker-thread count of a launch's supervisor. A
//! one-shot run held to two workers still completes a turn that asks for several tool calls at
//! once, and a value that is not a positive whole number is reported once as `W-RUN-019` while the
//! run goes on with its default.
//!
//! Driven through the real `mur` binary against a loopback provider the test owns.

#[path = "common/mod.rs"]
mod common;

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use serde_json::{json, Value};
use tempfile::TempDir;

const ANTHROPIC: &str = "local/murmur-driver-anthropic";
const PROBE_TOOL: &str = "local/probe-tool";
const VERSION: &str = "0.1.0";
const AUTH: &str = "upstream_auth:\n  header: x-api-key\n  value: \"{key}\"\n";
const WORKERS_ENV: &str = "MURMUR_SUPERVISOR_WORKERS";
/// Far above a debug-build launch with precompiled components: a run that reaches it hung.
const WAIT: Duration = Duration::from_secs(300);

const END_TURN: &str = r#"{"id":"msg_2","type":"message","role":"assistant","model":"test-model","content":[{"type":"text","text":"done"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}"#;

/// One assistant message asking for `ids.len()` calls of the probe tool in one turn.
fn several_tool_uses(ids: &[&str]) -> String {
    let content: Vec<Value> = ids
        .iter()
        .map(|id| json!({"type": "tool_use", "id": id, "name": "probe-tool", "input": {"op": "roots"}}))
        .collect();
    json!({
        "id": "msg_tools",
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": content,
        "stop_reason": "tool_use",
        "usage": {"input_tokens": 1, "output_tokens": 1}
    })
    .to_string()
}

/// A scratch `HOME` with the fixture driver and the probe tool published and precompiled.
struct Home {
    home: TempDir,
}

impl Home {
    fn new() -> Self {
        let home = TempDir::new().unwrap();
        let artifacts = TempDir::new().unwrap();
        let published = [
            common::create_driver_artifact_with_auth(
                artifacts.path(),
                ANTHROPIC,
                VERSION,
                &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
                &format!("{AUTH}{}", common::FIXTURE_DRIVER_MODELS),
            ),
            common::create_tool_artifact(
                artifacts.path(),
                PROBE_TOOL,
                VERSION,
                &common::fixture_path("runtime-dir-probe/tool/runtime-dir-probe.wasm"),
            ),
        ];
        for artifact in &published {
            common::publish_local(&home, artifact).success();
            Command::new(assert_cmd::cargo::cargo_bin("mur"))
                .env("HOME", home.path())
                .arg("precompile")
                .arg(artifact)
                .output()
                .unwrap();
        }
        Self { home }
    }

    /// A one-shot agent capsule — default lifecycle, no delegation, no formation — calling the
    /// provider at `endpoint`, with the probe tool installed.
    fn capsule(&self, endpoint: &str) -> (TempDir, PathBuf) {
        let project = TempDir::new().unwrap();
        let manifest = project.path().join("murmur.yaml");
        fs::write(
            &manifest,
            format!(
                "name: workers-capsule\nversion: 0.1.0\nartifacts:\n  - name: {ANTHROPIC}\n    \
                 version: {VERSION}\n    runtime: driver\n    gateway:\n      endpoint: \
                 {endpoint}\n      api_key: sk-workers-test-key\n  - name: {PROBE_TOOL}\n    \
                 version: {VERSION}\n    runtime: tool\ninference:\n  transport: http\n  model: \
                 test-model\n  max_turns: 4\n  driver:\n    artifact: {ANTHROPIC}\n"
            ),
        )
        .unwrap();
        (project, manifest)
    }

    /// `mur run --task` on `manifest` with `MURMUR_SUPERVISOR_WORKERS` set to `workers`.
    fn run(&self, project: &Path, manifest: &Path, workers: &str) -> assert_cmd::assert::Assert {
        assert_cmd::Command::cargo_bin("mur")
            .unwrap()
            .env("HOME", self.home.path())
            .env(WORKERS_ENV, workers)
            .current_dir(project)
            .args(["run", "--manifest", manifest.to_str().unwrap()])
            .args(["--task", "Probe three times."])
            .timeout(WAIT)
            .assert()
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Two workers serve a turn whose reply asks for three tool calls: every call's result reaches the
/// provider in the next request and the run ends `ok`.
#[test]
fn two_workers_complete_a_turn_with_three_tool_calls() {
    let home = Home::new();
    let ids = ["call_1", "call_2", "call_3"];
    let upstream =
        common::ScriptedServer::start(vec![several_tool_uses(&ids), END_TURN.to_string()]);
    let (project, manifest) = home.capsule(&upstream.endpoint);

    let output = home
        .run(project.path(), &manifest, "2")
        .get_output()
        .clone();
    let context = format!(
        "stdout:\n{}\nstderr:\n{}",
        text(&output.stdout),
        text(&output.stderr)
    );

    assert_eq!(output.status.code(), Some(0), "{context}");
    assert!(
        text(&output.stdout)
            .lines()
            .any(|line| line == "status:  ok"),
        "{context}"
    );
    let requests = upstream.requests();
    assert_eq!(requests.len(), 2, "{requests:#?}");
    for id in ids {
        let result = common::tool_result_text(&requests[1..], id).unwrap_or_else(|| {
            panic!("no tool_result for {id} in the second request: {requests:#?}")
        });
        // The probe's data: its preopened roots, the runtime directory among them.
        assert!(result.contains("murmur-runtime"), "{id}: {result}");
    }
    assert!(!text(&output.stderr).contains("W-RUN-019"), "{context}");
}

/// An unusable value is reported once, naming the variable and the value, and the run still
/// succeeds; an empty value is the same as unset and reports nothing.
#[test]
fn an_unusable_value_warns_once_and_an_empty_one_is_silent() {
    let home = Home::new();

    let upstream = common::ScriptedServer::start(vec![END_TURN.to_string()]);
    let (project, manifest) = home.capsule(&upstream.endpoint);
    let output = home
        .run(project.path(), &manifest, "zero")
        .get_output()
        .clone();
    let stderr = text(&output.stderr);
    let context = format!("stdout:\n{}\nstderr:\n{stderr}", text(&output.stdout));
    assert_eq!(output.status.code(), Some(0), "{context}");
    let warnings: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("warning[W-RUN-019]"))
        .collect();
    assert_eq!(warnings.len(), 1, "{context}");
    assert!(warnings[0].contains(WORKERS_ENV), "{}", warnings[0]);
    assert!(warnings[0].contains("\"zero\""), "{}", warnings[0]);
    assert!(
        warnings[0].contains("this run uses"),
        "names the count it falls back to: {}",
        warnings[0]
    );

    let upstream = common::ScriptedServer::start(vec![END_TURN.to_string()]);
    let (project, manifest) = home.capsule(&upstream.endpoint);
    let output = home.run(project.path(), &manifest, "").get_output().clone();
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "stderr:\n{stderr}");
    assert!(!stderr.contains("W-RUN-019"), "stderr:\n{stderr}");
}
