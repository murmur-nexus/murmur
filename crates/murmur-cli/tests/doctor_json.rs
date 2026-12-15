//! `mur doctor --json`: one document on stdout, the text report on stderr, and the `Process
//! harness` block of a `transport: process` capsule, against real stores in temp directories and
//! the fixture process driver driving its fake harness.

use crate::common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use assert_cmd::Command;
use murmur_artifact::LockOrigin;
use serde_json::Value;
use tempfile::TempDir;

const DRIVER: &str = "local/fixture-process-driver";
const DRIVER_VERSION: &str = "0.1.0";

/// The credential-shaped value the fake harness prints under the `logged-out` profile.
const HARNESS_SECRET: &str = "fixture-secret-0d1e2f";

/// `mur doctor`, with `--json` when `json`, under `home`, from `cwd`, with `env` set.
fn doctor(home: &Path, cwd: &Path, json: bool, env: &[(&str, &str)]) -> Output {
    let mut command = Command::cargo_bin("mur").unwrap();
    command
        .env("HOME", home)
        .env_remove("MURMUR_ROOST_URL")
        .current_dir(cwd)
        .timeout(Duration::from_secs(180))
        .arg("doctor");
    if json {
        command.arg("--json");
    }
    for (name, value) in env {
        command.env(name, value);
    }
    command.output().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The document's invariants: every finding has a code, the counts are the findings', the verdict
/// follows the errors, and the process exited with `exit_code`.
fn assert_consistent(output: &Output, report: &Value) {
    let findings = report["findings"].as_array().expect("findings is an array");
    let count = |severity: &str| {
        findings
            .iter()
            .filter(|finding| finding["severity"] == severity)
            .count() as u64
    };
    assert_eq!(report["errors"], count("error"), "{report:#}");
    assert_eq!(report["warnings"], count("warning"), "{report:#}");
    for finding in findings {
        let code = finding["code"].as_str().expect("every finding has a code");
        assert!(
            code.starts_with("E-") || code.starts_with("W-"),
            "{finding}"
        );
        assert!(finding["block"].is_string(), "{finding}");
        assert!(finding["message"].is_string(), "{finding}");
        assert!(finding["fix"].is_string(), "{finding}");
        assert!(
            finding["subject"].is_string() || finding["subject"].is_null(),
            "{finding}"
        );
    }
    let refused = report["errors"].as_u64().unwrap() > 0;
    assert_eq!(
        report["verdict"],
        if refused { "refused" } else { "ready" },
        "{report:#}"
    );
    assert_eq!(report["exit_code"], i64::from(refused), "{report:#}");
    assert_eq!(
        output.status.code(),
        Some(i32::from(refused)),
        "{report:#}\nstderr:\n{}",
        stderr(output)
    );
}

fn write_manifest(project: &Path, body: &str) {
    fs::write(
        project.join("murmur.yaml"),
        format!("name: doctor-json\nversion: 0.0.1\n{body}"),
    )
    .unwrap();
}

/// A project declaring `local/pulled-skill@0.1.0`, installed and pinned in `murmur.lock` from a
/// runtime pull by session `ses_skill`, and, with `missing`, `local/absent-tool@0.1.0`, which no
/// store holds.
fn pulled_and_missing(home: &TempDir, project: &Path, missing: bool) {
    let staging = TempDir::new().unwrap();
    let skill = common::create_skill_artifact(
        staging.path(),
        "local/pulled-skill",
        "0.1.0",
        "# guidance\n",
    );
    common::publish_local(home, &skill).success();
    let skill_entry = "  - name: local/pulled-skill\n    version: 0.1.0\n    runtime: skill\n";
    write_manifest(project, &format!("artifacts:\n{skill_entry}"));
    Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .current_dir(project)
        .args(["install", "local/pulled-skill@0.1.0"])
        .assert()
        .success();
    let lock_path = project.join("murmur.lock");
    let mut lock = murmur_artifact::read_lockfile(&lock_path).unwrap();
    for entry in &mut lock.artifacts {
        entry.origin = LockOrigin::Runtime {
            session: "ses_skill".to_string(),
        };
    }
    murmur_artifact::write_lockfile_atomic(&lock_path, &lock).unwrap();
    if missing {
        write_manifest(
            project,
            &format!(
                "artifacts:\n  - name: local/absent-tool\n    version: 0.1.0\n    runtime: tool\n\
                 {skill_entry}"
            ),
        );
    }
}

/// S1: a missing artifact is the first refusal, and the runtime-pulled pin is a `W-REG-004`
/// warning after it; the text report is on stderr.
#[test]
fn a_missing_artifact_and_a_warning_are_refused() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    pulled_and_missing(&home, project.path(), true);

    let output = doctor(home.path(), project.path(), true, &[]);
    let report = common::json_document(&output);
    assert_consistent(&output, &report);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(report["verdict"], "refused");
    assert_eq!(report["exit_code"], 1);
    assert_eq!(report["errors"], 1, "{report:#}");
    assert_eq!(report["warnings"], 1, "{report:#}");
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2, "{report:#}");
    assert_eq!(findings[0]["severity"], "error");
    assert_eq!(findings[0]["code"], "E-RUN-008");
    assert_eq!(findings[0]["block"], "artifacts");
    assert_eq!(findings[0]["subject"], "local/absent-tool@0.1.0");
    assert_eq!(
        findings[0]["message"],
        "local/absent-tool@0.1.0 \u{2014} missing"
    );
    assert_eq!(findings[0]["fix"], "mur install local/absent-tool@0.1.0");
    assert_eq!(findings[1]["severity"], "warning");
    assert_eq!(findings[1]["code"], "W-REG-004");
    assert_eq!(findings[1]["block"], "artifacts");
    assert_eq!(findings[1]["subject"], "local/pulled-skill@0.1.0");
    assert_eq!(
        findings[1]["message"],
        "local/pulled-skill@0.1.0 \u{2014} pulled at runtime by session ses_skill"
    );
    assert_eq!(findings[1]["fix"], "mur install local/pulled-skill@0.1.0");

    let text = stderr(&output);
    assert!(text.contains("Checking "), "{text}");
    assert!(
        text.contains("1 check passed, 1 error found, 1 warning."),
        "{text}"
    );
    assert!(
        text.contains("First refusal: local/absent-tool@0.1.0 \u{2014} missing"),
        "{text}"
    );
}

