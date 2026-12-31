//! The process driver runner, end to end: `mur run` on a `transport: process` capsule spawns the
//! harness its driver names, drives it through the driver, and records what happened.
//!
//! Every test publishes the fixture process driver, points `inference.command` (or `PATH`) at the
//! fixture fake harness, and reads back `out/result.txt` and `trace.jsonl` from the session's
//! records directory under `~/.murmur/records/`. The fake harness is a bash script, so these tests are Unix-only — which
//! every platform murmur targets is.

#![cfg(unix)]

use crate::common;

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Output,
    time::{Duration, Instant},
};

use assert_cmd::Command;
use serde_json::Value;
use tempfile::TempDir;
use zip::{
    write::{FileOptions, SimpleFileOptions},
    CompressionMethod, ZipWriter,
};

const DRIVER: &str = "local/fixture-process-driver";
const DRIVER_VERSION: &str = "0.1.0";
const TOOL: &str = "echo-tool";

fn fixture_wasm() -> PathBuf {
    common::fixture_path("process-driver/tool/process-driver.wasm")
}

/// The build whose `describe().reports-usage` is `false` and whose `parse` reads no `usage` line.
fn no_usage_wasm() -> PathBuf {
    common::fixture_path("process-driver/tool/process-driver-no-usage.wasm")
}

fn fake_harness_source() -> PathBuf {
    common::fixture_path("process-driver/fake-harness")
}

fn echo_tool_wasm() -> PathBuf {
    common::fixture_path("run/components/echo-tool.wasm")
}

/// Pack `wasm` as a `runtime: wasm` tool artifact, the shape `create_driver_artifact_with_auth`
/// produces for drivers.
fn create_tool_artifact(dir: &Path, name: &str, version: &str, wasm: &Path) -> PathBuf {
    let path = dir.join(format!("{name}-{version}.mur.zip"));
    let mut zip = ZipWriter::new(fs::File::create(&path).unwrap());
    let options: SimpleFileOptions =
        FileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file("murmur.yaml", options).unwrap();
    writeln!(zip, "name: {name}").unwrap();
    writeln!(zip, "version: {version}").unwrap();
    writeln!(zip, "runtime: wasm").unwrap();
    zip.start_file("tool.wasm", options).unwrap();
    zip.write_all(&fs::read(wasm).unwrap()).unwrap();
    zip.finish().unwrap();
    path
}

/// How a capsule reaches its harness binary.
enum HarnessBinary {
    /// `inference.command` names the copied script outright.
    Command,
    /// Nothing is declared, so `describe().binary` — `fixture-cli` — is looked up on `PATH`.
    OnPath,
    /// Nothing is declared and nothing is on `PATH`.
    Missing,
}

/// A published driver (and optionally a tool), a project, and a copy of the fake harness.
struct Capsule {
    home: TempDir,
    project: TempDir,
    _artifacts: TempDir,
    /// Prepended to `PATH` for the `mur` process, so `fixture-cli` is found there or nowhere.
    bin_dir: PathBuf,
    manifest: PathBuf,
}

struct Built {
    binary: HarnessBinary,
    tool: bool,
    config: Option<String>,
    max_turns: Option<u32>,
    model: Option<String>,
    /// A hook artifact to publish and declare, as `(name, binding, wasm)`.
    hook: Option<(String, String, Vec<u8>)>,
    /// The driver component published as the capsule's driver. The default build reports usage;
    /// [`Built::reporting_no_usage`] picks the one that does not.
    driver_wasm: PathBuf,
    /// `capabilities.shell.allow`, each entry a bridged shell tool.
    shell: Vec<String>,
    /// `lifecycle.shell_grace_secs`.
    shell_grace_secs: Option<u64>,
    /// A `HOME` outside `/tmp`, so the run's files directory under it is at its host path for a
    /// harness on a contained class, whose `/tmp` is private.
    home_off_tmp: bool,
    /// Declares `capabilities.session_status`, which the `quota` profile's bridged calls need.
    session_status: bool,
    /// Names `capabilities.env.allow` declares beyond `HOME`, `PATH` and
    /// `FIXTURE_HARNESS_PROFILE`.
    env_allow: Vec<String>,
    /// Lines written under `inference:`, such as `  effort: high\n`.
    inference_lines: String,
    /// Lines appended to the published driver's own `murmur.yaml`, such as its
    /// `inference_settings:` declaration.
    driver_declares: String,
}

impl Built {
    /// A capsule whose harness is the fixture script, reached through `inference.command`.
    fn new() -> Self {
        Self {
            binary: HarnessBinary::Command,
            tool: false,
            config: None,
            max_turns: None,
            model: None,
            hook: None,
            driver_wasm: fixture_wasm(),
            shell: Vec::new(),
            shell_grace_secs: None,
            home_off_tmp: false,
            session_status: false,
            env_allow: Vec::new(),
            inference_lines: String::new(),
            driver_declares: String::new(),
        }
    }

    /// Also write `lines` under the capsule's `inference:`.
    fn inference_lines(mut self, lines: &str) -> Self {
        self.inference_lines = lines.to_string();
        self
    }

    /// Append `yaml` to the published driver's `murmur.yaml`.
    fn driver_declares(mut self, yaml: &str) -> Self {
        self.driver_declares = yaml.to_string();
        self
    }

    /// Also declare `names` under `capabilities.env.allow`.
    fn env_allow(mut self, names: &[&str]) -> Self {
        self.env_allow = names.iter().map(|name| name.to_string()).collect();
        self
    }

    fn with_hook(mut self, name: &str, binding: &str, wasm: Vec<u8>) -> Self {
        self.hook = Some((name.to_string(), binding.to_string(), wasm));
        self
    }

    /// Publish the `no-usage` build instead, whose `describe().reports-usage` is `false`.
    fn reporting_no_usage(mut self) -> Self {
        self.driver_wasm = no_usage_wasm();
        self
    }

    fn binary(mut self, binary: HarnessBinary) -> Self {
        self.binary = binary;
        self
    }

    fn with_tool(mut self) -> Self {
        self.tool = true;
        self
    }

    fn with_session_status(mut self) -> Self {
        self.session_status = true;
        self
    }

    /// Declare `binaries` under `capabilities.shell.allow`.
    fn shell(mut self, binaries: &[&str]) -> Self {
        self.shell = binaries.iter().map(|b| b.to_string()).collect();
        self
    }

    fn home_off_tmp(mut self) -> Self {
        self.home_off_tmp = true;
        self
    }

    fn shell_grace_secs(mut self, secs: u64) -> Self {
        self.shell_grace_secs = Some(secs);
        self
    }

    fn config(mut self, config: &str) -> Self {
        self.config = Some(config.to_string());
        self
    }

    fn max_turns(mut self, turns: u32) -> Self {
        self.max_turns = Some(turns);
        self
    }

    fn build(self) -> Capsule {
        let home = if self.home_off_tmp {
            common::scratch_off_tmp()
        } else {
            TempDir::new().unwrap()
        };
        let artifacts = TempDir::new().unwrap();
        let project = TempDir::new().unwrap();

        let driver = common::create_driver_artifact_with_auth(
            artifacts.path(),
            DRIVER,
            DRIVER_VERSION,
            &self.driver_wasm,
            &self.driver_declares,
        );
        common::publish_local(&home, &driver).success();

        let mut entries =
            format!("  - name: {DRIVER}\n    version: {DRIVER_VERSION}\n    runtime: driver\n");
        if self.tool {
            let tool =
                create_tool_artifact(artifacts.path(), TOOL, DRIVER_VERSION, &echo_tool_wasm());
            common::publish_local(&home, &tool).success();
            entries.push_str(&format!(
                "  - name: local/{TOOL}\n    version: {DRIVER_VERSION}\n    runtime: tool\n"
            ));
        }
        if let Some((name, binding, wasm)) = self.hook.as_ref() {
            let hook =
                common::hook_wat::create_hook_zip(artifacts.path(), name, binding, "none", wasm);
            common::publish_local(&home, &hook).success();
            entries.push_str(&format!(
                "  - name: local/{name}\n    version: {DRIVER_VERSION}\n    runtime: hook\n"
            ));
        }

        // Somewhere only this capsule's `PATH` points at, so `fixture-cli` is resolvable exactly
        // when a test says it should be.
        let bin_dir = project.path().join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let script = match self.binary {
            HarnessBinary::OnPath => Some(bin_dir.join("fixture-cli")),
            HarnessBinary::Command => Some(project.path().join("fake-harness")),
            HarnessBinary::Missing => None,
        };
        if let Some(script) = script.as_ref() {
            fs::copy(fake_harness_source(), script).unwrap();
            let mut perms = fs::metadata(script).unwrap().permissions();
            std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
            fs::set_permissions(script, perms).unwrap();
        }

        let command = match self.binary {
            HarnessBinary::Command => format!(
                "  command: {}\n",
                script.as_ref().unwrap().to_str().unwrap()
            ),
            HarnessBinary::OnPath | HarnessBinary::Missing => String::new(),
        };
        let model = self
            .model
            .map(|m| format!("  model: {m}\n"))
            .unwrap_or_default();
        let max_turns = self
            .max_turns
            .map(|t| format!("  max_turns: {t}\n"))
            .unwrap_or_default();
        let config = self
            .config
            .map(|c| format!("    config:\n      mode: {c}\n"))
            .unwrap_or_default();
        let shell = if self.shell.is_empty() {
            String::new()
        } else {
            format!("  shell:\n    allow: [{}]\n", self.shell.join(", "))
        };
        let session_status = if self.session_status {
            "  session_status:\n    read: true\n"
        } else {
            ""
        };
        let lifecycle = self
            .shell_grace_secs
            .map(|secs| format!("lifecycle:\n  shell_grace_secs: {secs}\n"))
            .unwrap_or_default();

        let env_allow = ["HOME", "PATH", "FIXTURE_HARNESS_PROFILE"]
            .into_iter()
            .map(str::to_string)
            .chain(self.env_allow)
            .collect::<Vec<_>>()
            .join(", ");
        let manifest = project.path().join("murmur.yaml");
        fs::write(
            &manifest,
            format!(
                "name: process-runner\nversion: 0.1.0\nartifacts:\n{entries}\
                 capabilities:\n  env:\n    allow: [{env_allow}]\n{shell}\
                 {session_status}inference:\n  transport: process\n  driver:\n    artifact: {DRIVER}\n{config}\
                 {command}{model}{max_turns}{inference_lines}{lifecycle}",
                inference_lines = self.inference_lines
            ),
        )
        .unwrap();

        Capsule {
            home,
            project,
            _artifacts: artifacts,
            bin_dir,
            manifest,
        }
    }
}

