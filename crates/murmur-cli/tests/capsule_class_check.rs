//! `mur __capsule-class-check`: each test of a nextest list run under the reference capsule's
//! limits, with the access a refused test was denied named. The tests it checks are the
//! `fixture_*` tests of this binary, which are ignored by every ordinary run and read, write or
//! fail on purpose.

#[path = "common/mod.rs"]
mod common;

use std::{
    fs,
    path::{Path, PathBuf},
    process::Output,
};

use assert_cmd::Command;
use serde_json::{json, Value};

const BINARY_ID: &str = "murmur-cli::capsule_class_check";
const FIXTURES: [&str; 4] = [
    "fixture_reads_resolv_conf",
    "fixture_writes_outside_its_work_folder",
    "fixture_stays_in_its_temp_folder",
    "fixture_always_fails",
];
const DRIVER: &str = "local/murmur-driver-anthropic";
const DRIVER_VERSION: &str = "0.1.0";

#[test]
#[ignore = "fixture for capsule_class_check"]
fn fixture_reads_resolv_conf() {
    std::fs::read_to_string("/etc/resolv.conf")
        .unwrap_or_else(|error| panic!("could not read /etc/resolv.conf: {error}"));
}

#[test]
#[ignore = "fixture for capsule_class_check"]
fn fixture_writes_outside_its_work_folder() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("capsule-class-fixture-{}.txt", std::process::id()));
    std::fs::write(&path, "written")
        .unwrap_or_else(|error| panic!("could not write {}: {error}", path.display()));
    let _ = std::fs::remove_file(&path);
}

#[test]
#[ignore = "fixture for capsule_class_check"]
fn fixture_stays_in_its_temp_folder() {
    let path = std::env::temp_dir().join(format!("capsule-class-{}.txt", std::process::id()));
    std::fs::write(&path, "kept")
        .unwrap_or_else(|error| panic!("could not write {}: {error}", path.display()));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "kept");
    std::fs::remove_file(&path).unwrap();
}

#[test]
#[ignore = "fixture for capsule_class_check"]
fn fixture_always_fails() {
    panic!("this fixture always fails");
}

/// The repository's reference manifest.
fn reference_manifest() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.config/capsule-class.yaml")
}

/// A nextest list naming the fixtures of `binary`, started in `cwd`, all ignored and selected.
fn fixture_list(binary: &Path, cwd: &Path) -> String {
    let cases: serde_json::Map<String, Value> = FIXTURES
        .iter()
        .map(|name| {
            (
                (*name).to_string(),
                json!({"kind": "test", "ignored": true, "filter-match": {"status": "matches"}}),
            )
        })
        .collect();
    json!({
        "rust-suites": {
            BINARY_ID: {
                "package-name": "murmur-cli",
                "binary-id": BINARY_ID,
                "binary-name": "capsule_class_check",
                "kind": "test",
                "binary-path": binary.display().to_string(),
                "cwd": cwd.display().to_string(),
                "testcases": cases,
            }
        }
    })
    .to_string()
}

/// The capsule the in-capsule check runs in: the reference manifest's capabilities, plus `bash`
/// for the scripted call, `mur` for the check and the fixture binary by name.
fn write_inside_manifest(manifest: &Path, endpoint: &str) {
    fs::write(
        manifest,
        format!(
            "name: capsule-class-inside\nversion: 0.0.1\nartifacts:\n  - name: {DRIVER}\n    \
             version: {DRIVER_VERSION}\n    runtime: driver\n    gateway:\n      endpoint: {endpoint}\n      \
             api_key: test-key\ncapabilities:\n  shell:\n    allow: [sh, cat, bash, mur, \
             capsule_class_fixture]\ninference:\n  transport: http\n  model: test-model\n  driver:\n    \
             artifact: {DRIVER}\n"
        ),
    )
    .unwrap();
}

/// A scratch folder outside `/tmp`, with `home/` and `work/` made.
struct Scratch {
    _root: tempfile::TempDir,
    base: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let base = root.path().canonicalize().unwrap();
        for sub in ["home", "work"] {
            fs::create_dir_all(base.join(sub)).unwrap();
        }
        Self { _root: root, base }
    }

    fn home(&self) -> PathBuf {
        self.base.join("home")
    }

    fn work(&self) -> PathBuf {
        self.base.join("work")
    }
}

