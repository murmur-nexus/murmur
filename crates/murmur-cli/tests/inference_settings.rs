//! `effort` and `thinking` from the manifest to the driver: every `transport: http` driver request
//! carries the calling choice's values as top-level keys, every `inference` trace line records
//! them, and `--explain-scope --json` and `session_start.effective_grants` report the primary's.
//!
//! Driven through the real `mur` binary and the pass-through `retry-driver` fixture, which posts
//! the request it is handed byte for byte to a loopback upstream, so every assertion is about a
//! driver request as `mur` built it.

use crate::common;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use serde_json::{json, Value};
use tempfile::TempDir;

const DRIVER: &str = "local/retry-driver";
/// A second pass-through driver, for an alternate with a gateway of its own.
const ALT_DRIVER: &str = "local/retry-driver-alt";
const VERSION: &str = "0.1.0";
const AUTH: &str = "upstream_auth:\n  header: x-api-key\n  value: \"{key}\"\n";
const COMPACTOR: &str = "local/compactor";
/// [`DRIVER`]'s declaration: model `m` takes both keys, compaction model `c` declares neither.
const DRIVER_MODELS: &str = "models:\n  m:\n    max_output_tokens: 8192\n    context_window: \
                             1000000\n    effort: [low, high]\n    thinking: [enabled, disabled]\n  \
                             c:\n    max_output_tokens: 8192\n    context_window: 1000000\n";
/// [`ALT_DRIVER`]'s: model `n` takes `effort: low` and declares no thinking.
const ALT_MODELS: &str = "models:\n  n:\n    max_output_tokens: 8192\n    context_window: \
                          1000000\n    effort: [low]\n";
/// The primary's two keys, as every capsule here writes them.
const PRIMARY: &str = "  effort: high\n  thinking: enabled\n";

/// The host's own driver response shapes, which the pass-through driver hands back unchanged.
const END_TURN: &str = r#"{"stop_reason":"end_turn","content":[{"type":"text","text":"done"}]}"#;
const SWITCH_TO_CHEAP: &str = r#"{"stop_reason":"tool_call","content":[{"type":"tool_call","id":"t1","name":"switch-driver","input":{"driver":"cheap"}}]}"#;
/// A turn calling a tool the capsule does not have, reporting enough input to cross the compaction
/// threshold [`COMPACTING`] sets, so the loop compacts before its next turn.
const OVER_THRESHOLD: &str = r#"{"stop_reason":"tool_call","content":[{"type":"tool_call","id":"t1","name":"no-such-tool","input":{}}],"usage":{"input_tokens":60000,"output_tokens":5}}"#;
const SUMMARY: &str =
    r#"{"stop_reason":"end_turn","content":[{"type":"text","text":"the conversation so far"}]}"#;
/// A window a 60 000-token report crosses at threshold 0.5.
const COMPACTING: &str = "context:\n  max_tokens: 100000\n";

/// A scratch `HOME` with both pass-through drivers published and precompiled, and the compactor
/// built from `hook_wasm` when there is one.
fn home(hook_wasm: Option<Vec<u8>>) -> TempDir {
    let home = TempDir::new().unwrap();
    let artifacts = TempDir::new().unwrap();
    for (name, models) in [(DRIVER, DRIVER_MODELS), (ALT_DRIVER, ALT_MODELS)] {
        let driver = common::create_driver_artifact_with_auth(
            artifacts.path(),
            name,
            VERSION,
            &common::fixture_path("retry-driver/tool/retry-driver.wasm"),
            &format!("{AUTH}{models}"),
        );
        common::publish_local(&home, &driver).success();
        mur(home.path(), artifacts.path())
            .arg("precompile")
            .arg(&driver)
            .output()
            .unwrap();
    }
    if let Some(wasm) = hook_wasm {
        let hook = common::hook_wat::create_hook_zip(
            artifacts.path(),
            COMPACTOR,
            "on-compaction",
            "replace-context",
            &wasm,
        );
        common::publish_local(&home, &hook).success();
    }
    home
}

fn mur(home: &Path, dir: &Path) -> Command {
    let mut command = Command::new(assert_cmd::cargo::cargo_bin("mur"));
    command.env("HOME", home).current_dir(dir);
    command
}

struct Project {
    dir: TempDir,
    manifest: PathBuf,
}

