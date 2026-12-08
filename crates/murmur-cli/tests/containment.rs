//! `mur run`'s containment surface: `--explain-scope`, `--containment`, and the refusal when a
//! declared floor is stronger than the host.
//!
//! Every assertion here is host-independent on purpose, and staying that way took real care once
//! `sealed` became achievable. It is no longer true that no host can reach it: a Linux box with a
//! usable Landlock ABI, unprivileged user namespaces and the shipped `mur-sealed` AppArmor profile
//! does. A test that hardcodes "sealed always refuses" would therefore pass on CI (containers, no
//! profile) and fail on exactly the machine the feature was built for — the worst possible place
//! for a test to break.
//!
//! So the `sealed` cases below **ask the host first**, via `--explain-scope --json`, and assert the
//! branch that host is actually in. Both branches are asserted; neither is skipped.
//!
//! Nothing here claims that `scoped` or `sealed` actually contains anything at the kernel level —
//! that can only be checked by hand on a real Linux host, per
//! `docs/content/reference/sealed-containment-manual-verification.md`.

use std::fs;
use std::path::Path;

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;

use crate::common;

/// A script capsule: no `inference:` block, so `mur run` looks for a root `*.wasm`. The bytes are
/// a bare module header — enough to be discovered and read, and deliberately not a valid
/// component, so a run that gets *past* the containment gate fails loudly at compile time. That
/// is what lets the "no declaration does not refuse" test below prove the gate was not hit.
fn write_project(dir: &Path, capabilities_yaml: &str) {
    fs::write(
        dir.join("murmur.yaml"),
        format!("name: containment-fixture\nversion: 0.0.1\n{capabilities_yaml}"),
    )
    .unwrap();
    fs::write(dir.join("capsule.wasm"), b"\0asm\x01\0\0\0").unwrap();
}

fn mur_run(home: &TempDir, project_dir: &Path, args: &[&str]) -> assert_cmd::assert::Assert {
    Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .current_dir(project_dir)
        .arg("run")
        .arg("--manifest")
        .arg("murmur.yaml")
        .args(args)
        .assert()
}

/// What this host reports it can back, read from `--explain-scope --json`'s `host_containment`
/// rather than assumed.
///
/// Uses a throwaway project so the caller's fixture is untouched, and a declared floor of
/// `advisory`, which nothing refuses, so the probe answer is the only thing that varies.
fn host_containment() -> String {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    write_project(project.path(), "capabilities:\n  containment: advisory\n");

    let output = mur_run(&home, project.path(), &["--explain-scope", "--json"])
        .success()
        .get_output()
        .stdout
        .clone();
    let report: serde_json::Value =
        serde_json::from_str(String::from_utf8(output).unwrap().trim()).unwrap();
    report["host_containment"].as_str().unwrap().to_string()
}

/// On a host that cannot back `sealed`, the refusal is `E-CAP-003` and it names the *specific*
/// missing mechanism — the AppArmor profile, `CAP_SYS_ADMIN` inside a container, or the kernel —
/// rather than one fixed sentence. On a host that can, the same manifest launches and gets far
/// enough to fail on the deliberately-invalid component instead.
#[test]
fn sealed_refuses_with_an_actionable_reason_unless_the_host_can_back_it() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    write_project(project.path(), "capabilities:\n  containment: sealed\n");

    if host_containment() == "sealed" {
        // The gate let it through: it fails later, at the invalid component. Asserting the
        // *absence* of E-CAP-003 is the point — a sealed-capable host must not refuse.
        mur_run(&home, project.path(), &[])
            .failure()
            .stderr(predicate::str::contains("E-CAP-003").not());
        return;
    }

    let assertion = mur_run(&home, project.path(), &[])
        .failure()
        .stderr(predicate::str::contains("E-CAP-003"))
        .stderr(predicate::str::contains("'sealed'"));

    // Exactly one of the mechanism-specific reasons, never a generic "not supported".
    //
    // Derived from `SealedBlocker::ALL`, never a hand-written list of substrings: a list goes
    // stale the moment a variant is added, and the failure then reads as "this host cannot do
    // sealed" when the defect is in the test. A missing profile is worded for the profile gap this
    // host gives the cargo-built `mur`, so the expected text is rendered from the same readings.
    let stderr = String::from_utf8(assertion.get_output().stderr.clone()).unwrap();
    let matched = common::sealed_refusal_reasons()
        .into_iter()
        .find(|reason| stderr.contains(reason));
    assert!(
        matched.is_some(),
        "the sealed refusal must be one of SealedBlocker's mechanism-specific reasons, got: \
         {stderr}"
    );

    // The refusal lands ahead of workdir creation, so nothing was left behind.
    assert!(
        !project.path().join("workdir").exists(),
        "a refused launch must not create a workdir"
    );
}

