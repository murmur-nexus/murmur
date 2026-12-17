use crate::common;
use crate::common::github_release::{write_zip, MockGitHub};

use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use assert_cmd::Command;
use murmur_artifact::{
    read_lockfile, sha256_hex, LockOrigin, LockedArtifact, LockedSha256, MurmurLock, LOCK_VERSION,
};
use predicates::prelude::*;
use tempfile::TempDir;
use zip::{
    write::{FileOptions, SimpleFileOptions},
    CompressionMethod, ZipWriter,
};

fn create_artifact_fixture(dir: &Path, name: &str, version: &str) -> PathBuf {
    let artifact_path = dir.join(format!("{name}-{version}.mur.zip"));
    let file = fs::File::create(&artifact_path).unwrap();
    let mut zip = ZipWriter::new(file);
    let options: SimpleFileOptions =
        FileOptions::default().compression_method(CompressionMethod::Deflated);

    zip.start_file("murmur.yaml", options).unwrap();
    writeln!(zip, "name: {name}").unwrap();
    writeln!(zip, "version: {version}").unwrap();
    writeln!(zip, "runtime: wasm").unwrap();

    zip.start_file("payload.txt", options).unwrap();
    writeln!(zip, "hello from fixture").unwrap();

    zip.finish().unwrap();
    artifact_path
}

fn run_publish_local(artifact_path: &Path, home: &TempDir) -> assert_cmd::assert::Assert {
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.env("HOME", home.path())
        .args(["publish", artifact_path.to_str().unwrap()])
        .assert()
}

/// Run `mur install <artifact_ref>` scoped to a project directory (no `-g`), so the
/// install path exercises `murmur.lock` in `project_dir`.
fn run_install_project(
    artifact_ref: &str,
    home: &TempDir,
    project_dir: &Path,
) -> assert_cmd::assert::Assert {
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.env("HOME", home.path())
        .current_dir(project_dir)
        .args(["install", artifact_ref])
        .assert()
}

/// Run `mur install` with no artifact argument, so the install path exercises
/// `install_manifest_deps` against `project_dir`'s `murmur.yaml`.
fn run_install_manifest_deps(home: &TempDir, project_dir: &Path) -> assert_cmd::assert::Assert {
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.env("HOME", home.path())
        .current_dir(project_dir)
        .arg("install")
        .assert()
}

fn init_project(dir: &Path) {
    fs::write(
        dir.join("murmur.yaml"),
        "name: test-project\nversion: 0.0.1\n",
    )
    .unwrap();
}

/// `mur install` with no artifact argument installs every registry-resolved artifact
/// declared in the project's `murmur.yaml`.
#[test]
fn install_no_args_installs_manifest_declared_dependency() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    let artifact = create_artifact_fixture(work.path(), "declared-dep", "1.2.3");
    let expected_sha256 = sha256_hex(&fs::read(&artifact).unwrap());
    run_publish_local(&artifact, &home).success();

    fs::write(
        project.path().join("murmur.yaml"),
        "name: dep-project\nversion: 0.0.1\nartifacts:\n  - name: local/declared-dep\n    version: 1.2.3\n    runtime: tool\n",
    )
    .unwrap();

    run_install_manifest_deps(&home, project.path()).success();

    let installed = project
        .path()
        .join(".murmur/artifacts/local/declared-dep/1.2.3/declared-dep-1.2.3.mur.zip");
    assert!(
        installed.exists(),
        "manifest-declared dependency should be installed into the project store"
    );

    let lock = read_lockfile(&project.path().join("murmur.lock")).unwrap();
    let entry = lock
        .artifact_for("local/declared-dep")
        .expect("lock entry for declared-dep");
    assert_eq!(entry.resolved_version, "1.2.3");
    assert_eq!(entry.sha256.any.as_str(), expected_sha256);
}

/// Write a project `murmur.yaml` declaring every `(name, version)` in `deps` as an artifact.
fn write_manifest_with_deps(dir: &Path, deps: &[(&str, &str)]) {
    let mut manifest = String::from("name: dep-project\nversion: 0.0.1\nartifacts:\n");
    for (name, version) in deps {
        manifest.push_str(&format!(
            "  - name: local/{name}\n    version: {version}\n    runtime: tool\n"
        ));
    }
    fs::write(dir.join("murmur.yaml"), manifest).unwrap();
}

/// Publish `name@version` to the registry rooted at `home` and return its sha256.
fn publish_fixture(work: &TempDir, home: &TempDir, name: &str, version: &str) -> String {
    let artifact = create_artifact_fixture(work.path(), name, version);
    let sha256 = sha256_hex(&fs::read(&artifact).unwrap());
    run_publish_local(&artifact, home).success();
    sha256
}

/// Assert `name@version` is both stored in the project store and pinned in `murmur.lock`.
fn assert_installed_and_pinned(project: &Path, name: &str, version: &str, sha256: &str) {
    assert!(
        project
            .join(format!(
                ".murmur/artifacts/local/{name}/{version}/{name}-{version}.mur.zip"
            ))
            .exists(),
        "{name}@{version} should have been stored despite other artifacts failing"
    );
    let lock = read_lockfile(&project.join("murmur.lock")).unwrap();
    let entry = lock
        .artifact_for(&format!("local/{name}"))
        .unwrap_or_else(|| panic!("lock entry for local/{name}"));
    assert_eq!(entry.resolved_version, version);
    assert_eq!(entry.sha256.any.as_str(), sha256);
}