/// A directory holding `mur`, a symlink to the binary under test.
fn this_mur_in(dir: &Path) {
    std::os::unix::fs::symlink(assert_cmd::cargo::cargo_bin("mur"), dir.join("mur")).unwrap();
}

/// A directory holding `mur`, a script that prints `murmur-cli <version>` as an older release's
/// `--version` does.
fn older_mur_in(dir: &Path, version: &str) {
    use std::os::unix::fs::PermissionsExt;
    let script = dir.join("mur");
    fs::write(&script, format!("#!/bin/sh\necho 'murmur-cli {version}'\n")).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
}

/// S2: nothing found is `ready`, exit `0`, no findings, and the text report still ends
/// `All checks passed.` on stderr.
#[test]
fn a_clean_project_is_ready() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    write_manifest(project.path(), "artifacts: []\n");
    // One `mur` on `PATH`, the one running, whatever the host's own `PATH` holds.
    let only = TempDir::new().unwrap();
    this_mur_in(only.path());
    let path = format!("{}:/usr/bin:/bin", only.path().display());

    let output = doctor(home.path(), project.path(), true, &[("PATH", &path)]);
    let report = common::json_document(&output);
    assert_consistent(&output, &report);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(report["verdict"], "ready");
    assert_eq!(report["exit_code"], 0);
    assert_eq!(report["errors"], 0);
    assert_eq!(report["warnings"], 0);
    assert_eq!(report["findings"], serde_json::json!([]));
    assert!(report.get("mur_on_path").is_none(), "{report:#}");
    assert!(
        stderr(&output).ends_with("All checks passed.\n"),
        "{}",
        stderr(&output)
    );
}

