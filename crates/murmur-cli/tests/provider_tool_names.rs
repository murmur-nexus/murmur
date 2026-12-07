//! A `capabilities.shell.allow` name a provider refuses as an API tool name (`E-CAP-023`): under
//! `inference.transport: http` each entry is sent as a tool name, so `mur doctor` reports one
//! outside `^[a-zA-Z0-9_-]{1,128}$` and `mur run` refuses it before any request. With
//! `code_mode.tools_visible: false` the model is offered only the code mode tool, so no entry is
//! sent and none is checked. A `ScriptedServer` stands in for the provider; nothing here reaches a
//! network.

use crate::common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use assert_cmd::Command;
use serde_json::{json, Value};
use tempfile::TempDir;

use common::ScriptedServer;

const DRIVER_ANTHROPIC_NAME: &str = "local/murmur-driver-anthropic";
const DRIVER_ANTHROPIC_VERSION: &str = "0.1.4";
const COUNTER_NAME: &str = "local/counter-tool";
const COUNTER_VERSION: &str = "0.1.0";
const PROCESS_DRIVER: &str = "local/fixture-process-driver";
const PROCESS_DRIVER_VERSION: &str = "0.1.0";
const PATTERN: &str = "^[a-zA-Z0-9_-]{1,128}$";

/// A scratch home, a project holding a manifest and the driver it names, a work folder and the
/// provider stand-in.
struct Project {
    home: TempDir,
    _artifacts: TempDir,
    _project: TempDir,
    /// The project directory, canonical, so `mur doctor`'s working directory and `mur run
    /// --manifest` name one path.
    dir: PathBuf,
    workdir: TempDir,
    server: ScriptedServer,
    _bin: Option<TempDir>,
}

impl Project {
    fn temp() -> (TempDir, TempDir, PathBuf, TempDir) {
        let project = TempDir::new().unwrap();
        let dir = project.path().canonicalize().unwrap();
        (
            TempDir::new().unwrap(),
            project,
            dir,
            TempDir::new().unwrap(),
        )
    }

    /// An http capsule on the fixture anthropic driver, installed into the project, pointed at the
    /// stand-in scripted with `responses`, with `shell_allow` as `capabilities.shell.allow`.
    fn http(shell_allow: &[&str], responses: Vec<String>) -> Self {
        Self::http_with_code_mode(shell_allow, responses, None)
    }

    /// [`Project::http`], plus `counter-tool` installed and declared as the `code_mode.repl` with
    /// `tools_visible` as given, when `tools_visible` is `Some`.
    fn http_with_code_mode(
        shell_allow: &[&str],
        responses: Vec<String>,
        tools_visible: Option<bool>,
    ) -> Self {
        let (home, project, dir, workdir) = Self::temp();
        let artifacts = TempDir::new().unwrap();
        let server = ScriptedServer::start(responses);
        let endpoint = &server.endpoint;
        let (repl_artifact, code_mode) = match tools_visible {
            Some(tools_visible) => (
                format!(
                    "  - name: {COUNTER_NAME}\n    version: {COUNTER_VERSION}\n    runtime: tool\n"
                ),
                format!("code_mode:\n  repl: {COUNTER_NAME}\n  tools_visible: {tools_visible}\n"),
            ),
            None => (String::new(), String::new()),
        };
        fs::write(
            dir.join("murmur.yaml"),
            format!(
                "name: provider-tool-names\nversion: 0.1.0\nartifacts:\n  - name: \
                 {DRIVER_ANTHROPIC_NAME}\n    version: {DRIVER_ANTHROPIC_VERSION}\n    runtime: \
                 driver\n    gateway:\n      endpoint: {endpoint}\n      api_key: test-key\n\
                 {repl_artifact}capabilities:\n  network:\n    allow:\n      - {endpoint}\n  \
                 shell:\n    allow: [{}]\n{code_mode}inference:\n  transport: http\n  model: \
                 test-model\n  driver:\n    artifact: {DRIVER_ANTHROPIC_NAME}\n",
                shell_allow.join(", ")
            ),
        )
        .unwrap();
        let driver = common::create_driver_artifact(
            artifacts.path(),
            DRIVER_ANTHROPIC_NAME,
            DRIVER_ANTHROPIC_VERSION,
            &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
        );
        common::install_artifact_to_project_with_home(&dir, &home, &driver, &["--no-precompile"])
            .success();
        if tools_visible.is_some() {
            let counter = common::create_tool_artifact(
                artifacts.path(),
                COUNTER_NAME,
                COUNTER_VERSION,
                &common::fixture_path("counter-tool/tool/counter-tool.wasm"),
            );
            common::install_artifact_to_project_with_home(
                &dir,
                &home,
                &counter,
                &["--no-precompile"],
            )
            .success();
        }
        Self {
            home,
            _artifacts: artifacts,
            _project: project,
            dir,
            workdir,
            server,
            _bin: None,
        }
    }