#[test]
fn explain_scope_reports_an_unmet_floor_and_still_exits_zero() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    write_project(project.path(), "capabilities:\n  containment: sealed\n");

    let met = if host_containment() == "sealed" {
        "floor met: yes"
    } else {
        "floor met: no"
    };
    mur_run(&home, project.path(), &["--explain-scope"])
        .success()
        .stdout(predicate::str::contains("declared:  sealed"))
        .stdout(predicate::str::contains(met));

    assert!(
        !project.path().join("workdir").exists(),
        "--explain-scope must not create a workdir"
    );
}

#[test]
fn explain_scope_json_emits_one_machine_readable_line() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    write_project(
        project.path(),
        "capabilities:\n  containment: sealed\n  network:\n    allow:\n      - https://api.example.com\n",
    );

    let output = mur_run(&home, project.path(), &["--explain-scope", "--json"])
        .success()
        .get_output()
        .stdout
        .clone();

    let stdout = String::from_utf8(output).unwrap();
    assert_eq!(
        stdout.lines().filter(|line| !line.is_empty()).count(),
        1,
        "--json must emit exactly one line: {stdout}"
    );

    let report: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(report["declared_containment"], "sealed");
    assert_eq!(
        report["network_allow"],
        serde_json::json!(["https://api.example.com"])
    );
    // `floor_met` follows the host, and the two fields must agree with each other — that
    // consistency is the host-independent claim, not either field's value.
    let achieved_is_sealed = report["achieved_containment"] == "sealed";
    assert_eq!(report["floor_met"], achieved_is_sealed);
    assert_eq!(report["shortfall_reason"].is_null(), achieved_is_sealed);
}

#[test]
fn an_undeclared_manifest_is_not_gated() {
    if capsule_runtime::skip_without_host_support("an_undeclared_manifest_is_not_gated") {
        return;
    }
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    write_project(
        project.path(),
        "capabilities:\n  shell:\n    allow:\n      - echo\n",
    );

    // Fails later, at the deliberately-invalid component — proving the containment gate let it
    // through rather than refusing a manifest that declared nothing.
    mur_run(&home, project.path(), &[])
        .failure()
        .stderr(predicate::str::contains("E-RUN-001"))
        .stderr(predicate::str::contains("E-CAP-003").not());
}

#[test]
fn the_cli_flag_can_raise_a_floor_the_manifest_never_declared() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    write_project(
        project.path(),
        "capabilities:\n  shell:\n    allow:\n      - echo\n",
    );

    let assertion = mur_run(&home, project.path(), &["--containment", "sealed"]).failure();
    if host_containment() != "sealed" {
        assertion.stderr(predicate::str::contains("E-CAP-003"));
    }
}

#[test]
fn the_workspace_config_can_raise_a_floor_the_manifest_never_declared() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    write_project(
        project.path(),
        "capabilities:\n  shell:\n    allow:\n      - echo\n",
    );
    // `project_mur_config_path()` is cwd-relative, and `mur_run` runs in the project dir.
    fs::create_dir_all(project.path().join(".murmur")).unwrap();
    fs::write(
        project.path().join(".murmur").join("config.yaml"),
        "containment: sealed\n",
    )
    .unwrap();

    mur_run(&home, project.path(), &["--explain-scope"])
        .success()
        .stdout(predicate::str::contains("declared:  sealed"));
}

#[test]
fn an_unknown_containment_flag_value_names_the_accepted_set() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    write_project(
        project.path(),
        "capabilities:\n  shell:\n    allow:\n      - echo\n",
    );

    mur_run(&home, project.path(), &["--containment", "paranoid"])
        .failure()
        .stderr(predicate::str::contains("E-IO-003"))
        .stderr(predicate::str::contains(
            "--containment must be one of: advisory, scoped, sealed; got 'paranoid'",
        ));
}

#[test]
fn an_unknown_manifest_containment_value_fails_at_parse_time() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    write_project(project.path(), "capabilities:\n  containment: paranoid\n");

    mur_run(&home, project.path(), &[])
        .failure()
        .stderr(predicate::str::contains("capabilities.containment"))
        .stderr(predicate::str::contains(
            "must be one of: advisory, scoped, sealed",
        ));
}