/// A capsule on [`DRIVER`] with model `m` reaching `endpoint`: `inference_extra` is spliced into
/// `inference:`, `top_extra` at the top level, and `artifacts_extra` into `artifacts:`.
/// [`ALT_DRIVER`] is declared, reaching the same upstream, when `inference_extra` names it. `session-status` is granted so
/// the agent's turns carry a tool array and a hook's call does not.
fn project(
    endpoint: &str,
    inference_extra: &str,
    top_extra: &str,
    artifacts_extra: &str,
) -> Project {
    let dir = TempDir::new().unwrap();
    let manifest = dir.path().join("murmur.yaml");
    let alt_driver = if inference_extra.contains(ALT_DRIVER) {
        format!(
            "  - name: {ALT_DRIVER}\n    version: {VERSION}\n    runtime: driver\n    gateway:\n      \
             endpoint: {endpoint}\n      api_key: sk-settings-key\n"
        )
    } else {
        String::new()
    };
    fs::write(
        &manifest,
        format!(
            "name: settings-capsule\nversion: 0.1.0\nartifacts:\n  - name: {DRIVER}\n    version: \
             {VERSION}\n    runtime: driver\n    gateway:\n      endpoint: {endpoint}\n      \
             api_key: sk-settings-key\n{alt_driver}{artifacts_extra}capabilities:\n  \
             session_status:\n    read: true\n{top_extra}inference:\n  transport: http\n  model: \
             m\n  driver:\n    artifact: {DRIVER}\n{inference_extra}"
        ),
    )
    .unwrap();
    Project { dir, manifest }
}

struct Run {
    output: Output,
    stdout: String,
    stderr: String,
}

impl Run {
    fn context(&self) -> String {
        format!(
            "exit {:?}\nstdout:\n{}\nstderr:\n{}",
            self.output.status.code(),
            self.stdout,
            self.stderr
        )
    }

    fn trace(&self) -> Vec<Value> {
        common::read_whole_trace(
            &common::parse_records_from_stdout(&self.stdout).join("trace.jsonl"),
        )
    }
}

fn run(home: &TempDir, project: &Project, args: &[&str]) -> Run {
    let output = mur(home.path(), project.dir.path())
        .args(["run", "--manifest", project.manifest.to_str().unwrap()])
        .args(args)
        .output()
        .unwrap();
    Run {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        output,
    }
}

fn launch(home: &TempDir, project: &Project) -> Run {
    let run = run(home, project, &["--task", "Say hello.", "--verbose"]);
    assert_eq!(run.output.status.code(), Some(0), "{}", run.context());
    run
}

/// `(model, effort, thinking)` of a request, each `null` when absent; `effort` and `thinking`
/// only ever top-level, never inside `params`.
fn sent(request: &Value) -> (Value, Value, Value) {
    let params = request["params"].as_object().expect("params is an object");
    assert!(
        !params.contains_key("effort") && !params.contains_key("thinking"),
        "{request}"
    );
    (
        request["model"].clone(),
        request.get("effort").cloned().unwrap_or(Value::Null),
        request.get("thinking").cloned().unwrap_or(Value::Null),
    )
}

/// Every `inference` line's `(origin, driver_choice, effort, thinking)`, the last two written on
/// every line, `null` or not.
fn recorded(trace: &[Value]) -> Vec<(Value, Value, Value, Value)> {
    trace
        .iter()
        .filter(|line| line["event_type"] == "inference")
        .map(|line| {
            (
                line.get("origin").cloned().unwrap_or(Value::Null),
                line.get("driver_choice").cloned().unwrap_or(Value::Null),
                line.get("effort").cloned().expect("effort is written"),
                line.get("thinking").cloned().expect("thinking is written"),
            )
        })
        .collect()
}

/// S1: the primary's values are top-level keys of the agent's request and its trace line.
#[test]
fn the_primary_values_reach_the_request_and_the_trace() {
    let home = home(None);
    let server = common::ScriptedServer::start(vec![END_TURN.to_string()]);
    let project = project(&server.endpoint, PRIMARY, "", "");
    let run = launch(&home, &project);
    let requests = server.requests();
    assert_eq!(requests.len(), 1, "{}", run.context());
    assert_eq!(
        sent(&requests[0]),
        (json!("m"), json!("high"), json!("enabled"))
    );
    assert_eq!(
        recorded(&run.trace()),
        [(Value::Null, Value::Null, json!("high"), json!("enabled"))]
    );
}

