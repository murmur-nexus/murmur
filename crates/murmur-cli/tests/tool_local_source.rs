//! A `runtime: tool` entry naming a folder with `source:` runs the component the folder holds,
//! packed at launch by `mur build`'s rules: no `mur build`, no `mur install`, no `murmur.lock`
//! entry. A folder that would not build is refused before a workdir exists, and the folder's own
//! `capabilities:` block grants nothing.
//!
//! Driven through the real `mur` binary against a loopback provider the test owns.

use crate::common;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::Duration,
};

use serde_json::json;
use tempfile::TempDir;

const ANTHROPIC: &str = "local/murmur-driver-anthropic";
const VERSION: &str = "0.1.0";
const AUTH: &str = "upstream_auth:\n  header: x-api-key\n  value: \"{key}\"\n";
const TOOL: &str = "probe-tool";
const FOLDER: &str = "tools/probe-tool";
/// Far above a debug-build launch with a precompiled driver: a run that reaches it hung.
const WAIT: Duration = Duration::from_secs(300);
const CALL: &str = "toolu_roots";

const END_TURN: &str = r#"{"id":"msg_2","type":"message","role":"assistant","model":"test-model","content":[{"type":"text","text":"done"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}"#;

fn roots_call() -> String {
    json!({
        "id": "msg_1",
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": [{"type": "tool_use", "id": CALL, "name": TOOL, "input": {"op": "roots"}}],
        "stop_reason": "tool_use",
        "usage": {"input_tokens": 1, "output_tokens": 1}
    })
    .to_string()
}

fn probe_wasm() -> PathBuf {
    common::fixture_path("runtime-dir-probe/tool/runtime-dir-probe.wasm")
}

/// A scratch `HOME` with the fixture driver published and precompiled, and a project whose
/// `tools/probe-tool/` folder holds a tool's `murmur.yaml` and `tool.wasm`.
struct Project {
    home: TempDir,
    project: TempDir,
}

impl Project {
    /// `folder_extra` is appended to the folder's `murmur.yaml`; `entry_extra` to the operator's
    /// artifact entry for the tool.
    fn new(folder_extra: &str, entry_extra: &str) -> Self {
        let home = TempDir::new().unwrap();
        let artifacts = TempDir::new().unwrap();
        let driver = common::create_driver_artifact_with_auth(
            artifacts.path(),
            ANTHROPIC,
            VERSION,
            &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
            &format!("{AUTH}{}", common::FIXTURE_DRIVER_MODELS),
        );
        common::publish_local(&home, &driver).success();
        Command::new(assert_cmd::cargo::cargo_bin("mur"))
            .env("HOME", home.path())
            .arg("precompile")
            .arg(&driver)
            .output()
            .unwrap();

        let project = TempDir::new().unwrap();
        let folder = project.path().join(FOLDER);
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("murmur.yaml"),
            format!(
                "name: {TOOL}\nversion: 0.1.0\nruntime: tool\nrequires_files:\n  - tool.wasm\n\
                 {folder_extra}"
            ),
        )
        .unwrap();
        fs::copy(probe_wasm(), folder.join("tool.wasm")).unwrap();
        let this = Self { home, project };
        this.write_manifest("http://127.0.0.1:9", entry_extra);
        this
    }

    fn folder(&self) -> PathBuf {
        self.project.path().join(FOLDER)
    }

    fn write_manifest(&self, endpoint: &str, entry_extra: &str) {
        fs::write(
            self.project.path().join("murmur.yaml"),
            format!(
                "name: local-tool-capsule\nversion: 0.1.0\nartifacts:\n  - name: {ANTHROPIC}\n    \
                 version: {VERSION}\n    runtime: driver\n    gateway:\n      endpoint: \
                 {endpoint}\n      api_key: sk-local-tool-test-key\n  - name: {TOOL}\n    \
                 runtime: tool\n    local_source: true\n    source: ./{FOLDER}\n{entry_extra}\
                 inference:\n  transport: http\n  model: test-model\n  max_turns: 4\n  driver:\n    \
                 artifact: {ANTHROPIC}\n"
            ),
        )
        .unwrap();
    }

    /// `mur run --task` against `endpoint`, in `workdir` when given.
    fn run(&self, endpoint: &str, entry_extra: &str, workdir: Option<&Path>) -> Output {
        self.write_manifest(endpoint, entry_extra);
        let mut command = assert_cmd::Command::cargo_bin("mur").unwrap();
        command
            .env("HOME", self.home.path())
            .current_dir(self.project.path())
            .args([
                "run",
                "--manifest",
                "murmur.yaml",
                "--task",
                "List your roots.",
            ]);
        if let Some(workdir) = workdir {
            command.args(["--workdir", workdir.to_str().unwrap()]);
        }
        command.timeout(WAIT).output().unwrap()
    }

    /// Run with a scripted `roots` call and return the tool's result, asserting the run is `ok`.
    fn roots(&self, entry_extra: &str) -> String {
        let upstream = common::ScriptedServer::start(vec![roots_call(), END_TURN.to_string()]);
        let workdir = TempDir::new().unwrap();
        fs::create_dir_all(workdir.path().join("work")).unwrap();
        let output = self.run(&upstream.endpoint, entry_extra, Some(workdir.path()));
        let context = context(&output);
        assert_eq!(output.status.code(), Some(0), "{context}");
        assert!(
            text(&output.stdout)
                .lines()
                .any(|line| line == "status:  ok"),
            "{context}"
        );
        let requests = upstream.requests();
        common::tool_result_text(&requests, CALL)
            .unwrap_or_else(|| panic!("no tool_result for {CALL}: {requests:#?}\n{context}"))
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn context(output: &Output) -> String {
    format!(
        "stdout:\n{}\nstderr:\n{}",
        text(&output.stdout),
        text(&output.stderr)
    )
}

/// Every `trace.jsonl` under `dir`.
fn traces(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(traces(&path));
        } else if path.file_name().is_some_and(|name| name == "trace.jsonl") {
            found.push(path);
        }
    }
    found
}