/// The `runtime_writes` declaration, read the way a consumer for whom the work folder is the
/// deliverable reads it: before anything is staged, off a command that creates nothing.
///
/// A capsule granted shell and spawn still declares exactly the two paths a capsule asks for —
/// a redeemed peer handle's `peer-in` and a script capsule's own `out` — each a three-key row,
/// in the JSON report and in the human rendering alike. Nothing the runtime keeps for itself is
/// declared, because none of it is in the work folder, and asking the question leaves no
/// directory behind.
#[test]
fn explain_scope_declares_what_the_runtime_writes_and_creates_nothing() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    write_project(
        project.path(),
        "capabilities:\n  shell:\n    allow:\n      - bash\n  spawn:\n    allow:\n      - local/worker\n",
    );

    let report = explain_scope_report(&home, project.path(), &[]);
    assert_eq!(
        report["runtime_writes"],
        serde_json::json!([
            {"path": "peer-in", "kind": "directory", "condition": "peer-fetch"},
            {"path": "out", "kind": "directory", "condition": "script-session"},
        ])
    );
    for write in report["runtime_writes"].as_array().unwrap() {
        let mut keys: Vec<&str> = write
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, ["condition", "kind", "path"], "{write}");
    }

    let output = mur_run(&home, project.path(), &["--explain-scope"]).success();
    let text = String::from_utf8(output.get_output().stdout.clone()).unwrap();
    assert!(
        text.contains(
            "  paths are relative to the work folder\n  runtime writes:\n    \
             - peer-in (directory, peer-fetch)\n    - out (directory, script-session)\n"
        ),
        "{text}"
    );
    for absent in [".murmur/", ".capsule-home", "children"] {
        let block = &text[text.find("runtime writes:").unwrap()..];
        let block = &block[..block.find("\n\n").unwrap_or(block.len())];
        assert!(!block.contains(absent), "{absent}: {block}");
    }

    assert!(
        !project.path().join(".murmur").exists(),
        "--explain-scope answers before a session exists and must create nothing"
    );
    assert!(!project.path().join("workdir").exists());
}

/// Asking for `sealed` changes nothing the runtime writes in the workdir: the declaration is the
/// same set on every tier, since `/tmp` is the session's temporary folder in its records
/// directory, and no row names a temp store.
///
/// Host-independent: the declaration does not depend on whether this host can back `sealed`.
#[test]
fn asking_for_sealed_adds_nothing_to_the_workdir_declaration() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    write_project(
        project.path(),
        "capabilities:\n  shell:\n    allow:\n      - bash\n",
    );

    let scoped = explain_scope_report(&home, project.path(), &[]);
    let sealed = explain_scope_report(&home, project.path(), &["--containment", "sealed"]);

    assert_eq!(scoped["runtime_writes"], sealed["runtime_writes"]);
    for row in scoped["runtime_writes"].as_array().unwrap() {
        assert_ne!(row["condition"], "sealed", "{row}");
        let last = row["path"].as_str().unwrap().rsplit('/').next().unwrap();
        assert!(!last.contains("tmp"), "no temp store in the workdir: {row}");
    }
}