/// S2: after the agent switches to an alternate, its requests carry the alternate's own values,
/// and a key the alternate leaves unset is absent, never the primary's.
#[test]
fn an_alternate_sends_its_own_values_never_the_primarys() {
    let home = home(None);
    let server =
        common::ScriptedServer::start(vec![SWITCH_TO_CHEAP.to_string(), END_TURN.to_string()]);
    let alternate = format!(
        "  alternates:\n    - name: cheap\n      model: n\n      effort: low\n      driver:\n        \
         artifact: {ALT_DRIVER}\n"
    );
    let project = project(
        &server.endpoint,
        &format!("{PRIMARY}{alternate}"),
        "control:\n  agent_settings: [inference.driver]\n",
        "",
    );
    let run = launch(&home, &project);
    let requests = server.requests();
    assert_eq!(requests.len(), 2, "{}", run.context());
    assert_eq!(
        sent(&requests[0]),
        (json!("m"), json!("high"), json!("enabled"))
    );
    assert_eq!(sent(&requests[1]), (json!("n"), json!("low"), Value::Null));
    assert!(requests[1].get("thinking").is_none(), "{}", requests[1]);
    assert_eq!(
        recorded(&run.trace()),
        [
            (
                Value::Null,
                json!("primary"),
                json!("high"),
                json!("enabled")
            ),
            (Value::Null, json!("cheap"), json!("low"), Value::Null),
        ]
    );
}

/// S3: a compaction call on a compaction model of its own sends neither key, and with no
/// compaction model the hook's `model: none` call sends the primary's. Its trace line matches.
#[test]
fn the_compaction_call_sends_what_compaction_resolves_to() {
    for (row, hook, compaction, model, effort, thinking) in [
        (
            "own model",
            common::hook_wat::run_inference_on_model_then_replace_compaction_hook_wasm("c"),
            "    model: c\n",
            "c",
            Value::Null,
            Value::Null,
        ),
        (
            "no model",
            common::hook_wat::run_inference_then_replace_compaction_hook_wasm(),
            "",
            "m",
            json!("high"),
            json!("enabled"),
        ),
    ] {
        let home = home(Some(hook));
        let server = common::ScriptedServer::start(vec![
            OVER_THRESHOLD.to_string(),
            SUMMARY.to_string(),
            END_TURN.to_string(),
        ]);
        let project = project(
            &server.endpoint,
            &format!("{PRIMARY}  compaction:\n    threshold: 0.5\n{compaction}"),
            COMPACTING,
            &format!("  - name: {COMPACTOR}\n    version: 0.1.0\n    runtime: hook\n"),
        );
        let run = launch(&home, &project);
        let requests = server.requests();
        assert_eq!(requests.len(), 3, "{row}\n{}", run.context());
        let tools = |request: &Value| request["tools"].as_array().is_some_and(|t| !t.is_empty());
        assert_eq!(
            requests.iter().map(tools).collect::<Vec<_>>(),
            [true, false, true],
            "{row}: turn, compaction call, turn"
        );
        assert_eq!(
            sent(&requests[1]),
            (json!(model), effort.clone(), thinking.clone()),
            "{row}"
        );
        for turn in [&requests[0], &requests[2]] {
            assert_eq!(
                sent(turn),
                (json!("m"), json!("high"), json!("enabled")),
                "{row}"
            );
        }
        let hook_lines: Vec<(Value, Value)> = recorded(&run.trace())
            .into_iter()
            .filter(|(origin, ..)| origin.as_str().is_some_and(|o| o.starts_with("hook:")))
            .map(|(_, _, effort, thinking)| (effort, thinking))
            .collect();
        assert_eq!(hook_lines, [(effort, thinking)], "{row}");
    }
}

/// S10: `--explain-scope --json` reports the primary's model, effort and thinking as the manifest
/// writes them, and a launched session's `session_start.effective_grants` carries the same object.
#[test]
fn explain_scope_reports_the_primarys_inference_settings() {
    let home = home(None);
    let server = common::ScriptedServer::start(vec![END_TURN.to_string()]);
    let project = project(&server.endpoint, PRIMARY, "", "");
    let explained = run(&home, &project, &["--explain-scope", "--json"]);
    assert_eq!(
        explained.output.status.code(),
        Some(0),
        "{}",
        explained.context()
    );
    let report: Value = serde_json::from_str(&explained.stdout)
        .unwrap_or_else(|error| panic!("not JSON ({error}): {}", explained.context()));
    assert_eq!(
        report["inference"],
        json!({"model": "m", "effort": "high", "thinking": "enabled"})
    );
    assert!(server.requests().is_empty(), "explain-scope sends nothing");

    let launched = launch(&home, &project);
    let trace = launched.trace();
    let session_start = trace
        .iter()
        .find(|line| line["event_type"] == "session_start")
        .expect("a session_start line");
    assert_eq!(
        session_start["effective_grants"]["inference"],
        report["inference"]
    );
}