/// An older `mur` first on `PATH` is one counted `W-RUN-023` warning naming both, and listed in
/// `mur_on_path`; with the running binary first, both are still listed and nothing is warned.
#[test]
fn an_older_mur_first_on_path_is_one_counted_warning() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    write_manifest(project.path(), "artifacts: []\n");
    let old = TempDir::new().unwrap();
    older_mur_in(old.path(), "0.1.0");
    let new = TempDir::new().unwrap();
    this_mur_in(new.path());
    let (old_mur, new_mur) = (old.path().join("mur"), new.path().join("mur"));
    let (old_mur, new_mur) = (old_mur.to_str().unwrap(), new_mur.to_str().unwrap());
    let this_version = env!("CARGO_PKG_VERSION");

    for older_first in [true, false] {
        let (first, second) = if older_first {
            (old.path(), new.path())
        } else {
            (new.path(), old.path())
        };
        let path = format!("{}:{}:/usr/bin:/bin", first.display(), second.display());
        let output = doctor(home.path(), project.path(), true, &[("PATH", &path)]);
        let report = common::json_document(&output);
        assert_consistent(&output, &report);
        assert_eq!(output.status.code(), Some(0), "{report:#}");

        let old_entry = serde_json::json!({
            "path": old_mur, "version": "0.1.0", "first_on_path": older_first,
            "this_binary": false, "on_path": true,
        });
        let new_entry = serde_json::json!({
            "path": new_mur, "version": this_version, "first_on_path": !older_first,
            "this_binary": true, "on_path": true,
        });
        let entries = if older_first {
            serde_json::json!([old_entry, new_entry])
        } else {
            serde_json::json!([new_entry, old_entry])
        };
        assert_eq!(report["mur_on_path"], entries, "older first: {older_first}");

        if !older_first {
            assert_eq!(report["warnings"], 0, "{report:#}");
            assert_eq!(report["findings"], serde_json::json!([]), "{report:#}");
            continue;
        }
        let findings = report["findings"].as_array().unwrap();
        assert_eq!(findings.len(), 1, "{report:#}");
        let finding = &findings[0];
        assert_eq!(finding["severity"], "warning");
        assert_eq!(finding["code"], "W-RUN-023");
        assert_eq!(finding["block"], "host");
        assert_eq!(finding["subject"], old_mur);
        let message = finding["message"].as_str().unwrap();
        for named in [old_mur, new_mur, "0.1.0", this_version] {
            assert!(message.contains(named), "{named} not in {message}");
        }
        let fix = finding["fix"].as_str().unwrap();
        assert!(fix.contains(old_mur), "{fix}");
        assert!(fix.contains(new.path().to_str().unwrap()), "{fix}");

        let text = doctor(home.path(), project.path(), false, &[("PATH", &path)]);
        assert_eq!(text.status.code(), Some(0));
        let (counts, fixes) = text_tally(&stdout(&text));
        assert_eq!(counts[1..], [0, 1], "one warning: {}", stdout(&text));
        assert!(
            fixes.iter().any(|fix| fix.contains(old_mur)),
            "{}",
            stdout(&text)
        );
    }
}

/// This process's `RLIMIT_NOFILE` hard limit, `None` for unlimited.
#[cfg(target_os = "linux")]
fn open_files_hard_limit() -> Option<u64> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `getrlimit` writes only the struct it is handed, which outlives the call.
    let read = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) };
    assert_eq!(read, 0, "getrlimit: {}", std::io::Error::last_os_error());
    (limit.rlim_max != libc::RLIM_INFINITY).then_some(limit.rlim_max)
}

