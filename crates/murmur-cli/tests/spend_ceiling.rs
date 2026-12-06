//! Spend ceilings: a driver call that would cross `inference.max_session_tokens` or
//! `spend.machine_tokens_per_day` is refused before it reaches the provider.
//!
//! Driven against a scripted provider the real anthropic driver reaches through the inference
//! gateway, so every "nothing was sent" assertion is a count of requests that crossed a socket.
//! Ceilings are derived from a control run's own trace rather than hard-coded, because the
//! runtime's token counts move with the system prompt and the tool inventory.
//!
//! The `transport: process` cases at the end are the exception on both counts: nothing there
//! crosses a socket the runtime can see, and the numbers are the fake harness's own fixed
//! reports rather than a measurement, so their ceilings are written down.

#[path = "common/mod.rs"]
mod common;

use std::{
    collections::HashSet,
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use assert_cmd::Command;
use capsule_runtime::{
    capability_policy_from_runtime_manifest, launch_session, stage_session, AfterTask,
    ArtifactRequest, LifecycleConfig, StageRequest, TaskAcceptance,
};
use murmur_artifact::{load_runtime_manifest, ArtifactRuntime, ContainmentClass, LocalRegistry};
use serde_json::{json, Value};
use tempfile::TempDir;

const DRIVER: &str = "local/murmur-driver-anthropic";
const DRIVER_VERSION: &str = "0.1.0";
/// `inference.max_tokens` in every manifest here, so each agent turn reserves exactly this much
/// output.
const MAX_OUTPUT: u64 = 1_000;
const MACHINE_KEY: &str = "spend.machine_tokens_per_day";

// ── Scripted provider responses ───────────────────────────────────────────────
//
// These report no `usage`, so the meter charges each call the runtime's own counts, the same
// numbers its `inference` line records. [`with_usage`] makes one that reports.

fn end_turn(id: &str, text: &str) -> String {
    json!({
        "id": id,
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": [{"type": "text", "text": text}],
        "stop_reason": "end_turn"
    })
    .to_string()
}

/// A turn that asks for a tool the capsule does not have, so the loop takes a second turn.
fn tool_call(id: &str) -> String {
    json!({
        "id": id,
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": [{"type": "tool_use", "id": "toolu_spend", "name": "no-such-tool", "input": {}}],
        "stop_reason": "tool_use"
    })
    .to_string()
}

/// `response` reporting the anthropic `usage` block `usage`.
fn with_usage(response: String, usage: Value) -> String {
    let mut response: Value = serde_json::from_str(&response).unwrap();
    response["usage"] = usage;
    response.to_string()
}

fn two_turns() -> Vec<String> {
    vec![tool_call("msg_1"), end_turn("msg_2", "done")]
}

// ── Homes, projects and runs ──────────────────────────────────────────────────

/// A scratch `HOME` with the driver published into it.
fn home_with_driver() -> TempDir {
    let home = TempDir::new().unwrap();
    let artifacts = TempDir::new().unwrap();
    let artifact = common::create_driver_artifact(
        artifacts.path(),
        DRIVER,
        DRIVER_VERSION,
        &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
    );
    common::publish_local(&home, &artifact).success();
    home
}

/// `mur config` with `HOME` and the working directory at `home`.
fn mur_config(home: &TempDir, args: &[&str]) -> std::process::Output {
    Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .current_dir(home.path())
        .arg("config")
        .args(args)
        .output()
        .unwrap()
}

/// Put `spend.machine_tokens_per_day: ceiling` in `home`'s global config with
/// `mur config set -g`.
fn set_machine_ceiling(home: &TempDir, ceiling: u64) {
    let output = mur_config(home, &["set", "-g", MACHINE_KEY, &ceiling.to_string()]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn http_manifest(name: &str, endpoint: &str, inference_extra: &str) -> String {
    format!(
        "name: {name}\nversion: 0.1.0\nartifacts:\n  - name: {DRIVER}\n    version: \
         {DRIVER_VERSION}\n    runtime: driver\n    gateway:\n      endpoint: {endpoint}\n      \
         api_key: test-key\ninference:\n  transport: http\n  model: test-model\n  max_tokens: \
         {MAX_OUTPUT}\n\
         {inference_extra}  driver:\n    artifact: {DRIVER}\n"
    )
}

fn session_ceiling(ceiling: u64) -> String {
    format!("  max_session_tokens: {ceiling}\n")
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

fn mur(home: &TempDir, project: &Project) -> Command {
    let mut command = Command::cargo_bin("mur").unwrap();
    command
        .env("HOME", home.path())
        .current_dir(project.dir.path());
    command
}

struct Run {
    output: std::process::Output,
    stdout: String,
    stderr: String,
}

impl Run {
    fn of(output: std::process::Output) -> Self {
        Self {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            output,
        }
    }

    fn workdir(&self) -> PathBuf {
        common::parse_workdir_from_stdout(&self.stdout)
    }

    fn result(&self) -> String {
        let records = common::parse_records_from_stdout(&self.stdout);
        fs::read_to_string(records.join("out/result.txt")).unwrap_or_else(|err| {
            panic!(
                "no out/result.txt ({err}); stdout:\n{}\nstderr:\n{}",
                self.stdout, self.stderr
            )
        })
    }

    fn trace(&self) -> Vec<Value> {
        read_trace(&common::parse_records_from_stdout(&self.stdout).join("trace.jsonl"))
    }

    fn warning_lines(&self, code: &str) -> Vec<&str> {
        self.stderr
            .lines()
            .filter(|line| line.contains(&format!("warning[{code}]")))
            .collect()
    }
}

fn run_task(home: &TempDir, project: &Project) -> Run {
    run_task_with(home, project, "Say hello.", &[])
}

fn run_task_with(home: &TempDir, project: &Project, task: &str, extra: &[&str]) -> Run {
    Run::of(
        mur(home, project)
            .args([
                "run",
                "--manifest",
                project.manifest.to_str().unwrap(),
                "--task",
                task,
                "--verbose",
            ])
            .args(extra)
            .output()
            .unwrap(),
    )
}

/// [`run_task`] on a queue capsule that exits after its task: the lifecycle `mur run --task`
/// launches when a caller wants the task's own outcome to be the launch's.
fn run_task_queue_exit(home: &TempDir, project: &Project) -> Run {
    Run::of(
        mur(home, project)
            .env("MURMUR_A2A_TIMEOUT_SECS", "1")
            .args([
                "run",
                "--manifest",
                project.manifest.to_str().unwrap(),
                "--task",
                "Say hello.",
                "--lifecycle-task-acceptance",
                "queue",
                "--lifecycle-after-task",
                "exit",
                "--verbose",
            ])
            .output()
            .unwrap(),
    )
}

/// `run` exited non-zero, printing `status:  <exit_status>` and one `E-RUN-040` naming it.
fn assert_task_ended(run: &Run, exit_status: &str) {
    assert_eq!(
        run.output.status.code(),
        Some(1),
        "stdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    let status: Vec<_> = run
        .stdout
        .lines()
        .filter(|line| line.starts_with("status:"))
        .collect();
    assert_eq!(
        status,
        [format!("status:  {exit_status}")],
        "{}",
        run.stdout
    );
    let errors: Vec<_> = run
        .stderr
        .lines()
        .filter(|line| line.contains("error[E-RUN-040]"))
        .collect();
    assert_eq!(errors.len(), 1, "{}", run.stderr);
    assert!(
        errors[0].contains(&format!("the task ended {exit_status}: ")),
        "{}",
        errors[0]
    );
}

fn read_trace(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("every trace line is valid JSON"))
        .collect()
}

fn events<'a>(trace: &'a [Value], event_type: &str) -> Vec<&'a Value> {
    trace
        .iter()
        .filter(|event| event["event_type"] == event_type)
        .collect()
}

fn tokens(inference: &Value) -> (u64, u64) {
    (
        inference["input_tokens"].as_u64().unwrap(),
        inference["output_tokens"].as_u64().unwrap(),
    )
}

/// The agent loop's own `inference` lines — a hook's carries `origin`.
fn agent_turns(trace: &[Value]) -> Vec<(u64, u64)> {
    events(trace, "inference")
        .into_iter()
        .filter(|event| event.get("origin").is_none())
        .map(tokens)
        .collect()
}

/// Every `inference` line's `input_tokens + output_tokens`, agent and hook alike.
fn trace_token_sum(trace: &[Value]) -> u64 {
    events(trace, "inference")
        .into_iter()
        .map(|event| {
            let (input, output) = tokens(event);
            input + output
        })
        .sum()
}

fn exit_status(trace: &[Value], event_type: &str) -> String {
    events(trace, event_type)
        .last()
        .unwrap_or_else(|| panic!("no {event_type} line"))["exit_status"]
        .as_str()
        .unwrap()
        .to_string()
}

/// A ceiling the first call fits under and the second call does not: the first turn's input plus
/// its reserved output, plus half the first input as slack for the few tokens a fresh context id
/// moves the count by. The second turn's input alone exceeds that slack.
fn ceiling_between_first_and_second_call(first_input: u64) -> u64 {
    first_input + MAX_OUTPUT + first_input / 2
}

// ── The machine ceiling through `mur config` ──────────────────────────────────

/// `mur config set -g` writes the machine ceiling and `mur config get -g` reads it back; a value
/// that is no positive whole number, a key edited by hand and an unknown key are each refused and
/// leave the file as it was.
#[test]
fn machine_ceiling_is_set_and_read_through_mur_config() {
    let home = TempDir::new().unwrap();
    let config = home.path().join(".murmur").join("config.yaml");
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();

    let set = mur_config(&home, &["set", "-g", MACHINE_KEY, "20000000"]);
    assert!(set.status.success(), "{}", text(&set.stderr));
    assert_eq!(
        text(&set.stdout),
        "Set spend.machine_tokens_per_day in ~/.murmur/config.yaml\n"
    );
    let written = fs::read(&config).unwrap();
    assert_eq!(
        fs::metadata(&config).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let get = |home: &TempDir| mur_config(home, &["get", "-g", MACHINE_KEY]);
    let read = get(&home);
    assert!(read.status.success(), "{}", text(&read.stderr));
    assert_eq!(text(&read.stdout), "20000000\n");

    for value in ["abc", "0", "-5"] {
        let refused = mur_config(&home, &["set", "-g", MACHINE_KEY, value]);
        assert!(!refused.status.success(), "{value}");
        let stderr = text(&refused.stderr);
        assert!(stderr.contains("E-CFG-006"), "{value}: {stderr}");
        assert!(stderr.contains(MACHINE_KEY), "{value}: {stderr}");
        assert!(stderr.contains(&format!("'{value}'")), "{value}: {stderr}");
        assert_eq!(fs::read(&config).unwrap(), written, "{value}");
        assert_eq!(text(&get(&home).stdout), "20000000\n");
    }

    let refused = mur_config(&home, &["set", "-g", "host_paths", "x"]);
    assert!(!refused.status.success());
    let stderr = text(&refused.stderr);
    assert!(stderr.contains("E-CFG-002"), "{stderr}");
    assert!(stderr.contains("edit ~/.murmur/config.yaml"), "{stderr}");
    assert_eq!(fs::read(&config).unwrap(), written);

    let refused = mur_config(&home, &["set", "-g", "nonsense.field", "x"]);
    assert!(!refused.status.success());
    let stderr = text(&refused.stderr);
    assert!(stderr.contains("E-CFG-002"), "{stderr}");
    assert!(stderr.contains("supported keys: "), "{stderr}");
    assert!(stderr.contains(MACHINE_KEY), "{stderr}");
    assert_eq!(fs::read(&config).unwrap(), written);

    let unset = TempDir::new().unwrap();
    let read = get(&unset);
    assert!(read.status.success(), "{}", text(&read.stderr));
    assert_eq!(text(&read.stdout), "");
    assert_eq!(
        text(&read.stderr),
        "spend.machine_tokens_per_day is not set in ~/.murmur/config.yaml\n"
    );
    assert!(!unset.path().join(".murmur").exists());
}

// ── S1–S3: the session ceiling ────────────────────────────────────────────────

#[test]
fn session_ceiling_not_reached() {
    println!("S1 session_ceiling_not_reached");
    let home = home_with_driver();
    let server = common::ScriptedServer::start(two_turns());
    let project = project(&http_manifest(
        "spend-capsule",
        &server.endpoint,
        &session_ceiling(1_000_000),
    ));
    let run = run_task(&home, &project);
    let trace = run.trace();

    assert_eq!(exit_status(&trace, "session_end"), "ok", "{}", run.stderr);
    assert_eq!(server.requests().len(), 2);
    assert!(events(&trace, "spend_ceiling_reached").is_empty());
    let start = events(&trace, "session_start")[0];
    assert_eq!(start["max_session_tokens"], json!(1_000_000));
    assert_eq!(start["machine_tokens_per_day"], Value::Null);
    assert!(!home.path().join(".murmur/spend").exists());
    println!("upstream requests: {}", server.requests().len());
}

#[test]
fn session_ceiling_stops_the_task() {
    println!("S2 session_ceiling_stops_the_task");
    let home = home_with_driver();

    let control_server = common::ScriptedServer::start(two_turns());
    // Bound, not passed inline: the project directory holds the work folder whose records group
    // the trace is read from, and a temporary would delete it before the assertions run.
    let control_project = project(&http_manifest(
        "spend-capsule",
        &control_server.endpoint,
        &session_ceiling(1_000_000),
    ));
    let control = run_task(&home, &control_project);
    let control_turns = agent_turns(&control.trace());
    assert_eq!(control_turns.len(), 2, "{}", control.stderr);
    let (first_input, first_output) = control_turns[0];
    let (second_input, _) = control_turns[1];
    let ceiling = ceiling_between_first_and_second_call(first_input);
    assert!(ceiling >= first_input + MAX_OUTPUT);
    assert!(ceiling < first_input + first_output + second_input + MAX_OUTPUT);
    println!("control turns {control_turns:?}; ceiling {ceiling}");

    let server = common::ScriptedServer::start(two_turns());
    let stopped_project = project(&http_manifest(
        "spend-capsule",
        &server.endpoint,
        &session_ceiling(ceiling),
    ));
    let run = run_task_queue_exit(&home, &stopped_project);
    let trace = run.trace();
    let requests = server.requests().len();
    println!("upstream requests: {requests}");
    assert_eq!(requests, 1, "{}", run.stderr);

    let turns = agent_turns(&trace);
    assert_eq!(turns.len(), 1);
    let refusals = events(&trace, "spend_ceiling_reached");
    assert_eq!(refusals.len(), 1);
    let refusal = refusals[0];
    println!("refusal line: {refusal}");
    assert_eq!(refusal["limit"], "session");
    assert_eq!(refusal["ceiling"], json!(ceiling));
    let used = refusal["used"].as_u64().unwrap();
    assert_eq!(used, turns[0].0 + turns[0].1);
    assert!(refusal["requested"].as_u64().unwrap() > ceiling - used);
    assert!(refusal.get("origin").is_none());

    assert_eq!(exit_status(&trace, "task_end"), "spend_ceiling_reached");
    assert_eq!(exit_status(&trace, "session_end"), "spend_ceiling_reached");
    println!("task_end line: {}", events(&trace, "task_end")[0]);
    println!("session_end line: {}", events(&trace, "session_end")[0]);

    let result = run.result();
    println!("result: {result}");
    assert!(
        result.starts_with(&format!(
            "stopped: spend ceiling reached: inference.max_session_tokens is {ceiling}"
        )),
        "{result}"
    );
    assert!(result.contains("retrying will not get past it"), "{result}");
    for provider_error in [
        "driver invocation failed",
        "inference driver returned an error",
        "HttpRequestDenied",
    ] {
        assert!(!result.contains(provider_error), "{result}");
        assert!(!run.stderr.contains(provider_error), "{}", run.stderr);
    }
    assert!(trace_token_sum(&trace) <= ceiling);
    assert_task_ended(&run, "spend_ceiling_reached");
    assert!(
        events(&trace, "task_failed").is_empty(),
        "a spend stop has its own record"
    );
}

#[test]
fn ceiling_below_first_call_sends_nothing() {
    println!("S3 ceiling_below_first_call_sends_nothing");
    let home = home_with_driver();
    let server = common::ScriptedServer::start(two_turns());
    let tiny_project = project(&http_manifest(
        "spend-capsule",
        &server.endpoint,
        &session_ceiling(10),
    ));
    let run = run_task(&home, &tiny_project);
    let trace = run.trace();
    assert_eq!(server.requests().len(), 0, "{}", run.stderr);
    assert!(events(&trace, "inference").is_empty());
    let refusals = events(&trace, "spend_ceiling_reached");
    assert_eq!(refusals.len(), 1);
    assert_eq!(refusals[0]["used"], json!(0));
    assert_eq!(exit_status(&trace, "session_end"), "spend_ceiling_reached");
    println!("upstream requests: 0; refusal line: {}", refusals[0]);
}

// ── Estimates measured before the send and alongside the call ────────────────

/// The context id every run in an estimate comparison passes, so the prompt-cache key, and the
/// count of the payload carrying it, is the same in each.
const ESTIMATE_CONTEXT: &str = "ctx-estimates";

/// Keys a trace line carries that differ from run to run whatever the estimate: clocks, durations,
/// the ids each launch mints, and `prev_hash`, which hashes the line before with all of those.
const VOLATILE_KEYS: &[&str] = &[
    "prev_hash",
    "ts",
    "timestamp",
    "duration_ms",
    "inference_duration_ms",
    "session_id",
    "task_id",
    "context_id",
    "event_id",
    "parent_id",
    "message_ids",
    "port",
];

/// `line` without [`VOLATILE_KEYS`] or any other `*_ms` key, at any depth.
fn without_volatile_keys(line: &Value) -> Value {
    match line {
        Value::Object(members) => Value::Object(
            members
                .iter()
                .filter(|(key, _)| !VOLATILE_KEYS.contains(&key.as_str()) && !key.ends_with("_ms"))
                .map(|(key, value)| (key.clone(), without_volatile_keys(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(without_volatile_keys).collect()),
        other => other.clone(),
    }
}

/// Every line that carries a token count, normalized. `max_session_tokens` and
/// `machine_tokens_per_day` are the ceilings the run was given, not counts, so they neither select
/// a line nor stay on one.
fn token_lines(trace: &[Value]) -> Vec<Value> {
    trace
        .iter()
        .filter_map(|line| {
            let mut line = without_volatile_keys(line);
            let members = line.as_object_mut()?;
            members.remove("max_session_tokens");
            members.remove("machine_tokens_per_day");
            members
                .keys()
                .any(|key| key.contains("tokens"))
                .then_some(line)
        })
        .collect()
}

/// One run of `responses` per entry of `machine_ceilings`, each in a fresh home with that
/// `spend.machine_tokens_per_day`, against one shared server, in one shared project directory and
/// under [`ESTIMATE_CONTEXT`]. Returns each run's trace, after asserting the provider received the
/// same requests in every run.
///
/// The ceiling is the machine one because `inference.max_session_tokens` is stated in the system
/// prompt, so a session ceiling changes the request itself.
fn estimate_runs(
    responses: impl Fn() -> Vec<String>,
    task: &str,
    machine_ceilings: &[Option<u64>],
) -> Vec<Vec<Value>> {
    let server =
        common::ScriptedServer::start(machine_ceilings.iter().flat_map(|_| responses()).collect());
    let project = project(&http_manifest("spend-capsule", &server.endpoint, ""));
    let mut traces = Vec::new();
    let mut requests_seen = 0;
    let mut requests_of_runs: Vec<Vec<String>> = Vec::new();
    for &machine_ceiling in machine_ceilings {
        let home = home_with_driver();
        if let Some(ceiling) = machine_ceiling {
            set_machine_ceiling(&home, ceiling);
        }
        let run = run_task_with(&home, &project, task, &["--context", ESTIMATE_CONTEXT]);
        let trace = run.trace();
        assert_eq!(exit_status(&trace, "session_end"), "ok", "{}", run.stderr);
        assert_eq!(
            events(&trace, "session_start")[0]["machine_tokens_per_day"],
            json!(machine_ceiling)
        );
        let requests = server.requests();
        requests_of_runs.push(
            requests[requests_seen..]
                .iter()
                .map(Value::to_string)
                .collect(),
        );
        requests_seen = requests.len();
        traces.push(trace);
    }
    for requests in &requests_of_runs[1..] {
        assert_eq!(
            requests, &requests_of_runs[0],
            "the provider must receive the same requests in every run"
        );
    }
    traces
}

/// Without a ceiling each request is counted alongside the call; under one it is counted before
/// the send. Either way the provider receives the same requests and every record carries the same
/// numbers.
#[test]
fn estimates_counted_alongside_the_call_match_those_counted_before_the_send() {
    let traces = estimate_runs(two_turns, "Say hello.", &[None, Some(1_000_000)]);
    let (alongside, before) = (&traces[0], &traces[1]);

    let turns = agent_turns(alongside);
    assert_eq!(turns.len(), 2);
    assert!(turns.iter().all(|&(input, output)| input > 0 && output > 0));
    assert_eq!(turns, agent_turns(before));
    assert_eq!(token_lines(alongside), token_lines(before));
    println!("agent turns (input, output): {turns:?}");
}

// ── S4: a latched session refuses the next task ───────────────────────────────

/// A scratch `$HOME` for the in-process launches below. Set once for the whole binary: the
/// subprocess cases above pass their own `HOME` explicitly.
fn scratch_home() {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        let dir = tempfile::tempdir().expect("a scratch home");
        let path = dir.path().to_path_buf();
        std::mem::forget(dir);
        std::env::set_var("HOME", &path);
        path
    });
}

fn stage_queue_capsule(home: &TempDir, manifest_path: &Path) -> capsule_runtime::StagedSession {
    let runtime_manifest = load_runtime_manifest(manifest_path).unwrap();
    let mut requested_artifacts = Vec::new();
    for artifact in &runtime_manifest.artifacts {
        assert!(matches!(artifact.runtime, ArtifactRuntime::Driver));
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
    stage_session(
        std::sync::Arc::new(LocalRegistry::new(
            home.path().join(".murmur").join("artifacts"),
        )),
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
            allowlisted_tools: HashSet::new(),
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
            lifecycle: Some(LifecycleConfig {
                task_acceptance: TaskAcceptance::Queue,
                after_task: AfterTask::Sleep,
                queue_depth: 8,
                ..Default::default()
            }),
            lifecycle_override: None,
            trace: None,
            workdir: None,
            bind_addr: "127.0.0.1".to_string(),
            internal_port: None,
            declared_containment_floor: ContainmentClass::Advisory,
            exports: None,
            control: None,
            door_authentication: None,
            spawn_grant: None,
            machine_tokens_per_day: None,
            formation_id: None,
            formation_member: None,
        },
    )
    .unwrap()
}

/// Launch on a background thread; returns the door address and the trace path.
fn launch(staged: capsule_runtime::StagedSession) -> (String, PathBuf) {
    let trace_path = staged.records_dir.join("trace.jsonl");
    let (url_tx, url_rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let _ = launch_session(staged, move |url| {
            let _ = url_tx.send(url.to_string());
        });
    });
    let url = url_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("timed out waiting for the capsule URL");
    (url, trace_path)
}

fn http_post_json(addr: &str, body: &str) -> Value {
    let stream = TcpStream::connect(addr).expect("should connect");
    stream.set_read_timeout(Some(Duration::from_secs(30))).ok();
    let mut writer = &stream;
    let request = format!(
        "POST / HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nA2A-Version: 1.0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    writer.write_all(request.as_bytes()).unwrap();
    writer.flush().unwrap();
    let mut reader = BufReader::new(&stream);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
            break;
        }
    }
    let mut response_body = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        response_body.push_str(&line);
    }
    serde_json::from_str(&response_body).unwrap_or_else(|_| json!({"_raw": response_body}))
}

fn send_message(addr: &str, message_id: &str, text: &str) -> Value {
    http_post_json(
        addr,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "SendMessage",
            "params": {"configuration": {"returnImmediately": true}, "message": {
                "messageId": message_id,
                "role": "ROLE_USER",
                "parts": [{"text": text, "mediaType": "text/plain"}]
            }}
        })
        .to_string(),
    )
}

