//! The runtime-provided `session-status` tool, the hard `mur run --deadline` and the one deadline
//! notice.
//!
//! The tool exists only under `capabilities.session_status.read`; the deadline and its notice run
//! with or without it, so the deadline cases run some capsules ungranted.
//!
//! Driven through the real `mur` binary: the http cases against the real anthropic driver fixture
//! and a scripted provider, the process cases against the fixture process driver and the fake
//! harness calling through the real tool bridge. Every number the tool returns is compared with
//! the trace the same session wrote, because agreeing with the trace is the property.

#[path = "common/mod.rs"]
mod common;

use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use assert_cmd::Command;
use serde_json::{json, Value};
use tempfile::TempDir;

const DRIVER: &str = "local/murmur-driver-anthropic";
const PROCESS_DRIVER: &str = "local/fixture-process-driver";
const DRIVER_VERSION: &str = "0.1.0";
const TASK: &str = "Find out where this session stands.";
const NOTICE_PREFIX: &str = "Session deadline: the runtime ends this session at ";

// ── Scripted provider responses ───────────────────────────────────────────────

/// The provider's report on every scripted turn.
fn reported_usage() -> Value {
    json!({
        "input_tokens": 1200,
        "output_tokens": 30,
        "cache_read_input_tokens": 900,
        "cache_creation_input_tokens": 40,
    })
}

fn response(content: Value, stop_reason: &str, usage: Option<Value>) -> String {
    let mut body = json!({
        "id": "msg",
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": content,
        "stop_reason": stop_reason,
    });
    if let Some(usage) = usage {
        body["usage"] = usage;
    }
    body.to_string()
}

fn tool_turn(id: &str, name: &str, input: Value) -> String {
    response(
        json!([{"type": "tool_use", "id": id, "name": name, "input": input}]),
        "tool_use",
        Some(reported_usage()),
    )
}

fn end_turn() -> String {
    response(
        json!([{"type": "text", "text": "done"}]),
        "end_turn",
        Some(reported_usage()),
    )
}

// ── Homes, projects and `mur run` ─────────────────────────────────────────────

/// A scratch `HOME` with the anthropic driver fixture published, its `models:` table `models`.
fn home_with_driver(models: &str) -> TempDir {
    let home = TempDir::new().unwrap();
    let artifacts = TempDir::new().unwrap();
    let artifact = common::create_driver_artifact_with_auth(
        artifacts.path(),
        DRIVER,
        DRIVER_VERSION,
        &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
        &format!("{}{models}", common::FIXTURE_DRIVER_AUTH),
    );
    publish_compiled(&home, &artifact);
    home
}

/// Publish `artifact` into `home` and compile it there, so a launch's staging loads it rather
/// than compiling it: a deadline counts from `mur run`'s start, staging included.
fn publish_compiled(home: &TempDir, artifact: &Path) {
    common::publish_local(home, artifact).success();
    Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .arg("precompile")
        .arg(artifact)
        .assert()
        .success();
}

/// What an http capsule declares beyond its driver.
#[derive(Default)]
struct Http<'a> {
    /// Grants `sleep` and keeps a 12-second sleep in the foreground.
    sleep: bool,
    /// Leaves out `capabilities.session_status`, which every other capsule here declares.
    ungranted: bool,
    inference: &'a str,
    lifecycle: &'a str,
    top: &'a str,
}

fn http_manifest(endpoint: &str, capsule: &Http<'_>) -> String {
    let shell = if capsule.sleep {
        "  shell:\n    allow:\n      - sleep\n"
    } else {
        ""
    };
    let grace = if capsule.sleep {
        "  shell_grace_secs: 60\n"
    } else {
        ""
    };
    let grant = if capsule.ungranted {
        ""
    } else {
        "  session_status:\n    read: true\n"
    };
    format!(
        "name: status\nversion: 0.1.0\nartifacts:\n  - name: {DRIVER}\n    version: \
         {DRIVER_VERSION}\n    runtime: driver\n    gateway:\n      endpoint: {endpoint}\n      \
         api_key: test-key\ncapabilities:\n  network:\n    allow:\n      - {endpoint}\n{shell}\
         {grant}lifecycle:\n  task_acceptance: single\n{grace}{lifecycle}{top}inference:\n  transport: \
         http\n  model: test-model\n{inference}  driver:\n    artifact: {DRIVER}\n",
        lifecycle = capsule.lifecycle,
        top = capsule.top,
        inference = capsule.inference,
    )
}

struct Project {
    dir: TempDir,
    manifest: PathBuf,
}

fn project(manifest_yaml: &str) -> Project {
    let dir = TempDir::new().unwrap();
    let manifest = dir.path().join("murmur.yaml");
    fs::write(&manifest, manifest_yaml).unwrap();
    Project { dir, manifest }
}

/// What one `mur run` left behind, and when it started.
struct Run {
    output: std::process::Output,
    stdout: String,
    stderr: String,
    started: SystemTime,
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

    fn trace_path(&self) -> PathBuf {
        common::parse_records_from_stdout(&self.stdout).join("trace.jsonl")
    }

    fn trace(&self) -> Vec<Value> {
        common::read_whole_trace(&self.trace_path())
    }

    fn workdir(&self) -> PathBuf {
        common::parse_workdir_from_stdout(&self.stdout)
    }
}

/// `mur run --task … --verbose` on `project`, with `extra` arguments.
fn run(home: &TempDir, project: &Project, extra: &[&str]) -> Run {
    run_with_env(home, project, extra, &[])
}

/// [`run`] with `env` added to `mur run`'s environment.
fn run_with_env(home: &TempDir, project: &Project, extra: &[&str], env: &[(&str, &str)]) -> Run {
    let started = SystemTime::now();
    let output = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .env("MURMUR_A2A_TIMEOUT_SECS", "1")
        .envs(env.iter().copied())
        .current_dir(project.dir.path())
        .args([
            "run",
            "--manifest",
            project.manifest.to_str().unwrap(),
            "--task",
            TASK,
            "--verbose",
        ])
        .args(extra)
        .timeout(Duration::from_secs(300))
        .output()
        .unwrap();
    Run {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        output,
        started,
    }
}

// ── Reading the trace ─────────────────────────────────────────────────────────

fn events<'a>(trace: &'a [Value], event_type: &str) -> Vec<&'a Value> {
    trace
        .iter()
        .filter(|event| event["event_type"] == event_type)
        .collect()
}

fn first<'a>(trace: &'a [Value], event_type: &str) -> &'a Value {
    events(trace, event_type)
        .first()
        .copied()
        .unwrap_or_else(|| panic!("no {event_type} in {trace:#?}"))
}

fn position(trace: &[Value], event_type: &str) -> usize {
    trace
        .iter()
        .position(|event| event["event_type"] == event_type)
        .unwrap_or_else(|| panic!("no {event_type} in {trace:#?}"))
}

fn ms(event: &Value) -> i64 {
    event["timestamp"].as_i64().unwrap()
}

/// `at`, RFC 3339, as milliseconds since the epoch.
fn rfc3339_ms(at: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(at)
        .unwrap_or_else(|error| panic!("'{at}' is not RFC 3339: {error}"))
        .timestamp_millis()
}

fn epoch_ms(time: SystemTime) -> i64 {
    i64::try_from(time.duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap()
}

fn assert_within(actual: i64, expected: i64, tolerance: i64, what: &str) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{what}: {actual} is not within {tolerance} of {expected}"
    );
}

/// Sum `key` over `records`, `None` when no record carries it.
fn sum(records: &[&Value], key: &str) -> Option<u64> {
    records
        .iter()
        .filter_map(|record| record[key].as_u64())
        .fold(None, |total, n| Some(total.unwrap_or(0) + n))
}