    /// A `transport: process` capsule on the fixture process driver, published to the scratch
    /// home, driving a copy of the fake harness, with `shell_allow` as `capabilities.shell.allow`.
    fn process(shell_allow: &[&str]) -> Self {
        let (home, project, dir, workdir) = Self::temp();
        let artifacts = TempDir::new().unwrap();
        let bin = TempDir::new().unwrap();
        let artifact = common::create_driver_artifact_with_auth(
            artifacts.path(),
            PROCESS_DRIVER,
            PROCESS_DRIVER_VERSION,
            &common::fixture_path("process-driver/tool/process-driver.wasm"),
            "",
        );
        common::publish_local(&home, &artifact).success();
        let harness = common::write_fake_harness(&bin.path().join("fixture-cli"), "");
        fs::write(
            dir.join("murmur.yaml"),
            format!(
                "name: provider-tool-names\nversion: 0.0.1\nartifacts:\n  - name: \
                 {PROCESS_DRIVER}\n    version: {PROCESS_DRIVER_VERSION}\n    runtime: driver\n\
                 capabilities:\n  env:\n    allow: [HOME, FIXTURE_HARNESS_PROFILE]\n  shell:\n    \
                 allow: [{}]\ninference:\n  transport: process\n  driver:\n    artifact: \
                 {PROCESS_DRIVER}\n  command: {}\n",
                shell_allow.join(", "),
                harness.display()
            ),
        )
        .unwrap();
        Self {
            home,
            _artifacts: artifacts,
            _project: project,
            dir,
            workdir,
            server: ScriptedServer::start(Vec::new()),
            _bin: Some(bin),
        }
    }

    fn manifest(&self) -> PathBuf {
        self.dir.join("murmur.yaml")
    }

    /// `mur doctor`, with `--json` when `json`, from the project directory.
    fn doctor(&self, json: bool) -> Output {
        let mut command = Command::cargo_bin("mur").unwrap();
        command
            .env("HOME", self.home.path())
            .env("FIXTURE_HARNESS_PROFILE", "happy")
            .env_remove("MURMUR_ROOST_URL")
            .current_dir(&self.dir)
            .timeout(Duration::from_secs(180))
            .arg("doctor");
        if json {
            command.arg("--json");
        }
        command.output().unwrap()
    }

    /// `mur run --manifest <project>/murmur.yaml` with `args` after it, from the project directory.
    fn run(&self, args: &[&str]) -> Output {
        let manifest = self.manifest();
        let mut all = vec!["--manifest", manifest.to_str().unwrap()];
        all.extend_from_slice(args);
        self.run_without_manifest(&all)
    }

    /// `mur run` with `args` and no `--manifest`, from the project directory, so it reads the
    /// default `./murmur.yaml`.
    fn run_without_manifest(&self, args: &[&str]) -> Output {
        Command::cargo_bin("mur")
            .unwrap()
            .env("HOME", self.home.path())
            .env("FIXTURE_HARNESS_PROFILE", "happy")
            .env_remove("MURMUR_ROOST_URL")
            .current_dir(&self.dir)
            .timeout(Duration::from_secs(300))
            .arg("run")
            .args(args)
            .output()
            .unwrap()
    }

    /// `mur run --workdir <temp> --task "say hi"`.
    fn launch(&self) -> Output {
        self.run(&[
            "--workdir",
            self.workdir.path().to_str().unwrap(),
            "--task",
            "say hi",
        ])
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Both streams, for asserting what a run printed wherever it printed it.
fn all(output: &Output) -> String {
    format!("{}{}", stdout(output), stderr(output))
}

/// The findings of `report` carrying `code`.
fn findings_with_code<'a>(report: &'a Value, code: &str) -> Vec<&'a Value> {
    report["findings"]
        .as_array()
        .expect("findings is an array")
        .iter()
        .filter(|finding| finding["code"] == code)
        .collect()
}

/// Every `trace.jsonl` under `dir`.
fn traces_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        let Ok(entries) = fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                pending.push(path);
            } else if path.file_name().is_some_and(|name| name == "trace.jsonl") {
                found.push(path);
            }
        }
    }
    found
}