/// Send `text` over `SendStreamingMessage` and read the connection to its end, returning the
/// `statusUpdate` it ended on: its task's terminal status.
fn stream_message(addr: &str, message_id: &str, text: &str) -> Value {
    let params = json!({"message": {
        "messageId": message_id,
        "role": "ROLE_USER",
        "parts": [{"text": text, "mediaType": "text/plain"}]
    }});
    let (_, events) = common::stream::stream_message(addr, None, params, false);
    let last = events.last().expect("the stream carried events");
    assert!(last.is_terminal_status(), "{events:?}");
    last.result()["statusUpdate"].clone()
}

fn wait_for_trace(path: &Path, what: &str, predicate: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let trace = read_trace(path);
        if predicate(&trace) {
            return trace;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn in_process_project(endpoint: &str, ceiling: u64) -> PathBuf {
    let dir = TempDir::new().unwrap();
    let manifest = dir.path().join("murmur.yaml");
    fs::write(
        &manifest,
        http_manifest("spend-queue", endpoint, &session_ceiling(ceiling)),
    )
    .unwrap();
    dir.keep().join("murmur.yaml")
}

#[test]
fn latched_session_refuses_the_next_task() {
    println!("S4 latched_session_refuses_the_next_task");
    scratch_home();
    let home = home_with_driver();

    // Control: the same capsule and the same task text, with room for both turns.
    let control_server = common::ScriptedServer::start(two_turns());
    let (control_url, control_trace) = launch(stage_queue_capsule(
        &home,
        &in_process_project(&control_server.endpoint, 1_000_000),
    ));
    send_message(&control_url, "msg-control", "go");
    let trace = wait_for_trace(&control_trace, "the control task_end", |trace| {
        !events(trace, "task_end").is_empty()
    });
    let first_input = agent_turns(&trace)[0].0;
    let ceiling = ceiling_between_first_and_second_call(first_input);

    let server = common::ScriptedServer::start(vec![
        tool_call("msg_1"),
        end_turn("msg_2", "never asked for"),
        end_turn("msg_3", "never asked for"),
    ]);
    let (url, trace_path) = launch(stage_queue_capsule(
        &home,
        &in_process_project(&server.endpoint, ceiling),
    ));

    send_message(&url, "msg-1", "go");
    let trace = wait_for_trace(&trace_path, "the first task_end", |trace| {
        !events(trace, "task_end").is_empty()
    });
    assert_eq!(server.requests().len(), 1);
    assert_eq!(exit_status(&trace, "task_end"), "spend_ceiling_reached");
    assert_eq!(events(&trace, "spend_ceiling_reached").len(), 1);

    let status = stream_message(&url, "msg-2", "go again");
    println!("second task terminal status: {status}");
    assert_eq!(status["status"]["state"], "TASK_STATE_FAILED", "{status}");
    assert!(
        status["status"]["message"]["parts"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("spend ceiling reached:"),
        "{status}"
    );

    let trace = wait_for_trace(&trace_path, "the second task_end", |trace| {
        events(trace, "task_end").len() == 2
    });
    assert_eq!(
        server.requests().len(),
        1,
        "the second task reached the provider"
    );
    let refusals = events(&trace, "spend_ceiling_reached");
    assert_eq!(refusals.len(), 2);
    let second_task = events(&trace, "task_start")[1];
    assert_eq!(refusals[1]["parent_id"], second_task["event_id"]);
    assert_eq!(refusals[1]["task_id"], second_task["task_id"]);
    assert_eq!(
        events(&trace, "task_end")[1]["exit_status"],
        "spend_ceiling_reached"
    );
    println!("upstream requests: {}", server.requests().len());
}

// ── S7, S12: the machine ceiling ──────────────────────────────────────────────

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn machine_ceiling_spans_processes() {
    println!("S7 machine_ceiling_spans_processes");
    let home = home_with_driver();

    // Control, with no machine ceiling in effect: counted by nothing, and writes no ledger.
    let control_server = common::ScriptedServer::start(vec![end_turn("msg_c", "hello")]);
    let control_project = project(&http_manifest(
        "spend-machine",
        &control_server.endpoint,
        "",
    ));
    let control = run_task(&home, &control_project);
    let first_input = agent_turns(&control.trace())[0].0;
    assert!(!home.path().join(".murmur/spend").exists());
    let ceiling = ceiling_between_first_and_second_call(first_input);
    set_machine_ceiling(&home, ceiling);

    let server_a = common::ScriptedServer::start(vec![end_turn("msg_a", "hello")]);
    let project_a = project(&http_manifest("spend-machine", &server_a.endpoint, ""));
    let run_a = run_task(&home, &project_a);
    let trace_a = run_a.trace();
    assert_eq!(
        exit_status(&trace_a, "session_end"),
        "ok",
        "{}",
        run_a.stderr
    );
    println!("A upstream requests: {}", server_a.requests().len());

    let spend_dir = home.path().join(".murmur/spend");
    assert_eq!(mode(&spend_dir), 0o700);
    let today = format!("{}.jsonl", chrono::Utc::now().format("%Y-%m-%d"));
    let ledger_path = spend_dir.join(&today);
    assert_eq!(mode(&ledger_path), 0o600);
    let ledger = fs::read_to_string(&ledger_path).unwrap();
    println!("ledger {today}:\n{}", ledger.trim_end());
    let a_session = events(&trace_a, "session_start")[0]["session_id"].clone();
    let a_turns = agent_turns(&trace_a);
    let lines: Vec<Value> = ledger
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), a_turns.len());
    for (line, (input, output)) in lines.iter().zip(&a_turns) {
        assert_eq!(line["session_id"], a_session);
        assert_eq!(line["input_tokens"], json!(input));
        assert_eq!(line["output_tokens"], json!(output));
    }
    let ledger_total: u64 = a_turns.iter().map(|(input, output)| input + output).sum();

    let server_b = common::ScriptedServer::start(vec![end_turn("msg_b", "hello")]);
    let project_b = project(&http_manifest("spend-machine", &server_b.endpoint, ""));
    let run_b = run_task(&home, &project_b);
    let trace_b = run_b.trace();
    println!("B upstream requests: {}", server_b.requests().len());
    assert_eq!(server_b.requests().len(), 0, "{}", run_b.stderr);
    let refusals = events(&trace_b, "spend_ceiling_reached");
    assert_eq!(refusals.len(), 1);
    println!("B refusal line: {}", refusals[0]);
    assert_eq!(refusals[0]["limit"], "machine");
    assert_eq!(refusals[0]["ceiling"], json!(ceiling));
    assert_eq!(refusals[0]["used"], json!(ledger_total));
    let result = run_b.result();
    assert!(
        result.starts_with(&format!(
            "stopped: spend ceiling reached: spend.machine_tokens_per_day is {ceiling}"
        )),
        "{result}"
    );
    assert_eq!(
        events(&trace_b, "session_start")[0]["machine_tokens_per_day"],
        json!(ceiling)
    );
}

/// The machine ledger holds what the meter charged each call: the provider's request, cache
/// members included, and completion when the call reported them, and the runtime's own counts
/// when it did not.
#[test]
fn machine_ledger_charges_the_reported_counts() {
    println!("machine_ledger_charges_the_reported_counts");
    let home = home_with_driver();
    set_machine_ceiling(&home, 1_000_000_000);
    let server = common::ScriptedServer::start(vec![
        with_usage(
            tool_call("msg_1"),
            json!({
                "input_tokens": 7,
                "cache_read_input_tokens": 30,
                "cache_creation_input_tokens": 3,
                "output_tokens": 2
            }),
        ),
        end_turn("msg_2", "done"),
    ]);
    let project = project(&http_manifest("spend-ledger", &server.endpoint, ""));
    let run = run_task(&home, &project);
    let trace = run.trace();
    assert_eq!(exit_status(&trace, "session_end"), "ok", "{}", run.stderr);
    let turns = agent_turns(&trace);
    assert_eq!(turns.len(), 2, "{}", run.stderr);

    let today = format!("{}.jsonl", chrono::Utc::now().format("%Y-%m-%d"));
    let ledger = fs::read_to_string(home.path().join(".murmur/spend").join(today)).unwrap();
    println!("ledger:\n{}", ledger.trim_end());
    let lines: Vec<Value> = ledger
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["input_tokens"], json!(7 + 30 + 3));
    assert_eq!(lines[0]["output_tokens"], json!(2));
    assert_eq!(lines[1]["input_tokens"], json!(turns[1].0));
    assert_eq!(lines[1]["output_tokens"], json!(turns[1].1));

    // The trace keeps the provider's numbers beside the runtime's estimate.
    let first = events(&trace, "inference")[0];
    assert_eq!(first["input_tokens_actual"], json!(7));
    assert_eq!(first["cached_tokens"], json!(30));
    assert_eq!(first["cache_write_tokens"], json!(3));
    assert_eq!(first["output_tokens_actual"], json!(2));
    assert_ne!(first["input_tokens"], json!(7 + 30 + 3));
}