/// One `mur run`, with the harness profile and whatever else a test needs in the environment.
struct Run {
    output: Output,
    text: String,
    workdir: PathBuf,
    /// The session's records directory, or the records root when the run never staged a session.
    records_dir: PathBuf,
}

impl Capsule {
    fn run(&self, profile: &str, extra_env: &[(&str, &str)]) -> Run {
        self.run_with(profile, extra_env, &[])
    }

    /// [`Self::run`] with `extra_args` after `mur run`'s own.
    fn run_with(&self, profile: &str, extra_env: &[(&str, &str)], extra_args: &[&str]) -> Run {
        let mut command = Command::cargo_bin("mur").unwrap();
        command
            .env_clear()
            .env("HOME", self.home.path().to_str().unwrap())
            .env("PATH", self.path_value())
            .env("FIXTURE_HARNESS_PROFILE", profile)
            .current_dir(self.project.path());
        for (key, value) in extra_env {
            command.env(key, value);
        }
        let output = command
            .args([
                "run",
                "--manifest",
                self.manifest.to_str().unwrap(),
                "--task",
                "do the thing",
                "--verbose",
            ])
            .args(extra_args)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let workdir = if text.contains("workdir: ") {
            common::parse_workdir_from_stdout(&text)
        } else {
            self.project.path().to_path_buf()
        };
        let records_dir = if text.contains("records: ") {
            common::parse_records_from_stdout(&text)
        } else {
            common::records_root(self.home.path())
        };
        Run {
            output,
            text,
            workdir,
            records_dir,
        }
    }

    /// The bin directory first, so a `fixture-cli` placed there wins, then the host's own `PATH`
    /// so the fake harness's `sleep` / `env` / `ls` resolve.
    fn path_value(&self) -> String {
        format!(
            "{}:{}",
            self.bin_dir.display(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string())
        )
    }

    /// `mur precompile` on every artifact the capsule publishes, the driver and the echo tool, so
    /// a deadline counts from a warm start.
    fn precompile_driver(&self) {
        let zips: Vec<PathBuf> = fs::read_dir(self._artifacts.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.to_string_lossy().ends_with(".mur.zip"))
            .collect();
        assert!(
            !zips.is_empty(),
            "no artifacts in {:?}",
            self._artifacts.path()
        );
        let output = Command::cargo_bin("mur")
            .unwrap()
            .env("HOME", self.home.path())
            .current_dir(self.project.path())
            .arg("precompile")
            .args(&zips)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    fn trace_show(&self, records_dir: &Path) -> String {
        let output = Command::cargo_bin("mur")
            .unwrap()
            .env("HOME", self.home.path())
            .current_dir(self.project.path())
            .args([
                "trace",
                "show",
                records_dir.join("trace.jsonl").to_str().unwrap(),
            ])
            .output()
            .unwrap();
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    }
}

impl Run {
    fn succeeded(self) -> Self {
        assert!(
            self.output.status.success(),
            "mur run failed:\n{}",
            self.text
        );
        self
    }

    fn failed(self) -> Self {
        assert!(
            !self.output.status.success(),
            "mur run succeeded:\n{}",
            self.text
        );
        self
    }

    fn result(&self) -> String {
        fs::read_to_string(self.records_dir.join("out").join("result.txt")).unwrap_or_default()
    }

    fn trace_raw(&self) -> String {
        fs::read_to_string(self.records_dir.join("trace.jsonl")).unwrap_or_default()
    }