/// The `Not protected here` block, read off the real binary on whatever host runs the suite.
///
/// The expectation is derived from `enforcement_tier`, the mechanism this session installs, rather
/// than from the field under test, which would make the assertion hold under any derivation at
/// all.
///
/// The strings themselves are asserted in `capsule-runtime`'s own tests, against the function that
/// derives them and against what a subprocess in a real session actually reaches. What is asserted
/// here is the part only the binary can show: that the JSON key reaches the report, that the human
/// rendering carries the same statements in the same words, and that the block sits between
/// `Containment` and `Effective grants`.
#[test]
fn explain_scope_discloses_what_this_host_does_not_protect() {
    for capabilities in [
        "capabilities:\n  shell:\n    allow:\n      - bash\n",
        "capabilities:\n  containment: sealed\n  shell:\n    allow:\n      - bash\n",
    ] {
        let home = TempDir::new().unwrap();
        let project = TempDir::new().unwrap();
        write_project(project.path(), capabilities);

        let report = explain_scope_report(&home, project.path(), &[]);
        let boundary = &report["filesystem_boundary"];
        let statements = boundary["not_protected"]
            .as_array()
            .expect("filesystem_boundary.not_protected is always an array");

        let composes_a_root = report["enforcement_tier"] == "mountns+pivot_root+landlock+seccomp";
        let expected_restriction = match report["enforcement_tier"].as_str().unwrap() {
            "mountns+pivot_root+landlock+seccomp" => "absent",
            "landlock+seccomp" => "enforced",
            _ => "advisory",
        };
        // Only a capsule declaring `sealed` composes a root.
        assert!(
            !composes_a_root || report["declared_containment"] == "sealed",
            "{report}"
        );
        assert_eq!(boundary["restriction"], expected_restriction, "{report}");

        let rendered = String::from_utf8(
            mur_run(&home, project.path(), &["--explain-scope"])
                .success()
                .get_output()
                .stdout
                .clone(),
        )
        .unwrap();

        assert_eq!(
            composes_a_root,
            statements.is_empty(),
            "not_protected is empty exactly when a composed root makes the paths absent: {report}"
        );
        assert_eq!(
            composes_a_root,
            !rendered.contains("Not protected here"),
            "the heading is printed exactly when there is something to disclaim:\n{rendered}"
        );

        if composes_a_root {
            continue;
        }

        let heading = rendered.find("\nNot protected here\n").unwrap();
        assert!(
            heading > rendered.find("Containment\n").unwrap(),
            "{rendered}"
        );
        assert!(
            heading < rendered.find("\nEffective grants\n").unwrap(),
            "{rendered}"
        );
        for statement in statements {
            let statement = statement.as_str().unwrap();
            assert!(
                rendered.contains(statement),
                "the human report must carry the JSON statement verbatim: {statement}\n{rendered}"
            );
        }
    }
}

/// One `--explain-scope --json` report, parsed.
fn explain_scope_report(home: &TempDir, project_dir: &Path, extra: &[&str]) -> serde_json::Value {
    let mut args = vec!["--explain-scope", "--json"];
    args.extend_from_slice(extra);
    let output = mur_run(home, project_dir, &args)
        .success()
        .get_output()
        .stdout
        .clone();
    serde_json::from_str(String::from_utf8(output).unwrap().trim()).unwrap()
}

/// The block of `rendered` that starts at the line `heading` and runs to the next blank line.
fn text_block<'a>(rendered: &'a str, heading: &str) -> &'a str {
    let start = rendered
        .find(&format!("\n{heading}\n"))
        .unwrap_or_else(|| panic!("no {heading} block:\n{rendered}"))
        + 1;
    let block = &rendered[start..];
    &block[..block.find("\n\n").map_or(block.len(), |end| end + 1)]
}

/// The comma-separated names on the line labelled `label` of a `Shell environment` block.
fn shell_env_line<'a>(block: &'a str, label: &str) -> Vec<&'a str> {
    let line = block
        .lines()
        .find_map(|line| line.trim_start().strip_prefix(&format!("{label}:")))
        .unwrap_or_else(|| panic!("no {label}: line:\n{block}"));
    line.trim().split(", ").collect()
}