/// One unpublished artifact must not discard the other two: both successes are stored *and*
/// pinned, and the failure is named with its own error line on stderr.
#[test]
fn install_partial_failure_pins_successes_and_names_failure() {
    let home = tempfile::tempdir().unwrap();
    common::write_no_source_config(home.path());
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    let sha_a = publish_fixture(&work, &home, "partial-a", "1.0.0");
    let sha_c = publish_fixture(&work, &home, "partial-c", "3.0.0");
    write_manifest_with_deps(
        project.path(),
        &[
            ("partial-a", "1.0.0"),
            ("partial-missing", "2.0.0"),
            ("partial-c", "3.0.0"),
        ],
    );

    run_install_manifest_deps(&home, project.path())
        .failure()
        .stderr(predicate::str::contains("partial-missing@2.0.0"))
        .stderr(predicate::str::contains("error[E-REG-001]:"));

    assert_installed_and_pinned(project.path(), "partial-a", "1.0.0", &sha_a);
    assert_installed_and_pinned(project.path(), "partial-c", "3.0.0", &sha_c);
    assert!(
        !project
            .path()
            .join(".murmur/artifacts/local/partial-missing")
            .exists(),
        "the unpublished artifact must not be stored"
    );
}

/// Two failures must both be reported — the old `.collect::<Result<_, _>>()` surfaced only
/// the lowest-index one and silently dropped the rest.
#[test]
fn install_multi_failure_reports_every_failing_artifact() {
    let home = tempfile::tempdir().unwrap();
    common::write_no_source_config(home.path());
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    let sha_0 = publish_fixture(&work, &home, "multi-ok-0", "1.0.0");
    let sha_2 = publish_fixture(&work, &home, "multi-ok-2", "1.0.0");
    write_manifest_with_deps(
        project.path(),
        &[
            ("multi-ok-0", "1.0.0"),
            ("multi-gone-1", "1.0.0"),
            ("multi-ok-2", "1.0.0"),
            ("multi-gone-3", "1.0.0"),
        ],
    );

    let assert = run_install_manifest_deps(&home, project.path())
        .failure()
        .stderr(predicate::str::contains("multi-gone-1@1.0.0"))
        .stderr(predicate::str::contains("multi-gone-3@1.0.0"));

    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert_eq!(
        stderr.matches("error[E-REG-001]:").count(),
        2,
        "each failing artifact gets its own error line; got:\n{stderr}"
    );

    assert_installed_and_pinned(project.path(), "multi-ok-0", "1.0.0", &sha_0);
    assert_installed_and_pinned(project.path(), "multi-ok-2", "1.0.0", &sha_2);
}

/// When every artifact fails there is nothing to pin and nothing to roll up: no lockfile,
/// no store entries, no success line — but both failures are still named, on stderr only.
#[test]
fn install_total_failure_writes_no_lock_and_names_every_failure() {
    let home = tempfile::tempdir().unwrap();
    common::write_no_source_config(home.path());
    let project = tempfile::tempdir().unwrap();

    write_manifest_with_deps(
        project.path(),
        &[("total-gone-a", "1.0.0"), ("total-gone-b", "2.0.0")],
    );

    let assert = run_install_manifest_deps(&home, project.path())
        .failure()
        .stderr(predicate::str::contains("total-gone-a@1.0.0"))
        .stderr(predicate::str::contains("total-gone-b@2.0.0"))
        .stderr(predicate::str::contains(
            "2 of 2 artifacts failed to install:",
        ))
        .stdout(predicate::str::contains("error[").not())
        .stdout(predicate::str::contains("failed to install").not())
        .stdout(predicate::str::is_match("(?m)^installed ").unwrap().not());
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert_eq!(stderr.matches("error[E-REG-001]:").count(), 2, "{stderr}");
    assert_eq!(stderr.matches("hint: ").count(), 2, "{stderr}");

    assert!(
        !project.path().join("murmur.lock").exists(),
        "no successes means murmur.lock is never created"
    );
    assert!(
        fs::read_dir(project.path().join(".murmur/artifacts"))
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(true),
        "no artifacts should have been stored"
    );
}