    fn events(&self) -> Vec<Value> {
        self.trace_raw()
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn of_type(&self, event_type: &str) -> Vec<Value> {
        self.events()
            .into_iter()
            .filter(|event| event["event_type"] == event_type)
            .collect()
    }

    fn one(&self, event_type: &str) -> Value {
        let mut found = self.of_type(event_type);
        assert_eq!(
            found.len(),
            1,
            "expected exactly one {event_type}, got {found:#?}\n{}",
            self.text
        );
        found.remove(0)
    }

    /// Panics unless the harness, which wrote its pid, and everything it started are gone within
    /// `limit`. The pid was written from inside the session's PID namespace, so the proof is read
    /// on the host: nothing runs in the harness's working directory any more.
    fn assert_harness_dead_within(&self, limit: Duration) {
        common::find_file(&self.workdir, "harness.pid")
            .unwrap_or_else(|| panic!("the profile wrote no harness.pid under {:?}", self.workdir));
        common::assert_nothing_runs_in_within(&self.workdir, limit);
    }
}

// ── S1: the happy path ────────────────────────────────────────────────────────

#[test]
fn s1_a_process_capsule_runs_its_harness_and_records_one_turn() {
    if common::skip_without_host_support(
        "s1_a_process_capsule_runs_its_harness_and_records_one_turn",
    ) {
        return;
    }
    println!("S1: `mur run` drives the harness through its driver and records the run");
    let capsule = Built::new().build();
    let run = capsule.run("happy", &[]).succeeded();

    assert_eq!(run.result(), "HAPPY-RESULT");

    let start = run.one("harness_start");
    assert_eq!(start["driver"], DRIVER);
    assert_eq!(start["driver_version"], DRIVER_VERSION);
    assert_eq!(start["harness"], "fixture-harness");
    assert_eq!(start["harness_version"], "fixture-harness 1.0.0");
    assert_eq!(start["version_tested"], true);
    assert_eq!(start["session_mode"], "new");
    assert_eq!(start["binary_source"], "inference.command");
    // A capsule that declares no tool and no runtime-provided grant has an empty inventory, so
    // it gets no bridge, and the harness still runs the task.
    assert_eq!(start["bridge_tools"], serde_json::json!([]));

    let session = run.one("harness_session");
    assert_eq!(session["harness_session_id"], "fixture-session-1");
    assert_eq!(session["auth"], "subscription");

    let inference = run.one("inference");
    assert_eq!(inference["decision"], "end_turn");

    let exit = run.one("harness_exit");
    assert_eq!(exit["cause"], "terminal");
    assert_eq!(exit["code"], 0);

    assert!(run.of_type("harness_warning").is_empty(), "{}", run.text);
    assert!(!run.text.contains("warning[W-RUN-002]"), "{}", run.text);
    assert!(!run.text.contains("warning[W-SEC-031]"), "{}", run.text);
}

/// `inference.effort` and `inference.thinking` reach the driver in its launch request unchanged,
/// and `harness_start` records what the request carried; an unset key reaches it as `none` and is
/// recorded as `null`.
#[test]
fn effort_and_thinking_reach_the_driver_and_harness_start() {
    if common::skip_without_host_support("effort_and_thinking_reach_the_driver_and_harness_start") {
        return;
    }
    for (lines, declares, result, effort, thinking) in [
        (
            "  effort: high\n  thinking: enabled\n",
            "inference_settings:\n  effort: [low, high]\n  thinking: [enabled, disabled]\n",
            "SETTINGS effort=high thinking=enabled",
            serde_json::json!("high"),
            serde_json::json!("enabled"),
        ),
        (
            "",
            "",
            "SETTINGS effort=none thinking=none",
            Value::Null,
            Value::Null,
        ),
    ] {
        let capsule = Built::new()
            .inference_lines(lines)
            .driver_declares(declares)
            .build();
        let run = capsule.run("settings", &[]).succeeded();
        assert_eq!(run.result(), result, "{}", run.text);
        let start = run.one("harness_start");
        assert_eq!(start.get("effort"), Some(&effort), "{start}");
        assert_eq!(start.get("thinking"), Some(&thinking), "{start}");
    }
}

// ── S2: the binary the driver names ───────────────────────────────────────────

#[test]
fn s2_the_binary_comes_from_describe_when_the_manifest_names_none() {
    if common::skip_without_host_support(
        "s2_the_binary_comes_from_describe_when_the_manifest_names_none",
    ) {
        return;
    }
    println!("S2: with no inference.command the driver's describe() binary is found on PATH");
    let capsule = Built::new().binary(HarnessBinary::OnPath).build();
    let run = capsule.run("happy", &[]).succeeded();

    let start = run.one("harness_start");
    assert_eq!(start["binary_source"], "the process driver's describe()");
    let binary = start["binary"].as_str().unwrap();
    assert!(binary.starts_with('/'), "{binary} is not absolute");
    assert!(binary.ends_with("/fixture-cli"), "{binary}");
    assert_eq!(run.result(), "HAPPY-RESULT");
}

#[test]
fn s2_a_binary_that_is_not_installed_is_refused() {
    if common::skip_without_host_support("s2_a_binary_that_is_not_installed_is_refused") {
        return;
    }
    println!("S2: with nothing named and nothing on PATH the launch is refused at E-RUN-006");
    let capsule = Built::new().binary(HarnessBinary::Missing).build();
    let run = capsule.run("happy", &[]).failed();

    assert!(run.text.contains("E-RUN-006"), "{}", run.text);
    assert!(run.text.contains("fixture-cli"), "{}", run.text);
    assert!(run.text.contains("describe"), "{}", run.text);
    // The refusal and its hint, alone: other lines carry doc links of their own.
    let refusal: String = run
        .text
        .lines()
        .skip_while(|line| !line.contains("E-RUN-006"))
        .take(2)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !refusal.contains("http"),
        "no install URL for any particular harness:\n{refusal}"
    );
}

// ── S3: a bridged tool call ───────────────────────────────────────────────────

#[test]
fn s3_the_harness_calls_a_capsule_tool_through_the_bridge() {
    if common::skip_without_host_support("s3_the_harness_calls_a_capsule_tool_through_the_bridge") {
        return;
    }
    println!("S3: a bridged tool call is executed by murmur and recorded under its bare name");
    let capsule = Built::new().with_tool().build();
    let run = capsule.run("tool", &[]).succeeded();

    assert!(run.result().contains("ping-7"), "{}", run.result());
    assert!(
        run.result().contains("\"isError\":false"),
        "{}",
        run.result()
    );

    let call = run.one("tool_call");
    assert_eq!(call["tool_name"], TOOL, "the name is recorded bare");
    assert_eq!(call["tool_call_id"], "c1");
    assert_eq!(call["status"], "ok");
    assert!(call["duration_ms"].is_number());

    let inferences = run.of_type("inference");
    assert_eq!(inferences.len(), 2, "{inferences:#?}");
    assert_eq!(inferences[0]["decision"], "tool_call");
    assert_eq!(inferences[1]["decision"], "end_turn");
    // The harness reaches its provider itself, through no runtime gateway.
    for inference in &inferences {
        assert!(inference.get("gateway_reached_ms").is_none(), "{inference}");
        assert!(
            inference.get("upstream_responded_ms").is_none(),
            "{inference}"
        );
    }

    let start = run.one("harness_start");
    // One declared tool and no `capabilities.session_status` grant: the bridge offers that tool
    // alone.
    assert_eq!(start["bridge_tools"], serde_json::json!([TOOL]));

    let shown = capsule.trace_show(&run.records_dir);
    assert!(shown.contains(TOOL), "{shown}");
    assert!(shown.contains("ok"), "{shown}");
}

// ── S14: concurrent bridged calls ─────────────────────────────────────────────

#[test]
fn s14_a_long_shell_call_does_not_hold_up_a_second_tool_call() {
    println!("S14: a bridged call is answered while a long shell call on the bridge still runs");
    if common::skip_without_host_support(
        "s14_a_long_shell_call_does_not_hold_up_a_second_tool_call",
    ) {
        return;
    }
    let capsule = Built::new()
        .with_tool()
        .shell(&["bash"])
        .shell_grace_secs(5)
        .build();
    let run = capsule.run("bridge-parallel", &[]).succeeded();
    assert!(
        run.result().contains("PARALLEL-RESULT"),
        "{}\n{}",
        run.result(),
        run.text
    );

    let calls = run.of_type("tool_call");
    let position = |id: &str| {
        calls
            .iter()
            .position(|call| call["tool_call_id"] == id)
            .unwrap_or_else(|| panic!("no tool_call {id}: {calls:#?}"))
    };
    let (c1, c2) = (position("c1"), position("c2"));
    assert!(
        c2 < c1,
        "the echo call returned while the shell call still ran: {calls:#?}"
    );
    let duration = |index: usize| calls[index]["duration_ms"].as_u64().unwrap();
    println!(
        "S14: c1 (bash) {} ms, c2 (echo-tool) {} ms",
        duration(c1),
        duration(c2)
    );
    assert!(
        duration(c2) < 2000,
        "the echo call waited behind the shell call: {calls:#?}"
    );
    assert!(
        duration(c1) >= 4000,
        "the shell call ran for its grace period: {calls:#?}"
    );
}

// ── S16: a long command on the bridge ─────────────────────────────────────────

/// The bridged call bound every S16 and S17 run sets.
const BRIDGE_BOUND: (&str, &str) = ("MURMUR_BRIDGE_CALL_SECS", "2");

/// The text of the answer the profile kept in `name`: the first content item of the JSON-RPC
/// response's result.
fn answer_text(run: &Run, name: &str) -> String {
    let path = common::find_file(&run.workdir, name)
        .unwrap_or_else(|| panic!("no {name} under {:?}\n{}", run.workdir, run.text));
    let raw = fs::read_to_string(&path).unwrap();
    let value: Value = serde_json::from_str(raw.trim())
        .unwrap_or_else(|error| panic!("{name} is not JSON ({error}): {raw}"));
    value["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{name} has no text: {raw}"))
        .to_string()
}

/// A fenced tool result's content, between the opening marker's line and the closing marker.
fn fenced_body(text: &str) -> &str {
    let (_, rest) = text
        .split_once('\n')
        .unwrap_or_else(|| panic!("not fenced: {text}"));
    let end = rest
        .rfind("\n</untrusted-content>")
        .unwrap_or_else(|| panic!("not fenced: {text}"));
    &rest[..end]
}

fn line_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.strip_prefix(&format!("{key}: ")))
}

/// The profile's `page-<n>.answer` files in order, as `(next_offset, output_bytes, page)`.
fn pages(run: &Run) -> Vec<(u64, u64, String)> {
    (1..)
        .map_while(|n| {
            common::find_file(&run.workdir, &format!("page-{n}.answer"))?;
            let text = answer_text(run, &format!("page-{n}.answer"));
            let body = fenced_body(&text).to_string();
            let next = line_value(&body, "next_offset").unwrap().parse().unwrap();
            let total = line_value(&body, "output_bytes").unwrap().parse().unwrap();
            let page = body
                .split_once("\n\n")
                .map(|(_, page)| page.to_string())
                .unwrap_or_default();
            Some((next, total, page))
        })
        .collect()
}