/// The raw text of the tool result the runtime fed back for `tool_id`.
fn raw_tool_result(requests: &[Value], tool_id: &str) -> String {
    let block = common::find_tool_result(requests, tool_id)
        .unwrap_or_else(|| panic!("no tool result for {tool_id}"));
    common::extract_result_text(&block)
}

/// `text` with the deadline notice line removed, and the notice line itself.
fn split_notice(text: &str) -> (String, Option<String>) {
    match text.rsplit_once('\n') {
        Some((rest, last)) if last.starts_with(NOTICE_PREFIX) => {
            (rest.to_string(), Some(last.to_string()))
        }
        _ => (text.to_string(), None),
    }
}

// ── In the tool list ──────────────────────────────────────────────────────

/// The tool definitions in the first request's tool array, or none when it carries no array.
fn offered_tools(requests: &[Value]) -> Vec<Value> {
    requests[0]["tools"].as_array().cloned().unwrap_or_default()
}

/// `session_start.tools_declared`, as names.
fn tools_declared(trace: &[Value]) -> Vec<String> {
    first(trace, "session_start")["tools_declared"]
        .as_array()
        .unwrap_or_else(|| panic!("tools_declared is not an array: {trace:#?}"))
        .iter()
        .map(|name| name.as_str().unwrap().to_string())
        .collect()
}

/// The same http capsule, granted and not: granted, it is offered `session-status` with the fixed
/// description and an empty-object schema, and `session_start` lists it; ungranted, neither the
/// tool array nor `tools_declared` names it.
#[test]
fn session_status_is_offered_only_when_granted() {
    let home = home_with_driver(common::FIXTURE_DRIVER_MODELS);

    let server = common::ScriptedServer::start(vec![end_turn()]);
    let granted = project(&http_manifest(&server.endpoint, &Http::default()));
    let run_granted = run(&home, &granted, &[]);
    assert_eq!(
        run_granted.output.status.code(),
        Some(0),
        "{}",
        run_granted.context()
    );
    let tools = offered_tools(&server.requests());
    let offered: Vec<&Value> = tools
        .iter()
        .filter(|tool| tool["name"] == "session-status")
        .collect();
    assert_eq!(offered.len(), 1, "{tools:#?}");
    assert_eq!(
        offered[0]["description"].as_str(),
        Some(capsule_runtime::session_status::description_http().as_str()),
        "{tools:#?}"
    );
    assert_eq!(
        offered[0]["input_schema"],
        json!({"type": "object", "properties": {}}),
        "{tools:#?}"
    );
    let trace = run_granted.trace();
    assert_eq!(tools_declared(&trace), ["session-status"]);
    assert_eq!(first(&trace, "session_start")["deadline"], Value::Null);
    assert!(events(&trace, "session_status").is_empty());

    let server = common::ScriptedServer::start(vec![end_turn()]);
    let ungranted = project(&http_manifest(
        &server.endpoint,
        &Http {
            ungranted: true,
            ..Http::default()
        },
    ));
    let run_ungranted = run(&home, &ungranted, &[]);
    assert_eq!(
        run_ungranted.output.status.code(),
        Some(0),
        "{}",
        run_ungranted.context()
    );
    let tools = offered_tools(&server.requests());
    assert!(
        tools.iter().all(|tool| tool["name"] != "session-status"),
        "{tools:#?}"
    );
    assert!(tools_declared(&run_ungranted.trace()).is_empty());
}

/// What the live sessions' runtime directories in a `HOME` held at one moment.
#[derive(Clone)]
struct RuntimeTools {
    /// Whether any live runtime directory was found at all.
    found_runtime: bool,
    /// Every `tools/` entry under them, the driver's staged directory among them.
    tools: Vec<PathBuf>,
}

/// [`RuntimeTools`] under `home` now.
fn runtime_tools_under(home: &Path) -> RuntimeTools {
    let sessions = home.join(".murmur").join("sessions");
    let mut found_runtime = false;
    let mut tools = Vec::new();
    for session in fs::read_dir(&sessions).into_iter().flatten().flatten() {
        let runtime = session.path().join("runtime");
        if !runtime.join("MURMUR.md").is_file() {
            continue;
        }
        found_runtime = true;
        for tool in fs::read_dir(runtime.join("tools"))
            .into_iter()
            .flatten()
            .flatten()
        {
            tools.push(tool.path());
        }
    }
    RuntimeTools {
        found_runtime,
        tools,
    }
}

/// An http agent capsule with no artifact tool, no shell grant and no runtime-provided grant has
/// an empty tool inventory: `tools_declared` is `[]`, its runtime directory holds no tool, and the
/// provider is sent no tool definition. A `session-status` call it makes anyway is refused naming
/// the grant and writes no record, and the run still ends `ok` on the next turn.
#[test]
fn a_bare_agent_capsule_has_no_tools_and_session_status_is_refused() {
    let home = home_with_driver(common::FIXTURE_DRIVER_MODELS);
    let seen: std::sync::Arc<std::sync::Mutex<Option<RuntimeTools>>> = Default::default();
    let server = {
        let seen = std::sync::Arc::clone(&seen);
        let home = home.path().to_path_buf();
        let mut answered = 0;
        common::ScriptedServer::start_answering(2, move |_| {
            answered += 1;
            if answered == 1 {
                // The session is live while its first request is held: its runtime directory is
                // staged and not yet removed.
                *seen.lock().unwrap() = Some(runtime_tools_under(&home));
                tool_turn("toolu_status", "session-status", json!({}))
            } else {
                end_turn()
            }
        })
    };
    let project = project(&http_manifest(
        &server.endpoint,
        &Http {
            ungranted: true,
            ..Http::default()
        },
    ));
    let run = run(&home, &project, &[]);
    assert_eq!(run.output.status.code(), Some(0), "{}", run.context());
    assert!(run.stdout.contains("status:  ok"), "{}", run.context());

    let RuntimeTools {
        found_runtime,
        tools,
    } = seen
        .lock()
        .unwrap()
        .clone()
        .expect("the first request arrived");
    assert!(
        found_runtime,
        "no live runtime directory under {:?}",
        home.path()
    );
    // The driver is staged there too, hidden from the model; nothing else is.
    let driver = DRIVER.rsplit('/').next().unwrap();
    assert!(
        tools
            .iter()
            .all(|tool| tool.file_name().is_some_and(|name| name == driver)),
        "the runtime directory holds a tool: {tools:?}"
    );
    assert!(
        !tools.iter().any(|tool| tool.ends_with("session-status")),
        "{tools:?}"
    );

    let trace = run.trace();
    assert!(tools_declared(&trace).is_empty(), "{trace:#?}");

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "{requests:#?}");
    for (n, request) in requests.iter().enumerate() {
        assert!(
            offered_tools(std::slice::from_ref(request)).is_empty(),
            "request {n} offers tools: {}",
            request["tools"]
        );
    }

    let result = raw_tool_result(&requests, "toolu_status");
    assert!(
        result.contains(
            "'session-status' needs a capabilities.session_status.read: true declaration in \
             murmur.yaml; this capsule declares none"
        ),
        "{result}"
    );
    let call = first(&trace, "tool_call");
    assert_eq!(call["tool_name"], "session-status", "{call}");
    assert!(
        call["error"]
            .as_str()
            .is_some_and(|error| error.contains("capabilities.session_status.read")),
        "the call is recorded as refused: {call}"
    );
    assert!(events(&trace, "session_status").is_empty(), "{trace:#?}");
}

// ── The fields match the trace ────────────────────────────────────────────