#[test]
fn machine_ceiling_concurrent_runs_overshoot_is_bounded() {
    const RUNS: usize = 6;
    println!("machine_ceiling_concurrent_runs_overshoot_is_bounded");
    let home = home_with_driver();

    // Every run below carries this manifest name, so every first call measures what this one did.
    let control_server = common::ScriptedServer::start(vec![end_turn("msg_c", "hello")]);
    let control_project = project(&http_manifest(
        "spend-concurrent",
        &control_server.endpoint,
        "",
    ));
    let control = run_task(&home, &control_project);
    let first_input = agent_turns(&control.trace())[0].0;
    let ceiling = ceiling_between_first_and_second_call(first_input);
    set_machine_ceiling(&home, ceiling);

    // No server answers until every run's call has been sent, so every run is admitted against a
    // ledger none of the others has settled into.
    let gate = common::RequestGate::new(RUNS);
    let servers: Vec<common::ScriptedServer> = (0..RUNS)
        .map(|index| {
            common::ScriptedServer::start_gated(
                vec![end_turn(&format!("msg_{index}"), "hello")],
                Arc::clone(&gate),
            )
        })
        .collect();
    let projects: Vec<Project> = servers
        .iter()
        .map(|server| project(&http_manifest("spend-concurrent", &server.endpoint, "")))
        .collect();
    let runs: Vec<Run> = std::thread::scope(|scope| {
        let handles: Vec<_> = projects
            .iter()
            .map(|project| {
                let home = &home;
                scope.spawn(move || run_task(home, project))
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    let today = format!("{}.jsonl", chrono::Utc::now().format("%Y-%m-%d"));
    let ledger = fs::read_to_string(home.path().join(".murmur/spend").join(&today)).unwrap();
    println!("ledger {today}:\n{}", ledger.trim_end());

    let mut sessions = HashSet::new();
    let mut trace_total = 0;
    for (index, (run, server)) in runs.iter().zip(&servers).enumerate() {
        let trace = run.trace();
        assert_eq!(server.requests().len(), 1, "run {index}: {}", run.stderr);
        assert_eq!(
            exit_status(&trace, "session_end"),
            "ok",
            "run {index}: {}",
            run.stderr
        );
        sessions.insert(events(&trace, "session_start")[0]["session_id"].clone());
        trace_total += trace_token_sum(&trace);
    }
    assert_eq!(gate.arrived(), RUNS);

    let lines: Vec<Value> = ledger
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|err| panic!("{line:?}: {err}")))
        .collect();
    assert_eq!(lines.len(), RUNS, "{ledger}");
    let ledger_sessions: HashSet<Value> = lines
        .iter()
        .map(|line| line["session_id"].clone())
        .collect();
    assert_eq!(ledger_sessions, sessions);
    let ledger_total: u64 = lines
        .iter()
        .map(|line| {
            line["input_tokens"].as_u64().unwrap() + line["output_tokens"].as_u64().unwrap()
        })
        .sum();
    assert_eq!(ledger_total, trace_total);
    // Every run was admitted before any settled, and `RUNS` first calls do not fit under a ceiling
    // sized for one, so the overshoot happened rather than merely being allowed.
    assert!(
        ledger_total > ceiling,
        "ledger total {ledger_total} under ceiling {ceiling}"
    );
    let overshoot = i128::from(ledger_total) - i128::from(ceiling);
    assert!(
        overshoot <= i128::from(trace_total),
        "ledger total {ledger_total} exceeds ceiling {ceiling} by {overshoot}, past the bound \
         {trace_total}"
    );
    println!(
        "{RUNS} concurrent runs, ceiling {ceiling}, max call tokens {}: observed overshoot \
         {overshoot} of bound {trace_total}",
        first_input + MAX_OUTPUT
    );

    let server = common::ScriptedServer::start(vec![end_turn("msg_after", "hello")]);
    let after_project = project(&http_manifest("spend-concurrent", &server.endpoint, ""));
    let after = run_task(&home, &after_project);
    let trace = after.trace();
    assert_eq!(server.requests().len(), 0, "{}", after.stderr);
    let refusals = events(&trace, "spend_ceiling_reached");
    assert_eq!(refusals.len(), 1, "{}", after.stderr);
    println!("following run's refusal line: {}", refusals[0]);
    assert_eq!(refusals[0]["limit"], "machine");
    assert_eq!(refusals[0]["used"], json!(ledger_total));
}

#[test]
fn unusable_ledger_refuses_launch() {
    println!("S12 unusable_ledger_refuses_launch");
    let home = home_with_driver();
    set_machine_ceiling(&home, 1_000_000);
    fs::write(home.path().join(".murmur/spend"), "a file, not a directory").unwrap();

    let server = common::ScriptedServer::start(vec![end_turn("msg_1", "hello")]);
    let project = project(&http_manifest("spend-blocked", &server.endpoint, ""));
    let run = run_task(&home, &project);
    let combined = format!("{}{}", run.stdout, run.stderr);
    println!("{}", combined.trim());
    assert!(!run.output.status.success());
    let refusal = combined
        .lines()
        .find(|line| line.contains("error[E-RUN-026]"))
        .unwrap_or_else(|| panic!("{combined}"));
    assert!(refusal.contains(".murmur/spend"), "{refusal}");
    assert_eq!(server.requests().len(), 0);
    let workdirs = project.dir.path().join("workdir");
    assert!(
        fs::read_dir(&workdirs).map_or(true, |mut entries| entries.next().is_none()),
        "a work folder was created"
    );
}

// ── A compaction hook's call crosses the ceiling ──────────────────────────────

/// The output a hook's `run-inference` call reserves: the built-in cap, not `inference.max_tokens`.
const HOOK_MAX_OUTPUT: u64 = 8_192;

/// A scratch `HOME` with the driver and the `compactor` hook published into it. The hook calls
/// `run-inference` and returns whatever string that produced as its `err`.
fn home_with_compactor() -> TempDir {
    let home = home_with_driver();
    let artifacts = TempDir::new().unwrap();
    let artifact = common::hook_wat::create_hook_zip(
        artifacts.path(),
        "compactor",
        "on-compaction",
        "replace-context",
        &common::hook_wat::run_inference_then_err_compaction_hook_wasm(),
    );
    common::publish_local(&home, &artifact).success();
    home
}

/// [`http_manifest`] with the `compactor` hook bound, and — when `context_budget` is set — a
/// `context.max_tokens` and threshold the first agent turn already crosses: a window of 1200
/// less the [`MAX_OUTPUT`] cap leaves an input budget of 200.
fn compaction_manifest(endpoint: &str, inference_extra: &str, context_budget: bool) -> String {
    let context = if context_budget {
        "context:\n  max_tokens: 1200\n"
    } else {
        ""
    };
    format!(
        "name: spend-compaction\nversion: 0.1.0\nartifacts:\n  - name: {DRIVER}\n    version: \
         {DRIVER_VERSION}\n    runtime: driver\n    gateway:\n      endpoint: {endpoint}\n      \
         api_key: test-key\n  - name: local/compactor\n    version: 0.1.0\n    runtime: hook\n\
         {context}inference:\n  transport: http\n  model: test-model\n  max_tokens: \
         {MAX_OUTPUT}\n{inference_extra}  \
         compaction:\n    threshold: 0.01\n  driver:\n    artifact: {DRIVER}\n"
    )
}

fn compaction_responses() -> Vec<String> {
    vec![end_turn("msg_1", "done"), end_turn("msg_2", "summary")]
}

/// The first agent turn's input under the compaction manifest, from a run with no ceiling, and a
/// ceiling that turn fits under and the hook's call cannot.
fn compaction_ceiling(home: &TempDir) -> u64 {
    let server = common::ScriptedServer::start(compaction_responses());
    let control = project(&compaction_manifest(&server.endpoint, "", true));
    let run = run_task(home, &control);
    let turns = agent_turns(&run.trace());
    assert_eq!(turns.len(), 1, "{}", run.stderr);
    let first_input = turns[0].0;
    let ceiling = ceiling_between_first_and_second_call(first_input);
    assert!(first_input + MAX_OUTPUT <= ceiling);
    assert!(HOOK_MAX_OUTPUT > MAX_OUTPUT + first_input / 2);
    println!("control first input {first_input}; ceiling {ceiling}");
    ceiling
}

/// The one `spend_ceiling_reached` line a refused compaction call leaves, and the exit statuses
/// and result that go with it.
fn assert_compaction_spend_stop(run: &Run, limit: &str, result_prefix: &str) -> Value {
    let trace = run.trace();
    let refusals = events(&trace, "spend_ceiling_reached");
    assert_eq!(refusals.len(), 1, "{}", run.stderr);
    let refusal = refusals[0].clone();
    println!("refusal line: {refusal}");
    assert_eq!(refusal["limit"], limit);
    assert_eq!(refusal["origin"], "hook:compactor");

    println!("task_end line: {}", events(&trace, "task_end")[0]);
    println!("session_end line: {}", events(&trace, "session_end")[0]);
    assert_eq!(exit_status(&trace, "task_end"), "spend_ceiling_reached");
    assert_eq!(exit_status(&trace, "session_end"), "spend_ceiling_reached");

    let result = run.result();
    println!("result: {result}");
    assert!(result.starts_with(result_prefix), "{result}");
    assert!(!result.contains("compaction hook failed"), "{result}");
    assert!(
        !run.stderr.contains("compaction hook failed"),
        "{}",
        run.stderr
    );
    assert!(!run.stderr.contains("compaction failed:"), "{}", run.stderr);
    refusal
}

#[test]
fn compaction_refused_by_session_ceiling() {
    println!("compaction_refused_by_session_ceiling");
    let home = home_with_compactor();
    let ceiling = compaction_ceiling(&home);

    let server = common::ScriptedServer::start(compaction_responses());
    let stopped = project(&compaction_manifest(
        &server.endpoint,
        &session_ceiling(ceiling),
        true,
    ));
    let run = run_task(&home, &stopped);
    let requests = server.requests().len();
    println!("upstream requests: {requests}");
    assert_eq!(requests, 1, "{}", run.stderr);

    let refusal = assert_compaction_spend_stop(
        &run,
        "session",
        &format!("stopped: spend ceiling reached: inference.max_session_tokens is {ceiling}"),
    );
    assert_eq!(refusal["ceiling"], json!(ceiling));
    assert!(events(&run.trace(), "inference")
        .iter()
        .all(|event| event.get("origin").is_none()));
}

#[test]
fn compaction_refused_by_machine_ceiling() {
    println!("compaction_refused_by_machine_ceiling");
    let home = home_with_compactor();
    let ceiling = compaction_ceiling(&home);
    set_machine_ceiling(&home, ceiling);

    let server = common::ScriptedServer::start(compaction_responses());
    let stopped = project(&compaction_manifest(&server.endpoint, "", true));
    let run = run_task(&home, &stopped);
    let requests = server.requests().len();
    println!("upstream requests: {requests}");
    assert_eq!(requests, 1, "{}", run.stderr);

    let refusal = assert_compaction_spend_stop(
        &run,
        "machine",
        &format!("stopped: spend ceiling reached: spend.machine_tokens_per_day is {ceiling}"),
    );
    assert_eq!(refusal["ceiling"], json!(ceiling));

    let today = format!("{}.jsonl", chrono::Utc::now().format("%Y-%m-%d"));
    let ledger = fs::read_to_string(home.path().join(".murmur/spend").join(today)).unwrap();
    println!("ledger:\n{}", ledger.trim_end());
    assert_eq!(ledger.lines().count(), 1);
}

#[test]
fn compaction_hook_error_without_refusal_stays_failed() {
    println!("compaction_hook_error_without_refusal_stays_failed");
    let home = home_with_compactor();
    let server = common::ScriptedServer::start(compaction_responses());
    let control = project(&compaction_manifest(&server.endpoint, "", true));
    let run = run_task_queue_exit(&home, &control);
    let trace = run.trace();
    let requests = server.requests().len();
    println!("upstream requests: {requests}");
    assert_eq!(requests, 2, "{}", run.stderr);
    assert_task_ended(&run, "failed");
    let failed = events(&trace, "task_failed");
    assert_eq!(failed.len(), 1, "{trace:?}");
    assert_eq!(failed[0]["cause"], "compaction_hook");
    assert_eq!(
        failed[0]["task_id"],
        events(&trace, "task_end")[0]["task_id"]
    );

    assert!(events(&trace, "spend_ceiling_reached").is_empty());
    let hook_calls: Vec<_> = events(&trace, "inference")
        .into_iter()
        .filter(|event| event["origin"] == "hook:compactor")
        .collect();
    assert_eq!(hook_calls.len(), 1);

    println!("task_end line: {}", events(&trace, "task_end")[0]);
    println!("session_end line: {}", events(&trace, "session_end")[0]);
    assert_eq!(exit_status(&trace, "task_end"), "failed");
    assert_eq!(exit_status(&trace, "session_end"), "failed");
    let result = run.result();
    println!("result: {result}");
    assert!(
        result.starts_with("error: compaction hook failed: "),
        "{result}"
    );
}

#[test]
fn resume_compact_refused_by_spend_ceiling() {
    println!("resume_compact_refused_by_spend_ceiling");
    let home = home_with_compactor();
    let server = common::ScriptedServer::start(vec![
        end_turn("msg_1", "first"),
        end_turn("msg_2", "never asked for"),
    ]);
    let project = project(&compaction_manifest(&server.endpoint, "", false));

    let first = run_task_with(
        &home,
        &project,
        "first task",
        &["--context", "ctx_spend_resume"],
    );
    assert_eq!(
        exit_status(&first.trace(), "session_end"),
        "ok",
        "{}",
        first.stderr
    );
    let before = server.requests().len();

    set_machine_ceiling(&home, 10);
    let run = run_task_with(
        &home,
        &project,
        "second task",
        &["--resume", "@1", "--resume-mode", "compact"],
    );
    let new_requests = server.requests().len() - before;
    println!("new upstream requests: {new_requests}");
    assert_eq!(new_requests, 0, "{}", run.stderr);

    let refusal = assert_compaction_spend_stop(
        &run,
        "machine",
        "stopped: spend ceiling reached: spend.machine_tokens_per_day is 10",
    );
    assert_eq!(refusal["turn"], json!(0));
}

// ── An inference hook's call crosses the ceiling ──────────────────────────────

/// An `on-inference` hook that calls `run-inference` and returns whatever string that produced as
/// its artifact.
const INFERRING_HOOK: &str = "inferring-hook";

/// A scratch `HOME` with the driver and [`INFERRING_HOOK`] published into it.
fn home_with_inferring_hook() -> TempDir {
    let home = home_with_driver();
    let artifacts = TempDir::new().unwrap();
    let artifact = common::hook_wat::create_hook_zip(
        artifacts.path(),
        INFERRING_HOOK,
        "on-inference",
        "none",
        &common::hook_wat::run_inference_then_artifact_hook_wasm(),
    );
    common::publish_local(&home, &artifact).success();
    home
}

/// [`http_manifest`] with [`INFERRING_HOOK`] bound.
fn inferring_hook_manifest(endpoint: &str, inference_extra: &str) -> String {
    format!(
        "name: spend-inference-hook\nversion: 0.1.0\nartifacts:\n  - name: {DRIVER}\n    version: \
         {DRIVER_VERSION}\n    runtime: driver\n    gateway:\n      endpoint: {endpoint}\n      \
         api_key: test-key\n  - name: local/{INFERRING_HOOK}\n    version: 0.1.0\n    runtime: hook\n\
         inference:\n  transport: http\n  model: test-model\n  max_tokens: {MAX_OUTPUT}\n\
         {inference_extra}  driver:\n    artifact: {DRIVER}\n"
    )
}

fn inferring_hook_responses() -> Vec<String> {
    vec![
        end_turn("msg_1", "done"),
        end_turn("msg_2", "HOOK-COMPLETION"),
    ]
}

/// The first agent turn's input under [`inferring_hook_manifest`], from a run with no ceiling, and
/// a ceiling that turn fits under and the hook's call cannot.
fn inferring_hook_ceiling(home: &TempDir) -> u64 {
    let server = common::ScriptedServer::start(inferring_hook_responses());
    let control = project(&inferring_hook_manifest(&server.endpoint, ""));
    let run = run_task(home, &control);
    let trace = run.trace();
    let turns = agent_turns(&trace);
    assert_eq!(turns.len(), 1, "{}", run.stderr);
    let hook_calls: Vec<_> = events(&trace, "inference")
        .into_iter()
        .filter(|event| event["origin"] == format!("hook:{INFERRING_HOOK}"))
        .collect();
    assert_eq!(hook_calls.len(), 1, "the control's hook call is admitted");
    let first_input = turns[0].0;
    let ceiling = ceiling_between_first_and_second_call(first_input);
    assert!(first_input + MAX_OUTPUT <= ceiling);
    assert!(HOOK_MAX_OUTPUT > MAX_OUTPUT + first_input / 2);
    println!("control first input {first_input}; ceiling {ceiling}");
    ceiling
}

/// A session ceiling that refuses an `on-inference` hook's `run-inference` writes one
/// `spend_ceiling_reached` line tagged with the hook's origin, on the hook's turn. The refusal
/// reaches the hook as its call's `err`; the task itself carries on to its answer.
#[test]
fn a_ceiling_that_refuses_an_inference_hook_s_call_is_traced_with_its_origin() {
    println!("a_ceiling_that_refuses_an_inference_hook_s_call_is_traced_with_its_origin");
    let home = home_with_inferring_hook();
    let ceiling = inferring_hook_ceiling(&home);

    let server = common::ScriptedServer::start(inferring_hook_responses());
    let stopped = project(&inferring_hook_manifest(
        &server.endpoint,
        &session_ceiling(ceiling),
    ));
    let run = run_task(&home, &stopped);
    let trace = run.trace();
    let requests = server.requests().len();
    println!("upstream requests: {requests}");
    for line in events(&trace, "inference") {
        println!("inference: {line}");
    }
    for line in events(&trace, "spend_ceiling_reached") {
        println!("spend_ceiling_reached: {line}");
    }
    assert_eq!(requests, 1, "{}", run.stderr);

    let refusals = events(&trace, "spend_ceiling_reached");
    assert_eq!(refusals.len(), 1, "{}", run.stderr);
    assert_eq!(refusals[0]["origin"], format!("hook:{INFERRING_HOOK}"));
    assert_eq!(refusals[0]["limit"], "session");
    assert_eq!(refusals[0]["turn"], 0);
    assert!(events(&trace, "inference")
        .iter()
        .all(|event| event.get("origin").is_none()));
    assert_eq!(agent_turns(&trace).len(), 1);

    println!("task_end line: {}", events(&trace, "task_end")[0]);
    assert_eq!(exit_status(&trace, "task_end"), "ok");
    assert_eq!(run.result(), "done");
}

// ── S13: the ceilings cover transport: process ────────────────────────────────

/// A published process driver, the fake harness beside it, and a manifest naming both.
///
/// The harness's own reported counts are what these ceilings meter, so the fixture driver and
/// its `usage` profiles stand in for a real harness reporting its spend.
struct ProcessCapsule {
    project: Project,
    harness: PathBuf,
}

fn process_capsule(home: &TempDir, driver_wasm: &Path, inference_extra: &str) -> ProcessCapsule {
    let artifacts = TempDir::new().unwrap();
    let driver = common::create_driver_artifact_with_auth(
        artifacts.path(),
        "fixture-process-driver",
        "0.1.0",
        driver_wasm,
        "",
    );
    common::publish_local(home, &driver).success();
    // Kept past this function: `publish_local` copies the artifact into the store, so the temp
    // directory it was built in is no longer needed, but the harness script below is.
    drop(artifacts);

    let project = project(&format!(
        "name: spend-process\nversion: 0.1.0\nartifacts:\n  - name: local/fixture-process-driver\n    \
         version: 0.1.0\n    runtime: driver\ncapabilities:\n  env:\n    allow: [HOME, PATH, \
         FIXTURE_HARNESS_PROFILE]\ninference:\n  transport: process\n  driver:\n    artifact: \
         local/fixture-process-driver\n  model: test-model\n{inference_extra}"
    ));
    let harness = project.dir.path().join("fake-harness");
    fs::copy(
        common::fixture_path("process-driver/fake-harness"),
        &harness,
    )
    .unwrap();
    let mut perms = fs::metadata(&harness).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&harness, perms).unwrap();
    fs::write(
        &project.manifest,
        format!(
            "{}  command: {}\n",
            fs::read_to_string(&project.manifest).unwrap(),
            harness.to_str().unwrap()
        ),
    )
    .unwrap();
    ProcessCapsule { project, harness }
}

fn run_process_task(home: &TempDir, capsule: &ProcessCapsule, profile: &str) -> Run {
    Run::of(
        mur(home, &capsule.project)
            .env("FIXTURE_HARNESS_PROFILE", profile)
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    capsule.harness.parent().unwrap().display(),
                    std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string())
                ),
            )
            .args([
                "run",
                "--manifest",
                capsule.project.manifest.to_str().unwrap(),
                "--task",
                "Say hello.",
                "--verbose",
            ])
            .output()
            .unwrap(),
    )
}