/// `mur doctor`, with `--json` when `json`, under `home`, from `cwd`, its soft open-file limit
/// set to `soft` and its hard limit left as this process's.
#[cfg(target_os = "linux")]
fn doctor_with_open_files(home: &Path, cwd: &Path, json: bool, soft: libc::rlim_t) -> Output {
    use std::os::unix::process::CommandExt;

    let mut command = std::process::Command::new(assert_cmd::cargo::cargo_bin("mur"));
    command
        .env("HOME", home)
        .env_remove("MURMUR_ROOST_URL")
        .current_dir(cwd)
        .arg("doctor");
    if json {
        command.arg("--json");
    }
    // SAFETY: the closure runs between `fork` and `exec` and makes one `getrlimit` and one
    // `setrlimit` call on a struct on its own stack; both are async-signal-safe and change only
    // the child's limit.
    unsafe {
        command.pre_exec(move || {
            let mut limit = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            limit.rlim_cur = soft;
            if libc::setrlimit(libc::RLIMIT_NOFILE, &limit) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command.output().unwrap()
}

/// A soft open-file limit of 1024 is one counted `W-RUN-016` warning in both forms, with the
/// verdict still `ready` and the exit status `0`; at 65536 there is none.
#[cfg(target_os = "linux")]
#[test]
fn a_low_open_file_limit_is_one_counted_warning() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    write_manifest(project.path(), "artifacts: []\n");
    let hard_limit = open_files_hard_limit();
    let hard = hard_limit.map_or_else(|| "unlimited".to_string(), |hard| hard.to_string());
    let message = format!(
        "the open-file limit here is 1024 (hard {hard}), below 65536: a launcher started with it \
         runs out of file descriptors with a few hundred capsules in flight"
    );
    let link = "https://docs.murmur.nexus/reference/diagnostics/#w-run-016";
    let fix = if hard_limit.is_none_or(|hard| hard >= 65_536) {
        format!(
            "raise it where the launcher starts: LimitNOFILE=65536 in its systemd unit, or ulimit \
             -n 65536 in its shell \u{2014} see {link}"
        )
    } else {
        format!(
            "raise it where the launcher starts: LimitNOFILE=65536 in its systemd unit; ulimit -n \
             65536 needs a hard limit of at least 65536, and this one is {hard} \u{2014} see {link}"
        )
    };
    let block_line = format!(
        "  open files: 1024 (hard {hard}) \u{2014} below 65536, too few to launch many capsules \
         at once"
    );
    let stderr_line = format!("[mur doctor] warning[W-RUN-016]: {message}");

    let output = doctor_with_open_files(home.path(), project.path(), true, 1024);
    let report = common::json_document(&output);
    assert_consistent(&output, &report);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(report["verdict"], "ready");
    assert_eq!(report["errors"], 0);
    assert_eq!(report["warnings"], 1);
    assert_eq!(
        report["findings"],
        serde_json::json!([{
            "severity": "warning",
            "code": "W-RUN-016",
            "block": "cgroup-scope",
            "subject": null,
            "message": message,
            "fix": fix,
        }])
    );
    assert_eq!(report["cgroup_host"]["open_files"]["soft"], 1024);
    let text = stderr(&output);
    assert!(text.lines().any(|line| line == stderr_line), "{text}");
    assert!(text.lines().any(|line| line == block_line), "{text}");

    let text_run = doctor_with_open_files(home.path(), project.path(), false, 1024);
    assert_eq!(text_run.status.code(), Some(0), "{}", stderr(&text_run));
    let (out, err) = (stdout(&text_run), stderr(&text_run));
    assert_eq!(
        err.lines()
            .filter(|line| line.contains("W-RUN-016"))
            .count(),
        1,
        "{err}"
    );
    assert!(err.lines().any(|line| line == stderr_line), "{err}");
    assert!(out.lines().any(|line| line == block_line), "{out}");
    let tally = out
        .lines()
        .find(|line| line.contains(" passed, "))
        .unwrap_or_else(|| panic!("no tally in:\n{out}"));
    assert!(
        tally.ends_with(" checks passed, 0 errors found, 1 warning."),
        "{tally}"
    );
    let (_, fixes) = text_tally(&out);
    assert_eq!(fixes, vec![fix.clone()], "{out}");

    // The quiet half sets a soft limit of 65536, which needs a hard limit at least that high.
    assert!(
        hard_limit.is_none_or(|hard| hard >= 65_536),
        "setting a soft open-file limit of 65536 needs a hard limit of at least 65536, and this \
         one is {hard}"
    );
    let quiet = doctor_with_open_files(home.path(), project.path(), true, 65_536);
    let report = common::json_document(&quiet);
    assert_consistent(&quiet, &report);
    assert_eq!(report["warnings"], 0);
    assert_eq!(report["findings"], serde_json::json!([]));
    assert_eq!(report["cgroup_host"]["open_files"]["soft"], 65_536);
    let text = stderr(&quiet);
    assert!(!text.contains("W-RUN-016"), "{text}");
    let quiet_line = format!("  open files: 65536 (hard {hard})");
    assert!(text.lines().any(|line| line == quiet_line), "{text}");
    assert!(text.ends_with("All checks passed.\n"), "{text}");
}

/// A session bus address naming a socket that does not exist is no reachable bus.
#[cfg(target_os = "linux")]
#[test]
fn a_session_bus_address_naming_a_missing_socket_is_unreachable() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    write_manifest(project.path(), "artifacts: []\n");
    let missing = home.path().join("nonexistent");
    let address = format!("unix:path={}", missing.display());
    let output = doctor(
        home.path(),
        project.path(),
        true,
        &[("DBUS_SESSION_BUS_ADDRESS", address.as_str())],
    );
    let report = common::json_document(&output);
    assert_consistent(&output, &report);
    assert_eq!(report["cgroup_host"]["session_bus"], false, "{report:#}");
}

/// The text form's tally numbers and its `Fix:` lines, in order.
fn text_tally(text: &str) -> (Vec<u64>, Vec<String>) {
    let tally = text
        .lines()
        .find(|line| line.contains(" passed, "))
        .unwrap_or_else(|| panic!("no tally in:\n{text}"));
    let numbers = tally
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().unwrap())
        .collect();
    let fixes = text
        .lines()
        .filter_map(|line| line.strip_prefix("Fix: "))
        .map(str::to_string)
        .collect();
    (numbers, fixes)
}

