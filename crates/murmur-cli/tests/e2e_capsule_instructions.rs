//! An agent capsule that declares no system prompt source runs with the `instructions.md` beside
//! its `murmur.yaml`: `mur build` packs it, `mur run --capsule` reads it from the installed
//! package and never from the workdir, `--explain-scope` names it, and `mur doctor` says so. A
//! declared prompt or `--system-prompt` replaces it.

use crate::common;

use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};

use assert_cmd::Command;
use serde_json::{json, Value};
use tempfile::TempDir;
use zip::ZipArchive;

use common::ScriptedServer;

const DRIVER_NAME: &str = "local/murmur-driver-anthropic";
const DRIVER_VERSION: &str = "0.1.4";
const VERSION: &str = "0.1.0";
const PACKAGE_TEXT: &str = "PACKAGE-MARKER-3f9b: answer as the capsule's own instructions say.\n";
const DECOY_TEXT: &str = "DECOY-MARKER-c41e: this file sits in the workdir.\n";
const INLINE_TEXT: &str = "INLINE-MARKER-7a20: the manifest's own prompt.";

/// A capsule source folder holding `instructions.md`, built with `mur build` and published, with
/// its driver, into a scratch `HOME`'s global store.
struct Capsule {
    home: TempDir,
    _staging: TempDir,
    source: TempDir,
    package: PathBuf,
    server: ScriptedServer,
    name: &'static str,
}

impl Capsule {
    /// `prompt` is the manifest's `inference` prompt lines, each indented two spaces; empty for
    /// none.
    fn new(name: &'static str, responses: Vec<String>, prompt: &str) -> Self {
        let home = TempDir::new().unwrap();
        let staging = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();
        let server = ScriptedServer::start(responses);
        let endpoint = &server.endpoint;
        fs::write(
            source.path().join("murmur.yaml"),
            format!(
                "name: {name}\nversion: {VERSION}\nruntime: capsule\nexecution: static\n\
                 artifacts:\n  - name: {DRIVER_NAME}\n    version: {DRIVER_VERSION}\n    \
                 runtime: driver\n    gateway:\n      endpoint: {endpoint}\n      api_key: test-key\n\
                 capabilities:\n  network:\n    allow:\n      - {endpoint}\n\
                 inference:\n  transport: http\n  model: test-model\n{prompt}  \
                 driver:\n    artifact: {DRIVER_NAME}\n"
            ),
        )
        .unwrap();
        fs::write(source.path().join("instructions.md"), PACKAGE_TEXT).unwrap();

        let driver = common::create_driver_artifact(
            staging.path(),
            DRIVER_NAME,
            DRIVER_VERSION,
            &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
        );
        common::publish_local(&home, &driver).success();
        let package = staging.path().join(format!("{name}-{VERSION}.mur.zip"));
        mur(home.path())
            .args([
                "build",
                source.path().to_str().unwrap(),
                "--output",
                package.to_str().unwrap(),
            ])
            .assert()
            .success();
        common::publish_local(&home, &package).success();
        Self {
            home,
            _staging: staging,
            source,
            package,
            server,
            name,
        }
    }

    /// Every entry name of the built package.
    fn package_entries(&self) -> Vec<String> {
        let mut archive = ZipArchive::new(File::open(&self.package).unwrap()).unwrap();
        (0..archive.len())
            .map(|index| archive.by_index(index).unwrap().name().unwrap().to_string())
            .collect()
    }

    /// `mur run --capsule local/<name> --capsule-version 0.1.0 --workdir <workdir>`, then `args`.
    fn run(&self, workdir: &Path, args: &[&str]) -> assert_cmd::assert::Assert {
        mur(self.home.path())
            .args([
                "run",
                "--capsule",
                &format!("local/{}", self.name),
                "--capsule-version",
                VERSION,
                "--workdir",
                workdir.to_str().unwrap(),
                "--no-env-file",
            ])
            .args(args)
            .assert()
    }

    /// A one-task launch that succeeds; its `session_start` record.
    fn launch(&self, workdir: &Path, args: &[&str]) -> Value {
        let mut all = vec!["--task", "Say hello.", "--json"];
        all.extend_from_slice(args);
        let assert = self.run(workdir, &all).success();
        session_start(&records_dir(&String::from_utf8_lossy(
            &assert.get_output().stdout,
        )))
    }

    /// `--explain-scope --json`'s `manifest_files`.
    fn explained_manifest_files(&self, workdir: &Path, args: &[&str]) -> Value {
        let mut all = vec!["--explain-scope", "--json"];
        all.extend_from_slice(args);
        let assert = self.run(workdir, &all).success();
        let report: Value = serde_json::from_slice(&assert.get_output().stdout).unwrap();
        report["manifest_files"].clone()
    }

    /// The `system` text of the first provider request, `None` when it carries none.
    fn first_system(&self) -> Option<String> {
        let requests = self.server.requests();
        assert!(!requests.is_empty(), "the provider received no request");
        common::system_text(&requests[0]["system"])
    }
}

fn mur(home: &Path) -> Command {
    let mut command = Command::cargo_bin("mur").unwrap();
    command.env("HOME", home);
    command
}