/// Turn 1 runs a granted tool, turn 2 calls `session-status`, turn 3 ends. Every field the model
/// was handed agrees with the trace written before the call, and the `session_status` record
/// carries the same object.
#[test]
fn session_status_fields_match_the_trace() {
    if common::skip_without_host_support("session_status_fields_match_the_trace") {
        return;
    }
    let home = home_with_driver(common::FIXTURE_DRIVER_MODELS);
    let server = common::ScriptedServer::start(vec![
        tool_turn("toolu_1", "sleep", json!({"command": "1"})),
        tool_turn("toolu_2", "session-status", json!({})),
        end_turn(),
    ]);
    let project = project(&http_manifest(
        &server.endpoint,
        &Http {
            sleep: true,
            inference: "  max_turns: 20\n  max_session_tokens: 1000000\n",
            top: "context:\n  max_tokens: 50000\n",
            ..Http::default()
        },
    ));
    let run = run(&home, &project, &["--deadline", "600"]);
    assert_eq!(run.output.status.code(), Some(0), "{}", run.context());

    let trace = run.trace();
    let at = position(&trace, "session_status");
    let record = &trace[at];
    let status = &record["status"];
    let handed: Value = serde_json::from_str(
        &common::tool_result_text(&server.requests(), "toolu_2").expect("the turn-3 request"),
    )
    .unwrap();
    assert_eq!(
        &handed, status,
        "the record is the object the model was handed"
    );

    let task_id = first(&trace, "task_start")["task_id"].clone();
    let before: Vec<&Value> = trace[..at]
        .iter()
        .filter(|event| event["event_type"] == "inference" && event["task_id"] == task_id)
        .collect();
    assert_eq!(before.len(), 2, "{trace:#?}");
    assert_eq!(status["turns"], json!({"used": 2, "cap": 20}));

    assert_eq!(
        status["tokens"],
        json!({
            "input": sum(&before, "input_tokens_actual").unwrap(),
            "output": sum(&before, "output_tokens_actual").unwrap(),
            "cached": sum(&before, "cached_tokens").unwrap(),
            "cache_write": sum(&before, "cache_write_tokens").unwrap(),
            "unreported_calls": 0,
        })
    );

    // Every scripted call reports usage, so the context and the spend are the provider's counts:
    // the request (`input_tokens_actual` with both cache members) plus the completion.
    let provider_count = |record: &Value| {
        [
            "input_tokens_actual",
            "cached_tokens",
            "cache_write_tokens",
            "output_tokens_actual",
        ]
        .iter()
        .map(|key| record[*key].as_u64().unwrap())
        .sum::<u64>()
    };
    assert_eq!(
        status["context"],
        json!({
            "used_tokens": provider_count(before.last().unwrap()),
            "window_tokens": 50000,
            // The window less the fixture driver's 8192 output cap.
            "budget_tokens": 41808,
            "budget_basis": "context_window_less_output_cap",
            "measured_by": "actual",
        })
    );

    let spent: u64 = before.iter().map(|record| provider_count(record)).sum();
    assert_eq!(
        status["spend"],
        json!({"tokens": spent, "ceiling": 1000000, "machine": "none"})
    );

    let deadline_at = rfc3339_ms(status["time"]["deadline"]["at"].as_str().unwrap());
    assert_within(
        deadline_at,
        epoch_ms(run.started) + 600_000,
        2_000,
        "deadline.at against mur run's start plus 600 s",
    );
    let left = status["time"]["deadline"]["left_secs"].as_i64().unwrap() * 1000;
    assert_within(left, deadline_at - ms(record), 2_000, "left_secs");
    let elapsed = status["time"]["elapsed_secs"].as_i64().unwrap() * 1000;
    assert_within(
        elapsed,
        ms(record) - ms(first(&trace, "session_start")),
        2_000,
        "elapsed_secs",
    );
    let task_elapsed = status["time"]["task_elapsed_secs"].as_i64().unwrap() * 1000;
    assert_within(
        task_elapsed,
        ms(record) - ms(first(&trace, "task_start")),
        2_000,
        "task_elapsed_secs",
    );
    assert_eq!(record["task_id"], task_id);

    let start_deadline = &first(&trace, "session_start")["deadline"];
    assert_eq!(start_deadline["secs"], 600);
    assert_eq!(start_deadline["notice_secs"], 60);
    assert_eq!(start_deadline["source"], "own");
    assert_eq!(start_deadline["at"], status["time"]["deadline"]["at"]);
    assert!(events(&trace, "deadline_notice").is_empty(), "{trace:#?}");
    // An http session has no harness to report subscription windows, so it never has `quota`.
    assert!(status.get("quota").is_none(), "{status}");
    assert!(events(&trace, "harness_quota").is_empty(), "{trace:#?}");
}

// ── Unset limits and unreported counts ────────────────────────────────────

/// No deadline, no turn cap, no ceiling, no window and a provider that reports no usage: every
/// limit reads `"none"` and every count the runtime lacks `"unknown"`.
#[test]
fn unset_limits_say_none_and_unreported_counts_say_unknown() {
    let home = home_with_driver("");
    let server = common::ScriptedServer::start(vec![
        response(
            json!([{"type": "tool_use", "id": "toolu_1", "name": "session-status", "input": {}}]),
            "tool_use",
            None,
        ),
        response(json!([{"type": "text", "text": "done"}]), "end_turn", None),
    ]);
    let project = project(&http_manifest(
        &server.endpoint,
        &Http {
            inference: "  max_tokens: 1000\n",
            ..Http::default()
        },
    ));
    let run = run(&home, &project, &[]);
    assert_eq!(run.output.status.code(), Some(0), "{}", run.context());

    let status = first(&run.trace(), "session_status")["status"].clone();
    assert_eq!(status["time"]["deadline"], "none");
    assert_eq!(status["turns"]["cap"], "none");
    assert_eq!(status["turns"]["used"], 1);
    assert_eq!(status["context"]["window_tokens"], "none");
    assert_eq!(status["context"]["budget_tokens"], "none");
    assert_eq!(status["context"]["budget_basis"], "none");
    assert_eq!(status["context"]["measured_by"], "estimate");
    assert_eq!(
        status["tokens"],
        json!({"input": "unknown", "output": "unknown", "cached": "unknown",
               "cache_write": "unknown", "unreported_calls": 1})
    );
    assert_eq!(status["spend"]["ceiling"], "none");
    assert_eq!(status["spend"]["machine"], "none");
    assert_eq!(status["keep_working"], "none");
    assert_eq!(status["done_check"], "none");
}

// ── Process transport ─────────────────────────────────────────────────────

/// A process capsule whose fake harness runs `profile`, with `wait` seconds before its third
/// call, declaring `capabilities.session_status` when `granted`.
fn process_project(profile: &str, wait: u64, lifecycle: &str, granted: bool) -> (TempDir, Project) {
    let home = TempDir::new().unwrap();
    let artifacts = TempDir::new().unwrap();
    let driver = common::create_driver_artifact_with_auth(
        artifacts.path(),
        PROCESS_DRIVER,
        DRIVER_VERSION,
        &common::fixture_path("process-driver/tool/process-driver.wasm"),
        "",
    );
    publish_compiled(&home, &driver);

    let dir = TempDir::new().unwrap();
    let harness = common::write_fake_harness(
        &dir.path().join("harness.sh"),
        &format!("export FIXTURE_HARNESS_PROFILE={profile}\nexport FIXTURE_STATUS_WAIT={wait}\n"),
    );

    let manifest = dir.path().join("murmur.yaml");
    fs::write(
        &manifest,
        format!(
            "name: status-process\nversion: 0.1.0\nartifacts:\n  - name: {PROCESS_DRIVER}\n    \
             version: {DRIVER_VERSION}\n    runtime: driver\ncapabilities:\n  env:\n    allow: \
             [HOME, PATH, FIXTURE_HARNESS_PROFILE]\n{grant}lifecycle:\n  task_acceptance: \
             single\n{lifecycle}inference:\n  transport: process\n  max_turns: 10\n  driver:\n    \
             artifact: {PROCESS_DRIVER}\n  command: {}\n",
            harness.display(),
            grant = if granted {
                "  session_status:\n    read: true\n"
            } else {
                ""
            },
        ),
    )
    .unwrap();
    (home, Project { dir, manifest })
}