/// `mur install --json` prints one line on stdout, the report naming each stored artifact and
/// each failure's code, message and hint apart, while every `error[` line goes to stderr.
#[test]
fn install_json_reports_installed_and_failed_apart_and_errors_on_stderr() {
    let home = tempfile::tempdir().unwrap();
    common::write_no_source_config(home.path());
    let work = tempfile::tempdir().unwrap();
    publish_fixture(&work, &home, "json-ok", "1.0.0");
    struct Case {
        deps: &'static [(&'static str, &'static str)],
        installed: &'static [&'static str],
        failed: &'static [&'static str],
    }
    let cases = [
        Case {
            deps: &[("total-gone-a", "1.0.0"), ("total-gone-b", "2.0.0")],
            installed: &[],
            failed: &["local/total-gone-a@1.0.0", "local/total-gone-b@2.0.0"],
        },
        Case {
            deps: &[("json-ok", "1.0.0"), ("json-gone", "2.0.0")],
            installed: &["local/json-ok@1.0.0"],
            failed: &["local/json-gone@2.0.0"],
        },
    ];
    for Case {
        deps,
        installed,
        failed,
    } in cases
    {
        let project = tempfile::tempdir().unwrap();
        write_manifest_with_deps(project.path(), deps);

        let output = run_install_args(&home, project.path(), &["--json"])
            .code(1)
            .get_output()
            .clone();
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(stdout.lines().count(), 1, "{stdout}");
        let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();

        let names: Vec<String> = report["installed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                format!(
                    "{}@{}",
                    entry["name"].as_str().unwrap(),
                    entry["version"].as_str().unwrap()
                )
            })
            .collect();
        assert_eq!(names, installed, "{stdout}");

        let failures = report["failed"].as_array().unwrap();
        let subjects: Vec<&str> = failures
            .iter()
            .map(|entry| entry["subject"].as_str().unwrap())
            .collect();
        assert_eq!(subjects, failed, "{stdout}");
        for entry in failures {
            assert_eq!(entry["stage"], "install", "{stdout}");
            assert_eq!(entry["code"], "E-REG-001", "{stdout}");
            let message = entry["message"].as_str().unwrap();
            assert!(
                !message.starts_with("error[") && !message.contains("hint:"),
                "{message}"
            );
            assert!(entry["hint"].is_string(), "{stdout}");
        }
        assert_eq!(
            stderr.matches("error[E-REG-001]:").count(),
            failed.len(),
            "{stderr}"
        );
    }

    // A lock write refused after the artifact is stored: it is still listed as installed.
    let project = tempfile::tempdir().unwrap();
    write_manifest_with_deps(project.path(), &[("json-ok", "1.0.0")]);
    fs::create_dir_all(project.path().join(".murmur/artifacts")).unwrap();
    let set_mode = |mode| {
        fs::set_permissions(project.path(), fs::Permissions::from_mode(mode)).unwrap();
    };
    set_mode(0o555);
    let assert = run_install_args(&home, project.path(), &["--json"]);
    set_mode(0o755);
    let report: serde_json::Value =
        serde_json::from_slice(&assert.code(1).get_output().stdout).unwrap();
    assert_eq!(report["installed"][0]["name"], "local/json-ok", "{report}");
    assert_eq!(report["failed"][0]["subject"], serde_json::Value::Null);
}

/// A `github:` release lists each failed asset on its own, and a stored asset's failed pinned
/// download beside it, on stderr and in the `--json` report alike.
#[test]
fn a_release_with_a_failed_asset_also_reports_a_stored_assets_failed_download() {
    let home = tempfile::tempdir().unwrap();
    common::write_scopes_config(home.path(), &["ana"]);
    let project = tempfile::tempdir().unwrap();
    init_project(project.path());

    let platform = murmur_artifact::host_download_platform().unwrap();
    let pinned = format!(
        "name: pinned\nversion: 1.0.0\nruntime: tool\nprograms:\n  fixture-prog:\n    \
         download:\n      {platform}:\n        url: http://127.0.0.1:9/absent.zip\n        \
         sha256: {}\n",
        "ab".repeat(32)
    );
    let staging = tempfile::tempdir().unwrap();
    let zip = staging.path().join("pinned-1.0.0.mur.zip");
    write_zip(
        &zip,
        &pinned,
        &[("tool.wasm", &wat::parse_str("(component)").unwrap())],
    );
    let stub = MockGitHub::start();
    stub.repository("ana/artifacts", 4242);
    stub.release(
        "ana/artifacts",
        "v1",
        vec![
            ("broken-1.0.0.mur.zip".to_string(), b"not a zip".to_vec()),
            ("pinned-1.0.0.mur.zip".to_string(), fs::read(&zip).unwrap()),
        ],
    );

    let output = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .env("MUR_GITHUB_API_BASE", &stub.api_base)
        .env_remove("GITHUB_TOKEN")
        .current_dir(project.path())
        .args([
            "install",
            "--json",
            "--no-precompile",
            "github:ana/artifacts@v1",
        ])
        .assert()
        .code(1)
        .get_output()
        .clone();
    let stderr = String::from_utf8(output.stderr).unwrap();
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();

    assert_eq!(report["installed"][0]["name"], "ana/pinned", "{report}");
    let failed: Vec<[&str; 3]> = report["failed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| ["subject", "stage", "code"].map(|key| entry[key].as_str().unwrap()))
        .collect();
    assert_eq!(
        failed,
        [
            ["broken-1.0.0.mur.zip", "install", "E-IO-003"],
            ["ana/pinned@1.0.0", "pinned_download", "E-REG-013"],
        ],
        "{report}"
    );
    assert!(stderr.contains("error[E-REG-013]:"), "{stderr}");
}

/// `find_project_root` walks up to the directory holding `murmur.yaml`, so a nested CWD
/// still installs into the root's `.murmur/artifacts/`.
#[test]
fn install_from_nested_subdirectory_finds_project_root() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    init_project(project.path());

    let nested = project.path().join("src").join("deep");
    fs::create_dir_all(&nested).unwrap();

    let artifact = create_artifact_fixture(work.path(), "nested-tool", "1.0.0");
    run_publish_local(&artifact, &home).success();

    run_install_project("local/nested-tool@1.0.0", &home, &nested).success();

    assert!(
        project
            .path()
            .join(".murmur/artifacts/local/nested-tool/1.0.0/nested-tool-1.0.0.mur.zip")
            .exists(),
        "artifact should land in the project root store"
    );
    assert!(
        !nested.join(".murmur").exists(),
        "no store should be created in the nested subdirectory"
    );
}