fn fixture_driver_wasm() -> PathBuf {
    common::fixture_path("process-driver/tool/process-driver.wasm")
}

fn no_usage_driver_wasm() -> PathBuf {
    common::fixture_path("process-driver/tool/process-driver-no-usage.wasm")
}

/// The `usage-spends` profile reports 10 000 tokens on its one turn, so a ceiling of 1 000 is
/// crossed when that turn closes. The run stops with the same sentence, the same
/// `spend_ceiling_reached` record and the same session exit the http path writes — and the
/// harness, which sleeps for a minute after its terminal event, is killed rather than waited on.
#[test]
fn process_session_ceiling_stops_the_run() {
    if common::skip_without_host_support("process_session_ceiling_stops_the_run") {
        return;
    }
    println!("S13 process_session_ceiling_stops_the_run");
    let home = TempDir::new().unwrap();
    let capsule = process_capsule(
        &home,
        &fixture_driver_wasm(),
        "  max_session_tokens: 1000\n",
    );
    let started = std::time::Instant::now();
    let run = run_process_task(&home, &capsule, "usage-spends");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "the run waited out the harness's sleep: {:?}",
        started.elapsed()
    );

    // The same place the http path puts it: `mur run` prints only its status line, and the
    // refusal reaches the operator through the result and the trace.
    let sentence = "spend ceiling reached: inference.max_session_tokens is 1000";
    assert!(run.result().starts_with("stopped: "), "{}", run.result());
    assert!(run.result().contains(sentence), "{}", run.result());

    let trace = run.trace();
    let refusals = events(&trace, "spend_ceiling_reached");
    assert_eq!(refusals.len(), 1, "{trace:#?}");
    assert_eq!(refusals[0]["limit"], json!("session"));
    assert_eq!(refusals[0]["ceiling"], json!(1000));
    assert_eq!(refusals[0]["used"], json!(10_000));
    assert_eq!(exit_status(&trace, "session_end"), "spend_ceiling_reached");
    assert_eq!(
        events(&trace, "harness_exit")[0]["cause"],
        json!("spend_ceiling")
    );

    // The harness wrote its pid from inside the session's PID namespace, so it is proved gone
    // on the host: nothing runs in its working directory any more.
    common::find_file(&run.workdir(), "harness.pid").expect("the profile wrote a pid");
    common::assert_nothing_runs_in_within(&run.workdir(), std::time::Duration::from_secs(5));
}