/// `line` without the reason a `delegated parent:` or `delegated scope:` line ends with. It can
/// quote the systemd user manager, which may answer one run and time out on the next.
fn without_cgroup_reason(line: &str) -> &str {
    let label = line.trim_start();
    if label.starts_with("delegated parent: ") || label.starts_with("delegated scope: ") {
        line.split_once(" \u{2014} ")
            .map_or(line, |(verdict, _)| verdict)
    } else {
        line
    }
}

/// S3: the document's findings are the text run's `Fix:` lines, in order, and its counts are the
/// tally's; a warning alone leaves the verdict `ready`.
#[test]
fn the_json_findings_are_the_fix_lines_in_order() {
    for missing in [true, false] {
        let home = TempDir::new().unwrap();
        let project = TempDir::new().unwrap();
        pulled_and_missing(&home, project.path(), missing);

        let text_run = doctor(home.path(), project.path(), false, &[]);
        let (numbers, fixes) = text_tally(&stdout(&text_run));
        let json_run = doctor(home.path(), project.path(), true, &[]);
        let report = common::json_document(&json_run);
        assert_consistent(&json_run, &report);
        assert_eq!(text_run.status.code(), json_run.status.code());
        let json_fixes: Vec<String> = report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|finding| finding["fix"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(json_fixes, fixes, "{report:#}");
        let expected = if missing {
            vec![1, 1, 1]
        } else {
            vec![1, 0, 1]
        };
        assert_eq!(numbers, expected);
        assert_eq!(
            vec![
                report["checks_passed"].as_u64().unwrap(),
                report["errors"].as_u64().unwrap(),
                report["warnings"].as_u64().unwrap()
            ],
            expected
        );
        if !missing {
            assert_eq!(report["verdict"], "ready");
            assert_eq!(json_run.status.code(), Some(0));
        }
        // Every line the text form prints on stdout is on stderr under `--json`, in order, among
        // the lines both forms print on stderr.
        let json_stderr = stderr(&json_run);
        let mut remaining = json_stderr.lines().map(without_cgroup_reason);
        for line in stdout(&text_run).lines().map(without_cgroup_reason) {
            assert!(
                remaining.any(|candidate| candidate == line),
                "{line:?} is missing from, or out of order in, the --json stderr:\n{json_stderr}"
            );
        }
    }
}

/// A `transport: process` project whose driver is the fixture `wasm`, published to `home`'s
/// global store, with `inference.command` naming `command`.
struct ProcessProject {
    home: TempDir,
    project: TempDir,
    /// Holds the fake harness copy.
    _bin: TempDir,
}

impl ProcessProject {
    /// The default fixture build and a copy of the fake harness.
    fn new() -> Self {
        Self::with_driver("process-driver/tool/process-driver.wasm", None)
    }

    /// `wasm` (relative to the fixtures folder), and `command` as `inference.command`, or a fresh
    /// copy of the fake harness when `None`.
    fn with_driver(wasm: &str, command: Option<&Path>) -> Self {
        let home = TempDir::new().unwrap();
        let project = TempDir::new().unwrap();
        let bin = TempDir::new().unwrap();
        let staging = TempDir::new().unwrap();
        let artifact = common::create_driver_artifact_with_auth(
            staging.path(),
            DRIVER,
            DRIVER_VERSION,
            &common::fixture_path(wasm),
            "",
        );
        common::publish_local(&home, &artifact).success();
        let command = match command {
            Some(command) => command.to_path_buf(),
            None => fake_harness(bin.path()),
        };
        write_manifest(
            project.path(),
            &format!(
                "artifacts:\n  - name: {DRIVER}\n    version: {DRIVER_VERSION}\n    runtime: driver\n\
                 capabilities:\n  env:\n    allow: [HOME, FIXTURE_HARNESS_PROFILE]\n\
                 inference:\n  transport: process\n  driver:\n    artifact: {DRIVER}\n  \
                 command: {}\n",
                command.display()
            ),
        );
        Self {
            home,
            project,
            _bin: bin,
        }
    }

    fn doctor(&self, json: bool, profile: &str) -> Output {
        doctor(
            self.home.path(),
            self.project.path(),
            json,
            &[("FIXTURE_HARNESS_PROFILE", profile)],
        )
    }
}

/// A copy of the fixture's fake harness in `dir`, mode 0755.
fn fake_harness(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("fixture-cli");
    fs::copy(common::fixture_path("process-driver/fake-harness"), &path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// The findings of `block` in `report`.
fn block_findings<'a>(report: &'a Value, block: &str) -> Vec<&'a Value> {
    report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|finding| finding["block"] == block)
        .collect()
}