/// S1, S2 and S3 on one run of the default manifest: a command that runs four times the bound
/// returns its work id at the bound, `background-command wait` returns before the bound again and
/// again until it has exited, and `output` pages the whole log.
#[test]
fn s16_a_long_command_moves_to_the_background_at_the_bound_and_is_waited_for_and_read() {
    const TEST: &str =
        "s16_a_long_command_moves_to_the_background_at_the_bound_and_is_waited_for_and_read";
    if common::skip_without_host_support(TEST) {
        return;
    }
    let capsule = Built::new().with_tool().shell(&["bash"]).build();
    let run = capsule.run("long-command", &[BRIDGE_BOUND]).succeeded();
    assert!(run.result().contains("LONG-RESULT"), "{}", run.text);

    // S1: offered by default, returned at the bound with its work id.
    let start = run.one("harness_start");
    let tools = start["bridge_tools"].as_array().unwrap();
    assert!(
        tools.iter().any(|tool| tool == "background-command"),
        "{start}"
    );
    let call = run
        .of_type("tool_call")
        .into_iter()
        .find(|call| call["tool_call_id"] == "c1")
        .unwrap_or_else(|| panic!("no c1 tool_call\n{}", run.text));
    let duration = call["duration_ms"].as_u64().unwrap();
    assert!(duration < 4000, "the bash call took {duration} ms: {call}");
    let first = answer_text(&run, "long-c1.answer");
    let work_id = regex_work_id(&first);
    assert!(first.contains("still running"), "{first}");
    assert!(first.contains("background-command"), "{first}");
    let detached = run.one("shell_detached");
    println!("S1 shell_detached: {detached}");
    assert_eq!(detached["work_id"], work_id.as_str());
    assert_eq!(detached["demoted_by"], "call_limit");
    assert_eq!(detached["call_limit_ms"], 2000);
    assert!(detached.get("grace_ms").is_none(), "{detached}");

    // S2: waits capped at the bound, repeated until the exit.
    let lines = run.of_type("background_command");
    for line in &lines {
        println!("S2/S3 background_command: {line}");
    }
    let waits: Vec<&Value> = lines
        .iter()
        .filter(|line| line["operation"] == "wait")
        .collect();
    let running: Vec<&&Value> = waits
        .iter()
        .filter(|line| line["state"] == "running")
        .collect();
    assert!(running.len() >= 2, "{waits:#?}");
    for wait in &running {
        assert!(wait["waited_ms"].as_u64().unwrap() <= 3000, "{wait}");
    }
    let exited: Vec<&&Value> = waits
        .iter()
        .filter(|line| line["state"] == "exited")
        .collect();
    assert_eq!(exited.len(), 1, "{waits:#?}");
    assert_eq!(exited[0]["exit_code"], 3);
    let waited: u64 = waits
        .iter()
        .map(|line| line["waited_ms"].as_u64().unwrap())
        .sum();
    assert!(waited > 2000, "the waits sum to {waited} ms");
    for n in 1..=waits.len() {
        let text = answer_text(&run, &format!("wait-{n}.answer"));
        let secs: u64 = line_value(fenced_body(&text), "waited_secs")
            .unwrap()
            .parse()
            .unwrap();
        assert!(secs <= 2, "{text}");
    }
    let description = background_command_description(&run);
    assert!(
        description.contains("`wait_secs` defaults to 2, which is also the most it can be"),
        "{description}"
    );

    // S3: the final wait's tail, and the pages joined against the log.
    let last_wait = answer_text(&run, &format!("wait-{}.answer", waits.len()));
    let last = fenced_body(&last_wait);
    assert_eq!(line_value(last, "exit_code"), Some("3"), "{last}");
    assert_eq!(line_value(last, "status"), Some("error"), "{last}");
    assert_eq!(
        line_value(last, "output_shown"),
        Some("last 16384 bytes"),
        "{last}"
    );
    assert!(last.trim_end().ends_with("LONG-END"), "{last}");
    let pages = pages(&run);
    assert!(pages.len() >= 3, "{} pages", pages.len());
    let (_, total, _) = pages.last().unwrap().clone();
    assert_eq!(pages.last().unwrap().0, total);
    for (_, _, page) in &pages {
        assert!(page.len() <= 16_384, "{}", page.len());
    }
    let joined: String = pages.iter().map(|(_, _, page)| page.as_str()).collect();
    let log = fs::read_to_string(run.records_dir.join(format!("logs/{work_id}.log"))).unwrap();
    assert_eq!(joined.len() as u64, total);
    assert!(joined == log, "the pages joined differ from the log");
    for needle in ["LONG-START", "LONG-END", "Exit code: 3"] {
        assert!(log.contains(needle), "{needle} missing from the log");
    }
    let outputs = lines
        .iter()
        .filter(|line| line["operation"] == "output")
        .count();
    assert_eq!(outputs, pages.len());
}

/// A driver's `tool_call_limit_secs` bounds the session's bridged calls, and caps a
/// `MURMUR_BRIDGE_CALL_SECS` set above it: the command moves to the background at the capped bound
/// and the wait's advertised maximum is the capped one.
#[test]
fn s16_a_drivers_declared_limit_bounds_the_calls_and_caps_the_variable() {
    const TEST: &str = "s16_a_drivers_declared_limit_bounds_the_calls_and_caps_the_variable";
    if common::skip_without_host_support(TEST) {
        return;
    }
    let capsule = Built::new()
        .with_tool()
        .shell(&["bash"])
        .driver_declares("tool_call_limit_secs: 20\n")
        .build();
    let run = capsule
        .run("long-command", &[("MURMUR_BRIDGE_CALL_SECS", "50")])
        .succeeded();
    assert!(run.result().contains("LONG-RESULT"), "{}", run.text);

    let detached = run.one("shell_detached");
    assert_eq!(detached["demoted_by"], "call_limit", "{detached}");
    assert_eq!(detached["call_limit_ms"], 5000, "{detached}");
    let description = background_command_description(&run);
    assert!(
        description.contains("`wait_secs` defaults to 5, which is also the most it can be"),
        "{description}"
    );
}

/// The `background-command` description in the `tools/list` answer the profile kept.
fn background_command_description(run: &Run) -> String {
    let list =
        fs::read_to_string(common::find_file(&run.workdir, "tools-list.answer").unwrap()).unwrap();
    let list: Value = serde_json::from_str(list.trim()).unwrap();
    list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| {
            tool["name"]
                .as_str()
                .is_some_and(|name| name.ends_with("background-command"))
        })
        .unwrap_or_else(|| panic!("no background-command in {list}"))["description"]
        .as_str()
        .unwrap()
        .to_string()
}