/// The machine ledger counts process turns: a passing run appends the harness's own numbers, and
/// a run under an already-exhausted ceiling is stopped by them.
#[test]
fn process_machine_ceiling_counts_and_stops() {
    if common::skip_without_host_support("process_machine_ceiling_counts_and_stops") {
        return;
    }
    println!("S13 process_machine_ceiling_counts_and_stops");
    let home = TempDir::new().unwrap();
    set_machine_ceiling(&home, 1_000_000);
    let capsule = process_capsule(&home, &fixture_driver_wasm(), "");

    let run = run_process_task(&home, &capsule, "usage");
    assert_eq!(
        exit_status(&run.trace(), "session_end"),
        "ok",
        "{}",
        run.stderr
    );
    // Nothing raises W-SEC-026: the machine ceiling covers this capsule.
    assert!(run.warning_lines("W-SEC-026").is_empty(), "{}", run.stderr);

    let today = format!("{}.jsonl", chrono::Utc::now().format("%Y-%m-%d"));
    let ledger = fs::read_to_string(home.path().join(".murmur/spend").join(&today)).unwrap();
    println!("ledger {today}:\n{}", ledger.trim_end());
    let lines: Vec<Value> = ledger
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 1, "{lines:#?}");
    // The harness's own reported growth, not a runtime estimate and not the cache counts beside
    // it: the `usage` profile ends at in=120 out=30 with 900 cached.
    assert_eq!(lines[0]["input_tokens"], json!(120));
    assert_eq!(lines[0]["output_tokens"], json!(30));

    // A second run under a ceiling the day's ledger has already used up stops at the first turn
    // that closes.
    let exhausted = TempDir::new().unwrap();
    set_machine_ceiling(&exhausted, 50);
    let capsule = process_capsule(&exhausted, &fixture_driver_wasm(), "");
    let run = run_process_task(&exhausted, &capsule, "usage");
    let sentence = "spend ceiling reached: spend.machine_tokens_per_day is 50";
    assert!(run.result().contains(sentence), "{}", run.result());
    let trace = run.trace();
    assert_eq!(
        events(&trace, "spend_ceiling_reached")[0]["limit"],
        json!("machine")
    );
    assert_eq!(exit_status(&trace, "session_end"), "spend_ceiling_reached");
}