/// A harness need the manifest does not allow is one `E-CAP-021` finding in the `harness` block,
/// and its message names every need — the path and the host — and the driver, as `mur run`'s
/// refusal does.
#[test]
fn a_disallowed_harness_need_is_one_e_cap_021_finding_naming_every_need() {
    let capsule =
        ProcessProject::with_driver("process-driver/tool/process-driver-needs.wasm", None);

    let output = capsule.doctor(true, "happy");
    let report = common::json_document(&output);
    assert_consistent(&output, &report);
    assert_eq!(report["verdict"], "refused");
    assert_eq!(output.status.code(), Some(1), "{report:#}");
    let harness = block_findings(&report, "harness");
    assert_eq!(harness.len(), 1, "{report:#}");
    assert_eq!(harness[0]["code"], "E-CAP-021");
    assert_eq!(harness[0]["severity"], "error");
    let message = harness[0]["message"].as_str().unwrap();
    for named in [
        &format!("'{DRIVER}@{DRIVER_VERSION}'"),
        "~/fake-harness-sessions (read-write)",
        "example.invalid:443",
    ] {
        assert!(message.contains(named), "{named}: {message}");
    }
    assert!(
        harness[0]["fix"]
            .as_str()
            .unwrap()
            .contains("capabilities.harness.paths"),
        "{report:#}"
    );

    // The person's report beside the document names the same needs.
    let text = stderr(&output);
    assert!(text.contains("error[E-CAP-021]"), "{text}");
    assert!(
        text.contains("~/fake-harness-sessions (read-write)"),
        "{text}"
    );
}

/// S4: a harness binary that does not resolve is staging's `E-RUN-006`, and no version or login
/// is asked.
#[test]
fn a_harness_that_does_not_resolve_is_refused() {
    let missing_dir = TempDir::new().unwrap();
    let missing = missing_dir.path().join("no-such-harness");
    let capsule =
        ProcessProject::with_driver("process-driver/tool/process-driver.wasm", Some(&missing));

    let output = capsule.doctor(true, "happy");
    let report = common::json_document(&output);
    assert_consistent(&output, &report);
    assert_eq!(report["verdict"], "refused");
    let harness = block_findings(&report, "harness");
    assert_eq!(harness.len(), 1, "{report:#}");
    assert_eq!(harness[0]["code"], "E-RUN-006");
    assert_eq!(harness[0]["severity"], "error");
    assert_eq!(harness[0]["subject"], missing.to_str().unwrap());
    assert!(
        harness[0]["fix"]
            .as_str()
            .unwrap()
            .contains("point inference.command at the executable"),
        "{report:#}"
    );
    let text = stderr(&output);
    assert!(
        text.contains(&format!(
            "Process harness ({DRIVER}@{DRIVER_VERSION}, harness fixture-harness):\n  \u{2717}  error[E-RUN-006]: "
        )),
        "{text}"
    );
    assert!(!text.contains("  login    "), "{text}");
    assert!(!text.contains("  version  "), "{text}");
}

/// S5: a harness the driver reads as logged out is `E-RUN-064`, and nothing the harness printed
/// reaches either output form.
#[test]
fn a_logged_out_harness_is_refused() {
    if common::skip_without_host_support("a_logged_out_harness_is_refused") {
        return;
    }
    let capsule = ProcessProject::new();

    let output = capsule.doctor(true, "logged-out");
    let report = common::json_document(&output);
    assert_consistent(&output, &report);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(report["verdict"], "refused");
    let harness = block_findings(&report, "harness");
    assert_eq!(harness.len(), 1, "{report:#}");
    assert_eq!(harness[0]["code"], "E-RUN-064");
    assert_eq!(harness[0]["subject"], "fixture-harness");
    let message = "fixture-harness is not logged in for this user: fixture-harness is not logged \
                   in for this user; run fixture-cli auth login";
    assert_eq!(harness[0]["message"], message);
    assert_eq!(
        report["findings"][0]["code"], "E-RUN-064",
        "the login refusal is the first refusal: {report:#}"
    );

    let text_run = capsule.doctor(false, "logged-out");
    assert_eq!(text_run.status.code(), Some(1));
    let text = stdout(&text_run);
    assert!(
        text.contains(&format!(
            "Process harness ({DRIVER}@{DRIVER_VERSION}, harness fixture-harness):\n"
        )),
        "{text}"
    );
    assert!(text.contains("  \u{2713}  binary   "), "{text}");
    assert!(
        text.contains("  \u{2713}  version  fixture-harness 1.0.0, tested\n"),
        "{text}"
    );
    assert!(
        text.contains(&format!("  \u{2717}  error[E-RUN-064]: {message}\n")),
        "{text}"
    );
    assert!(
        text.contains(&format!("First refusal: error[E-RUN-064]: {message}")),
        "{text}"
    );
    for stream in [
        stdout(&output),
        stderr(&output),
        stdout(&text_run),
        stderr(&text_run),
    ] {
        assert!(!stream.contains(HARNESS_SECRET), "{stream}");
    }
}