fn one_turn() -> String {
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

/// A workdir holding its own `instructions.md`, which no launch may read.
fn decoy_workdir() -> TempDir {
    let workdir = TempDir::new().unwrap();
    fs::write(workdir.path().join("instructions.md"), DECOY_TEXT).unwrap();
    workdir
}

/// The `records_dir` of the `--json` launch line, the first JSON object on stdout.
fn records_dir(stdout: &str) -> PathBuf {
    let line = stdout
        .lines()
        .find_map(|line| serde_json::from_str::<Value>(line).ok())
        .unwrap_or_else(|| panic!("no JSON launch line in stdout:\n{stdout}"));
    PathBuf::from(line["records_dir"].as_str().expect("records_dir"))
}

/// The one `session_start` record in `records`.
fn session_start(records: &Path) -> Value {
    let trace = fs::read_to_string(records.join("trace.jsonl")).unwrap();
    let mut starts = trace
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["event_type"] == "session_start");
    let start = starts.next().expect("a session_start record");
    assert!(starts.next().is_none(), "one session_start record");
    start
}

#[test]
fn ns_a_built_capsule_with_only_instructions_md_runs_with_it_from_the_store() {
    if common::skip_without_host_support(
        "ns_a_built_capsule_with_only_instructions_md_runs_with_it_from_the_store",
    ) {
        return;
    }
    let capsule = Capsule::new("ci-default", vec![one_turn()], "");
    assert!(
        capsule
            .package_entries()
            .contains(&"instructions.md".to_string()),
        "{:?}",
        capsule.package_entries()
    );
    let workdir = decoy_workdir();

    let explained = capsule.explained_manifest_files(workdir.path(), &[]);
    assert_eq!(
        explained,
        json!([{
            "key": "default_system_prompt",
            "declared": "instructions.md",
            "resolved": "local/ci-default@0.1.0!/instructions.md",
            "base": "installed-package",
        }])
    );

    let start = capsule.launch(workdir.path(), &[]);

    let system = capsule.first_system().expect("a system field");
    assert!(system.contains("PACKAGE-MARKER-3f9b"), "{system}");
    assert!(!system.contains("DECOY-MARKER-c41e"), "{system}");
    assert_eq!(start["system_prompt_source"], "manifest");
    assert_eq!(
        start["system_prompt_sha256"],
        murmur_artifact::sha256_hex(PACKAGE_TEXT.as_bytes())
    );
    assert_eq!(start["effective_grants"]["manifest_files"], explained);
}

#[test]
fn ns_a_declared_or_overridden_prompt_wins_over_instructions_md() {
    if common::skip_without_host_support(
        "ns_a_declared_or_overridden_prompt_wins_over_instructions_md",
    ) {
        return;
    }
    /// One prompt source that must win over the capsule's `instructions.md`.
    struct Case<'a> {
        label: &'a str,
        name: &'static str,
        prompt: &'a str,
        args: &'a [&'a str],
        marker: Option<&'a str>,
        source: &'a str,
    }
    let inline = format!("  system_prompt: \"{INLINE_TEXT}\"\n");
    let cases = [
        Case {
            label: "inline system_prompt",
            name: "ci-inline",
            prompt: &inline,
            args: &[],
            marker: Some("INLINE-MARKER-7a20"),
            source: "manifest",
        },
        Case {
            label: "--system-prompt \"\"",
            name: "ci-override",
            prompt: "",
            args: &["--system-prompt", ""],
            marker: None,
            source: "cli",
        },
    ];
    for Case {
        label,
        name,
        prompt,
        args,
        marker,
        source,
    } in cases
    {
        let capsule = Capsule::new(name, vec![one_turn()], prompt);
        let packed = capsule
            .package_entries()
            .contains(&"instructions.md".to_string());
        assert_eq!(packed, prompt.is_empty(), "{label}: packed");
        let workdir = decoy_workdir();

        let explained = capsule.explained_manifest_files(workdir.path(), args);
        assert_eq!(explained, json!([]), "{label}");

        let start = capsule.launch(workdir.path(), args);

        let system = capsule.first_system();
        match marker {
            Some(marker) => assert!(
                system.as_deref().is_some_and(|text| text.contains(marker)),
                "{label}: {system:?}"
            ),
            None => assert!(
                !system
                    .as_deref()
                    .is_some_and(|text| text.contains("PACKAGE-MARKER-3f9b")),
                "{label}: {system:?}"
            ),
        }
        assert!(
            !system
                .as_deref()
                .is_some_and(|text| text.contains("DECOY-MARKER-c41e")),
            "{label}: {system:?}"
        );
        assert_eq!(start["system_prompt_source"], source, "{label}");
        assert_eq!(
            start["effective_grants"]["manifest_files"],
            json!([]),
            "{label}"
        );
    }
}

#[test]
fn doctor_names_instructions_md_when_it_is_the_system_prompt() {
    let inline = format!("  system_prompt: \"{INLINE_TEXT}\"\n");
    for (prompt, named) in [("", true), (inline.as_str(), false)] {
        let capsule = Capsule::new("ci-doctor", Vec::new(), prompt);
        let output = mur(capsule.home.path())
            .current_dir(capsule.source.path())
            .arg("doctor")
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let line = text
            .lines()
            .find(|line| line.trim_start().starts_with("System prompt:"));
        assert_eq!(
            line.is_some_and(|line| line.contains("instructions.md")),
            named,
            "{text}"
        );
        assert_eq!(line.is_some(), named, "{text}");
    }
}