/// `mur __capsule-class-check` of `list` on the host, in `work`, with `HOME` at `home`.
fn check_on_host(home: &Path, work: &Path, list: &Path, reference: &Path, json: bool) -> Output {
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.env("HOME", home)
        .current_dir(work)
        .arg("__capsule-class-check")
        .arg("--nextest-list")
        .arg(list)
        .arg("--reference")
        .arg(reference);
    if json {
        cmd.arg("--json");
    }
    cmd.timeout(std::time::Duration::from_secs(600))
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn report_of(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "the report is not JSON ({error})\nstdout: {}\nstderr: {}",
            text(&output.stdout),
            text(&output.stderr)
        )
    })
}

fn test_entry<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["tests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["test"] == name)
        .unwrap_or_else(|| panic!("no entry for {name} in {report:#}"))
}

fn verdict<'a>(report: &'a Value, name: &str) -> &'a str {
    test_entry(report, name)["verdict"].as_str().unwrap()
}

fn denied(report: &Value, name: &str) -> Vec<Value> {
    test_entry(report, name)["denied"]
        .as_array()
        .unwrap()
        .clone()
}

fn names_denied(report: &Value, name: &str, access: &str, target: &str) -> bool {
    denied(report, name)
        .iter()
        .any(|entry| entry["access"] == access && entry["target"] == target)
}

/// `CARGO_TARGET_TMPDIR` as the fixture's panic message spells the folder it wrote under.
fn target_tmpdir() -> String {
    env!("CARGO_TARGET_TMPDIR")
        .trim_end_matches('/')
        .to_string()
}