/// S6: a logged-in harness at a tested version adds nothing to the tally.
#[test]
fn login_logged_in_adds_no_finding() {
    let capsule = ProcessProject::new();
    let output = capsule.doctor(true, "happy");
    let report = common::json_document(&output);
    assert_consistent(&output, &report);
    assert!(block_findings(&report, "harness").is_empty(), "{report:#}");
    let text = stderr(&output);
    assert!(text.contains("  \u{2713}  login    logged in\n"), "{text}");
    assert!(
        text.contains("  \u{2713}  version  fixture-harness 1.0.0, tested\n"),
        "{text}"
    );
}

/// S6: a driver that names no login command is a `W-RUN-013` warning, and the verdict stays
/// `ready`.
#[test]
fn login_not_checked_without_a_login_command_is_a_warning() {
    if common::skip_without_host_support("login_not_checked_without_a_login_command_is_a_warning") {
        return;
    }
    let capsule = ProcessProject::with_driver(
        "process-driver/tool/process-driver-no-login-check.wasm",
        None,
    );
    let output = capsule.doctor(true, "happy");
    let report = common::json_document(&output);
    assert_consistent(&output, &report);
    assert_eq!(report["verdict"], "ready", "{report:#}");
    assert_eq!(output.status.code(), Some(0));
    let harness = block_findings(&report, "harness");
    assert_eq!(harness.len(), 1, "{report:#}");
    assert_eq!(harness[0]["code"], "W-RUN-013");
    assert_eq!(harness[0]["severity"], "warning");
    assert_eq!(
        harness[0]["message"],
        "login not checked \u{2014} fixture-harness has no way to report its login without a turn"
    );
    assert_eq!(
        harness[0]["fix"],
        "check by hand that the harness is logged in as this user on this host"
    );
}

/// S6: an answer the driver cannot read is a `W-RUN-013` warning.
#[test]
fn login_unreadable_is_a_warning() {
    if common::skip_without_host_support("login_unreadable_is_a_warning") {
        return;
    }
    let capsule = ProcessProject::new();
    let output = capsule.doctor(true, "login-unreadable");
    let report = common::json_document(&output);
    assert_consistent(&output, &report);
    assert_eq!(report["verdict"], "ready", "{report:#}");
    assert_eq!(output.status.code(), Some(0));
    let harness = block_findings(&report, "harness");
    assert_eq!(harness.len(), 1, "{report:#}");
    assert_eq!(harness[0]["code"], "W-RUN-013");
    assert_eq!(
        harness[0]["message"],
        "login not checked \u{2014} fixture-harness printed no loggedIn field"
    );
}

/// S6: an untested harness version is the `W-RUN-002` warning `mur run` prints, beside a login
/// check that passes.
#[test]
fn login_checked_beside_an_untested_version_warning() {
    if common::skip_without_host_support("login_checked_beside_an_untested_version_warning") {
        return;
    }
    let capsule = ProcessProject::new();
    let output = capsule.doctor(true, "old-version");
    let report = common::json_document(&output);
    assert_consistent(&output, &report);
    assert_eq!(report["verdict"], "ready", "{report:#}");
    assert_eq!(output.status.code(), Some(0));
    let harness = block_findings(&report, "harness");
    assert_eq!(harness.len(), 1, "{report:#}");
    assert_eq!(harness[0]["code"], "W-RUN-002");
    assert_eq!(harness[0]["subject"], "fixture-harness");
    assert_eq!(
        harness[0]["message"],
        "the harness reports version 'fixture-harness 0.9.0', which this process driver was not \
         tested against (tested against 1.0.0)"
    );
    assert!(
        stderr(&output).contains("  \u{2713}  login    logged in\n"),
        "{}",
        stderr(&output)
    );
}