fn regex_work_id(text: &str) -> String {
    let start = text
        .find("wrk_")
        .unwrap_or_else(|| panic!("no work id in {text}"));
    text[start..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect()
}

// ── S17: background jobs ──────────────────────────────────────────────────────

/// S4: background jobs holding a command's output are not killed when it exits. The call
/// returns at the exit plus the drain window, says the jobs run on and names their log; a job
/// finishes its work after the call, its later output lands in that log, and the session's end
/// stops the one that never ends.
#[test]
fn s17_background_jobs_outlive_their_command_and_end_with_the_session() {
    const TEST: &str = "s17_background_jobs_outlive_their_command_and_end_with_the_session";
    if common::skip_without_host_support(TEST) {
        return;
    }
    let capsule = Built::new().with_tool().shell(&["bash"]).build();
    let run = capsule.run("background-job", &[BRIDGE_BOUND]).succeeded();
    assert!(run.result().contains("BG-RESULT"), "{}", run.text);

    let call = run
        .of_type("tool_call")
        .into_iter()
        .find(|call| call["tool_call_id"] == "c1")
        .unwrap_or_else(|| panic!("no c1 tool_call\n{}", run.text));
    let duration = call["duration_ms"].as_u64().unwrap();
    assert!(duration < 3000, "the call took {duration} ms: {call}");
    assert_eq!(call["status"], "ok", "{call}");
    assert!(run.of_type("shell_detached").is_empty(), "{}", run.text);

    let answer = answer_text(&run, "bg-c1.answer");
    println!("S4 answer: {answer}");
    assert!(answer.contains("FIRST-DONE"), "{answer}");
    assert!(answer.contains("still running"), "{answer}");
    assert!(!answer.contains("killed"), "{answer}");
    let start = answer
        .find("goes to ")
        .map(|at| at + "goes to ".len())
        .unwrap_or_else(|| panic!("no log named: {answer}"));
    let log_path: String = answer[start..]
        .chars()
        .take_while(|c| !c.is_whitespace())
        .collect::<String>()
        .trim_end_matches('.')
        .to_string();
    assert!(log_path.contains("/logs/shell-"), "{log_path}");

    let late = common::find_file(&run.workdir, "late.txt")
        .unwrap_or_else(|| panic!("the job wrote no late.txt under {:?}", run.workdir));
    assert_eq!(fs::read_to_string(late).unwrap().trim(), "done");
    let log = fs::read_to_string(&log_path).unwrap();
    println!("S4 log {log_path}:\n{log}");
    assert!(log.contains("LATE-LINE"), "{log}");
    assert!(
        log.contains("Output after exit, from processes the command started:"),
        "{log}"
    );
    common::find_file(&run.workdir, "forever.pid").expect("the never-ending job wrote its pid");
    common::assert_nothing_runs_in_within(&run.workdir, Duration::from_secs(5));
}

/// S5: a never-ending background job ends with the session at its deadline.
#[test]
fn s17_a_never_ending_job_ends_with_the_session_at_its_deadline() {
    const TEST: &str = "s17_a_never_ending_job_ends_with_the_session_at_its_deadline";
    if common::skip_without_host_support(TEST) {
        return;
    }
    let capsule = Built::new().with_tool().shell(&["bash"]).build();
    capsule.precompile_driver();
    let started = Instant::now();
    let run = capsule.run_with("forever-job", &[BRIDGE_BOUND], &["--deadline", "6"]);
    let elapsed = started.elapsed();
    println!("S5: mur run returned after {elapsed:?}");
    assert!(
        elapsed < Duration::from_secs(20),
        "{elapsed:?}\n{}",
        run.text
    );
    assert!(run.text.contains("deadline_reached"), "{}", run.text);
    common::find_file(&run.workdir, "forever.pid").expect("the never-ending job wrote its pid");
    common::assert_nothing_runs_in_within(&run.workdir, Duration::from_secs(5));
}

/// S6: a command that outlives the bound runs on under the containment it started with: after
/// its call has returned it can read nothing outside its grants, write nothing there, and run no
/// program outside `shell.allow`.
#[test]
fn s17_a_command_past_the_bound_keeps_its_containment() {
    const TEST: &str = "s17_a_command_past_the_bound_keeps_its_containment";
    if common::skip_without_host_support(TEST)
        || capsule_runtime::skip_without_egress_namespace(TEST)
    {
        return;
    }
    let probe = common::scratch_off_tmp();
    const SENTINEL: &str = "SENTINEL-c0ffee-7d1e";
    fs::write(probe.path().join("sentinel.txt"), SENTINEL).unwrap();
    let program = probe.path().join("not-allowed");
    fs::write(&program, "#!/bin/sh\necho ESCAPED-EXEC\n").unwrap();
    let mut perms = fs::metadata(&program).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    fs::set_permissions(&program, perms).unwrap();

    let capsule = Built::new()
        .with_tool()
        .shell(&["bash"])
        .env_allow(&["FIXTURE_PROBE_DIR"])
        .build();
    let run = capsule
        .run(
            "escape-after-return",
            &[
                BRIDGE_BOUND,
                ("FIXTURE_PROBE_DIR", probe.path().to_str().unwrap()),
            ],
        )
        .succeeded();
    assert!(run.result().contains("ESCAPE-RESULT"), "{}", run.text);
    let detached = run.one("shell_detached");
    assert_eq!(detached["demoted_by"], "call_limit", "{detached}");

    let pages = pages(&run);
    let log: String = pages.iter().map(|(_, _, page)| page.as_str()).collect();
    println!("S6 log through `output`:\n{log}");
    assert!(log.contains("PROBES-END"), "{log}");
    let refused = |key: &str| {
        let line = log
            .lines()
            .find(|line| line.starts_with(&format!("{key}=")))
            .unwrap_or_else(|| panic!("no {key}= line in {log}"));
        line != format!("{key}=0")
    };
    for key in ["cat", "write", "exec"] {
        assert!(refused(key), "{key} was not refused:\n{log}");
    }
    assert!(
        log.contains("Permission denied") || log.contains("exec=126"),
        "{log}"
    );
    assert!(!log.contains(SENTINEL), "{log}");
    assert!(!log.contains("ESCAPED-EXEC"), "{log}");
    assert!(!run.trace_raw().contains(SENTINEL));
    assert!(!probe.path().join("escaped.txt").exists());
}

// ── S4: every failure kind ────────────────────────────────────────────────────

#[test]
fn s4_a_failed_turn_fails_the_run_and_names_its_kind() {
    if common::skip_without_host_support("s4_a_failed_turn_fails_the_run_and_names_its_kind") {
        return;
    }
    println!("S4: each failure-kind the harness reports comes back as E-RUN-033");
    for kind in [
        "auth",
        "quota",
        "max-turns",
        "canceled",
        "harness-error",
        "other",
    ] {
        let capsule = Built::new().build();
        let run = capsule.run(&format!("fail-{kind}"), &[]).failed();
        println!("  {kind}: exit {:?}", run.output.status.code());
        assert!(run.text.contains("E-RUN-033"), "{kind}: {}", run.text);
        assert!(run.text.contains(kind), "{kind}: {}", run.text);
        assert!(
            run.text.contains("the harness says so"),
            "{kind}: {}",
            run.text
        );
        let failed = run.one("harness_failed");
        assert_eq!(failed["kind"], kind);
        assert_eq!(failed["source"], "harness");
        if kind == "auth" {
            let shown = capsule.trace_show(&run.records_dir);
            assert!(
                shown.contains("harness failed (auth): the harness says so"),
                "{shown}"
            );
        }
    }
}

// ── S5: stdout ends without a terminal event ──────────────────────────────────

#[test]
fn s5_an_exit_without_a_terminal_event_is_classified_by_the_driver() {
    if common::skip_without_host_support(
        "s5_an_exit_without_a_terminal_event_is_classified_by_the_driver",
    ) {
        return;
    }
    println!("S5: EOF with no terminal event is handed to classify-exit");
    let capsule = Built::new().build();
    let run = capsule.run("exit-0", &[]).succeeded();
    assert_eq!(run.one("harness_exit")["cause"], "eof");
    assert_eq!(run.one("harness_exit")["code"], 0);

    let capsule = Built::new().build();
    let run = capsule.run("exit-3", &[]).failed();
    assert!(run.text.contains("E-RUN-033"), "{}", run.text);
    assert!(run.text.contains("harness-error"), "{}", run.text);
    assert!(run.text.contains("boom-on-stderr"), "{}", run.text);
    assert_eq!(run.one("harness_exit")["cause"], "eof");
    assert_eq!(run.one("harness_exit")["code"], 3);
}

// ── S6: inactivity and the exit grace ─────────────────────────────────────────

/// 1.5s of silence, so the three profiles below can be told apart in seconds.
const DEBUG_INACTIVITY_MS: &str = "1500";

#[test]
fn s6_a_silent_harness_is_killed_and_a_busy_one_is_not() {
    if common::skip_without_host_support("s6_a_silent_harness_is_killed_and_a_busy_one_is_not") {
        return;
    }
    println!("S6: the inactivity window kills a silent harness and never a working one");
    let debug = [("MURMUR_DEBUG_PROCESS_INACTIVITY_MS", DEBUG_INACTIVITY_MS)];

    // The `silent`/`chatty`/`bridge-busy` profiles exec `sleep`; under the class the harness runs
    // it only when `capabilities.shell.allow` grants it.
    let capsule = Built::new().shell(&["sleep"]).build();
    let started = Instant::now();
    let run = capsule.run("silent", &debug).failed();
    // A hang guard only, far inside the profile's `sleep 600`: a whole debug-build `mur run`
    // stretches with host load, so wall-clock time cannot prove the window. The runtime's own
    // record below does — E-RUN-035 and a `harness_exit` killed for `inactivity`.
    assert!(
        started.elapsed() < Duration::from_secs(120),
        "the silent harness was never killed for inactivity, took {:?}",
        started.elapsed()
    );
    assert!(run.text.contains("E-RUN-035"), "{}", run.text);
    run.assert_harness_dead_within(Duration::from_secs(5));
    let exit = run.one("harness_exit");
    assert_eq!(exit["cause"], "inactivity");
    assert_eq!(exit["killed"], true);
    // The silence is recorded as the failed model call it ended.
    let failed = run.one("inference");
    assert_eq!(failed["decision"], "error", "{failed}");
    assert_eq!(failed["stop_reason"], "error", "{failed}");
    assert_eq!(failed["error_code"], "harness_inactive", "{failed}");
    assert!(failed.get("provider_status").is_none(), "{failed}");

    // Three seconds of output, in half-second steps: each line resets the window.
    let capsule = Built::new().shell(&["sleep"]).build();
    let run = capsule.run("chatty", &debug).succeeded();
    assert_eq!(run.result(), "CHATTY-RESULT");
    assert_eq!(run.one("harness_exit")["cause"], "terminal");

    // The same again with nothing on stdout: only bridge traffic keeps it alive.
    let capsule = Built::new().with_tool().shell(&["sleep"]).build();
    let run = capsule.run("bridge-busy", &debug).succeeded();
    assert_eq!(run.result(), "BRIDGE-BUSY-RESULT");
    assert_eq!(run.one("harness_exit")["cause"], "terminal");
}

#[test]
fn s6_a_harness_that_lingers_after_its_terminal_event_is_killed() {
    if common::skip_without_host_support(
        "s6_a_harness_that_lingers_after_its_terminal_event_is_killed",
    ) {
        return;
    }
    println!("S6: a harness that ignores stdin closing is killed after the exit grace");
    let capsule = Built::new().shell(&["sleep"]).build();
    let started = Instant::now();
    let run = capsule.run("linger", &[]).succeeded();
    assert_eq!(run.result(), "LINGER");
    // Well inside the 60s the profile sleeps for: the run ended at the grace, not at the sleep.
    // The bound covers a whole debug-build `mur run`, staging and component compilation included.
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "the grace kill should have ended it, took {:?}",
        started.elapsed()
    );
    run.assert_harness_dead_within(Duration::from_secs(5));
    let exit = run.one("harness_exit");
    assert_eq!(exit["cause"], "terminal");
    assert_eq!(exit["killed"], true);
}

// ── What the harness prints after its terminal event ─────────────────────────

/// The `text` of every `harness_note`, in order.
fn note_texts(run: &Run) -> Vec<String> {
    run.of_type("harness_note")
        .into_iter()
        .map(|note| note["text"].as_str().unwrap().to_string())
        .collect()
}

/// The index of the first record of `event_type` in the trace.
fn position(events: &[Value], event_type: &str) -> usize {
    events
        .iter()
        .position(|event| event["event_type"] == event_type)
        .unwrap_or_else(|| panic!("no {event_type} in {events:#?}"))
}