/// A ceiling against a driver that reports no usage is refused at staging: a ceiling nothing
/// could ever reach would let the run go on for ever beneath it.
#[test]
fn process_ceiling_against_an_unreporting_driver_is_refused() {
    if common::skip_without_host_support("process_ceiling_against_an_unreporting_driver_is_refused")
    {
        return;
    }
    println!("S13 process_ceiling_against_an_unreporting_driver_is_refused");
    for (label, config, extra) in [
        ("session", None, "  max_session_tokens: 1000\n"),
        ("machine", Some(1_000_000_u64), ""),
    ] {
        let home = TempDir::new().unwrap();
        if let Some(ceiling) = config {
            set_machine_ceiling(&home, ceiling);
        }
        let capsule = process_capsule(&home, &no_usage_driver_wasm(), extra);
        let run = run_process_task(&home, &capsule, "happy");
        assert!(!run.output.status.success(), "{label}: {}", run.stderr);
        assert!(run.stderr.contains("E-RUN-038"), "{label}: {}", run.stderr);
        assert!(
            run.stderr.contains("reports no usage"),
            "{label}: {}",
            run.stderr
        );
        // Nothing was spawned and no work folder was left behind.
        assert!(!run.stdout.contains("workdir: "), "{label}: {}", run.stdout);
    }

    // The same driver with no ceiling in effect runs normally.
    let home = TempDir::new().unwrap();
    let capsule = process_capsule(&home, &no_usage_driver_wasm(), "");
    let run = run_process_task(&home, &capsule, "happy");
    assert_eq!(
        exit_status(&run.trace(), "session_end"),
        "ok",
        "{}",
        run.stderr
    );
}