#[test]
fn install_registers_lock_entry_for_registry_resolved_artifact() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    init_project(project.path());

    let artifact = create_artifact_fixture(work.path(), "locked-tool", "1.0.0");
    let expected_sha256 = sha256_hex(&fs::read(&artifact).unwrap());

    run_publish_local(&artifact, &home).success();

    run_install_project("local/locked-tool@1.0.0", &home, project.path())
        .success()
        .stdout(predicate::str::contains(
            "Installed local/locked-tool@1.0.0",
        ));

    let lock_path = project.path().join("murmur.lock");
    assert!(lock_path.exists(), "murmur.lock should have been created");

    let lock = read_lockfile(&lock_path).unwrap();
    let entry = lock
        .artifact_for("local/locked-tool")
        .expect("lock entry for locked-tool");
    assert_eq!(entry.resolved_version, "1.0.0");
    assert_eq!(entry.sha256.any.as_str(), expected_sha256);

    let installed = project
        .path()
        .join(".murmur/artifacts/local/locked-tool/1.0.0/locked-tool-1.0.0.mur.zip");
    assert!(installed.exists());
}

#[test]
fn install_upserts_lock_preserving_existing_entries() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    init_project(project.path());

    let lock_path = project.path().join("murmur.lock");
    let preexisting = MurmurLock {
        lock_version: LOCK_VERSION,
        artifacts: vec![LockedArtifact {
            name: "local/already-pinned".to_string(),
            resolved_version: "0.4.0".to_string(),
            sha256: LockedSha256::any("preexisting-hash".to_string()),
            origin: LockOrigin::Operator,
            owner_id: None,
            signer: None,
            download: None,
        }],
    };
    murmur_artifact::write_lockfile_atomic(&lock_path, &preexisting).unwrap();

    let artifact = create_artifact_fixture(work.path(), "new-tool", "2.0.0");
    let expected_sha256 = sha256_hex(&fs::read(&artifact).unwrap());
    run_publish_local(&artifact, &home).success();

    run_install_project("local/new-tool@2.0.0", &home, project.path()).success();

    let lock = read_lockfile(&lock_path).unwrap();
    assert_eq!(lock.artifacts.len(), 2, "existing entry must be preserved");

    let existing = lock.artifact_for("local/already-pinned").unwrap();
    assert_eq!(existing.resolved_version, "0.4.0");
    assert_eq!(existing.sha256.any.as_str(), "preexisting-hash");

    let new_entry = lock.artifact_for("local/new-tool").unwrap();
    assert_eq!(new_entry.resolved_version, "2.0.0");
    assert_eq!(new_entry.sha256.any.as_str(), expected_sha256);
}

const REGENERATE: &str = "delete murmur.lock and run `mur install` to regenerate it";

/// A lock this build does not read is refused for its version by both install paths, before any
/// entry is looked at, and is left as it was.
#[test]
fn a_version_2_lock_is_refused_with_the_regenerate_text_and_left_untouched() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    publish_fixture(&work, &home, "v2-tool", "1.0.0");
    write_manifest_with_deps(project.path(), &[("v2-tool", "1.0.0")]);

    let lock_path = project.path().join("murmur.lock");
    let v2 =
        "lock_version: 2\nartifacts:\n  - name: already-pinned\n    resolved_version: 0.4.0\n    \
              sha256:\n      any: preexisting-hash\n";
    fs::write(&lock_path, v2).unwrap();

    for assert in [
        run_install_project("local/v2-tool@1.0.0", &home, project.path()),
        run_install_manifest_deps(&home, project.path()),
    ] {
        let output = assert.failure().get_output().clone();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            text.contains(&format!(
                "unsupported lock_version 2 (expected 3) \u{2014} {REGENERATE}"
            )),
            "{text}"
        );
        assert!(!text.contains("'already-pinned'"), "{text}");
    }
    assert_eq!(fs::read_to_string(&lock_path).unwrap(), v2);
    assert!(!project
        .path()
        .join(".murmur/artifacts/local/v2-tool")
        .exists());
}

/// Every path under `root`, relative and sorted.
fn tree_of(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            found.push(path.strip_prefix(root).unwrap().display().to_string());
            if path.is_dir() {
                stack.push(path);
            }
        }
    }
    found.sort();
    found
}