#[test]
fn late_lines_printed_while_the_harness_exits_are_read_and_change_nothing() {
    if common::skip_without_host_support(
        "late_lines_printed_while_the_harness_exits_are_read_and_change_nothing",
    ) {
        return;
    }
    println!("S5/S6: a quota, a suggestion and a note printed after the result are read in the exit grace; a late text, answer and usage are notes");
    let capsule = Built::new().build();
    let run = capsule.run("late-lines", &[]).succeeded();
    for line in run.trace_raw().lines() {
        println!("{line}");
    }
    let events = run.events();
    assert_eq!(run.result(), "LATE-RESULT");
    let inference = run.one("inference");
    assert_eq!(inference["input_tokens"], 10);
    assert_eq!(inference["output_tokens"], 5);
    let task_end = run.one("task_end");
    assert_eq!(task_end["exit_status"], "ok");
    assert_eq!(task_end["input_tokens"], 10);
    assert_eq!(task_end["output_tokens"], 5);
    assert_eq!(task_end["turns"], 1);

    let quota = run.one("harness_quota");
    assert_eq!(
        quota["windows"],
        serde_json::json!([
            {"name": "five-hour", "used": 0.5, "resets_at_ms": 1792497600000_u64},
            {"name": "seven-day", "used": 0.2}
        ])
    );
    assert_eq!(run.one("harness_suggestion")["text"], "run the tests next");
    let exit = run.one("harness_exit");
    assert_eq!(exit["cause"], "terminal");
    assert_eq!(exit["killed"], false);
    let exit_at = position(&events, "harness_exit");
    assert!(position(&events, "harness_quota") < exit_at);
    assert!(position(&events, "harness_suggestion") < exit_at);
    assert!(position(&events, "inference") < position(&events, "harness_quota"));
    assert_eq!(
        note_texts(&run),
        [
            "a diagnostic the harness printed late",
            "text after the turn's terminal event, ignored",
            "turn-end after the turn's terminal event, ignored",
            "usage after the turn's terminal event, ignored",
        ]
    );
    for note in run.of_type("harness_note") {
        assert!(events.iter().position(|e| e == &note).unwrap() < exit_at);
    }
}

#[test]
fn late_lines_after_the_grace_are_never_read() {
    if common::skip_without_host_support("late_lines_after_the_grace_are_never_read") {
        return;
    }
    println!("S7: a harness still running when the 3 s exit grace ends is killed, and what it would have printed later is not recorded");
    let capsule = Built::new().build();
    let run = capsule.run("late-after-grace", &[]).succeeded();
    assert_eq!(run.result(), "GRACE-RESULT");
    run.assert_harness_dead_within(Duration::from_secs(5));
    let exit = run.one("harness_exit");
    assert_eq!(exit["cause"], "terminal");
    assert_eq!(exit["killed"], true);
    assert!(run.of_type("harness_quota").is_empty());
    assert!(run.of_type("harness_suggestion").is_empty());
    assert!(note_texts(&run).is_empty(), "{:?}", note_texts(&run));
    assert_eq!(run.one("task_end")["exit_status"], "ok");
    // The kill came at the grace: about 3 s after the terminal event, well before the 5 s the
    // profile waits before printing.
    let waited =
        exit["timestamp"].as_u64().unwrap() - run.one("inference")["timestamp"].as_u64().unwrap();
    println!("harness_exit came {waited} ms after the inference record");
    assert!((2_900..5_000).contains(&waited), "{waited} ms");
}

#[test]
fn an_exhausted_quota_is_recorded_and_never_acted_on() {
    if common::skip_without_host_support("an_exhausted_quota_is_recorded_and_never_acted_on") {
        return;
    }
    println!("S9: a window reported exhausted is recorded and the turn runs as it would have");
    let capsule = Built::new().build();
    let run = capsule.run("quota-exhausted", &[]).succeeded();
    assert_eq!(run.result(), "EXHAUSTED-RESULT");
    assert_eq!(
        run.one("harness_quota")["windows"],
        serde_json::json!([{"name": "five-hour", "used": 1.0, "state": "exhausted"}])
    );
    assert!(run.of_type("harness_warning").is_empty());
    assert!(run.of_type("harness_failed").is_empty());
    assert!(run.of_type("harness_retry").is_empty());
    assert_eq!(run.one("inference")["decision"], "end_turn");
    assert_eq!(run.one("task_end")["exit_status"], "ok");
    assert_eq!(run.one("harness_exit")["killed"], false);
    assert!(!run.text.to_lowercase().contains("quota"), "{}", run.text);
    assert!(
        !run.text.to_lowercase().contains("exhausted"),
        "{}",
        run.text
    );
}

#[test]
fn trace_show_prints_the_latest_quota_window_per_name() {
    if common::skip_without_host_support("trace_show_prints_the_latest_quota_window_per_name") {
        return;
    }
    println!("S10: `mur trace show` prints one quota line per window name, latest values, under ── Harness ──");
    let capsule = Built::new().with_session_status().build();
    let run = capsule.run("quota", &[]).succeeded();
    assert_eq!(run.result(), "QUOTA-RESULT");
    assert_eq!(run.of_type("harness_quota").len(), 2);
    let shown = capsule.trace_show(&run.records_dir);
    println!("{shown}");
    let harness = shown
        .split("── Harness ──")
        .nth(1)
        .unwrap_or_else(|| panic!("no harness section in {shown}"));
    let harness = harness.split("\n\n").next().unwrap();
    let lines: Vec<&str> = harness
        .lines()
        .filter(|l| l.starts_with("quota "))
        .collect();
    assert_eq!(
        lines,
        [
            "quota five-hour: used 0.5, warning",
            "quota seven-day: used 0.1, 10080 min window"
        ]
    );

    let plain = capsule.run("happy", &[]).succeeded();
    let shown = capsule.trace_show(&plain.records_dir);
    assert!(!shown.contains("quota "), "{shown}");
}

// ── S7: exactly the declared environment ──────────────────────────────────────

/// An unconfined session's harness starts from the operator's whole environment: an undeclared
/// host variable and `HOME` reach it, as `harness_start.env_names` records.
#[test]
fn s7_an_unconfined_harness_inherits_the_operators_environment() {
    let capsule = Built::new().with_tool().build();
    let run = capsule
        .run_with(
            "env",
            &[("FIXTURE_UNDECLARED_SENTINEL", "reaches-the-harness")],
            &["--unconfined"],
        )
        .succeeded();
    let start = run.one("harness_start");
    let env_names = names(&start["env_names"]);
    for name in ["FIXTURE_UNDECLARED_SENTINEL", "HOME", "MURMUR_RUNTIME_DIR"] {
        assert!(env_names.contains(&name), "{name} not in {env_names:?}");
    }
    assert_eq!(
        run.one("session_start")["containment_achieved"],
        "unconfined"
    );
}

#[test]
fn s7_the_harness_sees_exactly_what_was_declared_and_set() {
    if common::skip_without_host_support("s7_the_harness_sees_exactly_what_was_declared_and_set") {
        return;
    }
    println!("S7: the harness environment is the allowlist plus the plan's env-set, nothing else");
    // The `env` profile execs `env | cut | sort | tr` and `ls`; under the class the harness runs
    // them only when `capabilities.shell.allow` grants them.
    // The harness lists its files directory under `HOME`, which on a contained class is reached
    // at its host path only off `/tmp`.
    let capsule = Built::new()
        .with_tool()
        .shell(&["env", "cut", "sort", "tr", "ls"])
        .home_off_tmp()
        .build();
    let run = capsule
        .run(
            "env",
            &[("FIXTURE_UNDECLARED_SENTINEL", "must-not-reach-the-harness")],
        )
        .succeeded();

    let notes: Vec<String> = run
        .of_type("harness_note")
        .into_iter()
        .map(|note| note["text"].as_str().unwrap().to_string())
        .collect();
    let env_note = notes
        .iter()
        .find(|note| note.starts_with("env "))
        .unwrap_or_else(|| panic!("no env note in {notes:#?}"));
    // bash sets PWD, SHLVL, _ and OLDPWD itself; they are not inherited and not the runtime's.
    let mut names: Vec<&str> = env_note["env ".len()..]
        .split(',')
        .filter(|name| !name.is_empty())
        .filter(|name| !matches!(*name, "PWD" | "SHLVL" | "_" | "OLDPWD"))
        .collect();
    names.sort_unstable();
    // On a contained class the harness also carries the session's TMPDIR/TMP/TEMP, like every
    // command — see the process environment reference.
    assert_eq!(
        names.join(","),
        "FIXTURE_BRIDGE_TOKEN,FIXTURE_BRIDGE_TOOLS,FIXTURE_BRIDGE_URL,FIXTURE_FILES,\
         FIXTURE_HARNESS_PROFILE,HOME,MURMUR_RECORDS_DIR,MURMUR_RUNTIME_DIR,PATH,TEMP,TMP,TMPDIR",
        "{env_note}"
    );
    assert!(
        !env_note.contains("FIXTURE_UNDECLARED_SENTINEL"),
        "{env_note}"
    );

    let files_note = notes
        .iter()
        .find(|note| note.starts_with("files "))
        .unwrap_or_else(|| panic!("no files note in {notes:#?}"));
    let mut parts = files_note.split_whitespace();
    parts.next();
    assert_eq!(parts.next(), Some("drwx------"), "{files_note}");
    let files_dir = PathBuf::from(parts.next().unwrap());
    // The run's files sit beside the session's runtime directory, outside the work folder.
    let sessions = capsule.home.path().join(".murmur").join("sessions");
    assert!(
        files_dir.starts_with(&sessions) && !files_dir.starts_with(&run.workdir),
        "{files_dir:?} is not under {sessions:?}"
    );
    assert!(
        !files_dir.exists(),
        "the run's files directory outlived the run: {files_dir:?}"
    );

    let start = run.one("harness_start");
    assert_eq!(
        start["env_names"],
        serde_json::json!([
            "FIXTURE_BRIDGE_TOKEN",
            "FIXTURE_BRIDGE_TOOLS",
            "FIXTURE_BRIDGE_URL",
            "FIXTURE_FILES",
            "FIXTURE_HARNESS_PROFILE",
            "HOME",
            "MURMUR_RECORDS_DIR",
            "MURMUR_RUNTIME_DIR",
            "PATH",
            "TEMP",
            "TMP",
            "TMPDIR"
        ])
    );
    assert_eq!(start["files"], serde_json::json!(["config.json"]));
    assert_eq!(
        start["account_env_unset"],
        serde_json::json!(["LOGNAME", "USER"])
    );

    // The bridge's bearer token reaches the harness through an environment value, and no
    // environment value is ever recorded.
    let trace = run.trace_raw();
    assert!(!trace.contains("bearer"), "a token shape reached the trace");
    assert!(
        !trace.contains("FIXTURE_BRIDGE_TOKEN=") && !trace.contains("must-not-reach-the-harness"),
        "an environment value reached the trace"
    );
}