// ── Token tables: who counts, and with what ───────────────────────────────────

/// A queue capsule with no spend ceiling and no hook, whose manifest creates no reader of an
/// exact count.
fn no_demand_project(endpoint: &str) -> PathBuf {
    let dir = TempDir::new().unwrap();
    let manifest = dir.path().join("murmur.yaml");
    fs::write(&manifest, http_manifest("no-demand-queue", endpoint, "")).unwrap();
    dir.keep().join("murmur.yaml")
}

/// The agent loop's own `inference` lines, whole.
fn agent_inference_lines(trace: &[Value]) -> Vec<&Value> {
    events(trace, "inference")
        .into_iter()
        .filter(|event| event.get("origin").is_none())
        .collect()
}

/// Launches a [`no_demand_project`] in this process against `server`, sends one task and returns
/// the trace once the task has ended, with the counter state seen as each request arrived.
fn run_no_demand_task(home: &TempDir, server: &common::ScriptedServer) -> Vec<Value> {
    let staged = stage_queue_capsule(home, &no_demand_project(&server.endpoint));
    let (url, trace_path) = launch(staged);
    send_message(&url, "msg-1", "go");
    let trace = wait_for_trace(&trace_path, "the task_end", |trace| {
        !events(trace, "task_end").is_empty()
    });
    assert_eq!(exit_status(&trace, "task_end"), "ok");
    trace
}

/// A capsule with no spend ceiling and no hook, whose provider reports every call's counts,
/// takes those counts and never builds, maps or counts with the token tables.
#[test]
fn a_session_with_no_token_demand_never_touches_the_tables() {
    scratch_home();
    let home = home_with_driver();
    let reported = [(1_234_u64, 56_u64), (1_301, 7)];
    let server = common::ScriptedServer::start(vec![
        with_usage(
            tool_call("msg_1"),
            json!({"input_tokens": reported[0].0, "output_tokens": reported[0].1}),
        ),
        with_usage(
            end_turn("msg_2", "done"),
            json!({"input_tokens": reported[1].0, "output_tokens": reported[1].1}),
        ),
    ]);

    let trace = run_no_demand_task(&home, &server);

    let lines = agent_inference_lines(&trace);
    assert_eq!(lines.len(), 2, "{trace:?}");
    for (line, (input, output)) in lines.iter().zip(reported) {
        assert_eq!(line["tokens_basis"], "actual", "{line}");
        assert_eq!(line["input_tokens"], json!(input), "{line}");
        assert_eq!(line["input_tokens_actual"], json!(input), "{line}");
        assert_eq!(line["output_tokens"], json!(output), "{line}");
        assert_eq!(line["output_tokens_actual"], json!(output), "{line}");
    }
    let probe = capsule_runtime::token_table::counter_probe();
    println!("counter after the task: {probe:?}");
    assert_eq!(probe.build_spawns, 0, "staging started a cl100k build");
    assert_eq!(
        probe.source, None,
        "something counted with the token tables"
    );
}

/// The same capsule against a provider that reports nothing: nothing is counted before the first
/// call returns, then the tables are loaded to count it, and the lines say `estimate`.
#[test]
fn an_uncounted_call_loads_the_tables_on_demand() {
    scratch_home();
    let home = home_with_driver();
    let mut responses = two_turns().into_iter();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_by_server = Arc::clone(&seen);
    let server = common::ScriptedServer::start_answering(2, move |_| {
        seen_by_server
            .lock()
            .unwrap()
            .push(capsule_runtime::token_table::counter_probe());
        responses.next().unwrap()
    });

    let trace = run_no_demand_task(&home, &server);

    let lines = agent_inference_lines(&trace);
    assert_eq!(lines.len(), 2, "{trace:?}");
    for line in &lines {
        assert_eq!(line["tokens_basis"], "estimate", "{line}");
        assert!(line["input_tokens"].as_u64().unwrap() > 0, "{line}");
        assert!(line["output_tokens"].as_u64().unwrap() > 0, "{line}");
        assert!(line.get("input_tokens_actual").is_none(), "{line}");
    }
    let seen = seen.lock().unwrap().clone();
    println!("counter as each request arrived: {seen:?}");
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[0].source, None,
        "counted before the first call returned"
    );
    assert!(
        seen[1].source.is_some(),
        "the first, uncounted call was not counted"
    );
    let probe = capsule_runtime::token_table::counter_probe();
    assert_eq!(probe.build_spawns, 0);
    assert_eq!(
        probe.source,
        Some(capsule_runtime::token_table::TableSource::Built)
    );
}