/// The text a bridged `tools/call` answer carried, from the harness's copy of the response.
fn bridged_text(workdir: &Path, name: &str) -> String {
    let path = common::find_file(workdir, name)
        .unwrap_or_else(|| panic!("the harness kept no {name} under {workdir:?}"));
    let body: Value = serde_json::from_str(fs::read_to_string(path).unwrap().trim()).unwrap();
    body["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no text in {body}"))
        .to_string()
}

/// Through the bridge, `session-status` reports no context, the turns the harness has closed and
/// the harness's own token counts; one later bridged result carries the notice.
#[cfg(unix)]
#[test]
fn session_status_through_the_process_bridge() {
    if common::skip_without_host_support("session_status_through_the_process_bridge") {
        return;
    }
    // The notice falls due 15 seconds after `mur run` starts. The first two calls come right after
    // staging (about a second in CI), the third 13 seconds later, so the notice lands on the third
    // unless staging alone took the whole 15.
    let (home, project) =
        process_project("session-status", 13, "  deadline_notice_secs: 105\n", true);
    let run = run(&home, &project, &["--deadline", "120"]);
    assert_eq!(run.output.status.code(), Some(0), "{}", run.context());

    let trace = run.trace();
    let statuses: Vec<(usize, &Value)> = trace
        .iter()
        .enumerate()
        .filter(|(_, event)| event["event_type"] == "session_status")
        .collect();
    assert_eq!(statuses.len(), 3, "{trace:#?}");
    let workdir = run.workdir();
    let mut carriers = Vec::new();
    // The harness reported no window, so there is no `quota` field and no record of one.
    assert!(events(&trace, "harness_quota").is_empty(), "{trace:#?}");
    for (n, (at, record)) in statuses.iter().enumerate() {
        let status = &record["status"];
        assert!(status.get("quota").is_none(), "{status}");
        assert_eq!(status["context"], "unknown", "{status}");
        assert_eq!(status["turns"]["cap"], 10);
        let before: Vec<&Value> = trace[..*at]
            .iter()
            .filter(|event| event["event_type"] == "inference")
            .collect();
        assert_eq!(status["turns"]["used"], before.len(), "{trace:#?}");
        for (key, member) in [
            ("input_tokens", "input"),
            ("output_tokens", "output"),
            ("cached_tokens", "cached"),
            ("cache_write_tokens", "cache_write"),
        ] {
            let expected = sum(&before, key).map_or(json!("unknown"), Value::from);
            assert_eq!(status["tokens"][member], expected, "{member}: {trace:#?}");
        }
        let text = bridged_text(&workdir, &format!("status-{}.answer", n + 1));
        let (fenced, notice) = split_notice(&text);
        let handed: Value = serde_json::from_str(&common::unfence(&fenced)).unwrap();
        assert_eq!(&handed, status, "the record is what the harness was handed");
        if notice.is_some() {
            carriers.push((n, status["time"]["deadline"]["left_secs"].as_u64().unwrap()));
        }
    }
    // The second call sees the first turn closed, with the harness's counts.
    let second = &statuses[1].1["status"];
    assert_eq!(second["turns"]["used"], 1, "{trace:#?}");
    assert_eq!(second["tokens"]["input"], 40);
    assert_eq!(second["tokens"]["cached"], 100);

    assert_eq!(
        carriers.len(),
        1,
        "exactly one bridged result carries the notice"
    );
    let (carrier, left) = carriers[0];
    assert!(left <= 106, "the notice is due within the margin: {left}");
    for (_, earlier) in &statuses[..carrier] {
        assert!(
            earlier["status"]["time"]["deadline"]["left_secs"]
                .as_u64()
                .unwrap()
                >= 104,
            "an earlier result inside the margin would have carried it: {earlier}"
        );
    }
    let notices = events(&trace, "deadline_notice");
    assert_eq!(notices.len(), 1, "{trace:#?}");
    assert_eq!(notices[0]["tool_name"], "session-status", "{trace:#?}");
}

/// The latest window per name `harness_quota` records written before `at` add up to, as
/// `session-status` reports them: a later window replaces one of the same name whole.
fn merged_quota(trace: &[Value], at: usize) -> Vec<Value> {
    let mut merged: Vec<Value> = Vec::new();
    for record in trace[..at]
        .iter()
        .filter(|event| event["event_type"] == "harness_quota")
    {
        for window in record["windows"].as_array().unwrap() {
            let mut reported = window.clone();
            if let Some(ms) = reported
                .as_object_mut()
                .unwrap()
                .remove("resets_at_ms")
                .and_then(|ms| ms.as_u64())
            {
                reported["resets_at"] = json!(rfc3339_of_millis(ms));
            }
            match merged
                .iter_mut()
                .find(|held| held["name"] == reported["name"])
            {
                Some(held) => *held = reported,
                None => merged.push(reported),
            }
        }
    }
    merged
}

/// Two quota reports through the process bridge: each is one `harness_quota` record, and each
/// `session-status` call reports the latest window per name — after the second report, five-hour
/// replaced whole and seven-day still standing.
#[cfg(unix)]
#[test]
fn session_status_reports_the_harness_quota_windows() {
    if common::skip_without_host_support("session_status_reports_the_harness_quota_windows") {
        return;
    }
    let (home, project) = process_project("quota", 0, "", true);
    let run = run(&home, &project, &[]);
    assert_eq!(run.output.status.code(), Some(0), "{}", run.context());
    let trace = run.trace();

    let reports = events(&trace, "harness_quota");
    assert_eq!(reports.len(), 2, "{trace:#?}");
    assert_eq!(
        reports[0]["windows"],
        json!([
            {"name": "five-hour", "used": 0.25, "resets_at_ms": 1792497600000_u64,
             "window_minutes": 300, "state": "ok"},
            {"name": "seven-day", "used": 0.1, "window_minutes": 10080}
        ])
    );
    assert_eq!(
        reports[1]["windows"],
        json!([{"name": "five-hour", "used": 0.5, "state": "warning"}])
    );
    let task_start = first(&trace, "task_start");
    for report in &reports {
        assert_eq!(report["parent_id"], task_start["event_id"], "{report}");
        assert_eq!(report["task_id"], task_start["task_id"], "{report}");
    }

    let statuses: Vec<(usize, &Value)> = trace
        .iter()
        .enumerate()
        .filter(|(_, event)| event["event_type"] == "session_status")
        .collect();
    assert_eq!(statuses.len(), 2, "{trace:#?}");
    let workdir = run.workdir();
    for (n, (at, record)) in statuses.iter().enumerate() {
        let status = &record["status"];
        println!("session-status {}: {}", n + 1, status["quota"]);
        assert_eq!(
            status["quota"],
            Value::from(merged_quota(&trace, *at)),
            "the windows the records before it add up to: {trace:#?}"
        );
        let text = bridged_text(&workdir, &format!("status-{}.answer", n + 1));
        let handed: Value = serde_json::from_str(&common::unfence(&split_notice(&text).0)).unwrap();
        assert_eq!(&handed, status, "the record is what the harness was handed");
    }
    assert_eq!(
        statuses[0].1["status"]["quota"],
        json!([
            {"name": "five-hour", "used": 0.25, "resets_at": "2026-10-20T12:00:00Z",
             "window_minutes": 300, "state": "ok"},
            {"name": "seven-day", "used": 0.1, "window_minutes": 10080}
        ])
    );
    assert_eq!(
        statuses[1].1["status"]["quota"],
        json!([
            {"name": "five-hour", "used": 0.5, "state": "warning"},
            {"name": "seven-day", "used": 0.1, "window_minutes": 10080}
        ])
    );
    // Recorded and forwarded, never acted on.
    assert!(events(&trace, "harness_warning").is_empty(), "{trace:#?}");
    assert!(
        !run.stderr.to_lowercase().contains("quota"),
        "{}",
        run.stderr
    );
}