/// `--explain-scope` states the `capabilities.resources` values and the shell environment's names
/// a session runs under, in text between `Effective grants` and `Resource plane` and in `--json`
/// under `resources` and `shell_env`, and never a variable's value.
#[test]
fn explain_scope_prints_the_resources_and_the_shell_environment_names() {
    const SENTINEL: &str = "sentinel-value-never-reported";
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    write_project(
        project.path(),
        "capabilities:\n  shell:\n    allow: [bash]\n    baseline_env: [NODE_OPTIONS, AWS_PROFILE]\n    \
         strip_env: [\"MY_*\"]\n  resources:\n    memory_bytes: 68719476736\n    \
         max_open_files: 4096\n    cgroup_cpu_percent: 200\n",
    );
    let run = |args: &[&str]| {
        let output = Command::cargo_bin("mur")
            .unwrap()
            .env("HOME", home.path())
            .env("NODE_OPTIONS", SENTINEL)
            .current_dir(project.path())
            .args(["run", "--manifest", "murmur.yaml", "--explain-scope"])
            .args(args)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        String::from_utf8(output).unwrap()
    };

    let rendered = run(&[]);
    assert!(!rendered.contains(SENTINEL), "{rendered}");
    let grants = rendered.find("\nEffective grants\n").unwrap();
    let resources_at = rendered.find("\nResources\n").unwrap();
    let shell_env_at = rendered.find("\nShell environment\n").unwrap();
    let plane = rendered.find("\nResource plane\n").unwrap();
    assert!(
        grants < resources_at && resources_at < shell_env_at && shell_env_at < plane,
        "{rendered}"
    );
    let resources = text_block(&rendered, "Resources");
    for (key, value) in [
        ("memory_bytes", "68719476736 (declared)"),
        ("workdir_max_bytes", "10737418240 (default)"),
        ("max_open_files", "4096 (declared)"),
        ("max_file_size_bytes", "4294967296 (default)"),
        ("max_processes", "128 (default)"),
        ("cpu_seconds", "<none> (default)"),
        ("cgroup_memory_bytes", "4294967296 (default)"),
        ("cgroup_pids_max", "256 (default)"),
        ("cgroup_cpu_percent", "200 (declared)"),
        ("cgroup_io_bytes_per_sec", "104857600 (default)"),
    ] {
        assert!(
            resources.lines().any(|line| {
                line.trim_start()
                    .strip_prefix(&format!("{key}:"))
                    .is_some_and(|rest| rest.trim() == value)
            }),
            "no `{key}: {value}` line:\n{resources}"
        );
    }
    // One value line and one `bounds:` line per field, under the heading.
    assert_eq!(resources.lines().count(), 21, "{resources}");
    assert_eq!(
        resources
            .lines()
            .filter(|line| line.starts_with("    bounds: "))
            .count(),
        10,
        "{resources}"
    );

    let shell_env = text_block(&rendered, "Shell environment");
    let baseline = shell_env_line(shell_env, "baseline");
    for name in ["NODE_OPTIONS", "PATH", "USER", "LANG", "CARGO_HOME"] {
        assert!(
            baseline.contains(&name),
            "{name} not in baseline:\n{shell_env}"
        );
    }
    for name in ["AWS_PROFILE", "HOME"] {
        assert!(
            !baseline.contains(&name),
            "{name} in baseline:\n{shell_env}"
        );
    }
    let always_removed = shell_env_line(shell_env, "always removed");
    assert!(always_removed.contains(&"AWS_*") && always_removed.contains(&"*_API_KEY"));
    assert_eq!(shell_env_line(shell_env, "strip env"), ["MY_*"]);
    let session_set = shell_env_line(shell_env, "session's own");
    for name in ["HOME", "TMPDIR", "TMP", "TEMP"] {
        assert!(
            session_set.contains(&name),
            "{name} not set by the session:\n{shell_env}"
        );
    }

    let json_text = run(&["--json"]);
    assert_eq!(json_text.trim().lines().count(), 1, "{json_text}");
    assert!(!json_text.contains(SENTINEL), "{json_text}");
    let report: serde_json::Value = serde_json::from_str(json_text.trim()).unwrap();
    assert_eq!(
        report["resources"]["memory_bytes"],
        serde_json::json!({"value": 68_719_476_736_u64, "declared": true})
    );
    assert_eq!(
        report["resources"]["cpu_seconds"],
        serde_json::json!({"value": null, "declared": false})
    );
    assert_eq!(report["resources"].as_object().unwrap().len(), 10);
    let names = |key: &str| -> Vec<String> {
        report["shell_env"][key]
            .as_array()
            .unwrap_or_else(|| panic!("shell_env.{key}: {report}"))
            .iter()
            .map(|name| name.as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(names("baseline"), baseline);
    assert_eq!(names("always_removed"), always_removed);
    assert_eq!(names("strip_env"), ["MY_*"]);
    assert_eq!(names("session_set"), session_set);

    assert!(!project.path().join("workdir").exists());
}

/// With no `resources` block every line of the `Resources` block reads `(default)`.
#[test]
fn explain_scope_reads_default_on_every_resources_line_without_a_resources_block() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    write_project(
        project.path(),
        "capabilities:\n  shell:\n    allow: [bash]\n",
    );
    let output = mur_run(&home, project.path(), &["--explain-scope"])
        .success()
        .get_output()
        .stdout
        .clone();
    let rendered = String::from_utf8(output).unwrap();
    let resources = text_block(&rendered, "Resources");
    let rows: Vec<&str> = resources
        .lines()
        .skip(1)
        .filter(|line| !line.starts_with("    bounds: "))
        .collect();
    assert_eq!(rows.len(), 10, "{resources}");
    assert!(
        rows.iter().all(|row| row.ends_with(" (default)")),
        "{resources}"
    );

    let report = explain_scope_report(&home, project.path(), &[]);
    let fields = report["resources"].as_object().unwrap();
    assert_eq!(fields.len(), 10);
    assert!(
        fields.values().all(|row| row["declared"] == false),
        "{report}"
    );
    assert!(!project.path().join("workdir").exists());
}