#[test]
fn the_check_refuses_each_fixture_for_the_access_it_was_denied_and_blames_no_host_failure() {
    if common::skip_without_host_support(
        "the_check_refuses_each_fixture_for_the_access_it_was_denied_and_blames_no_host_failure",
    ) {
        return;
    }
    let scratch = Scratch::new();
    let binary = std::env::current_exe().unwrap();
    let list = scratch.base.join("list.json");
    fs::write(
        &list,
        fixture_list(&binary, Path::new(env!("CARGO_MANIFEST_DIR"))),
    )
    .unwrap();
    let reference = reference_manifest();

    let output = check_on_host(&scratch.home(), &scratch.work(), &list, &reference, true);
    assert_eq!(
        output.status.code(),
        Some(1),
        "a list with refused tests fails the check\nstderr: {}",
        text(&output.stderr)
    );
    let report = report_of(&output);
    assert_eq!(report["format"], "murmur.capsule-class-check/1");
    assert_eq!(report["ran_in"], "host", "{report:#}");
    assert_eq!(report["session_id"], Value::Null);

    // S1: the resolver configuration is named, as a read no manifest key grants.
    assert_eq!(
        verdict(&report, "fixture_reads_resolv_conf"),
        "refused",
        "{report:#}"
    );
    assert!(
        names_denied(
            &report,
            "fixture_reads_resolv_conf",
            "read",
            "/etc/resolv.conf"
        ),
        "{report:#}"
    );
    assert_eq!(
        verdict(&report, "fixture_stays_in_its_temp_folder"),
        "passes"
    );
    assert!(denied(&report, "fixture_stays_in_its_temp_folder").is_empty());
    let wider = report["wider_than_reference"].as_array().unwrap();
    let binary_text = binary.display().to_string();
    assert!(
        wider
            .iter()
            .any(|item| item["what"].as_str().unwrap().contains(&binary_text)),
        "the test binary is listed as a widening: {report:#}"
    );

    // S2: the write is named with the folder it was made under.
    assert_eq!(
        verdict(&report, "fixture_writes_outside_its_work_folder"),
        "refused",
        "{report:#}"
    );
    assert!(
        names_denied(
            &report,
            "fixture_writes_outside_its_work_folder",
            "write",
            &target_tmpdir()
        ),
        "{report:#}"
    );
    for entry in report["tests"].as_array().unwrap() {
        if entry["verdict"] != "refused" {
            continue;
        }
        let denied = entry["denied"].as_array().unwrap();
        assert!(!denied.is_empty(), "{entry:#}");
        for access in denied {
            assert!(access["access"].is_string(), "{access:#}");
            assert!(
                access["target"].is_string() || !entry["detail"].as_str().unwrap().is_empty(),
                "{entry:#}"
            );
        }
    }

    // S3: a test failing on the host too is the host's, with no denied access.
    assert_eq!(verdict(&report, "fixture_always_fails"), "fails-on-host");
    assert!(denied(&report, "fixture_always_fails").is_empty());
    assert_eq!(report["counts"]["fails_on_host"], 1);
    assert_eq!(report["counts"]["refused"], 2);
    assert_eq!(report["counts"]["passes"], 1);
    assert_eq!(report["counts"]["run"], 4);

    let output = check_on_host(&scratch.home(), &scratch.work(), &list, &reference, false);
    assert_eq!(output.status.code(), Some(1));
    let stdout = text(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.first(), Some(&"ran in: host"), "{stdout}");
    assert!(
        lines.iter().any(|line| line
            .starts_with(&format!("refused: {BINARY_ID} fixture_reads_resolv_conf: "))
            && line.contains("denied read /etc/resolv.conf")),
        "{stdout}"
    );
    assert!(
        lines.iter().any(|line| line.starts_with(&format!(
            "refused: {BINARY_ID} fixture_writes_outside_its_work_folder: "
        )) && line.contains(&format!("denied write {}", target_tmpdir()))),
        "{stdout}"
    );
    assert!(
        lines.iter().any(|line| line.starts_with(&format!(
            "fails on host: {BINARY_ID} fixture_always_fails: "
        ))),
        "{stdout}"
    );
    assert!(lines.contains(&"run 4 passes 1 refused 2 fails-on-host 1 fails 0 timed-out 0"));
    assert_eq!(lines.last(), Some(&"CHECK FAILED"));

    // Each refused fixture passes unconfined: the capsule is what refused it.
    for name in [
        "fixture_reads_resolv_conf",
        "fixture_writes_outside_its_work_folder",
    ] {
        let status = std::process::Command::new(&binary)
            .args(["--exact", name, "--include-ignored"])
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{name} unconfined: {}",
            text(&status.stdout)
        );
    }
}