/// An install refused before its first write leaves the project exactly as it was: no
/// `.murmur/artifacts/`, no lock change.
#[test]
fn a_refused_install_creates_no_project_store() {
    let cases: [(&str, Option<&str>, Option<&str>); 2] = [
        ("E-RUN-003", Some("lock_version: 2\nartifacts: []\n"), None),
        ("E-CFG-003", None, Some("registry:\n  default: x\n")),
    ];
    for (code, lock, config) in cases {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        fs::write(
            project.path().join("murmur.yaml"),
            "name: p\nversion: 0.0.1\nartifacts:\n  - name: bob/tool-x\n    version: 1.0.0\n    runtime: tool\n",
        )
        .unwrap();
        if let Some(lock) = lock {
            fs::write(project.path().join("murmur.lock"), lock).unwrap();
        }
        if let Some(config) = config {
            fs::create_dir_all(home.path().join(".murmur")).unwrap();
            fs::write(home.path().join(".murmur/config.yaml"), config).unwrap();
        }
        let before = tree_of(project.path());
        for assert in [
            run_install_manifest_deps(&home, project.path()),
            run_install_project("bob/tool-x@1.0.0", &home, project.path()),
        ] {
            let output = assert.code(1).get_output().clone();
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(text.contains(&format!("error[{code}]")), "{code}: {text}");
            assert_eq!(tree_of(project.path()), before, "{code}: {text}");
            assert!(!project.path().join(".murmur").exists(), "{code}");
        }
        if let Some(lock) = lock {
            assert_eq!(
                fs::read_to_string(project.path().join("murmur.lock")).unwrap(),
                lock
            );
        }
    }
}

/// A version 3 entry still carrying a bare name is refused naming that entry.
#[test]
fn a_version_3_lock_entry_with_a_bare_name_is_refused_naming_it() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    init_project(project.path());
    publish_fixture(&work, &home, "bare-tool", "1.0.0");

    fs::write(
        project.path().join("murmur.lock"),
        "lock_version: 3\nartifacts:\n  - name: already-pinned\n    resolved_version: 0.4.0\n    \
         sha256:\n      any: preexisting-hash\n",
    )
    .unwrap();

    let output = run_install_project("local/bare-tool@1.0.0", &home, project.path())
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("artifact 'already-pinned' is not named <scope>/<name>"),
        "{stderr}"
    );
    assert!(stderr.contains(REGENERATE), "{stderr}");
}

/// Rewriting the lock keeps an entry's `owner_id`, and an entry the install adds carries none.
#[test]
fn an_install_keeps_an_existing_entrys_owner_id() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    init_project(project.path());

    let lock_path = project.path().join("murmur.lock");
    murmur_artifact::write_lockfile_atomic(
        &lock_path,
        &MurmurLock {
            lock_version: LOCK_VERSION,
            artifacts: vec![LockedArtifact {
                name: "ana/owned-tool".to_string(),
                resolved_version: "0.4.0".to_string(),
                sha256: LockedSha256::any("owned-hash".to_string()),
                origin: LockOrigin::Operator,
                owner_id: Some(4242),
                signer: None,
                download: None,
            }],
        },
    )
    .unwrap();

    publish_fixture(&work, &home, "added-tool", "1.0.0");
    run_install_project("local/added-tool@1.0.0", &home, project.path()).success();

    let raw = fs::read_to_string(&lock_path).unwrap();
    assert!(raw.contains("lock_version: 3"), "{raw}");
    assert_eq!(raw.matches("owner_id").count(), 1, "{raw}");
    let lock = read_lockfile(&lock_path).unwrap();
    assert_eq!(
        lock.artifact_for("ana/owned-tool").unwrap().owner_id,
        Some(4242)
    );
    assert_eq!(
        lock.artifact_for("local/added-tool").unwrap().owner_id,
        None
    );
}

#[test]
fn install_rejects_lock_conflict_and_writes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    init_project(project.path());

    let artifact = create_artifact_fixture(work.path(), "conflict-tool", "1.0.0");
    run_publish_local(&artifact, &home).success();

    let lock_path = project.path().join("murmur.lock");
    let pinned = MurmurLock {
        lock_version: LOCK_VERSION,
        artifacts: vec![LockedArtifact {
            name: "local/conflict-tool".to_string(),
            resolved_version: "1.0.0".to_string(),
            sha256: LockedSha256::any("a-completely-different-hash-from-a-prior-pull".to_string()),
            origin: LockOrigin::Operator,
            owner_id: None,
            signer: None,
            download: None,
        }],
    };
    murmur_artifact::write_lockfile_atomic(&lock_path, &pinned).unwrap();

    run_install_project("local/conflict-tool@1.0.0", &home, project.path())
        .failure()
        .stderr(predicate::str::contains("error[E-REG-005]:"))
        .stderr(predicate::str::contains("murmur.lock conflict"));

    // Nothing was written to the project-local store.
    let installed_dir = project.path().join(".murmur/artifacts/local/conflict-tool");
    assert!(!installed_dir.exists());

    // The lock is untouched.
    let lock = read_lockfile(&lock_path).unwrap();
    let entry = lock.artifact_for("local/conflict-tool").unwrap();
    assert_eq!(
        entry.sha256.any.as_str(),
        "a-completely-different-hash-from-a-prior-pull"
    );
}