// ── S8: an untested harness version ───────────────────────────────────────────

#[test]
fn s8_an_untested_harness_version_warns_and_runs() {
    if common::skip_without_host_support("s8_an_untested_harness_version_warns_and_runs") {
        return;
    }
    println!("S8: an untested harness version is W-RUN-002 and nothing more");
    let capsule = Built::new().build();
    let run = capsule.run("old-version", &[]).succeeded();

    assert_eq!(run.result(), "OLD-VERSION-RESULT");
    assert!(run.text.contains("warning[W-RUN-002]"), "{}", run.text);
    assert!(run.text.contains("0.9.0"), "{}", run.text);
    assert!(run.text.contains("1.0.0"), "{}", run.text);

    let start = run.one("harness_start");
    assert_eq!(start["version_tested"], false);
    assert_eq!(start["harness_version"], "fixture-harness 0.9.0");

    let warning = run.one("harness_warning");
    assert_eq!(warning["code"], "W-RUN-002");

    let shown = capsule.trace_show(&run.records_dir);
    assert!(shown.contains("warning W-RUN-002"), "{shown}");
}

// ── S9: the attempt's turn budget ─────────────────────────────────────────────

#[test]
fn s9_a_turn_past_max_turns_kills_the_harness() {
    if common::skip_without_host_support("s9_a_turn_past_max_turns_kills_the_harness") {
        return;
    }
    println!("S9: opening a turn past inference.max_turns ends the run at once");
    let capsule = Built::new().max_turns(2).build();
    let run = capsule.run("turns", &[]).failed();

    assert!(run.text.contains("E-RUN-033"), "{}", run.text);
    assert!(run.text.contains("max-turns"), "{}", run.text);
    let failed = run.one("harness_failed");
    assert_eq!(failed["kind"], "max-turns");
    assert_eq!(failed["source"], "runtime");
    assert_eq!(run.of_type("inference").len(), 2);
    assert_eq!(run.one("harness_exit")["cause"], "max_turns");
    run.assert_harness_dead_within(Duration::from_secs(5));

    // The attempt's `Err` is named in the trace, before the task it ended.
    let task_failed = run.one("task_failed");
    assert_eq!(task_failed["cause"], "runtime_error");
    assert!(
        task_failed["reason"]
            .as_str()
            .unwrap()
            .contains("max-turns"),
        "{task_failed}"
    );
    let task_end = run.one("task_end");
    assert_eq!(task_end["exit_status"], "failed");
    assert_eq!(task_failed["task_id"], task_end["task_id"]);
    let events = run.events();
    let position = |event_type: &str| {
        events
            .iter()
            .position(|event| event["event_type"] == event_type)
            .unwrap()
    };
    assert!(position("task_failed") < position("task_end"));
}

#[test]
fn s9_thinking_does_not_spend_a_turn() {
    if common::skip_without_host_support("s9_thinking_does_not_spend_a_turn") {
        return;
    }
    println!("S9: thinking and deltas do not open a turn, so one turn is enough");
    let capsule = Built::new().max_turns(1).build();
    let run = capsule.run("thinking", &[]).succeeded();
    assert_eq!(run.result(), "THINKING-RESULT");
    assert_eq!(run.of_type("inference").len(), 1);
}

// ── S10: a harness billing to an API key ──────────────────────────────────────

#[test]
fn s10_a_non_subscription_harness_session_warns_and_runs() {
    if common::skip_without_host_support("s10_a_non_subscription_harness_session_warns_and_runs") {
        return;
    }
    println!("S10: a harness session that is not a subscription is W-SEC-031 and nothing more");
    let capsule = Built::new().build();
    let run = capsule.run("api-key", &[]).succeeded();

    assert_eq!(run.result(), "API-KEY-RESULT");
    assert!(run.text.contains("warning[W-SEC-031]"), "{}", run.text);
    assert!(run.text.contains("api-key"), "{}", run.text);

    let warning = run.one("harness_warning");
    assert_eq!(warning["code"], "W-SEC-031");
    assert_eq!(run.one("harness_session")["auth"], "api-key");
}

// ── S11: the manifest rule ────────────────────────────────────────────────────

#[test]
fn s11_a_process_manifest_without_a_driver_is_refused() {
    println!("S11: a process manifest that names no driver is refused at parse");
    for inference in [
        "inference:\n  transport: process\n  command: some-cli\n",
        "inference:\n  transport: process\n  model: some-model\n",
    ] {
        let home = TempDir::new().unwrap();
        let project = TempDir::new().unwrap();
        let manifest = project.path().join("murmur.yaml");
        fs::write(
            &manifest,
            format!("name: no-driver\nversion: 0.1.0\nartifacts: []\n{inference}"),
        )
        .unwrap();
        let output = Command::cargo_bin("mur")
            .unwrap()
            .env("HOME", home.path())
            .current_dir(project.path())
            .args([
                "run",
                "--manifest",
                manifest.to_str().unwrap(),
                "--task",
                "hi",
            ])
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!output.status.success(), "{text}");
        assert!(text.contains("E-MAN-003"), "{text}");
        assert!(text.contains("inference.driver.artifact"), "{text}");
        assert!(text.contains("murmur/driver-claude-code"), "{text}");
    }
}

// ── S12: the driver refuses to launch ─────────────────────────────────────────

#[test]
fn s12_a_driver_that_refuses_to_launch_fails_the_run_before_anything_is_spawned() {
    if common::skip_without_host_support(
        "s12_a_driver_that_refuses_to_launch_fails_the_run_before_anything_is_spawned",
    ) {
        return;
    }
    println!("S12: a launch the driver refuses is E-RUN-034 and no harness_start");
    let capsule = Built::new().config("refuse-launch").build();
    let run = capsule.run("happy", &[]).failed();

    assert!(run.text.contains("E-RUN-034"), "{}", run.text);
    assert!(run.text.contains(DRIVER), "{}", run.text);
    assert!(run.text.contains("launch"), "{}", run.text);
    assert!(
        run.text.contains("launch refused by config"),
        "{}",
        run.text
    );
    assert!(run.of_type("harness_start").is_empty());
    assert!(run.of_type("harness_exit").is_empty());
}

// ── S13: the harness's own token counts ───────────────────────────────────────

#[test]
fn s13_a_reported_turn_carries_the_harness_counts_everywhere() {
    if common::skip_without_host_support(
        "s13_a_reported_turn_carries_the_harness_counts_everywhere",
    ) {
        return;
    }
    println!("S13: the trace, the totals and `mur trace show` all carry the harness's numbers");
    let capsule = Built::new().build();
    let run = capsule.run("usage", &[]).succeeded();
    assert_eq!(run.result(), "USAGE-RESULT");

    // The harness reported `in=120 out=4 …` and then `in=120 out=30`; one turn closed, so the
    // turn is charged the second report's totals in full.
    let inference = run.one("inference");
    assert_eq!(inference["input_tokens"], 120);
    assert_eq!(inference["output_tokens"], 30);
    assert_eq!(inference["cached_tokens"], 900);
    assert_eq!(inference["cache_write_tokens"], 64);
    assert_eq!(inference["thinking_tokens"], 2);
    // There is one measurement on this transport and it is recorded once.
    assert!(
        inference.get("input_tokens_actual").is_none(),
        "{inference}"
    );
    assert!(
        inference.get("output_tokens_actual").is_none(),
        "{inference}"
    );

    let task_end = run.one("task_end");
    assert_eq!(task_end["input_tokens"], 120);
    assert_eq!(task_end["output_tokens"], 30);
    let session_end = run.one("session_end");
    assert_eq!(session_end["total_input_tokens"], 120);
    assert_eq!(session_end["total_output_tokens"], 30);

    // The same numbers in the session summary, and a provider line naming only what the harness
    // reported: there is no `*_actual` pair on this transport to sum.
    let shown = capsule.trace_show(&run.records_dir);
    assert!(shown.contains("input:      120"), "{shown}");
    assert!(shown.contains("output:     30"), "{shown}");
    assert!(shown.contains("total:      150"), "{shown}");
    assert!(
        shown.contains("provider:   cached 900, cache write 64, thinking 2"),
        "{shown}"
    );
}