// ── One notice ────────────────────────────────────────────────────────────

/// The scripted conversation of the notice case: `sleep 1`, `sleep 18`, `session-status`,
/// `sleep 1`, then the end.
fn notice_script() -> Vec<String> {
    vec![
        tool_turn("toolu_1", "sleep", json!({"command": "1"})),
        tool_turn("toolu_2", "sleep", json!({"command": "18"})),
        tool_turn("toolu_3", "session-status", json!({})),
        tool_turn("toolu_4", "sleep", json!({"command": "1"})),
        end_turn(),
    ]
}

const NOTICE_TOOL_IDS: [&str; 4] = ["toolu_1", "toolu_2", "toolu_3", "toolu_4"];

struct NoticeRun {
    run: Run,
    requests: Vec<Value>,
    /// The scripted provider's address, which the capsule's network allowlist names.
    endpoint: String,
    _home: TempDir,
    _project: Project,
}

fn notice_run(lifecycle: &'static str, extra: &'static [&'static str]) -> NoticeRun {
    notice_run_granted(lifecycle, extra, true)
}

/// [`notice_run`], declaring `capabilities.session_status` only when `granted`.
fn notice_run_granted(
    lifecycle: &'static str,
    extra: &'static [&'static str],
    granted: bool,
) -> NoticeRun {
    let home = home_with_driver(common::FIXTURE_DRIVER_MODELS);
    let server = common::ScriptedServer::start(notice_script());
    let project = project(&http_manifest(
        &server.endpoint,
        &Http {
            sleep: true,
            ungranted: !granted,
            lifecycle,
            ..Http::default()
        },
    ));
    let run = run(&home, &project, extra);
    NoticeRun {
        run,
        requests: server.requests(),
        endpoint: server.endpoint.clone(),
        _home: home,
        _project: project,
    }
}

/// With 20 seconds of margin on a 38-second deadline, exactly one tool result carries the notice
/// — the first returned inside the margin — and nothing else the conversation holds differs from
/// the same run with no deadline; a margin of `0` sends none.
///
/// The deadline counts from `mur run`'s start, staging included, so the numbers leave a loaded
/// host room to stage (up to about 16 seconds; staging takes about one in CI): the first result
/// comes back before the margin, the 18-second sleep always ends inside it, and the run ends
/// before the deadline. Which result carries the notice is read from the trace's timestamps.
#[test]
fn the_deadline_notice_is_sent_once() {
    if common::skip_without_host_support("the_deadline_notice_is_sent_once") {
        return;
    }
    let with =
        std::thread::spawn(|| notice_run("  deadline_notice_secs: 20\n", &["--deadline", "38"]));
    let without = std::thread::spawn(|| notice_run("  deadline_notice_secs: 20\n", &[]));
    let silent =
        std::thread::spawn(|| notice_run("  deadline_notice_secs: 0\n", &["--deadline", "38"]));
    let (with, without, silent) = (
        with.join().unwrap(),
        without.join().unwrap(),
        silent.join().unwrap(),
    );
    for each in [&with, &without, &silent] {
        assert_eq!(
            each.run.output.status.code(),
            Some(0),
            "{}",
            each.run.context()
        );
    }

    let trace = with.run.trace();
    let deadline_at = first(&trace, "session_start")["deadline"]["at"]
        .as_str()
        .unwrap()
        .to_string();
    let deadline_ms = rfc3339_ms(&deadline_at);
    let tool_calls = events(&trace, "tool_call");
    assert_eq!(tool_calls.len(), 4, "{trace:#?}");

    let mut carrier = None;
    for (n, id) in NOTICE_TOOL_IDS.iter().enumerate() {
        let (_, notice) = split_notice(&raw_tool_result(&with.requests, id));
        if let Some(notice) = notice {
            assert!(carrier.is_none(), "a second tool result carried the notice");
            let left_secs = notice
                .strip_prefix(&format!("{NOTICE_PREFIX}{deadline_at}, in "))
                .and_then(|rest| rest.strip_suffix(" seconds."))
                .and_then(|n| n.parse::<i64>().ok())
                .unwrap_or_else(|| panic!("the notice line is malformed: {notice}"));
            assert!(left_secs <= 20, "{notice}");
            carrier = Some(n);
        }
    }
    let carrier = carrier.expect("one tool result carries the notice");
    let left_at = |n: usize| deadline_ms - ms(tool_calls[n]);
    assert!(
        left_at(carrier) <= 21_000,
        "carried {}ms out",
        left_at(carrier)
    );
    for earlier in 0..carrier {
        assert!(
            left_at(earlier) > 19_000,
            "result {earlier} came back inside the margin ({}ms) without the notice",
            left_at(earlier)
        );
    }
    let notices = events(&trace, "deadline_notice");
    assert_eq!(notices.len(), 1, "{trace:#?}");
    assert_eq!(notices[0]["tool_name"], tool_calls[carrier]["tool_name"]);
    assert_eq!(notices[0]["deadline_at"], deadline_at.as_str());
    assert_eq!(notices[0]["notice_secs"], 20);
    assert_eq!(events(&trace, "session_status").len(), 1);

    // Nothing else was added: the same requests, message for message, as the run with no
    // deadline, and every result but `session-status`'s the same text once the notice is gone.
    assert_eq!(with.requests.len(), without.requests.len());
    for (a, b) in with.requests.iter().zip(&without.requests) {
        assert_eq!(
            a["messages"].as_array().unwrap().len(),
            b["messages"].as_array().unwrap().len()
        );
        // Each run has its own provider, and the system text names its address.
        let own =
            |run: &NoticeRun, part: &Value| part.to_string().replace(&run.endpoint, "<provider>");
        assert_eq!(
            own(&with, &a["system"]),
            own(&without, &b["system"]),
            "the system prompt is unchanged"
        );
        assert_eq!(
            own(&with, &a["tools"]),
            own(&without, &b["tools"]),
            "the tool array is unchanged"
        );
    }
    for id in ["toolu_1", "toolu_2", "toolu_4"] {
        let (text, _) = split_notice(&raw_tool_result(&with.requests, id));
        assert_eq!(text, raw_tool_result(&without.requests, id), "{id}");
    }

    let silent_trace = silent.run.trace();
    assert!(events(&silent_trace, "deadline_notice").is_empty());
    assert_eq!(
        first(&silent_trace, "session_start")["deadline"]["notice_secs"],
        0
    );
    for id in NOTICE_TOOL_IDS {
        assert!(
            !raw_tool_result(&silent.requests, id).contains(NOTICE_PREFIX),
            "a margin of 0 sends no notice"
        );
    }

    // `mur trace show` renders the deadline and each new record on one line.
    let show = Command::cargo_bin("mur")
        .unwrap()
        .args(["trace", "show"])
        .arg(with.run.trace_path())
        .output()
        .unwrap();
    let show = String::from_utf8_lossy(&show.stdout);
    assert!(
        show.contains(&format!(
            "deadline:   {deadline_at}  (38s after mur run started; notice 20s before)"
        )),
        "{show}"
    );
    assert_eq!(
        show.lines()
            .filter(|line| line.starts_with("session_status  "))
            .count(),
        1,
        "{show}"
    );
    assert_eq!(
        show.lines()
            .filter(|line| line.starts_with("deadline_notice  "))
            .count(),
        1,
        "{show}"
    );
}