/// Both install paths — a named artifact and the manifest's declared set — pin as
/// operator-declared, and an operator entry names no session.
#[test]
fn an_installed_artifact_is_pinned_with_operator_origin() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    publish_fixture(&work, &home, "named-tool", "1.0.0");
    publish_fixture(&work, &home, "declared-tool", "1.0.0");
    write_manifest_with_deps(project.path(), &[("declared-tool", "1.0.0")]);

    run_install_project("local/named-tool@1.0.0", &home, project.path()).success();
    run_install_manifest_deps(&home, project.path()).success();

    let lock_path = project.path().join("murmur.lock");
    let lock = read_lockfile(&lock_path).unwrap();
    for name in ["local/named-tool", "local/declared-tool"] {
        assert_eq!(
            lock.artifact_for(name).unwrap().origin,
            LockOrigin::Operator,
            "{name}"
        );
    }
    let raw = fs::read_to_string(&lock_path).unwrap();
    assert_eq!(raw.matches("origin: operator").count(), 2, "{raw}");
    assert!(!raw.contains("session:"), "{raw}");
}

fn pulled_by(session: &str) -> LockOrigin {
    LockOrigin::Runtime {
        session: session.to_string(),
    }
}

/// `mur install` for an artifact a capsule pulled makes the pin operator-declared, says so in
/// one line, and leaves every other entry's origin as it was — on the named path and on the
/// manifest path, whose line is printed after the progress bars.
#[test]
fn installing_a_runtime_pin_adopts_it_as_operator() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    let named_sha = publish_fixture(&work, &home, "pulled-tool", "1.0.0");
    let declared_sha = publish_fixture(&work, &home, "pulled-dep", "1.0.0");
    write_manifest_with_deps(project.path(), &[("pulled-dep", "1.0.0")]);

    let lock_path = project.path().join("murmur.lock");
    let untouched = vec![
        LockedArtifact {
            name: "local/operator-tool".to_string(),
            resolved_version: "0.1.0".to_string(),
            sha256: LockedSha256::any("operator-hash".to_string()),
            origin: LockOrigin::Operator,
            owner_id: None,
            signer: None,
            download: None,
        },
        LockedArtifact {
            name: "local/other-pull".to_string(),
            resolved_version: "0.2.0".to_string(),
            sha256: LockedSha256::any("other-hash".to_string()),
            origin: pulled_by("ses_other"),
            owner_id: None,
            signer: None,
            download: None,
        },
    ];
    let mut artifacts = untouched.clone();
    artifacts.push(LockedArtifact {
        name: "local/pulled-tool".to_string(),
        resolved_version: "1.0.0".to_string(),
        sha256: LockedSha256::any(named_sha),
        origin: pulled_by("ses_puller"),
        owner_id: None,
        signer: None,
        download: None,
    });
    artifacts.push(LockedArtifact {
        name: "local/pulled-dep".to_string(),
        resolved_version: "1.0.0".to_string(),
        sha256: LockedSha256::any(declared_sha),
        origin: pulled_by("ses_dep_puller"),
        owner_id: None,
        signer: None,
        download: None,
    });
    murmur_artifact::write_lockfile_atomic(
        &lock_path,
        &MurmurLock {
            lock_version: LOCK_VERSION,
            artifacts,
        },
    )
    .unwrap();

    let adopted_named = "Adopted local/pulled-tool@1.0.0 as operator-declared (it was pulled at \
                         runtime by session ses_puller)";
    let output = run_install_project("local/pulled-tool@1.0.0", &home, project.path())
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8(output).unwrap();
    assert_eq!(stdout.matches(adopted_named).count(), 1, "{stdout}");

    let adopted_declared = "Adopted local/pulled-dep@1.0.0 as operator-declared (it was pulled at \
                            runtime by session ses_dep_puller)";
    run_install_manifest_deps(&home, project.path())
        .success()
        .stdout(predicate::str::contains(adopted_declared));

    let lock = read_lockfile(&lock_path).unwrap();
    assert_eq!(
        lock.artifact_for("local/pulled-tool").unwrap().origin,
        LockOrigin::Operator
    );
    assert_eq!(
        lock.artifact_for("local/pulled-dep").unwrap().origin,
        LockOrigin::Operator
    );
    for entry in &untouched {
        assert_eq!(lock.artifact_for(&entry.name).unwrap(), entry);
    }
    let raw = fs::read_to_string(&lock_path).unwrap();
    assert!(!raw.contains("ses_puller"), "{raw}");
    assert!(!raw.contains("ses_dep_puller"), "{raw}");
    assert!(raw.contains("session: ses_other"), "{raw}");

    // Installing an operator pin again adopts nothing.
    run_install_project("local/pulled-tool@1.0.0", &home, project.path())
        .success()
        .stdout(predicate::str::contains("Adopted").not());
}

/// Run `mur install <args>` in `project_dir`.
fn run_install_args(
    home: &TempDir,
    project_dir: &Path,
    args: &[&str],
) -> assert_cmd::assert::Assert {
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.env("HOME", home.path())
        .current_dir(project_dir)
        .arg("install")
        .args(args)
        .assert()
}