/// An installed driver built against `murmur:driver@0.4.0` fails the checklist, and the harness
/// block says the driver did not pass it rather than that it is missing, adding no finding of its
/// own.
#[test]
fn a_level_4_driver_fails_the_checklist_and_the_harness_is_not_checked() {
    if common::skip_without_host_support(
        "a_level_4_driver_fails_the_checklist_and_the_harness_is_not_checked",
    ) {
        return;
    }
    let capsule =
        ProcessProject::with_driver("process-driver-v4/tool/process-driver-v4.wasm", None);
    let output = capsule.doctor(true, "happy");
    let report = common::json_document(&output);
    assert_consistent(&output, &report);
    assert_eq!(report["verdict"], "refused");
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{report:#}");
    assert_eq!(findings[0]["code"], "E-WIT-LEVEL-001");
    assert_eq!(findings[0]["block"], "artifacts");
    assert!(block_findings(&report, "harness").is_empty(), "{report:#}");
    let text = stderr(&output);
    assert!(
        text.contains(&format!(
            "Process harness: not checked, driver {DRIVER} did not pass the checklist\n"
        )),
        "{text}"
    );
}

/// A driver declared with `source:` is not loaded, and the harness block says so.
#[test]
fn a_local_source_driver_is_not_checked() {
    let capsule = ProcessProject::new();
    let manifest = capsule.project.path().join("murmur.yaml");
    // A `source:` entry is named by its bare name and declares `local_source: true`.
    let body = fs::read_to_string(&manifest)
        .unwrap()
        .replace(DRIVER, "fixture-process-driver")
        .replace(
            "    runtime: driver\n",
            "    runtime: driver\n    source: ./driver\n    local_source: true\n",
        );
    fs::write(&manifest, body).unwrap();
    fs::create_dir(capsule.project.path().join("driver")).unwrap();
    let output = capsule.doctor(false, "happy");
    let text = stdout(&output);
    assert!(
        text.contains("  fixture-process-driver@local   local source\n"),
        "{text}\nstderr:\n{}",
        stderr(&output)
    );
    assert!(
        text.contains(
            "Process harness: not checked, driver fixture-process-driver is a local source\n"
        ),
        "{text}"
    );
}

/// S8: no project is still one document: `refused`, the error's code, block `project`.
#[test]
fn no_project_is_one_refused_document() {
    let home = TempDir::new().unwrap();
    let empty = TempDir::new().unwrap();
    let output = doctor(home.path(), empty.path(), true, &[]);
    let report = common::json_document(&output);
    assert_consistent(&output, &report);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(report["verdict"], "refused");
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{report:#}");
    assert_eq!(findings[0]["code"], "E-IO-001");
    assert_eq!(findings[0]["block"], "project");
    assert_eq!(findings[0]["subject"], Value::Null);
    assert!(
        findings[0]["fix"]
            .as_str()
            .unwrap()
            .contains("run `mur doctor` from inside a project directory"),
        "{report:#}"
    );
    assert!(
        stderr(&output).contains("error[E-IO-001]"),
        "{}",
        stderr(&output)
    );
}

/// S8: a formation directory whose roster is refused gives the roster refusal under block
/// `roster`.
#[test]
fn formation_with_a_refused_roster_is_one_refused_document() {
    let home = TempDir::new().unwrap();
    let formation = TempDir::new().unwrap();
    fs::write(
        formation.path().join("roster.yaml"),
        "roster_version: 1\nmembers:\n  - name: solo\n    capsule: solo\n    version: 1.0.0\n    \
         entry: true\n",
    )
    .unwrap();
    let output = doctor(home.path(), formation.path(), true, &[]);
    let report = common::json_document(&output);
    assert_consistent(&output, &report);
    assert_eq!(output.status.code(), Some(1));
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{report:#}");
    assert!(
        findings[0]["code"].as_str().unwrap().starts_with("E-ROS-"),
        "{report:#}"
    );
    assert_eq!(findings[0]["block"], "roster");
    assert!(
        stderr(&output).contains(&format!(
            "First refusal: error[{}]",
            findings[0]["code"].as_str().unwrap()
        )),
        "{}",
        stderr(&output)
    );
}