/// An ungranted capsule with a shell tool runs the same script: its `session-status` call is
/// refused, yet exactly one tool result still carries the deadline notice and one
/// `deadline_notice` record is written — the notice rides whichever result comes back first
/// inside the margin, and the session's deadline does not depend on the tool.
#[test]
fn the_deadline_notice_reaches_a_capsule_without_session_status() {
    if common::skip_without_host_support(
        "the_deadline_notice_reaches_a_capsule_without_session_status",
    ) {
        return;
    }
    let ungranted =
        notice_run_granted("  deadline_notice_secs: 20\n", &["--deadline", "38"], false);
    assert_eq!(
        ungranted.run.output.status.code(),
        Some(0),
        "{}",
        ungranted.run.context()
    );
    let tools = offered_tools(&ungranted.requests);
    assert!(
        tools.iter().all(|tool| tool["name"] != "session-status"),
        "{tools:#?}"
    );
    assert!(
        raw_tool_result(&ungranted.requests, "toolu_3")
            .contains("capabilities.session_status.read"),
        "the call is refused naming the grant"
    );

    let trace = ungranted.run.trace();
    let deadline_at = first(&trace, "session_start")["deadline"]["at"]
        .as_str()
        .unwrap()
        .to_string();
    let carriers: Vec<&str> = NOTICE_TOOL_IDS
        .iter()
        .copied()
        .filter(|id| {
            split_notice(&raw_tool_result(&ungranted.requests, id))
                .1
                .is_some_and(|notice| {
                    notice.starts_with(&format!("{NOTICE_PREFIX}{deadline_at}, in "))
                })
        })
        .collect();
    assert_eq!(carriers.len(), 1, "exactly one result carries the notice");
    let notices = events(&trace, "deadline_notice");
    assert_eq!(notices.len(), 1, "{trace:#?}");
    assert_eq!(notices[0]["deadline_at"], deadline_at.as_str());
    assert_eq!(notices[0]["notice_secs"], 20);
    assert!(events(&trace, "session_status").is_empty(), "{trace:#?}");
}

// ── The deadline ends the session ─────────────────────────────────────────

/// The deadline the ending cases run under: long enough that staging (about a second in CI, with
/// the driver precompiled) is over well before it, so the session is in its first turn when it
/// falls.
const DEADLINE_SECS: u64 = 12;

/// `deadline_reached`, then the wind-down, then `task_end` and `session_end` saying so, and
/// `E-RUN-053`.
///
/// A host loaded enough to spend the whole deadline staging reaches it before the task starts,
/// which ends the session with no task run at all; that is asserted instead.
fn assert_ended_by_the_deadline(run: &Run) {
    assert_ne!(run.output.status.code(), Some(0), "{}", run.context());
    assert!(run.stderr.contains("error[E-RUN-053]"), "{}", run.context());
    assert!(
        run.stdout.contains("status:  deadline_reached"),
        "{}",
        run.context()
    );
    let trace = run.trace();
    let reached = position(&trace, "deadline_reached");
    let session_end = position(&trace, "session_end");
    assert_eq!(session_end, trace.len() - 1, "{trace:#?}");
    assert_eq!(trace[session_end]["exit_status"], "deadline_reached");
    assert_eq!(trace[reached]["deadline_secs"], DEADLINE_SECS);
    if events(&trace, "task_start").is_empty() {
        eprintln!(
            "[measure] staging used the whole {DEADLINE_SECS}s deadline: the session ended before \
             any task, so the in-flight ending was not exercised"
        );
        assert!(reached < session_end, "{trace:#?}");
        return;
    }
    let task_end = position(&trace, "task_end");
    assert!(reached < task_end && task_end < session_end, "{trace:#?}");
    assert!(
        trace[..reached]
            .iter()
            .all(|event| event["event_type"] != "task_canceled"),
        "deadline_reached precedes every cancel: {trace:#?}"
    );
    assert_eq!(trace[task_end]["exit_status"], "deadline_reached");
    assert_eq!(
        trace[reached]["deadline_at"],
        first(&trace, "session_start")["deadline"]["at"]
    );
}

/// A turn whose provider never answers is ended by the deadline. The capsule declares no
/// `session-status` grant: the deadline is the session's, not the tool's.
#[test]
fn the_deadline_ends_an_http_session_in_flight() {
    let home = home_with_driver(common::FIXTURE_DRIVER_MODELS);
    let endpoint = common::never_replying();
    let project = project(&http_manifest(
        &endpoint,
        &Http {
            ungranted: true,
            ..Http::default()
        },
    ));
    let begun = Instant::now();
    let run = run(&home, &project, &["--deadline", &DEADLINE_SECS.to_string()]);
    assert!(
        begun.elapsed() < Duration::from_secs(60),
        "{}",
        run.context()
    );
    assert_ended_by_the_deadline(&run);
}

/// Whether any process on this host is still running `sleep 119`, a duration no other test
/// sleeps for.
fn the_foreground_sleep_is_running() -> bool {
    std::process::Command::new("ps")
        .args(["-eo", "args"])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).contains("sleep 119"))
        .unwrap_or(false)
}

/// A deadline that falls while a foreground shell command runs stops the wait at once: the
/// command is demoted, the task ends `canceled` in the shell, and the session ends with
/// `E-RUN-053` rather than the teardown watchdog's exit 143. The session's end kills the command.
#[test]
fn the_deadline_ends_a_session_in_a_foreground_command() {
    if common::skip_without_host_support("the_deadline_ends_a_session_in_a_foreground_command") {
        return;
    }
    let home = home_with_driver(common::FIXTURE_DRIVER_MODELS);
    let server = common::ScriptedServer::start(vec![
        tool_turn("toolu_1", "sleep", json!({"command": "119"})),
        end_turn(),
    ]);
    let project = project(&http_manifest(
        &server.endpoint,
        &Http {
            sleep: true,
            ..Http::default()
        },
    ));
    let begun = Instant::now();
    let run = run(&home, &project, &["--deadline", &DEADLINE_SECS.to_string()]);
    let took = begun.elapsed();
    assert!(
        took < Duration::from_secs(60),
        "{took:?}\n{}",
        run.context()
    );
    assert_ne!(run.output.status.code(), Some(143), "{}", run.context());
    assert_ended_by_the_deadline(&run);

    let trace = run.trace();
    if events(&trace, "task_start").is_empty() {
        return;
    }
    let canceled = first(&trace, "task_canceled");
    assert_eq!(canceled["phase"], "shell", "{trace:#?}");
    // The teardown watchdog would have killed the command 20 s after the deadline; the wind-down
    // that stops waiting on it takes nowhere near that.
    let wind_down = ms(first(&trace, "session_end")) - ms(first(&trace, "deadline_reached"));
    assert!(wind_down < 10_000, "{wind_down} ms\n{trace:#?}");
    assert!(
        position(&trace, "shell_detached") < position(&trace, "task_canceled"),
        "{trace:#?}"
    );
    let gone_by = Instant::now() + Duration::from_secs(5);
    while the_foreground_sleep_is_running() && Instant::now() < gone_by {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        !the_foreground_sleep_is_running(),
        "the session's end kills the demoted command"
    );
}

/// A harness that never answers is ended by the deadline, and is gone afterwards. The capsule
/// declares no `session-status` grant, so it has no tool and no bridge: the deadline does not
/// depend on either.
#[cfg(unix)]
#[test]
fn the_deadline_ends_a_process_session_and_its_harness() {
    if common::skip_without_host_support("the_deadline_ends_a_process_session_and_its_harness") {
        return;
    }
    let (home, project) = process_project("silent", 0, "", false);
    // The silent harness ignores the interrupt, so the runtime kills it once the interrupt grace
    // is out; a short grace keeps the run from waiting out the real ten seconds for nothing.
    let run = run_with_env(
        &home,
        &project,
        &["--deadline", &DEADLINE_SECS.to_string()],
        &[("MURMUR_DEBUG_INTERRUPT_GRACE_MS", "1000")],
    );
    assert_ended_by_the_deadline(&run);
    if events(&run.trace(), "task_start").is_empty() {
        return;
    }
    // The harness wrote its pid from inside the session's PID namespace, so it is proved gone on
    // the host: nothing runs in its working directory any more.
    common::find_file(&run.workdir(), "harness.pid").expect("the harness wrote its pid");
    common::assert_nothing_runs_in_within(&run.workdir(), Duration::from_secs(5));
}