/// A project whose `murmur.lock` pins `local/tool-a@1.0.0` and `local/tool-b@1.0.0` from a first
/// install, beside a published `local/tool-a@1.1.0`. Returns the 1.1.0 file's sha256.
fn installed_project(home: &TempDir, work: &TempDir, project: &Path) -> String {
    common::write_no_source_config(home.path());
    publish_fixture(work, home, "tool-a", "1.0.0");
    let sha_a_next = publish_fixture(work, home, "tool-a", "1.1.0");
    publish_fixture(work, home, "tool-b", "1.0.0");
    write_manifest_with_deps(project, &[("tool-a", "1.0.0"), ("tool-b", "1.0.0")]);
    run_install_manifest_deps(home, project).success();
    sha_a_next
}

const UPDATED_TOOL_A: &str = "Updated murmur.lock: local/tool-a 1.0.0 \u{2192} 1.1.0";

/// Moving one artifact to a new version in `murmur.yaml` moves its `murmur.lock` entry with it,
/// says so in one line, and leaves every other entry — one the manifest does not declare too —
/// exactly as it was.
#[test]
fn a_changed_manifest_version_updates_only_that_lock_entry() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let sha_a_next = installed_project(&home, &work, project.path());

    let lock_path = project.path().join("murmur.lock");
    let mut lock = read_lockfile(&lock_path).unwrap();
    lock.upsert(
        "local/stray",
        "9.9.9",
        LockedSha256::any("stray-hash"),
        LockOrigin::Operator,
    );
    murmur_artifact::write_lockfile_atomic(&lock_path, &lock).unwrap();
    let before = read_lockfile(&lock_path).unwrap();

    write_manifest_with_deps(project.path(), &[("tool-a", "1.1.0"), ("tool-b", "1.0.0")]);
    let output = run_install_manifest_deps(&home, project.path())
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let text = format!("{stdout}{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(stdout.matches(UPDATED_TOOL_A).count(), 1, "{text}");
    assert_eq!(stdout.matches("Updated murmur.lock:").count(), 1, "{text}");
    assert!(!text.contains("E-REG-005"), "{text}");

    let after = read_lockfile(&lock_path).unwrap();
    let tool_a = after.artifact_for("local/tool-a").unwrap();
    assert_eq!(tool_a.resolved_version, "1.1.0");
    assert_eq!(tool_a.sha256, LockedSha256::any(sha_a_next));
    for name in ["local/tool-b", "local/stray"] {
        assert_eq!(
            after.artifact_for(name),
            before.artifact_for(name),
            "{name}"
        );
    }
    assert_eq!(after.artifacts.len(), 3);
    assert!(project
        .path()
        .join(".murmur/artifacts/local/tool-a/1.1.0/tool-a-1.1.0.mur.zip")
        .exists());
}

/// On the manifest path the version `murmur.lock` pins, resolving to other bytes, is still a
/// conflict: nothing is stored for it and its entry is left as it was.
#[test]
fn a_manifest_install_refuses_new_bytes_for_the_pinned_version() {
    let home = tempfile::tempdir().unwrap();
    common::write_no_source_config(home.path());
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    publish_fixture(&work, &home, "tool-c", "1.0.0");
    write_manifest_with_deps(project.path(), &[("tool-c", "1.0.0")]);

    let lock_path = project.path().join("murmur.lock");
    let pinned = MurmurLock {
        lock_version: LOCK_VERSION,
        artifacts: vec![LockedArtifact {
            name: "local/tool-c".to_string(),
            resolved_version: "1.0.0".to_string(),
            sha256: LockedSha256::any("a-completely-different-hash"),
            origin: LockOrigin::Operator,
            owner_id: None,
            signer: None,
            download: None,
        }],
    };
    murmur_artifact::write_lockfile_atomic(&lock_path, &pinned).unwrap();

    run_install_manifest_deps(&home, project.path())
        .failure()
        .stderr(predicate::str::contains("error[E-REG-005]:"))
        .stderr(predicate::str::contains("murmur.lock conflict"))
        .stdout(predicate::str::contains("Updated murmur.lock").not());

    assert_eq!(read_lockfile(&lock_path).unwrap(), pinned);
    assert!(!project
        .path()
        .join(".murmur/artifacts/local/tool-c")
        .exists());
}

/// `--frozen` takes no version `murmur.lock` does not pin: a manifest version change is refused
/// before anything is stored, and the lock keeps its bytes.
#[test]
fn a_frozen_install_refuses_a_changed_manifest_version() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    installed_project(&home, &work, project.path());
    let lock_path = project.path().join("murmur.lock");
    let lock_bytes = fs::read(&lock_path).unwrap();

    write_manifest_with_deps(project.path(), &[("tool-a", "1.1.0"), ("tool-b", "1.0.0")]);
    let output = run_install_args(&home, project.path(), &["--frozen"])
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("error[E-REG-005]:"), "{stderr}");
    assert!(
        stderr.contains("pinned local/tool-a@1.0.0, but local/tool-a@1.1.0 was resolved"),
        "{stderr}"
    );
    assert!(
        stderr.contains("hint:") && stderr.contains("--frozen"),
        "{stderr}"
    );
    assert_eq!(fs::read(&lock_path).unwrap(), lock_bytes);
    assert!(!project
        .path()
        .join(".murmur/artifacts/local/tool-a/1.1.0")
        .exists());
}