/// The folder's component runs, and a replaced `.wasm` runs at the next launch with no build or
/// install between; the tool never enters `murmur.lock`.
#[test]
fn a_tool_folder_runs_and_a_replaced_wasm_runs_next_launch() {
    let project = Project::new("", "");

    let first = project.roots("");
    // The probe's data: its preopened roots, the runtime directory among them.
    assert!(first.contains("murmur-runtime"), "{first}");

    fs::copy(
        common::fixture_path("graduation/tool/jsonl-line-count.wasm"),
        project.folder().join("tool.wasm"),
    )
    .unwrap();
    let second = project.roots("");
    assert!(!second.contains("murmur-runtime"), "{second}");
    assert_ne!(first, second);

    let lock = fs::read_to_string(project.project.path().join("murmur.lock")).unwrap_or_default();
    assert!(!lock.contains(TOOL), "murmur.lock:\n{lock}");
}

/// A folder missing the `.wasm` its `requires_files:` names is refused before any workdir,
/// record or request, naming the file and the folder.
#[test]
fn a_tool_folder_missing_its_wasm_is_refused_before_launch() {
    let project = Project::new("", "");
    fs::remove_file(project.folder().join("tool.wasm")).unwrap();
    let upstream = common::ScriptedServer::start(vec![END_TURN.to_string()]);

    let output = project.run(&upstream.endpoint, "", None);
    let context = context(&output);
    assert_ne!(output.status.code(), Some(0), "{context}");
    let stderr = text(&output.stderr);
    let error = stderr
        .lines()
        .find(|line| line.starts_with("error[E-IO-003]"))
        .unwrap_or_else(|| panic!("no E-IO-003 line: {context}"));
    assert!(error.contains("tool.wasm"), "{error}");
    assert!(error.contains(FOLDER), "{error}");

    assert!(
        !project.project.path().join("workdir").exists(),
        "{context}"
    );
    assert_eq!(
        traces(&common::records_root(project.home.path())),
        Vec::<PathBuf>::new()
    );
    assert!(upstream.requests().is_empty(), "{context}");
}

/// The operator's entry is the tool's only grant: its `filesystem.scope` takes `murmur-runtime/`
/// away, and a scope declared in the folder's own `murmur.yaml` takes nothing away.
#[test]
fn a_tool_folder_cannot_grant_itself_capabilities() {
    let project = Project::new(
        "capabilities:\n  filesystem:\n    scope: work\n  network:\n    allow: [\"*\"]\n",
        "",
    );
    let unscoped = project.roots("");
    assert!(unscoped.contains("murmur-runtime"), "{unscoped}");

    let scoped = project.roots("    capabilities:\n      filesystem:\n        scope: work\n");
    assert!(!scoped.contains("murmur-runtime"), "{scoped}");
}