// ── Inherited deadlines ─────────────────────────────────────────────────────

/// `at` milliseconds since the epoch as RFC 3339 UTC to the second, as `session_start` spells it.
fn rfc3339_of_millis(millis: u64) -> String {
    chrono::DateTime::<chrono::Utc>::from(UNIX_EPOCH + Duration::from_millis(millis))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// The moment `secs` from now (negative: before now) as `--inherited-deadline` takes it.
fn millis_from_now(secs: i64) -> u64 {
    let now = epoch_ms(SystemTime::now());
    u64::try_from(now + secs * 1_000).unwrap()
}

/// An inherited moment earlier than the session's own `--deadline` is the one it runs under, and
/// ends it, at the inherited moment and with the inherited message.
#[test]
fn an_inherited_deadline_earlier_than_its_own_ends_the_session() {
    let home = home_with_driver(common::FIXTURE_DRIVER_MODELS);
    let endpoint = common::never_replying();
    let project = project(&http_manifest(&endpoint, &Http::default()));
    // Twelve seconds out: past staging (about a second in CI) and well short of `--deadline 300`.
    let at = millis_from_now(12);
    let begun = Instant::now();
    let run = run(
        &home,
        &project,
        &["--deadline", "300", "--inherited-deadline", &at.to_string()],
    );
    let took = begun.elapsed();
    assert!(
        took >= Duration::from_secs(8) && took < Duration::from_secs(60),
        "{took:?}: {}",
        run.context()
    );
    assert_eq!(run.output.status.code(), Some(1), "{}", run.context());
    assert!(run.stderr.contains("error[E-RUN-053]"), "{}", run.context());
    assert!(
        run.stderr.contains(&format!(
            "the session reached the deadline it inherited, at {}",
            rfc3339_of_millis(at)
        )),
        "{}",
        run.context()
    );
    assert!(!run.stderr.contains("of 300 seconds"), "{}", run.context());
    let trace = run.trace();
    let deadline = &first(&trace, "session_start")["deadline"];
    assert_eq!(deadline["source"], "inherited", "{deadline}");
    assert_eq!(deadline["at"], rfc3339_of_millis(at), "{deadline}");
    assert!(deadline["secs"].as_u64().unwrap() <= 12, "{deadline}");
    let reached = first(&trace, "deadline_reached");
    assert_eq!(reached["source"], "inherited", "{reached}");
    assert_eq!(reached["deadline_at"], deadline["at"]);
    assert_within(
        ms(reached),
        i64::try_from(at).unwrap(),
        5_000,
        "deadline_reached",
    );
    assert_eq!(
        trace.last().unwrap()["exit_status"],
        "deadline_reached",
        "{trace:#?}"
    );
}

/// The session's own `--deadline`, when earlier than the inherited moment, is the one it runs
/// under, and ends it with the own-deadline message.
#[test]
fn an_own_deadline_earlier_than_the_inherited_one_ends_the_session() {
    let home = home_with_driver(common::FIXTURE_DRIVER_MODELS);
    let endpoint = common::never_replying();
    let project = project(&http_manifest(&endpoint, &Http::default()));
    let at = millis_from_now(600);
    let run = run(
        &home,
        &project,
        &[
            "--deadline",
            &DEADLINE_SECS.to_string(),
            "--inherited-deadline",
            &at.to_string(),
        ],
    );
    assert_ended_by_the_deadline(&run);
    assert!(
        run.stderr.contains(&format!(
            "the session reached its --deadline of {DEADLINE_SECS} seconds"
        )),
        "{}",
        run.context()
    );
    let trace = run.trace();
    let deadline = &first(&trace, "session_start")["deadline"];
    assert_eq!(deadline["source"], "own", "{deadline}");
    assert_eq!(deadline["secs"], DEADLINE_SECS, "{deadline}");
    assert_eq!(first(&trace, "deadline_reached")["source"], "own");
}

/// An inherited moment already past ends the session before any task.
#[test]
fn an_inherited_deadline_already_past_ends_the_session_before_any_task() {
    let home = home_with_driver(common::FIXTURE_DRIVER_MODELS);
    let endpoint = common::never_replying();
    let project = project(&http_manifest(&endpoint, &Http::default()));
    let at = millis_from_now(-10);
    let run = run(&home, &project, &["--inherited-deadline", &at.to_string()]);
    assert_eq!(run.output.status.code(), Some(1), "{}", run.context());
    assert!(run.stderr.contains("error[E-RUN-053]"), "{}", run.context());
    let trace = run.trace();
    assert!(events(&trace, "task_start").is_empty(), "{trace:#?}");
    let deadline = &first(&trace, "session_start")["deadline"];
    assert_eq!(deadline["source"], "inherited", "{deadline}");
    assert_eq!(deadline["secs"], 0, "{deadline}");
    assert_eq!(deadline["at"], rfc3339_of_millis(at), "{deadline}");
    assert_eq!(first(&trace, "deadline_reached")["source"], "inherited");
    assert_eq!(trace.last().unwrap()["exit_status"], "deadline_reached");
}

// ── Validation ────────────────────────────────────────────────────────────

fn refused(home: &TempDir, args: &[&str]) -> String {
    let output = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .args(args)
        .output()
        .unwrap();
    assert_ne!(output.status.code(), Some(0), "{args:?} must be refused");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Refused by argument parsing, with exit 2, before anything starts.
fn refused_by_clap(home: &TempDir, args: &[&str]) -> String {
    let output = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .args(args)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(2), "{args:?}: {stderr}");
    stderr
}

/// `--deadline` takes a whole number of seconds from 1 to ten years and needs an agent capsule,
/// under `--roster` as on its own. The hidden `--inherited-deadline` takes a whole number of
/// milliseconds, is no `--roster` flag, and is not in `--help`.
#[test]
fn deadline_arguments_are_validated() {
    let home = home_with_driver(common::FIXTURE_DRIVER_MODELS);
    let agent = project(&http_manifest("http://127.0.0.1:9", &Http::default()));
    let manifest = agent.manifest.to_str().unwrap();
    for bad in [
        "0",
        "1.5",
        "soon",
        "-3",
        "315360001",
        "18446744073709551615",
    ] {
        let stderr = refused(
            &home,
            &[
                "run",
                "--manifest",
                manifest,
                "--task",
                TASK,
                &format!("--deadline={bad}"),
            ],
        );
        assert!(stderr.contains("--deadline"), "{bad}: {stderr}");
    }
    assert!(!agent.dir.path().join("workdir").exists());

    let script = project("name: script\nversion: 0.1.0\nartifacts: []\n");
    let stderr = refused(
        &home,
        &[
            "run",
            "--manifest",
            script.manifest.to_str().unwrap(),
            "--deadline",
            "30",
        ],
    );
    assert!(stderr.contains("error[E-IO-003]"), "{stderr}");
    assert!(stderr.contains(DEADLINE_REFUSAL), "{stderr}");
    assert!(
        stderr.contains("hint: add an inference: block to murmur.yaml, or drop --deadline"),
        "{stderr}"
    );

    let roster_dir = TempDir::new().unwrap();
    let roster = roster_dir.path().join("roster.yaml");
    let roster = roster.to_str().unwrap();
    for bad in ["0", "315360001"] {
        let stderr = refused_by_clap(&home, &["run", "--roster", roster, "--deadline", bad]);
        assert!(stderr.contains("--deadline"), "{bad}: {stderr}");
    }
    let stderr = refused_by_clap(
        &home,
        &["run", "--roster", roster, "--inherited-deadline", "1"],
    );
    assert!(stderr.contains("cannot be used with"), "{stderr}");
    let stderr = refused_by_clap(
        &home,
        &[
            "run",
            "--manifest",
            manifest,
            "--task",
            TASK,
            "--inherited-deadline",
            "abc",
        ],
    );
    assert!(stderr.contains("--inherited-deadline"), "{stderr}");
    assert!(!roster_dir.path().join(".murmur").exists());
    assert!(!agent.dir.path().join("workdir").exists());

    let help = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .args(["run", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    let help = String::from_utf8_lossy(&help.stdout);
    assert!(help.contains("--deadline"), "{help}");
    assert!(!help.contains("inherited-deadline"), "{help}");
}

// ── --deadline under --capsule ────────────────────────────────────────────

const DEADLINE_REFUSAL: &str =
    "--deadline requires an agent capsule: this manifest has no inference: block";
const PROBE: &str = "local/probe";
const PROBE_VERSION: &str = "0.1.0";

/// Publishes the script capsule `local/probe@0.1.0` into `<dir>/.murmur/artifacts`. It has no
/// component: the deadline check runs before one is extracted.
fn publish_probe(dir: &Path, manifest_body: &str) {
    common::publish_to_store(
        &dir.join(".murmur").join("artifacts"),
        PROBE,
        PROBE_VERSION,
        "capsule",
        manifest_body,
        None,
    );
}

/// `mur run --capsule local/probe --capsule-version 0.1.0 --deadline 30` plus `extra`, from `cwd`
/// under `home`, refused; its stderr. A resolved script capsule is refused with `E-IO-003` and an
/// unresolved one with `E-RUN-008`, so the code says which stores resolution searched.
fn capsule_deadline_refusal(home: &TempDir, cwd: &Path, extra: &[&str]) -> String {
    let output = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .current_dir(cwd)
        .args([
            "run",
            "--capsule",
            PROBE,
            "--capsule-version",
            PROBE_VERSION,
            "--deadline",
            "30",
            "--no-env-file",
        ])
        .args(extra)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(1), "{extra:?}: {stderr}");
    stderr
}

fn assert_resolved(stderr: &str) {
    assert!(stderr.contains("error[E-IO-003]"), "{stderr}");
    assert!(stderr.contains(DEADLINE_REFUSAL), "{stderr}");
}

fn assert_not_installed(stderr: &str) {
    assert!(stderr.contains("error[E-RUN-008]"), "{stderr}");
    assert!(
        stderr.contains("capsule 'local/probe@0.1.0' is not installed"),
        "{stderr}"
    );
}

/// An installed capsule is resolved from `<workdir>/.murmur/artifacts`, whatever the current
/// directory. On one with no `inference:` block `--deadline` is refused with the manifest form's
/// code and message, a hint naming the capsule rather than a murmur.yaml, and nothing staged.
#[test]
fn an_installed_script_capsule_refuses_a_deadline_from_the_workdir_store() {
    let home = TempDir::new().unwrap();
    let workdir = TempDir::new().unwrap();
    let elsewhere = TempDir::new().unwrap();
    publish_probe(workdir.path(), "artifacts: []\n");

    let stderr = capsule_deadline_refusal(
        &home,
        elsewhere.path(),
        &["--workdir", workdir.path().to_str().unwrap()],
    );
    assert_resolved(&stderr);
    let hint = stderr
        .lines()
        .find(|line| line.trim_start().starts_with("hint:"))
        .unwrap_or_else(|| panic!("no hint line: {stderr}"));
    assert_eq!(
        hint.trim(),
        "hint: local/probe@0.1.0 is a script capsule, which takes no deadline; drop --deadline",
        "{stderr}"
    );
    assert!(!stderr.contains("murmur.yaml"), "{stderr}");

    let entries: Vec<_> = fs::read_dir(workdir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, [".murmur"], "{entries:?}");
    let groups: Vec<_> = fs::read_dir(common::records_root(home.path()))
        .map(|entries| entries.map(|entry| entry.unwrap().path()).collect())
        .unwrap_or_default();
    assert!(groups.is_empty(), "{groups:?}");
    let trace = common::find_file(&home.path().join(".murmur"), "trace.jsonl");
    assert_eq!(trace, None);
    assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
}

/// Without `--workdir` the current directory's `.murmur/artifacts` is the project store.
#[test]
fn an_installed_capsule_resolves_from_the_current_directory_without_a_workdir() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let elsewhere = TempDir::new().unwrap();
    publish_probe(project.path(), "artifacts: []\n");

    assert_resolved(&capsule_deadline_refusal(&home, project.path(), &[]));
    assert_not_installed(&capsule_deadline_refusal(&home, elsewhere.path(), &[]));
}

/// A capsule missing from the project store resolves from the global store `~/.murmur/artifacts`;
/// one in both resolves from the project store.
#[test]
fn an_installed_capsule_falls_back_to_the_global_store_behind_the_project_store() {
    let home = TempDir::new().unwrap();
    let empty = TempDir::new().unwrap();
    publish_probe(home.path(), "artifacts: []\n");
    assert_resolved(&capsule_deadline_refusal(&home, empty.path(), &[]));

    // The global copy's manifest does not parse, so resolving it fails before the deadline check.
    let home = TempDir::new().unwrap();
    publish_probe(home.path(), "artifacts: 7\n");
    let global_only = capsule_deadline_refusal(&home, empty.path(), &[]);
    assert!(global_only.contains("error[E-MAN-002]"), "{global_only}");

    let project = TempDir::new().unwrap();
    publish_probe(project.path(), "artifacts: []\n");
    assert_resolved(&capsule_deadline_refusal(
        &home,
        empty.path(),
        &["--workdir", project.path().to_str().unwrap()],
    ));
}

/// The hidden `--store-root`, which `mur run --roster` passes every peer, names the store
/// directory in place of `--workdir`; a relative one is taken against the current directory.
#[test]
fn the_store_root_replaces_the_workdir_as_the_store_directory() {
    let home = TempDir::new().unwrap();
    let cwd = TempDir::new().unwrap();
    let store_root = cwd.path().join("store-root");
    let workdir = cwd.path().join("workdir");
    fs::create_dir_all(&store_root).unwrap();
    fs::create_dir_all(&workdir).unwrap();
    let flags = [
        "--store-root",
        "store-root",
        "--workdir",
        workdir.to_str().unwrap(),
    ];

    publish_probe(&store_root, "artifacts: []\n");
    assert_resolved(&capsule_deadline_refusal(&home, cwd.path(), &flags));

    fs::remove_dir_all(store_root.join(".murmur")).unwrap();
    publish_probe(&workdir, "artifacts: []\n");
    assert_not_installed(&capsule_deadline_refusal(&home, cwd.path(), &flags));
}

/// Only the launch that owns its process enforces a deadline; `launch_session` refuses a session
/// staged with one before anything runs.
#[test]
fn launch_session_refuses_a_staged_deadline() {
    let home = home_with_driver(common::FIXTURE_DRIVER_MODELS);
    let agent = project(&http_manifest("http://127.0.0.1:9", &Http::default()));
    let staged = common::stage_agent_session_with_deadline(
        &home,
        agent.dir.path(),
        &agent.manifest,
        capsule_runtime::session_status::SessionDeadline::after(
            Instant::now(),
            SystemTime::now(),
            30,
        ),
    );
    let refused = capsule_runtime::launch_session(staged, |_| {}).unwrap_err();
    assert!(
        matches!(
            refused,
            capsule_runtime::RuntimeError::SessionDeadlineUnenforceable { .. }
        ),
        "{refused:?}"
    );
}