/// `--frozen` against a lock that agrees with `murmur.yaml` installs every payload and leaves
/// `murmur.lock` byte-for-byte as it was.
#[test]
fn a_frozen_install_against_an_agreeing_lock_installs_and_writes_no_lock() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    installed_project(&home, &work, project.path());
    let lock_path = project.path().join("murmur.lock");
    let lock_bytes = fs::read(&lock_path).unwrap();
    fs::remove_dir_all(project.path().join(".murmur/artifacts")).unwrap();

    run_install_args(&home, project.path(), &["--frozen"])
        .success()
        .stdout(predicate::str::contains("Updated murmur.lock").not());

    for name in ["tool-a", "tool-b"] {
        assert!(project
            .path()
            .join(format!(
                ".murmur/artifacts/local/{name}/1.0.0/{name}-1.0.0.mur.zip"
            ))
            .exists());
    }
    assert_eq!(fs::read(&lock_path).unwrap(), lock_bytes);
}

/// `--frozen` refuses the whole install, before anything is stored, when `murmur.lock` has no
/// entry for a declared artifact or there is no `murmur.lock` at all.
#[test]
fn a_frozen_install_refuses_a_missing_entry_and_a_missing_lock() {
    let home = tempfile::tempdir().unwrap();
    common::write_no_source_config(home.path());
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    publish_fixture(&work, &home, "tool-a", "1.0.0");
    publish_fixture(&work, &home, "tool-b", "1.0.0");

    write_manifest_with_deps(project.path(), &[("tool-a", "1.0.0")]);
    run_install_manifest_deps(&home, project.path()).success();
    fs::remove_dir_all(project.path().join(".murmur")).unwrap();
    let lock_path = project.path().join("murmur.lock");
    let lock_bytes = fs::read(&lock_path).unwrap();

    write_manifest_with_deps(project.path(), &[("tool-a", "1.0.0"), ("tool-b", "1.0.0")]);
    let output = run_install_args(&home, project.path(), &["--frozen"])
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("error[E-REG-005]:"), "{stderr}");
    assert!(
        stderr.contains("murmur.lock has no entry for 'local/tool-b'"),
        "{stderr}"
    );
    assert_eq!(fs::read(&lock_path).unwrap(), lock_bytes);
    assert!(!project.path().join(".murmur").exists());

    fs::remove_file(&lock_path).unwrap();
    let output = run_install_args(&home, project.path(), &["--frozen"])
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("error[E-REG-005]:"), "{stderr}");
    assert!(stderr.contains("there is no murmur.lock"), "{stderr}");
    assert!(!lock_path.exists());
    assert!(!project.path().join(".murmur").exists());
}

/// `--frozen` belongs to the manifest install alone: clap refuses it beside a reference or `-g`.
#[test]
fn frozen_is_refused_beside_a_reference_or_global() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    write_manifest_with_deps(project.path(), &[("tool-a", "1.0.0")]);
    for (args, conflicting) in [
        (&["--frozen", "local/tool-a@1.0.0"][..], "[ARTIFACT]..."),
        (&["--frozen", "-g", "local/tool-a@1.0.0"][..], "--global"),
        (&["--frozen", "-g"][..], "--global"),
    ] {
        run_install_args(&home, project.path(), args)
            .code(2)
            .stderr(predicate::str::contains(
                "the argument '--frozen' cannot be used with",
            ))
            .stderr(predicate::str::contains(conflicting));
    }
    assert!(!project.path().join(".murmur").exists());
    assert!(!project.path().join("murmur.lock").exists());
}

/// When another artifact fails, the entry whose version the manifest moved is still updated and
/// announced, and an artifact that fails keeps its entry with no `Updated` line.
#[test]
fn a_partial_failure_still_updates_the_moved_entry_and_keeps_the_failed_one() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let sha_a_next = installed_project(&home, &work, project.path());
    let lock_path = project.path().join("murmur.lock");
    let before = read_lockfile(&lock_path).unwrap();

    write_manifest_with_deps(project.path(), &[("tool-a", "1.1.0"), ("tool-b", "2.0.0")]);
    let output = run_install_manifest_deps(&home, project.path())
        .failure()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.matches(UPDATED_TOOL_A).count(), 1, "{stdout}");
    assert_eq!(
        stdout.matches("Updated murmur.lock:").count(),
        1,
        "{stdout}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("local/tool-b@2.0.0"), "{stderr}");

    let after = read_lockfile(&lock_path).unwrap();
    assert_eq!(
        after.artifact_for("local/tool-a").unwrap().sha256,
        LockedSha256::any(sha_a_next)
    );
    assert_eq!(
        after.artifact_for("local/tool-b"),
        before.artifact_for("local/tool-b")
    );
}