/// Absent and zero are different facts. A driver that reports nothing writes neither key; a
/// harness that reports spending none writes both, as `0`.
#[test]
fn s13_an_unreporting_driver_writes_no_counts_and_a_reported_zero_writes_zero() {
    if common::skip_without_host_support(
        "s13_an_unreporting_driver_writes_no_counts_and_a_reported_zero_writes_zero",
    ) {
        return;
    }
    println!("S13: absent is not zero");
    let silent = Built::new().reporting_no_usage().build();
    let run = silent.run("usage", &[]).succeeded();
    let inference = run.one("inference");
    assert!(inference.get("input_tokens").is_none(), "{inference}");
    assert!(inference.get("output_tokens").is_none(), "{inference}");
    assert!(inference.get("thinking_tokens").is_none(), "{inference}");
    let raw = run.trace_raw();
    assert!(
        !raw.lines()
            .any(|line| line.contains(r#""event_type":"inference""#)
                && line.contains(r#""input_tokens""#)),
        "{raw}"
    );

    let capsule = Built::new().build();
    let zero = capsule.run("usage-zero", &[]).succeeded();
    let inference = zero.one("inference");
    assert_eq!(inference["input_tokens"], 0);
    assert_eq!(inference["output_tokens"], 0);
    assert!(
        zero.trace_raw()
            .contains(r#""input_tokens":0,"output_tokens":0"#),
        "{}",
        zero.trace_raw()
    );
}

/// Each report is the run's total, so the second turn is charged the growth alone.
#[test]
fn s13_cumulative_reports_are_attributed_turn_by_turn() {
    if common::skip_without_host_support("s13_cumulative_reports_are_attributed_turn_by_turn") {
        return;
    }
    println!("S13: two turns, each charged only what grew");
    let capsule = Built::new().with_tool().build();
    let run = capsule.run("usage-turns", &[]).succeeded();
    let inferences = run.of_type("inference");
    assert_eq!(inferences.len(), 2, "{inferences:#?}");
    assert_eq!(inferences[0]["input_tokens"], 40);
    assert_eq!(inferences[0]["output_tokens"], 20);
    assert_eq!(inferences[1]["input_tokens"], 60);
    assert_eq!(inferences[1]["output_tokens"], 30);
    let session_end = run.one("session_end");
    assert_eq!(session_end["total_input_tokens"], 100);
    assert_eq!(session_end["total_output_tokens"], 50);
}

/// A hook bound to `on-inference` is handed what the trace record holds — and `0` where the
/// trace holds absent, because `murmur:hook`'s `inference-event` has no optional count.
///
/// The hook traps exactly when it is handed the numbers named here, and a trap writes
/// `logs/hook-<name>.log` in the session's records directory; that file's presence is the
/// assertion, in both directions.
#[test]
fn s13_a_hook_is_handed_the_numbers_the_trace_holds() {
    if common::skip_without_host_support("s13_a_hook_is_handed_the_numbers_the_trace_holds") {
        return;
    }
    println!("S13: on-inference sees the trace's counts, and zero where the trace says nothing");
    let armed = |run: &Run, hook: &str| run.records_dir.join(format!("logs/hook-{hook}.log"));

    // Reported: the hook armed at the trace's own numbers fires, and one armed at zero does not.
    for (hook, tokens, expected) in [
        ("matches", (120_u64, 30_u64), true),
        ("zeros", (0, 0), false),
    ] {
        let capsule = Built::new()
            .with_hook(
                hook,
                "on-inference",
                common::hook_wat::inference_tokens_trap_hook_wasm(tokens.0, tokens.1),
            )
            .build();
        let run = capsule.run("usage", &[]).succeeded();
        assert_eq!(run.one("inference")["input_tokens"], 120);
        assert_eq!(
            armed(&run, hook).exists(),
            expected,
            "hook armed at {tokens:?}: {}",
            run.text
        );
    }

    // Unreported: the trace holds neither key, and the hook is handed zeros.
    let capsule = Built::new()
        .reporting_no_usage()
        .with_hook(
            "zeros",
            "on-inference",
            common::hook_wat::inference_tokens_trap_hook_wasm(0, 0),
        )
        .build();
    let run = capsule.run("usage", &[]).succeeded();
    assert!(run.one("inference").get("input_tokens").is_none());
    assert!(armed(&run, "zeros").exists(), "{}", run.text);
}

// ── S15: the harness runs as the host's account ───────────────────────────────

/// One `account` profile run of `capsule`: its `account` note, the names its `env` note lists,
/// and the run, whose records live as long as `capsule` does.
fn account_run(capsule: &Capsule, extra_env: &[(&str, &str)]) -> (String, Vec<String>, Run) {
    let run = capsule.run("account", extra_env).succeeded();
    assert_eq!(run.result(), "ACCOUNT-RESULT");
    let notes: Vec<String> = run
        .of_type("harness_note")
        .into_iter()
        .map(|note| note["text"].as_str().unwrap().to_string())
        .collect();
    let account = notes
        .iter()
        .find(|note| note.starts_with("account "))
        .unwrap_or_else(|| panic!("no account note in {notes:#?}"))
        .clone();
    let env_names = notes
        .iter()
        .find(|note| note.starts_with("env "))
        .unwrap_or_else(|| panic!("no env note in {notes:#?}"))["env ".len()..]
        .split(',')
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();
    (account, env_names, run)
}

fn names(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .unwrap_or_else(|| panic!("not an array: {value}"))
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect()
}

#[test]
fn s15_the_harness_runs_as_the_hosts_account() {
    if common::skip_without_host_support("s15_the_harness_runs_as_the_hosts_account") {
        return;
    }
    println!("S15: the harness gets the host's USER and LOGNAME and no credential");
    // The `account` profile execs `env | cut | sort | tr`; under the class the harness runs them
    // only when `capabilities.shell.allow` grants them.
    let capsule = Built::new().shell(&["env", "cut", "sort", "tr"]).build();
    let (account, env_names, run) = account_run(
        &capsule,
        &[
            ("USER", "murmur-fixture-user"),
            ("LOGNAME", "murmur-fixture-login"),
            ("ANTHROPIC_API_KEY", "sentinel-anthropic"),
            ("OPENAI_API_KEY", "sentinel-openai"),
            ("GITHUB_TOKEN", "sentinel-github"),
        ],
    );

    assert_eq!(
        account,
        "account USER=murmur-fixture-user LOGNAME=murmur-fixture-login"
    );
    for name in ["LOGNAME", "USER"] {
        assert!(env_names.iter().any(|n| n == name), "{env_names:?}");
    }
    for name in ["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "GITHUB_TOKEN"] {
        assert!(!env_names.iter().any(|n| n == name), "{env_names:?}");
    }

    let start = run.one("harness_start");
    let delivered = names(&start["env_names"]);
    assert!(
        delivered.contains(&"LOGNAME") && delivered.contains(&"USER"),
        "{delivered:?}"
    );
    assert_eq!(start["account_env_unset"], serde_json::json!([]));

    let trace = run.trace_raw();
    for sentinel in ["sentinel-anthropic", "sentinel-openai", "sentinel-github"] {
        assert!(!trace.contains(sentinel), "{sentinel} reached the trace");
    }
}

#[test]
fn s15_a_host_without_account_names_hands_the_harness_none() {
    if common::skip_without_host_support("s15_a_host_without_account_names_hands_the_harness_none")
    {
        return;
    }
    println!("S15: a host that sets neither name leaves both unset and the record says so");
    let capsule = Built::new().shell(&["env", "cut", "sort", "tr"]).build();
    let (account, env_names, run) = account_run(&capsule, &[]);

    assert_eq!(account, "account USER=unset LOGNAME=unset");
    assert!(
        !env_names.iter().any(|n| n == "USER" || n == "LOGNAME"),
        "{env_names:?}"
    );
    let start = run.one("harness_start");
    let delivered = names(&start["env_names"]);
    assert!(
        !delivered.contains(&"USER") && !delivered.contains(&"LOGNAME"),
        "{delivered:?}"
    );
    assert_eq!(
        start["account_env_unset"],
        serde_json::json!(["LOGNAME", "USER"])
    );
}

#[test]
fn s15_one_account_name_never_supplies_the_other() {
    if common::skip_without_host_support("s15_one_account_name_never_supplies_the_other") {
        return;
    }
    println!("S15: a host that sets only USER delivers USER and no LOGNAME");
    let capsule = Built::new().shell(&["env", "cut", "sort", "tr"]).build();
    let (account, env_names, run) = account_run(&capsule, &[("USER", "murmur-fixture-user")]);

    assert_eq!(account, "account USER=murmur-fixture-user LOGNAME=unset");
    assert!(env_names.iter().any(|n| n == "USER"), "{env_names:?}");
    assert!(!env_names.iter().any(|n| n == "LOGNAME"), "{env_names:?}");
    let start = run.one("harness_start");
    assert_eq!(start["account_env_unset"], serde_json::json!(["LOGNAME"]));
}