/// The `E-CAP-023` finding `mur doctor --json` reports for `project`, with the checks every such
/// finding meets, and the document's own verdict.
fn the_e_cap_023_finding(project: &Project) -> Value {
    let output = project.doctor(true);
    let report = common::json_document(&output);
    let found = findings_with_code(&report, "E-CAP-023");
    assert_eq!(found.len(), 1, "{report:#}");
    let finding = found[0].clone();
    assert_eq!(finding["severity"], "error", "{finding}");
    assert_eq!(finding["block"], "capabilities", "{finding}");
    assert_eq!(report["verdict"], "refused", "{report:#}");
    assert_eq!(report["exit_code"], 1, "{report:#}");
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    finding
}

fn one_turn_response() -> String {
    json!({
        "id": "msg_1",
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": [{"type": "text", "text": "done"}],
        "stop_reason": "end_turn",
        "stop_sequence": Value::Null,
        "usage": {"input_tokens": 1, "output_tokens": 1}
    })
    .to_string()
}

/// `mur doctor` names the manifest, every offending field and name, and refuses; plain
/// `mur doctor` says `mur run` will refuse and how to fix it. Doctor sends nothing.
#[test]
fn doctor_reports_every_shell_name_a_provider_refuses() {
    let project = Project::http(&["bash", "ld.bfd", "ld.lld"], Vec::new());

    let finding = the_e_cap_023_finding(&project);
    let message = finding["message"].as_str().unwrap();
    let manifest = project.manifest().display().to_string();
    for part in [
        manifest.as_str(),
        "capabilities.shell.allow[1]",
        "'ld.bfd'",
        "capabilities.shell.allow[2]",
        "'ld.lld'",
        PATTERN,
    ] {
        assert!(message.contains(part), "{part:?} missing from: {message}");
    }
    assert!(!message.contains("'bash'"), "{message}");
    assert_eq!(finding["subject"], "ld.bfd, ld.lld", "{finding}");

    let output = project.doctor(false);
    let text = all(&output);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(
        text.contains(&format!("error[E-CAP-023]: {message}")),
        "{text}"
    );
    assert!(
        text.contains("`mur run` will refuse this capsule: the http driver sends each of"),
        "{text}"
    );
    assert!(
        text.lines().any(|line| line.contains("Fix:")
            && line.contains("capabilities.shell.allow")
            && line.contains("code_mode.tools_visible: false")
            && line.contains("ld.bfd")),
        "{text}"
    );
    assert!(project.server.requests().is_empty());
}

/// `mur run` and `mur run --explain-scope` refuse with the doctor finding's message, before
/// any request and before any session record exists.
#[test]
fn run_refuses_a_dotted_shell_name_before_the_first_request() {
    let project = Project::http(&["bash", "ld.bfd", "ld.lld"], Vec::new());
    let message = the_e_cap_023_finding(&project)["message"]
        .as_str()
        .unwrap()
        .to_string();

    let workdir = project.workdir.path().to_str().unwrap();
    for (case, output) in [
        ("launch", project.launch()),
        ("explain-scope", project.run(&["--explain-scope"])),
        (
            "launch with the default --manifest",
            project.run_without_manifest(&["--workdir", workdir, "--task", "say hi"]),
        ),
        (
            "explain-scope with the default --manifest",
            project.run_without_manifest(&["--explain-scope"]),
        ),
    ] {
        let text = all(&output);
        assert!(!output.status.success(), "{case}: {text}");
        assert!(
            text.contains(&format!("error[E-CAP-023]: {message}")),
            "{case}: {text}"
        );
        let hint = text
            .lines()
            .find(|line| line.contains("hint:"))
            .unwrap_or_else(|| panic!("{case}: no hint line in {text}"));
        assert!(hint.contains("capabilities.shell.allow"), "{case}: {hint}");
        assert!(hint.contains("#e-cap-023"), "{case}: {hint}");
        assert!(project.server.requests().is_empty(), "{case}: {text}");
    }
    assert_eq!(traces_under(project.home.path()), Vec::<PathBuf>::new());
    assert_eq!(traces_under(project.workdir.path()), Vec::<PathBuf>::new());
}