/// Counted on demand, a call the provider did not count records the numbers a ceiling capsule
/// counts before the send, and both say `estimate`.
#[test]
fn on_demand_estimates_match_those_counted_before_the_send() {
    let traces = estimate_runs(two_turns, "Say hello.", &[None, Some(1_000_000)]);
    let (on_demand, before) = (&traces[0], &traces[1]);
    assert_eq!(agent_turns(on_demand), agent_turns(before));
    for trace in [on_demand, before] {
        for line in agent_inference_lines(trace) {
            assert_eq!(line["tokens_basis"], "estimate", "{line}");
        }
    }
}

/// Four ceiling launches of a precompiled driver started together on a host with no shared table
/// each count with tables built in their own process, and exactly one of them renames the table
/// into place before it exits: the table is there, and no lock or staged file, the moment the last
/// launch exits.
#[cfg(target_os = "linux")]
#[test]
fn simultaneous_cold_launches_write_the_table_once() {
    let launches = 4;
    let server = common::ScriptedServer::start(
        (0..launches)
            .map(|launch| end_turn(&format!("msg_cold_{launch}"), "Hello."))
            .collect(),
    );
    let project = project(&http_manifest(
        "cold-burst",
        &server.endpoint,
        &session_ceiling(1_000_000),
    ));
    let home = home_with_driver();
    // Precompiled, so no launch spends its session compiling the driver while the claim's
    // winner writes; `mur precompile` also writes the table, which is removed again.
    let driver_zip = common::find_file(
        &home.path().join(".murmur/artifacts"),
        "murmur-driver-anthropic-0.1.0.mur.zip",
    )
    .expect("the published driver");
    let precompile = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .args(["precompile", driver_zip.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(precompile.status.success());
    let table = common::token_table_path(home.path());
    fs::remove_file(&table).unwrap();
    let dir = table.parent().unwrap();
    for held in [dir.parent().unwrap(), dir] {
        fs::set_permissions(held, fs::Permissions::from_mode(0o700)).unwrap();
    }
    assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
    let watch = common::RenameWatch::on(dir);

    let release = std::sync::Barrier::new(launches);
    let runs: Vec<Run> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..launches)
            .map(|_| {
                scope.spawn(|| {
                    release.wait();
                    run_task_with(&home, &project, "Say hello.", &[])
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    for run in &runs {
        assert_eq!(
            exit_status(&run.trace(), "session_end"),
            "ok",
            "stdout:\n{}\nstderr:\n{}",
            run.stdout,
            run.stderr
        );
    }

    // Read as soon as the last launch exits, with no grace: the launch that held the claim
    // finished its write before exiting.
    let entries: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    let renames = watch.renames_onto(table.file_name().unwrap());
    println!("renames onto {}: {renames}", table.display());
    println!("token_tables/ after {launches} launches: {entries:?}");
    assert_eq!(
        renames, 1,
        "the table was renamed into place {renames} times"
    );
    common::assert_verified_token_table(home.path());
    assert_eq!(
        entries,
        [table.file_name().unwrap().to_string_lossy().into_owned()],
        "a lock or staged file was left behind"
    );
}

/// A launch whose `~/.murmur/token_tables/` the owner closed to `0500` counts with tables it
/// builds in process, exits as it otherwise would, prints nothing about the table, and records
/// one `token_table_unwritten` line before `session_end`; the directory stays `0500` and empty,
/// launch after launch.
#[cfg(target_os = "linux")]
#[test]
fn a_read_only_token_tables_directory_is_left_read_only() {
    use std::os::unix::fs::MetadataExt;
    let server = common::ScriptedServer::start(vec![
        end_turn("msg_ro_1", "Hello."),
        end_turn("msg_ro_2", "Hello again."),
    ]);
    let project = project(&http_manifest(
        "ro-tables",
        &server.endpoint,
        &session_ceiling(1_000_000),
    ));
    let home = home_with_driver();
    let table = common::token_table_path(home.path());
    let dir = table.parent().unwrap();
    fs::create_dir_all(dir).unwrap();
    if fs::metadata(dir).unwrap().uid() == 0 {
        println!("skipped: euid 0 can write a 0500 directory");
        return;
    }
    if fs::symlink_metadata(&table).is_ok() {
        fs::remove_file(&table).unwrap();
    }
    fs::set_permissions(dir.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o500)).unwrap();
    let table_name = table.file_name().unwrap().to_string_lossy().into_owned();

    let runs: Vec<Run> = (0..2)
        .map(|_| run_task_with(&home, &project, "Say hello.", &[]))
        .collect();
    let mode = fs::metadata(dir).unwrap().permissions().mode() & 0o777;
    let entries: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();

    for (launch, run) in runs.iter().enumerate() {
        let trace = run.trace();
        let context = format!("stdout:\n{}\nstderr:\n{}", run.stdout, run.stderr);
        assert_eq!(exit_status(&trace, "session_end"), "ok", "{context}");
        let unwritten = events(&trace, "token_table_unwritten");
        let [line] = &unwritten[..] else {
            panic!("expected one token_table_unwritten line, got {unwritten:?}\n{context}");
        };
        println!("launch {launch}: {line}");
        let session_start = events(&trace, "session_start")[0];
        assert_eq!(line["parent_id"], session_start["event_id"]);
        assert!(
            line["path"].as_str().unwrap().ends_with(&table_name),
            "{line}"
        );
        assert!(!line["reason"].as_str().unwrap().is_empty(), "{line}");
        let position = |event_type: &str| {
            trace
                .iter()
                .position(|event| event["event_type"] == event_type)
                .unwrap()
        };
        assert!(position("token_table_unwritten") < position("session_end"));
        assert!(
            !run.stderr.contains("token table") && !run.stderr.contains("token_tables"),
            "{context}"
        );
    }
    println!("token_tables/ after two launches: mode {mode:o}, entries {entries:?}");
    assert_eq!(mode, 0o500);
    assert_eq!(entries, Vec::<String>::new());
}

/// A ceiling capsule counts the same with the shared table `mur precompile` wrote as with the
/// tables built in process: the provider receives the same requests and every `inference` line
/// the same counts. The run that built in process leaves a verified table behind.
#[test]
fn shared_table_counts_match_the_in_process_build() {
    let server =
        common::ScriptedServer::start(two_turns().into_iter().chain(two_turns()).collect());
    let project = project(&http_manifest(
        "table-capsule",
        &server.endpoint,
        &session_ceiling(1_000_000),
    ));
    let prepared = home_with_driver();
    let driver_zip = common::find_file(
        &prepared.path().join(".murmur/artifacts"),
        "murmur-driver-anthropic-0.1.0.mur.zip",
    )
    .expect("the published driver");
    let precompile = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", prepared.path())
        .args(["precompile", driver_zip.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(precompile.status.success());
    common::assert_verified_token_table(prepared.path());
    let unprepared = home_with_driver();
    assert!(!common::token_table_path(unprepared.path()).exists());

    let mut traces = Vec::new();
    let mut requests_of_runs: Vec<Vec<String>> = Vec::new();
    for home in [&prepared, &unprepared] {
        let seen = server.requests().len();
        let run = run_task_with(
            home,
            &project,
            "Say hello.",
            &["--context", ESTIMATE_CONTEXT],
        );
        let trace = run.trace();
        assert_eq!(exit_status(&trace, "session_end"), "ok", "{}", run.stderr);
        requests_of_runs.push(
            server.requests()[seen..]
                .iter()
                .map(Value::to_string)
                .collect(),
        );
        traces.push(trace);
    }
    assert_eq!(
        requests_of_runs[0], requests_of_runs[1],
        "the provider must receive the same requests in every run"
    );
    let counts = |trace: &[Value]| -> Vec<(Value, Value, Value)> {
        events(trace, "inference")
            .into_iter()
            .map(|line| {
                (
                    line["input_tokens"].clone(),
                    line["output_tokens"].clone(),
                    line["tokens_basis"].clone(),
                )
            })
            .collect()
    };
    let (mapped, built) = (counts(&traces[0]), counts(&traces[1]));
    println!("inference counts (input, output, basis): {mapped:?}");
    assert_eq!(mapped.len(), 2);
    assert!(mapped.iter().all(|(_, _, basis)| basis == "estimate"));
    assert_eq!(mapped, built);
    assert_eq!(token_lines(&traces[0]), token_lines(&traces[1]));

    // Written by the run that built in process, on its way out.
    let deadline = Instant::now() + Duration::from_secs(30);
    while fs::metadata(common::token_table_path(unprepared.path())).is_err() {
        assert!(Instant::now() < deadline, "the run wrote no shared table");
        std::thread::sleep(Duration::from_millis(50));
    }
    common::assert_verified_token_table(unprepared.path());
}