#[test]
fn unusable_input_exits_two_with_the_reason() {
    let scratch = Scratch::new();
    let list = scratch.base.join("list.json");
    fs::write(&list, "{\"not\": \"a list\"}").unwrap();
    let output = check_on_host(
        &scratch.home(),
        &scratch.work(),
        &list,
        &reference_manifest(),
        true,
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(
        text(&output.stderr).contains("rust-suites"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn inside_a_capsule_the_check_reaches_the_same_verdicts() {
    if common::skip_without_host_support("inside_a_capsule_the_check_reaches_the_same_verdicts") {
        return;
    }
    let scratch = Scratch::new();
    let home = scratch.home();
    let work = scratch.work();
    // The fixture binary on the capsule's `PATH` under a name `shell.allow` can grant.
    let bin = scratch.base.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let fixture = bin.join("capsule_class_fixture");
    let exe = std::env::current_exe().unwrap();
    if fs::hard_link(&exe, &fixture).is_err() {
        fs::copy(&exe, &fixture).unwrap();
    }
    fs::write(work.join("list.json"), fixture_list(&fixture, &work)).unwrap();
    fs::copy(reference_manifest(), work.join("capsule-class.yaml")).unwrap();

    let mur = assert_cmd::cargo::cargo_bin("mur");
    let path_env = format!(
        "{}:{}:/usr/bin:/bin",
        mur.parent().unwrap().display(),
        bin.display()
    );
    let mur_cmd = || {
        let mut cmd = Command::cargo_bin("mur").unwrap();
        cmd.env("HOME", &home).env("PATH", &path_env);
        cmd
    };
    let artifacts = scratch.base.join("artifacts");
    fs::create_dir_all(&artifacts).unwrap();
    let driver = common::create_driver_artifact(
        &artifacts,
        DRIVER,
        DRIVER_VERSION,
        &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
    );
    let project = scratch.base.join("project");
    fs::create_dir_all(&project).unwrap();
    let manifest = project.join("murmur.yaml");
    write_inside_manifest(&manifest, "http://127.0.0.1:9");
    mur_cmd()
        .current_dir(&project)
        .args(["install", driver.to_str().unwrap(), "--no-precompile"])
        .assert()
        .success();

    let command = "mur __capsule-class-check --nextest-list list.json --reference \
                   capsule-class.yaml --json > out.json; echo \"exit=$?\"";
    let server = common::ScriptedServer::start(vec![
        common::tool_use_response("check", "bash", json!({ "command": command })),
        json!({
            "id": "msg_end",
            "type": "message",
            "role": "assistant",
            "model": "test-model",
            "content": [{"type": "text", "text": "done"}],
            "stop_reason": "end_turn",
            "stop_sequence": null,
            "usage": {"input_tokens": 1, "output_tokens": 1},
        })
        .to_string(),
    ]);
    write_inside_manifest(&manifest, &server.endpoint);
    let output = mur_cmd()
        .current_dir(&project)
        .args(["run", "--manifest"])
        .arg(&manifest)
        .args(["--task", "Run the call once.", "--verbose", "--workdir"])
        .arg(&work)
        .timeout(std::time::Duration::from_secs(600))
        .output()
        .unwrap();
    let requests = server.requests();
    let result = common::tool_result_text(&requests, "check").unwrap_or_else(|| {
        panic!(
            "no tool result\nstdout: {}\nstderr: {}",
            text(&output.stdout),
            text(&output.stderr)
        )
    });
    assert!(
        result.lines().any(|line| line.trim() == "exit=1"),
        "the check inside the capsule fails on the refused fixtures: {result}"
    );
    let inside: Value = serde_json::from_str(&fs::read_to_string(work.join("out.json")).unwrap())
        .unwrap_or_else(|error| panic!("out.json: {error}; tool result: {result}"));
    assert_eq!(inside["ran_in"], "capsule", "{inside:#}");
    assert!(inside["session_id"].is_string(), "{inside:#}");

    let host = report_of(&check_on_host(
        &home,
        &work,
        &work.join("list.json"),
        &work.join("capsule-class.yaml"),
        true,
    ));
    assert_eq!(host["ran_in"], "host");
    for name in [
        "fixture_reads_resolv_conf",
        "fixture_writes_outside_its_work_folder",
        "fixture_stays_in_its_temp_folder",
    ] {
        assert_eq!(
            verdict(&inside, name),
            verdict(&host, name),
            "{name}\ninside: {inside:#}\nhost: {host:#}"
        );
    }
    for report in [&inside, &host] {
        assert!(
            denied(report, "fixture_reads_resolv_conf")
                .iter()
                .any(|entry| entry["target"] == "/etc/resolv.conf"),
            "{report:#}"
        );
    }
    // The one allowed difference: inside, a test failing for its own reasons cannot be tried on
    // the host.
    assert_eq!(verdict(&inside, "fixture_always_fails"), "fails");
    assert_eq!(verdict(&host, "fixture_always_fails"), "fails-on-host");
    let wider: Vec<String> = inside["wider_than_reference"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["what"].as_str().unwrap().to_string())
        .collect();
    assert!(
        wider.iter().any(|what| what.starts_with("network reach")),
        "{wider:?}"
    );
    assert!(
        wider.iter().any(|what| what.starts_with("environment")),
        "{wider:?}"
    );
    if inside["mechanism"] != "landlock (narrowed inside the capsule)" {
        assert!(
            inside["wider_than_reference"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["what"] == "filesystem: the enclosing capsule's"
                    && !item["why"].as_str().unwrap().is_empty()),
            "a refused narrowing is listed with its error: {inside:#}"
        );
    }
    eprintln!(
        "inside mechanism: {}; wider: {wider:?}",
        inside["mechanism"]
    );
}