/// The same entry on a `transport: process` capsule is refused by no surface: doctor, the
/// pre-flight and staging all let it through.
#[test]
fn process_transport_is_not_checked() {
    let project = Project::process(&["bash", "ld.bfd"]);

    let output = project.doctor(true);
    let report = common::json_document(&output);
    assert!(
        findings_with_code(&report, "E-CAP-023").is_empty(),
        "{report:#}"
    );
    assert!(!all(&output).contains("E-CAP-023"), "{}", all(&output));

    let output = project.run(&["--explain-scope"]);
    assert!(output.status.success(), "{}", all(&output));
    assert!(!all(&output).contains("E-CAP-023"), "{}", all(&output));

    if capsule_runtime::skip_without_egress_namespace("process_transport_is_not_checked") {
        return;
    }
    let output = project.launch();
    assert!(output.status.success(), "{}", all(&output));
    assert!(!all(&output).contains("E-CAP-023"), "{}", all(&output));
}

/// Names that all match the pattern are not refused, and an http launch offers its shell tool
/// to the provider under its own name.
#[test]
fn matching_shell_names_are_not_refused_and_launch() {
    let project = Project::http(&["bash", "x86_64-linux-gnu-gcc", "my_tool"], Vec::new());
    let output = project.doctor(true);
    let report = common::json_document(&output);
    assert!(
        findings_with_code(&report, "E-CAP-023").is_empty(),
        "{report:#}"
    );
    assert!(!all(&output).contains("E-CAP-023"), "{}", all(&output));
    let output = project.run(&["--explain-scope"]);
    assert!(output.status.success(), "{}", all(&output));
    assert!(!all(&output).contains("E-CAP-023"), "{}", all(&output));
    assert!(project.server.requests().is_empty());

    if capsule_runtime::skip_without_egress_namespace(
        "matching_shell_names_are_not_refused_and_launch",
    ) {
        return;
    }
    let project = Project::http(&["bash"], vec![one_turn_response()]);
    let output = project.launch();
    assert!(output.status.success(), "{}", all(&output));
    let requests = project.server.requests();
    assert_eq!(requests.len(), 1, "{}", all(&output));
    let tools: Vec<&str> = requests[0]["tools"]
        .as_array()
        .expect("the request offers tools")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(tools.contains(&"bash"), "{tools:?}");
    // A launch that is not refused leaves a trace where the refusal test looks for none.
    assert!(!traces_under(project.home.path()).is_empty());
}

/// With `code_mode.tools_visible: false` the http tool array holds only the code mode tool, so
/// dotted `shell.allow` names never reach the provider: no surface refuses them, and a launch
/// offers `counter-tool` alone. With the tools visible, the same names are refused again.
#[test]
fn code_mode_without_visible_tools_is_not_checked() {
    let shell_allow = ["bash", "ld.bfd", "ld.lld"];
    let project =
        Project::http_with_code_mode(&shell_allow, vec![one_turn_response()], Some(false));

    let output = project.doctor(true);
    let report = common::json_document(&output);
    assert!(
        findings_with_code(&report, "E-CAP-023").is_empty(),
        "{report:#}"
    );
    assert!(!all(&output).contains("E-CAP-023"), "{}", all(&output));

    let output = project.run(&["--explain-scope"]);
    assert!(output.status.success(), "{}", all(&output));
    assert!(!all(&output).contains("E-CAP-023"), "{}", all(&output));
    assert!(project.server.requests().is_empty());

    if !capsule_runtime::skip_without_egress_namespace(
        "code_mode_without_visible_tools_is_not_checked",
    ) {
        let output = project.launch();
        assert!(output.status.success(), "{}", all(&output));
        assert!(!all(&output).contains("E-CAP-023"), "{}", all(&output));
        let requests = project.server.requests();
        assert_eq!(requests.len(), 1, "{}", all(&output));
        let tools: Vec<&str> = requests[0]["tools"]
            .as_array()
            .expect("the request offers tools")
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert_eq!(tools, ["counter-tool"]);
    }

    let project = Project::http_with_code_mode(&shell_allow, Vec::new(), Some(true));
    let finding = the_e_cap_023_finding(&project);
    let message = finding["message"].as_str().unwrap();
    for part in [
        "capabilities.shell.allow[1] 'ld.bfd'",
        "capabilities.shell.allow[2] 'ld.lld'",
    ] {
        assert!(message.contains(part), "{part:?} missing from: {message}");
    }
    let output = project.launch();
    assert!(!output.status.success(), "{}", all(&output));
    assert!(
        all(&output).contains(&format!("error[E-CAP-023]: {message}")),
        "{}",
        all(&output)
    );
    assert!(project.server.requests().is_empty());
}
