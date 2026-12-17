use crate::common;

use std::collections::HashMap;
use std::fs;
use std::io;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use assert_cmd::assert::Assert;
use assert_cmd::Command;
use murmur_artifact::{
    sha256_hex, write_lockfile_atomic, LockOrigin, LockedArtifact, LockedSha256, MurmurLock,
    LOCK_VERSION,
};
use predicates::prelude::*;
use tempfile::TempDir;

// ── mur-roost fixture helpers ─────────────────────────────────────────────────

/// A capsule declaring `capabilities.spawn.allow`, the one declaration that makes the daemon a
/// dependency of the run and doctor's roost report fire.
///
/// The capsule it names is installed, and declares nothing, so the `Environment requirements`
/// block that fires on the same declaration finds nothing to report and the roost refusal is the
/// only finding.
fn create_delegating_project(home: &TempDir, project_dir: &Path) {
    install_capsule(
        &global_store(home),
        "local/worker",
        "0.1.0",
        "name: worker\nversion: 0.1.0\n",
    );
    fs::write(
        project_dir.join("murmur.yaml"),
        "name: doctor-fixture\nversion: 0.0.1\nartifacts: []\n\
         capabilities:\n  spawn:\n    allow:\n      - local/worker\n",
    )
    .unwrap();
}

/// A `PATH` holding one executable named `mur-roost`. Doctor resolves the name and reports the
/// path it found; it never runs the binary, so any executable file answers the question.
fn path_with_roost(dir: &Path) -> PathBuf {
    let binary = dir.join("mur-roost");
    fs::write(&binary, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    }
    dir.to_path_buf()
}

/// A real daemon on a loopback port, serving from `mur_roost`'s own router so `GET /health`
/// answers exactly as the shipped binary answers it.
fn start_roost() -> (String, TempDir) {
    let registry = TempDir::new().unwrap();
    let state = Arc::new(mur_roost::State {
        jobs: Arc::new(Mutex::new(HashMap::new())),
        registry_path: registry.path().to_path_buf(),
        spawn_allow: vec!["doctor-fixture".to_string()],
        max_depth: mur_roost::bounds::DEFAULT_MAX_DEPTH,
        max_concurrent: mur_roost::bounds::DEFAULT_MAX_CONCURRENT,
        max_live_capsules: mur_roost::bounds::default_max_live_capsules(),
        inherited: Default::default(),
        authority: Arc::new(mur_roost::authority::SpawnAuthority::generate().unwrap()),
    });
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let state = Arc::clone(&state);
            thread::spawn(move || mur_roost::handle_connection(stream, state));
        }
    });
    (url, registry)
}

/// `mur doctor` with the two inputs the roost report reads named explicitly, rather than whatever
/// the machine running the suite has installed and exported.
fn mur_doctor_with_roost_env(
    home: &TempDir,
    project_dir: &Path,
    path: &Path,
    roost_url: Option<&str>,
) -> assert_cmd::assert::Assert {
    let mut command = Command::cargo_bin("mur").unwrap();
    command
        .env("HOME", home.path())
        .env("PATH", path)
        .env_remove("MURMUR_ROOST_URL")
        .current_dir(project_dir)
        .arg("doctor");
    if let Some(url) = roost_url {
        command.env("MURMUR_ROOST_URL", url);
    }
    command.assert()
}

/// Whether this host refuses the network namespace a capsule declaring
/// `capabilities.spawn.allow` needs, asked of the probe `mur run` stages with. Where it does,
/// `mur run` refuses every such capsule with `E-CAP-005`, and doctor prints that error ahead of
/// the roost and `Environment requirements` findings.
fn namespace_refused_here() -> bool {
    capsule_runtime::detect_egress_namespace_failure().is_some()
}

/// Asserts how doctor ends for a `capabilities.spawn.allow` fixture whose own findings are
/// `errors` errors, the first carrying `first`: exit `0` with no error counted when there are
/// none, else exit `1`, the tally counting them, and `First refusal:` naming the first. On a host
/// that refuses the capsule's network namespace, `E-CAP-005` is one more error, and the first.
fn assert_delegating_tally(output: &std::process::Output, errors: usize, first: &str) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let refused = namespace_refused_here();
    let (errors, first) = if refused {
        assert!(
            stderr.contains("[mur doctor] error[E-CAP-005]:"),
            "this host refuses the namespace, so doctor must say so:\n{stderr}"
        );
        (errors + 1, "E-CAP-005")
    } else {
        assert!(!stderr.contains("E-CAP-005"), "{stderr}");
        (errors, first)
    };
    let tally = stdout
        .lines()
        .position(|line| line.contains(" passed, ") && line.contains(" found"));
    if errors == 0 {
        assert_eq!(output.status.code(), Some(0), "{stdout}\n{stderr}");
        if let Some(tally) = tally {
            let line = stdout.lines().nth(tally).unwrap();
            assert!(line.contains(" 0 errors found"), "{stdout}");
        }
        return;
    }
    assert_eq!(output.status.code(), Some(1), "{stdout}\n{stderr}");
    let tally = tally.unwrap_or_else(|| panic!("no tally in:\n{stdout}"));
    let lines: Vec<&str> = stdout.lines().collect();
    let s = if errors == 1 { "" } else { "s" };
    assert!(
        lines[tally].contains(&format!(" {errors} error{s} found")),
        "{stdout}"
    );
    assert!(
        lines[tally + 1].starts_with(&format!("First refusal: error[{first}]: ")),
        "{stdout}"
    );
}

/// [`assert_delegating_tally`] for a fixture whose own findings hold no error, returning the
/// assertion for its stream checks.
fn delegating_doctor_passes(assert: Assert) -> Assert {
    assert_delegating_tally(assert.get_output(), 0, "");
    assert
}

// ── Project fixture helpers ───────────────────────────────────────────────────

/// Write a `murmur.yaml` declaring `artifacts_yaml`. `mur doctor` never loads a
/// capsule component, so no `.wasm` is needed.
fn create_project(project_dir: &Path, artifacts_yaml: &str) {
    fs::write(
        project_dir.join("murmur.yaml"),
        format!("name: doctor-fixture\nversion: 0.0.1\nartifacts:\n{artifacts_yaml}"),
    )
    .unwrap();
}

/// A registry-resolvable skill artifact.
fn skill_artifact(dir: &TempDir, name: &str, version: &str) -> std::path::PathBuf {
    common::create_skill_artifact(dir.path(), name, version, "# guidance\n")
}

fn mur_doctor(home: &TempDir, project_dir: &Path) -> assert_cmd::assert::Assert {
    Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .current_dir(project_dir)
        .arg("doctor")
        .assert()
}

/// `mur install <name@version>` scoped to a project directory (no `-g`), which resolves
/// from the global store and pins the result in `project_dir/murmur.lock`.
fn install_pinned_to_project(
    home: &TempDir,
    project_dir: &Path,
    artifact_ref: &str,
) -> assert_cmd::assert::Assert {
    Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .current_dir(project_dir)
        .args(["install", artifact_ref])
        .assert()
}

/// Overwrite `project_dir/murmur.lock` with a single hand-built entry. `mur install`
/// writes a correct lock; tests call this afterwards to drift one field from it.
fn write_lock(project_dir: &Path, name: &str, resolved_version: &str, sha256: &str) {
    let lock_path = project_dir.join("murmur.lock");
    let _ = fs::remove_file(&lock_path);
    write_lockfile_atomic(
        &lock_path,
        &MurmurLock {
            lock_version: LOCK_VERSION,
            artifacts: vec![LockedArtifact {
                name: name.to_string(),
                resolved_version: resolved_version.to_string(),
                sha256: LockedSha256::any(sha256.to_string()),
                origin: LockOrigin::Operator,
                owner_id: None,
                signer: None,
                download: None,
            }],
        },
    )
    .unwrap();
}

// ── Environment requirements fixture helpers ─────────────────────────────────

/// Install a capsule into `store_root` whose packed `murmur.yaml` is exactly `manifest_yaml`.
///
/// `mur doctor`'s spawn-closure walk reads that one file and nothing else, so no payload is needed.
/// Returns the sha256 of the stored bytes, which a lockfile fixture has to pin.
fn install_capsule(store_root: &Path, name: &str, version: &str, manifest_yaml: &str) -> String {
    use std::io::Write;

    let mut cursor = std::io::Cursor::new(Vec::<u8>::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("murmur.yaml", options).unwrap();
        zip.write_all(manifest_yaml.as_bytes()).unwrap();
        zip.finish().unwrap();
    }
    let bytes = cursor.into_inner();
    let sha256 = sha256_hex(&bytes);
    murmur_artifact::LocalRegistry::new(store_root)
        .store_installed_overwrite(
            murmur_artifact::ArtifactMeta {
                name: murmur_artifact::ArtifactName::parse(name).unwrap(),
                version: version.to_string(),
                runtime: murmur_artifact::RuntimeType::Wasm,
                artifact_runtime: "capsule".to_string(),
                description: None,
                tags: Vec::new(),
                wit_contracts: None,
                owner_id: None,
                built_at_level: None,
            },
            &bytes,
            &sha256,
        )
        .unwrap();
    sha256
}

fn global_store(home: &TempDir) -> PathBuf {
    home.path().join(".murmur").join("artifacts")
}

/// `mur doctor` with every variable a case cares about named explicitly — each either exported or
/// removed — so its set/unset expectations do not depend on what the machine running the suite
/// happens to have in its shell.
///
/// `MURMUR_ROOST_URL` names a daemon that answers, so a spawn closure's findings are the
/// `Environment requirements` block's alone and no `E-RUN-019` joins them.
fn mur_doctor_with_env(
    home: &TempDir,
    project_dir: &Path,
    variables: &[(&str, Option<&str>)],
) -> assert_cmd::assert::Assert {
    let (roost_url, _registry) = start_roost();
    let mut command = Command::cargo_bin("mur").unwrap();
    command
        .env("HOME", home.path())
        .env("MURMUR_ROOST_URL", &roost_url)
        .current_dir(project_dir)
        // A cyclic spawn.allow must terminate. Bounded so a walk that recursed forever fails the
        // case rather than hanging the suite.
        .timeout(std::time::Duration::from_secs(120))
        .arg("doctor");
    for (name, value) in variables {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    command.assert()
}

/// A three-level spawn closure: a root declaring three variables and spawning `worker`, which
/// declares two and spawns `deep-worker`, which declares one.
fn create_three_level_closure(home: &TempDir, project_dir: &Path) {
    let global = global_store(home);
    install_capsule(
        &global,
        "local/worker",
        "0.1.0",
        "name: worker\nversion: 0.1.0\ncapabilities:\n  env:\n    allow: [WORKER_KEY, DEEP_KEY]\n  \
         spawn:\n    allow: [local/deep-worker]\n",
    );
    install_capsule(
        &global,
        "local/deep-worker",
        "0.2.0",
        "name: deep-worker\nversion: 0.2.0\ncapabilities:\n  env:\n    allow: [DEEP_KEY]\n",
    );
    fs::write(
        project_dir.join("murmur.yaml"),
        "name: root-capsule\nversion: 0.0.1\nartifacts: []\ncapabilities:\n  env:\n    \
         allow: [ROOT_KEY, WORKER_KEY, DEEP_KEY]\n  spawn:\n    allow: [local/worker]\n",
    )
    .unwrap();
}

/// A capsule that delegates to nobody, whose driver's `gateway.api_key` is `api_key` verbatim.
///
/// The driver entry and its `gateway.endpoint` are declared because the `http` transport requires
/// them: `mur doctor` validates this manifest exactly as `mur run` does, resolving the secret aside.
fn create_referencing_project(project_dir: &Path, api_key: &str) {
    fs::write(
        project_dir.join("murmur.yaml"),
        format!(
            "name: solo\nversion: 0.0.1\nartifacts:\n  - name: local/murmur-driver-anthropic\n    \
             version: 0.1.0\n    runtime: driver\n    gateway:\n      \
             endpoint: http://127.0.0.1:8080\n      api_key: {api_key}\ninference:\n  \
             transport: http\n  model: test-model\n  driver:\n    \
             artifact: local/murmur-driver-anthropic\n"
        ),
    )
    .unwrap();
}

/// Install the driver [`create_referencing_project`] names into `home`'s global store, for the
/// cases that need its artifact check to pass rather than stop at a missing driver.
fn install_referenced_driver(home: &TempDir) {
    let artifacts = tempfile::tempdir().unwrap();
    let driver = common::create_driver_artifact(
        artifacts.path(),
        "local/murmur-driver-anthropic",
        "0.1.0",
        &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
    );
    common::publish_local(home, &driver).success();
}

/// Both streams of one invocation, for the substring checks that must hold across the pair.
fn streams(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[test]
fn doctor_passes_when_declared_artifact_is_in_project_store() {
    let home = tempfile::tempdir().unwrap();
    let staging = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    create_project(
        project.path(),
        "  - name: local/doctor-skill\n    version: 0.1.0\n    runtime: skill\n",
    );
    let artifact = skill_artifact(&staging, "local/doctor-skill", "0.1.0");
    common::install_artifact_to_project(project.path(), &artifact).success();

    mur_doctor(&home, project.path())
        .success()
        .stdout(predicate::str::contains("All checks passed."))
        .stdout(predicate::str::contains(
            "\u{2713}  local/doctor-skill@0.1.0",
        ))
        .stdout(predicate::str::contains("murmur.yaml..."));
}

#[test]
fn doctor_passes_when_declared_artifact_is_only_in_global_store() {
    let home = tempfile::tempdir().unwrap();
    let staging = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    create_project(
        project.path(),
        "  - name: local/global-skill\n    version: 0.3.0\n    runtime: skill\n",
    );
    let artifact = skill_artifact(&staging, "local/global-skill", "0.3.0");
    common::publish_local(&home, &artifact).success();

    mur_doctor(&home, project.path())
        .success()
        .stdout(predicate::str::contains("All checks passed."))
        .stdout(predicate::str::contains(
            "\u{2713}  local/global-skill@0.3.0",
        ));
}

#[test]
fn doctor_fails_when_declared_artifact_is_in_neither_store() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    create_project(
        project.path(),
        "  - name: local/absent-skill\n    version: 9.9.9\n    runtime: skill\n",
    );

    let assert = mur_doctor(&home, project.path()).failure();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert!(
        stdout
            .lines()
            .any(|line| line.contains('\u{2717}') && line.contains("local/absent-skill@9.9.9")),
        "expected a failing line naming local/absent-skill@9.9.9, got:\n{stdout}"
    );
    assert!(
        stdout.contains("0 checks passed, 1 error found."),
        "expected a pass/fail summary, got:\n{stdout}"
    );
    assert!(
        stdout.contains("Fix: mur install local/absent-skill@9.9.9"),
        "expected a `mur install` fix hint, got:\n{stdout}"
    );
}

/// The checklist is the manifest: same code, same store, different pin → different verdict.
#[test]
fn doctor_checklist_follows_the_manifest_version_pin() {
    let home = tempfile::tempdir().unwrap();
    let staging = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    // Only 0.1.0 is ever installed.
    create_project(
        project.path(),
        "  - name: local/pinned-skill\n    version: 0.1.0\n    runtime: skill\n",
    );
    let artifact = skill_artifact(&staging, "local/pinned-skill", "0.1.0");
    common::install_artifact_to_project(project.path(), &artifact).success();

    mur_doctor(&home, project.path())
        .success()
        .stdout(predicate::str::contains("All checks passed."));

    // Bump the pin only — no code change, no reinstall.
    create_project(
        project.path(),
        "  - name: local/pinned-skill\n    version: 0.2.0\n    runtime: skill\n",
    );

    mur_doctor(&home, project.path())
        .failure()
        .stdout(predicate::str::contains(
            "\u{2717}  local/pinned-skill@0.2.0",
        ))
        .stdout(predicate::str::contains(
            "Fix: mur install local/pinned-skill@0.2.0",
        ));
}

#[test]
fn doctor_reports_pass_and_fail_counts_across_declared_artifacts() {
    let home = tempfile::tempdir().unwrap();
    let staging = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    create_project(
        project.path(),
        "  - name: local/present-skill\n    version: 0.1.0\n    runtime: skill\n\
         \x20 - name: local/missing-a\n    version: 1.0.0\n    runtime: skill\n\
         \x20 - name: local/missing-b\n    version: 2.0.0\n    runtime: skill\n",
    );
    let artifact = skill_artifact(&staging, "local/present-skill", "0.1.0");
    common::install_artifact_to_project(project.path(), &artifact).success();

    mur_doctor(&home, project.path())
        .failure()
        .stdout(predicate::str::contains("1 check passed, 2 errors found."))
        .stdout(predicate::str::contains(
            "Fix: mur install local/missing-a@1.0.0",
        ))
        .stdout(predicate::str::contains(
            "Fix: mur install local/missing-b@2.0.0",
        ));
}

/// A `source:` skill is resolved from the filesystem at stage time, never a
/// registry — it must never be reported missing.
#[test]
fn doctor_skips_local_source_skills() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    fs::create_dir_all(project.path().join("skills")).unwrap();
    fs::write(
        project.path().join("skills/SKILL.md"),
        "---\nname: skills\ndescription: A local skill.\n---\n# local\n",
    )
    .unwrap();
    create_project(
        project.path(),
        "  - name: local-skill\n    version: 0.1.0\n    runtime: skill\n    source: ./skills\n",
    );

    let assert = mur_doctor(&home, project.path()).success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert!(
        !stdout.contains('\u{2717}'),
        "local-source skill must not produce a failing line, got:\n{stdout}"
    );
    assert!(stdout.contains("All checks passed."), "got:\n{stdout}");
}

/// A `source:` tool's folder is packed as `mur run` packs it: a folder that packs passes as a
/// local source, and one missing its `.wasm` fails with the code `mur run` refuses it with.
#[test]
fn doctor_packs_a_local_source_tool_folder() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let folder = project.path().join("tools/probe-tool");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("murmur.yaml"),
        "name: probe-tool\nversion: 0.1.0\nruntime: tool\nrequires_files:\n  - tool.wasm\n",
    )
    .unwrap();
    fs::copy(
        common::fixture_path("runtime-dir-probe/tool/runtime-dir-probe.wasm"),
        folder.join("tool.wasm"),
    )
    .unwrap();
    create_project(
        project.path(),
        "  - name: probe-tool\n    runtime: tool\n    local_source: true\n    \
         source: ./tools/probe-tool\n",
    );

    let packs = mur_doctor(&home, project.path()).success();
    let stdout = String::from_utf8(packs.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("\u{2713}  probe-tool@local   local source"),
        "got:\n{stdout}"
    );

    fs::remove_file(folder.join("tool.wasm")).unwrap();
    let refused = mur_doctor(&home, project.path()).failure();
    let stdout = String::from_utf8(refused.get_output().stdout.clone()).unwrap();
    let line = stdout
        .lines()
        .find(|line| line.contains("probe-tool@local"))
        .unwrap_or_else(|| panic!("no probe-tool line:\n{stdout}"));
    assert!(line.contains('\u{2717}'), "{line}");
    assert!(line.contains("error[E-IO-003]"), "{line}");
}

#[test]
fn doctor_walks_up_to_the_project_root_from_a_subdirectory() {
    let home = tempfile::tempdir().unwrap();
    let staging = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    create_project(
        project.path(),
        "  - name: local/nested-skill\n    version: 0.1.0\n    runtime: skill\n",
    );
    let artifact = skill_artifact(&staging, "local/nested-skill", "0.1.0");
    common::install_artifact_to_project(project.path(), &artifact).success();

    let nested = project.path().join("src/deep");
    fs::create_dir_all(&nested).unwrap();

    mur_doctor(&home, &nested)
        .success()
        .stdout(predicate::str::contains(
            "\u{2713}  local/nested-skill@0.1.0",
        ));
}

#[test]
fn doctor_fails_with_e_io_001_when_no_project_root_is_found() {
    let home = tempfile::tempdir().unwrap();
    let empty = tempfile::tempdir().unwrap();

    mur_doctor(&home, empty.path())
        .failure()
        .stderr(predicate::str::contains("error[E-IO-001]"))
        .stderr(predicate::str::contains("no project root found"))
        .stderr(predicate::str::contains(
            "or from a formation directory holding `roster.yaml`",
        ))
        .stdout(predicate::str::contains("All checks passed.").not());
}

// ── Artifact stores ───────────────────────────────────────────────────────────

/// A global store still holding an old flat `<name>/<version>/` directory beside the
/// `<scope>/<name>/<version>/` layout: doctor names the old directory as safe to delete, and
/// the finding leaves the exit status as it was.
#[test]
fn doctor_names_an_old_layout_store_directory_without_changing_the_exit_status() {
    let home = tempfile::tempdir().unwrap();
    let staging = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    create_project(project.path(), " []\n");
    let echo_tool = common::create_tool_artifact(
        staging.path(),
        "local/echo-tool",
        "0.0.1",
        &common::fixture_path("run/components/echo-tool.wasm"),
    );
    common::publish_local(&home, &echo_tool).success();
    let store = global_store(&home);
    assert!(store
        .join("local/echo-tool/0.0.1/echo-tool-0.0.1.mur.zip")
        .exists());

    let without = mur_doctor(&home, project.path()).get_output().clone();
    assert!(
        !String::from_utf8_lossy(&without.stdout).contains("Artifact stores"),
        "{}",
        streams(&without)
    );

    let old = store.join("murmur-tool-git/0.2.0");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("murmur-tool-git-0.2.0.mur.zip"), b"old").unwrap();
    fs::write(old.join("murmur-tool-git-0.2.0.sha256"), sha256_hex(b"old")).unwrap();

    let with = mur_doctor(&home, project.path()).get_output().clone();
    let stdout = String::from_utf8_lossy(&with.stdout);
    assert!(stdout.contains("Artifact stores"), "{stdout}");
    assert!(
        stdout.contains(&format!(
            "  global store: {}: old layout, nothing reads it, safe to delete",
            store.join("murmur-tool-git").display()
        )),
        "{stdout}"
    );
    assert!(!stdout.contains("local/echo-tool: old layout"), "{stdout}");
    assert_eq!(with.status.code(), without.status.code());
}

// ── Lock integrity ────────────────────────────────────────────────────────────

/// Without a lockfile there is nothing to verify against — presence stays the whole
/// check, and no output mentions the lock at all.
#[test]
fn doctor_says_nothing_about_the_lock_when_no_lockfile_exists() {
    let home = tempfile::tempdir().unwrap();
    let staging = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    create_project(
        project.path(),
        "  - name: local/solo-skill\n    version: 0.1.0\n    runtime: skill\n",
    );
    let artifact = skill_artifact(&staging, "local/solo-skill", "0.1.0");
    // Installed straight from a file, which pins it; the lock is removed to leave none.
    common::install_artifact_to_project(project.path(), &artifact).success();
    fs::remove_file(project.path().join("murmur.lock")).unwrap();

    let assert = mur_doctor(&home, project.path()).success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert!(stdout.contains("All checks passed."), "got:\n{stdout}");
    // `Landlock` is the name of the host block every project prints, and `landlock` the
    // mechanism the runtime directory's line names: neither is lockfile output.
    assert!(
        !stdout
            .replace("Landlock", "")
            .replace("landlock", "")
            .contains("lock"),
        "no lockfile means no lock-related output, got:\n{stdout}"
    );
}

/// `mur install` writes the lock; doctor must agree with what it wrote.
#[test]
fn doctor_passes_when_the_lock_matches_the_installed_artifact() {
    let home = tempfile::tempdir().unwrap();
    let staging = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    create_project(
        project.path(),
        "  - name: local/locked-skill\n    version: 0.1.0\n    runtime: skill\n",
    );
    let artifact = skill_artifact(&staging, "local/locked-skill", "0.1.0");
    common::publish_local(&home, &artifact).success();
    install_pinned_to_project(&home, project.path(), "local/locked-skill@0.1.0").success();
    assert!(
        project.path().join("murmur.lock").exists(),
        "a registry-resolved project install must pin murmur.lock"
    );

    mur_doctor(&home, project.path())
        .success()
        .stdout(predicate::str::contains(
            "\u{2713}  local/locked-skill@0.1.0",
        ))
        .stdout(predicate::str::contains("All checks passed."));
}

/// Rewrite the origin of each `(name, session)` in `project_dir/murmur.lock` to a runtime pull by
/// that session, and add `local/stray-tool@2.0.0` as a pull the manifest does not declare.
fn mark_pulled_at_runtime(project_dir: &Path, pulls: &[(&str, &str)]) {
    let lock_path = project_dir.join("murmur.lock");
    let mut lock = murmur_artifact::read_lockfile(&lock_path).unwrap();
    for (name, session) in pulls {
        let entry = lock
            .artifacts
            .iter_mut()
            .find(|entry| entry.name == *name)
            .unwrap();
        entry.origin = LockOrigin::Runtime {
            session: (*session).to_string(),
        };
    }
    lock.artifacts.push(LockedArtifact {
        name: "local/stray-tool".to_string(),
        resolved_version: "2.0.0".to_string(),
        sha256: LockedSha256::any("stray-hash".to_string()),
        origin: LockOrigin::Runtime {
            session: "ses_stray".to_string(),
        },
        owner_id: None,
        signer: None,
        download: None,
    });
    write_lockfile_atomic(&lock_path, &lock).unwrap();
}

#[test]
fn doctor_reports_runtime_origin_pins() {
    let home = tempfile::tempdir().unwrap();
    let staging = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    let skill = skill_artifact(&staging, "local/pulled-skill", "0.1.0");
    let tool = common::create_tool_artifact(
        staging.path(),
        "local/gated-tool",
        "0.1.0",
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/run/components/echo-tool.wasm"),
    );
    common::publish_local(&home, &skill).success();
    common::publish_local(&home, &tool).success();
    let declared = "  - name: local/pulled-skill\n    version: 0.1.0\n    runtime: skill\n\
                    \x20 - name: local/gated-tool\n    version: 0.1.0\n    runtime: tool\n";
    create_project(project.path(), declared);
    install_pinned_to_project(&home, project.path(), "local/pulled-skill@0.1.0").success();
    install_pinned_to_project(&home, project.path(), "local/gated-tool@0.1.0").success();
    mark_pulled_at_runtime(
        project.path(),
        &[
            ("local/pulled-skill", "ses_skill"),
            ("local/gated-tool", "ses_tool"),
        ],
    );
    create_project(
        project.path(),
        &format!(
            "{declared}    gateway:\n      endpoint: https://api.example.com\n      api_key: test-key\n"
        ),
    );

    mur_doctor(&home, project.path())
        .failure()
        .code(1)
        .stdout(predicate::str::contains(
            "\u{26A0}  local/pulled-skill@0.1.0   \u{2014} pulled at runtime by session ses_skill",
        ))
        .stdout(predicate::str::contains(
            "\u{2717}  local/gated-tool@0.1.0     \u{2014} murmur.lock pins 'local/gated-tool' from a runtime \
             pull by session ses_tool; murmur.yaml declares it with gateway:",
        ))
        .stdout(predicate::str::contains(
            "\u{00B7}  local/stray-tool@2.0.0     pulled at runtime by session ses_stray \u{2014} not \
             declared in murmur.yaml, so mur run does not stage it",
        ))
        .stdout(predicate::str::contains("1 error found, 1 warning"))
        .stdout(predicate::str::contains(
            "Fix: mur install local/gated-tool@0.1.0",
        ))
        .stdout(predicate::str::contains(
            "Fix: mur install local/pulled-skill@0.1.0",
        ))
        .stdout(predicate::str::contains("Fix: mur install stray-tool").not());

    create_project(project.path(), declared);
    mur_doctor(&home, project.path())
        .success()
        .stdout(predicate::str::contains(
            "\u{26A0}  local/gated-tool@0.1.0     \u{2014} pulled at runtime by session ses_tool",
        ))
        .stdout(predicate::str::contains("0 errors found, 2 warnings"))
        .stdout(predicate::str::contains("local/stray-tool@2.0.0"));
}

/// A runtime pin bound as `inference.system_prompt_artifact` is the refusal `mur run` makes with
/// E-RUN-043, predicted from the same role table; the same pin left unbound is only a warning.
#[test]
fn doctor_reports_a_runtime_pin_bound_as_the_system_prompt() {
    let home = tempfile::tempdir().unwrap();
    let staging = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    let skill = skill_artifact(&staging, "local/pulled-skill", "0.1.0");
    let driver = common::create_driver_artifact(
        staging.path(),
        "local/murmur-driver-anthropic",
        "0.1.4",
        &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
    );
    common::publish_local(&home, &skill).success();
    common::publish_local(&home, &driver).success();
    let declared = "  - name: local/pulled-skill\n    version: 0.1.0\n    runtime: skill\n\
                    \x20 - name: local/murmur-driver-anthropic\n    version: 0.1.4\n    runtime: driver\n\
                    \x20   gateway:\n      endpoint: http://127.0.0.1:9\n      keyless: true\n";
    let inference = |bound: &str| {
        format!(
            "inference:\n  transport: http\n  model: test-model\n{bound}  driver:\n    \
             artifact: local/murmur-driver-anthropic\n"
        )
    };
    create_project(project.path(), &format!("{declared}{}", inference("")));
    install_pinned_to_project(&home, project.path(), "local/pulled-skill@0.1.0").success();
    install_pinned_to_project(&home, project.path(), "local/murmur-driver-anthropic@0.1.4")
        .success();
    let lock_path = project.path().join("murmur.lock");
    let mut lock = murmur_artifact::read_lockfile(&lock_path).unwrap();
    lock.artifacts
        .iter_mut()
        .find(|entry| entry.name == "local/pulled-skill")
        .unwrap()
        .origin = LockOrigin::Runtime {
        session: "ses_skill".to_string(),
    };
    write_lockfile_atomic(&lock_path, &lock).unwrap();

    create_project(
        project.path(),
        &format!(
            "{declared}{}",
            inference("  system_prompt_artifact: local/pulled-skill\n")
        ),
    );
    mur_doctor(&home, project.path())
        .failure()
        .code(1)
        .stdout(predicate::str::contains("\u{2717}  local/pulled-skill@0.1.0"))
        .stdout(predicate::str::contains(
            "\u{2014} murmur.lock pins 'local/pulled-skill' from a runtime pull by session ses_skill; \
             murmur.yaml declares it with inference.system_prompt_artifact",
        ))
        .stdout(predicate::str::contains(
            "Fix: mur install local/pulled-skill@0.1.0",
        ));

    create_project(project.path(), &format!("{declared}{}", inference("")));
    mur_doctor(&home, project.path())
        .success()
        .stdout(predicate::str::contains(
            "\u{2014} pulled at runtime by session ses_skill",
        ))
        .stdout(predicate::str::contains("inference.system_prompt_artifact").not());
}

/// The gap this closes: bytes on disk that `mur run` would reject with E-REG-002 must
/// never read as a green doctor line.
#[test]
fn doctor_fails_when_the_lock_sha256_does_not_match_the_installed_bytes() {
    let home = tempfile::tempdir().unwrap();
    let staging = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    create_project(
        project.path(),
        "  - name: local/drifted-skill\n    version: 0.1.0\n    runtime: skill\n",
    );
    let artifact = skill_artifact(&staging, "local/drifted-skill", "0.1.0");
    common::install_artifact_to_project(project.path(), &artifact).success();
    write_lock(
        project.path(),
        "local/drifted-skill",
        "0.1.0",
        &"0".repeat(64),
    );

    let assert = mur_doctor(&home, project.path()).failure();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert!(
        stdout.lines().any(|line| line.contains('\u{2717}')
            && line.contains("artifact integrity check failed for local/drifted-skill@0.1.0")),
        "expected E-REG-002 wording on the failing line, got:\n{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "expected sha256 (murmur.lock): {}",
            "0".repeat(64)
        )),
        "expected the pinned hash to be shown, got:\n{stdout}"
    );
    assert!(
        stdout.contains("actual sha256 (on disk):"),
        "expected the on-disk hash to be shown, got:\n{stdout}"
    );
    assert!(
        stdout.contains(
            "Fix: local/drifted-skill: artifact on disk does not match murmur.lock \u{2014} re-publish or delete the lock"
        ),
        "expected the E-REG-002 hint as the fix, got:\n{stdout}"
    );
    assert!(
        stdout.contains("0 checks passed, 1 error found."),
        "the artifact must count as a failure, got:\n{stdout}"
    );
    assert!(!stdout.contains("All checks passed."), "got:\n{stdout}");
}

#[test]
fn doctor_fails_when_the_lock_pins_a_different_version_than_the_manifest() {
    let home = tempfile::tempdir().unwrap();
    let staging = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    create_project(
        project.path(),
        "  - name: local/repinned-skill\n    version: 0.1.0\n    runtime: skill\n",
    );
    let artifact = skill_artifact(&staging, "local/repinned-skill", "0.1.0");
    common::install_artifact_to_project(project.path(), &artifact).success();
    // Same artifact on disk, but the lock claims a version the manifest does not ask for.
    write_lock(
        project.path(),
        "local/repinned-skill",
        "0.2.0",
        &"0".repeat(64),
    );

    let assert = mur_doctor(&home, project.path()).failure();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert!(
        stdout.lines().any(|line| line.contains('\u{2717}')
            && line.contains(
                "murmur.lock version mismatch for 'local/repinned-skill': manifest requested 0.1.0, lock pinned 0.2.0"
            )),
        "expected lock version-mismatch wording, got:\n{stdout}"
    );
    // A version mismatch short-circuits the hash check: one drifted artifact, one failure.
    assert!(
        !stdout.contains("artifact integrity check failed"),
        "a version mismatch must not also report a hash mismatch, got:\n{stdout}"
    );
    assert!(
        stdout.contains("0 checks passed, 1 error found."),
        "got:\n{stdout}"
    );
    assert!(
        stdout.contains("Fix: local/repinned-skill: run mur install, which moves its murmur.lock entry to 0.1.0"),
        "got:\n{stdout}"
    );
}

#[test]
fn doctor_fails_when_the_lock_has_no_entry_for_a_declared_artifact() {
    let home = tempfile::tempdir().unwrap();
    let staging = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    create_project(
        project.path(),
        "  - name: local/unpinned-skill\n    version: 0.1.0\n    runtime: skill\n",
    );
    let artifact = skill_artifact(&staging, "local/unpinned-skill", "0.1.0");
    common::install_artifact_to_project(project.path(), &artifact).success();
    // A lockfile that pins something else entirely — the declared artifact is unpinned.
    write_lock(
        project.path(),
        "local/other-skill",
        "9.9.9",
        &"0".repeat(64),
    );

    let assert = mur_doctor(&home, project.path()).failure();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert!(
        stdout.lines().any(|line| line.contains('\u{2717}')
            && line.contains("murmur.lock missing artifact entry for 'local/unpinned-skill'")),
        "expected E-RUN-003 wording, got:\n{stdout}"
    );
    assert!(
        stdout.contains("Fix: mur install local/unpinned-skill@0.1.0"),
        "got:\n{stdout}"
    );
    assert!(
        stdout.contains("0 checks passed, 1 error found."),
        "got:\n{stdout}"
    );
}

/// A `source:` skill is never registry-resolved and never locked — `mur run` skips the
/// lock lookup for it, so doctor must too, even when the lock has no entry for it.
#[test]
fn doctor_exempts_local_source_skills_from_lock_checks() {
    let home = tempfile::tempdir().unwrap();
    let staging = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    create_project(
        project.path(),
        "  - name: local/pinned-dep\n    version: 0.1.0\n    runtime: skill\n",
    );
    let artifact = skill_artifact(&staging, "local/pinned-dep", "0.1.0");
    common::install_artifact_to_project(project.path(), &artifact).success();
    let installed_sha = sha256_hex(&fs::read(&artifact).unwrap());
    write_lock(project.path(), "local/pinned-dep", "0.1.0", &installed_sha);

    // Add a local-source skill the lock knows nothing about.
    fs::create_dir_all(project.path().join("skills")).unwrap();
    fs::write(
        project.path().join("skills/SKILL.md"),
        "---\nname: skills\ndescription: A local skill.\n---\n# local\n",
    )
    .unwrap();
    create_project(
        project.path(),
        "  - name: local/pinned-dep\n    version: 0.1.0\n    runtime: skill\n\
         \x20 - name: local-skill\n    version: 0.1.0\n    runtime: skill\n    source: ./skills\n",
    );

    let assert = mur_doctor(&home, project.path()).success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert!(
        stdout.lines().any(|line| line.contains('\u{2713}')
            && line.contains("local-skill")
            && line.contains("local source")),
        "expected a passing local-source line, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("murmur.lock missing artifact entry for 'local-skill'"),
        "a local-source skill must never be looked up in the lock, got:\n{stdout}"
    );
    assert!(stdout.contains("All checks passed."), "got:\n{stdout}");
}

/// An unreadable lockfile is as fatal as an unreadable manifest: nothing is verifiable,
/// so doctor aborts before printing a checklist rather than reporting a false green.
#[test]
fn doctor_surfaces_a_malformed_lockfile_before_any_checklist() {
    let home = tempfile::tempdir().unwrap();
    let staging = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    create_project(
        project.path(),
        "  - name: local/broken-lock-skill\n    version: 0.1.0\n    runtime: skill\n",
    );
    let artifact = skill_artifact(&staging, "local/broken-lock-skill", "0.1.0");
    common::install_artifact_to_project(project.path(), &artifact).success();
    fs::write(project.path().join("murmur.lock"), "lock_version: [\n").unwrap();

    let assert = mur_doctor(&home, project.path()).failure();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert.stderr(predicate::str::contains("error[E-RUN-003]"));

    assert!(
        !stdout.contains("local/broken-lock-skill@0.1.0"),
        "no checklist line may print, got:\n{stdout}"
    );
    assert!(!stdout.contains("All checks passed."), "got:\n{stdout}");
}

#[test]
fn doctor_surfaces_a_malformed_manifest_before_any_checklist() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    fs::write(
        project.path().join("murmur.yaml"),
        "name: broken\nversion: [\n",
    )
    .unwrap();

    mur_doctor(&home, project.path())
        .failure()
        .stderr(predicate::str::contains("error[E-MAN-002]"))
        .stdout(predicate::str::contains("All checks passed.").not());
}

/// The reopen budget is `lifecycle.max_task_reopens`. A manifest still carrying the key under
/// `inference:` is refused outright, so it can never silently fall back to the default of 1.
#[test]
fn doctor_rejects_inference_max_task_reopens() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    fs::write(
        project.path().join("murmur.yaml"),
        "name: reopen-fixture\nversion: 0.0.1\nartifacts:\n  - name: local/fixture-process-driver\n    \
         version: 0.1.0\n    runtime: driver\n\
         inference:\n  transport: process\n  driver:\n    artifact: local/fixture-process-driver\n  \
         max_task_reopens: 3\n",
    )
    .unwrap();

    let assert = mur_doctor(&home, project.path()).failure();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert
        .stderr(predicate::str::contains("error[E-MAN-003]"))
        .stderr(predicate::str::contains("lifecycle.max_task_reopens"));

    assert!(
        !stdout.contains('\u{2713}') && !stdout.contains('\u{2717}'),
        "no checklist line may print, got:\n{stdout}"
    );
    assert!(!stdout.contains("Checking"), "got:\n{stdout}");
    assert!(!stdout.contains("All checks passed."), "got:\n{stdout}");
}

/// The AppArmor/user-namespace block is printed for every project, and it names exactly one of the
/// four grants — never a host-dependent phrase and never nothing at all.
///
/// Host-independent by construction: which grant is named follows the machine, so this asserts
/// that one of them is named and that the block never touches the exit code. On a host reporting
/// `restriction_disabled_host_wide` the `W-SEC-013` warning is on stderr and the run below still
/// exits `0`, which is the whole point — a weakened host is reported, not refused.
#[test]
fn doctor_names_the_userns_grant_and_never_changes_the_exit_code() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    create_project(project.path(), " []\n");

    let assert = mur_doctor(&home, project.path()).success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();

    assert!(
        stdout.contains("AppArmor / user namespaces"),
        "the host block must print for every project, got:\n{stdout}"
    );

    let named: Vec<&str> = capsule_runtime::UsernsGrant::ALL
        .iter()
        .map(|grant| grant.wire_name())
        .filter(|name| stdout.contains(&format!("userns grant: {name}")))
        .collect();
    let off_linux = stdout.contains("userns grant: n/a");
    assert!(
        named.len() == 1 || (named.is_empty() && off_linux),
        "exactly one grant must be named (or n/a off Linux), got {named:?} in:\n{stdout}"
    );

    // The one grant that warns, and the assertion that warning it is all it does.
    if stdout.contains("userns grant: restriction_disabled_host_wide") {
        assert!(
            stderr.contains("warning[W-SEC-013]"),
            "a host-wide-disabled restriction must warn, got:\n{stderr}"
        );
        assert!(
            stdout.contains("All checks passed."),
            "and must not change the verdict, got:\n{stdout}"
        );
    } else {
        assert!(
            !stderr.contains("W-SEC-013"),
            "W-SEC-013 must fire only for restriction_disabled_host_wide, got:\n{stderr}"
        );
    }

    // The profile comparison is reported next to the grant, in one of its four shapes, and never
    // as a checklist failure.
    assert!(
        stdout.contains("/etc/apparmor.d/mur-sealed:"),
        "the installed-profile comparison must be reported, got:\n{stdout}"
    );
}

/// The Landlock block is printed for every project, carries exactly the renderer's lines for this
/// host's kernel ABI, and leaves the exit code alone.
#[test]
fn doctor_prints_the_landlock_block_and_never_changes_the_exit_code() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    create_project(project.path(), " []\n");

    let assert = mur_doctor(&home, project.path()).success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    let block: String = std::iter::once("Landlock".to_string())
        .chain(
            capsule_runtime::landlock_doctor_lines(capsule_runtime::detect_landlock_abi())
                .into_iter()
                .map(|line| format!("  {line}")),
        )
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        stdout.contains(&format!("{block}\n")),
        "the Landlock block must print exactly the renderer's lines:\n{block}\ngot:\n{stdout}"
    );
    assert!(stdout.contains("All checks passed."), "got:\n{stdout}");
}

// ── The daemon a delegating capsule registers with ────────────────────────────

/// A capsule that can delegate, with no daemon named and none installed: `mur run` refuses it
/// with `E-RUN-019` for the unset `MURMUR_ROOST_URL`, so doctor fails with that error, and the
/// missing binary is advice inside it, naming where `mur-roost` comes from.
#[test]
fn doctor_fails_on_an_unset_roost_url_and_says_how_to_install_mur_roost() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let empty_path = TempDir::new().unwrap();
    create_delegating_project(&home, project.path());

    let assert = mur_doctor_with_roost_env(&home, project.path(), empty_path.path(), None);
    assert_delegating_tally(assert.get_output(), 1, "E-RUN-019");
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();

    assert!(
        stderr.contains("[mur doctor] error[E-RUN-019]:"),
        "{stderr}"
    );
    assert!(!stderr.contains("warning[E-RUN-019]"), "{stderr}");
    assert!(stderr.contains("is not set"), "{stderr}");
    assert!(
        stderr.contains("mur-roost was not found on PATH"),
        "{stderr}"
    );
    assert!(stderr.contains("install.murmur.rs"), "{stderr}");
    assert!(!stdout.contains("All checks passed."), "{stdout}");
    assert!(
        stdout.contains("Fix: set MURMUR_ROOST_URL to a running mur-roost daemon"),
        "{stdout}"
    );
}

/// The daemon is installed and nothing names it: the same refusal, with no install advice.
#[test]
fn doctor_fails_on_an_unset_roost_url_when_mur_roost_is_installed() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let bin = TempDir::new().unwrap();
    create_delegating_project(&home, project.path());

    let assert =
        mur_doctor_with_roost_env(&home, project.path(), &path_with_roost(bin.path()), None);
    assert_delegating_tally(assert.get_output(), 1, "E-RUN-019");
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();

    assert!(
        stderr.contains("[mur doctor] error[E-RUN-019]:"),
        "{stderr}"
    );
    assert!(stderr.contains("MURMUR_ROOST_URL"), "{stderr}");
    assert!(stderr.contains("is not set"), "{stderr}");
    assert!(!stderr.contains("was not found on PATH"), "{stderr}");
}

/// The daemon is installed, a URL names it, and nothing answers there. Port 1 is reserved and
/// nothing listens on it.
#[test]
fn doctor_fails_when_no_roost_daemon_answers() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let bin = TempDir::new().unwrap();
    create_delegating_project(&home, project.path());

    let assert = mur_doctor_with_roost_env(
        &home,
        project.path(),
        &path_with_roost(bin.path()),
        Some("http://127.0.0.1:1"),
    )
    .code(1);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();

    assert!(
        stderr.contains("[mur doctor] error[E-RUN-019]:"),
        "{stderr}"
    );
    assert!(
        stderr.contains("no daemon answered at http://127.0.0.1:1"),
        "{stderr}"
    );
    assert!(!stderr.contains("was not found on PATH"), "{stderr}");
    assert!(
        !stderr.contains("MURMUR_ROOST_URL — the variable"),
        "{stderr}"
    );
}

/// The launch registers on `MURMUR_ROOST_URL` alone and never looks for a binary, so a URL that
/// answers passes with no `mur-roost` on this machine's `PATH`.
#[test]
fn doctor_passes_a_roost_url_that_answers_without_mur_roost_on_path() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let empty_path = TempDir::new().unwrap();
    create_delegating_project(&home, project.path());
    let (url, _registry) = start_roost();

    let assert = mur_doctor_with_roost_env(&home, project.path(), empty_path.path(), Some(&url));
    assert_delegating_tally(assert.get_output(), 0, "");
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();

    assert!(!stderr.contains("E-RUN-019"), "{stderr}");
    if !namespace_refused_here() {
        assert!(stdout.contains("All checks passed."), "{stdout}");
    }
}

/// A daemon that answers is the state doctor has nothing to say about.
#[test]
fn doctor_says_nothing_about_roost_when_the_daemon_answers() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let bin = TempDir::new().unwrap();
    create_delegating_project(&home, project.path());
    let (url, _registry) = start_roost();

    let assert = mur_doctor_with_roost_env(
        &home,
        project.path(),
        &path_with_roost(bin.path()),
        Some(&url),
    );
    assert_delegating_tally(assert.get_output(), 0, "");
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();

    assert!(!stderr.contains("E-RUN-019"), "{stderr}");
    assert!(!stderr.contains("mur-roost"), "{stderr}");
    assert!(!stdout.contains("mur-roost"), "{stdout}");
}

/// A capsule declaring no `capabilities.spawn` block never depends on the daemon, so it is never
/// told about one — with no daemon installed and none named.
#[test]
fn doctor_says_nothing_about_roost_for_a_capsule_that_cannot_delegate() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let empty_path = TempDir::new().unwrap();
    create_project(project.path(), " []\n");

    let assert =
        mur_doctor_with_roost_env(&home, project.path(), empty_path.path(), None).success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();

    assert!(!stderr.contains("E-RUN-019"), "{stderr}");
    assert!(!stderr.contains("mur-roost"), "{stderr}");
    assert!(!stdout.contains("mur-roost"), "{stdout}");
}

// ── Refusals of the manifest's containment ───────────────────────────────────

/// The stdout line after the tally, which names the first error doctor printed.
fn first_refusal(stdout: &str) -> &str {
    let lines: Vec<&str> = stdout.lines().collect();
    let tally = lines
        .iter()
        .position(|line| line.contains(" passed, ") && line.contains(" found"))
        .unwrap_or_else(|| panic!("no tally line in:\n{stdout}"));
    stdout
        .lines()
        .nth(tally + 1)
        .unwrap_or_else(|| panic!("nothing after the tally in:\n{stdout}"))
}

/// A `staged_runtime` grant with no effective `sealed` floor is an `E-CAP-004` refusal at
/// `mur run`, so doctor fails with it, and still reaches its tally.
#[test]
fn doctor_fails_on_a_staged_runtime_without_a_sealed_floor() {
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    fs::write(
        project.path().join("murmur.yaml"),
        "name: doctor-fixture\nversion: 0.0.1\nartifacts: []\n\
         capabilities:\n  shell:\n    allow: [python3]\n    staged_runtime:\n      \
         - binary: python3\n        source_path: /opt/doctor-fixture/python\n        \
         pin: cpython-3.12.4\n",
    )
    .unwrap();

    let assert = mur_doctor(&home, project.path()).code(1);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();

    assert!(
        stderr.contains("[mur doctor] error[E-CAP-004]:"),
        "{stderr}"
    );
    assert!(!stderr.contains("warning[E-CAP-004]"), "{stderr}");
    assert!(
        stderr.contains("`mur run` will refuse this capsule unless the floor is raised"),
        "{stderr}"
    );
    assert!(
        first_refusal(&stdout).starts_with("First refusal: error[E-CAP-004]: "),
        "{stdout}"
    );
    assert!(
        stdout.contains("Fix: set `capabilities.containment: sealed` in murmur.yaml"),
        "{stdout}"
    );
    assert!(!stdout.contains("All checks passed."), "{stdout}");
}

/// A `sealed` capsule allowed a script whose interpreter nothing grants into the composed root is
/// an `E-CAP-006` refusal at `mur run`, so doctor fails with it.
#[cfg(unix)]
#[test]
fn doctor_fails_on_an_interpreted_entrypoint_a_sealed_root_cannot_reach() {
    use std::os::unix::fs::PermissionsExt;

    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let bin = TempDir::new().unwrap();
    let script = bin.path().join("doctor-fixture-tool");
    fs::write(&script, "#!/usr/bin/env python3\nprint('hi')\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        project.path().join("murmur.yaml"),
        "name: doctor-fixture\nversion: 0.0.1\nartifacts: []\n\
         capabilities:\n  containment: sealed\n  shell:\n    allow: [doctor-fixture-tool]\n",
    )
    .unwrap();
    let path = std::env::join_paths(std::iter::once(bin.path().to_path_buf()).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .unwrap();

    let assert = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .env("PATH", path)
        .current_dir(project.path())
        .arg("doctor")
        .assert()
        .code(1);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();

    assert!(
        stderr.contains("[mur doctor] error[E-CAP-006]:"),
        "{stderr}"
    );
    assert!(!stderr.contains("warning[E-CAP-006]"), "{stderr}");
    assert!(
        first_refusal(&stdout).starts_with("First refusal: error[E-CAP-006]: "),
        "{stdout}"
    );
    assert!(
        stdout.contains(
            "Fix: declare capabilities.shell.interpreter_runtime or \
             capabilities.shell.staged_runtime for python3"
        ),
        "{stdout}"
    );
}

// ── Environment requirements ─────────────────────────────────────────────────

#[test]
fn env_requirements_reports_the_whole_closure_three_levels_deep() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    create_three_level_closure(&home, project.path());

    delegating_doctor_passes(mur_doctor_with_env(
        &home,
        project.path(),
        &[
            ("ROOT_KEY", Some("x")),
            ("WORKER_KEY", Some("x")),
            ("DEEP_KEY", Some("x")),
        ],
    ))
    .stdout(predicate::str::contains("Environment requirements"))
    .stdout(predicate::str::contains(
        "capsules: root-capsule@0.0.1, local/worker@0.1.0, local/deep-worker@0.2.0",
    ))
    .stdout(predicate::str::contains("\u{2713}  ROOT_KEY"))
    .stdout(predicate::str::contains("\u{2713}  WORKER_KEY"))
    .stdout(predicate::str::contains("\u{2713}  DEEP_KEY"))
    .stdout(predicate::str::contains("unset").not())
    .stdout(predicate::str::contains("could not inspect").not())
    .stdout(predicate::str::contains("mur-roost will refuse").not())
    // Every name here is a `capabilities.env.allow` entry, and those render bare.
    .stdout(predicate::str::contains(".gateway.api_key)").not());
}

#[test]
fn env_requirements_fails_on_a_variable_nothing_sets() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    create_three_level_closure(&home, project.path());

    mur_doctor_with_env(
        &home,
        project.path(),
        &[
            ("ROOT_KEY", Some("x")),
            ("WORKER_KEY", Some("x")),
            ("DEEP_KEY", None),
        ],
    )
    .failure()
    .stdout(predicate::str::contains("\u{2717}  DEEP_KEY"))
    .stdout(predicate::str::contains("unset"))
    .stdout(predicate::str::contains("local/deep-worker@0.2.0"))
    .stdout(predicate::str::contains("Fix: export DEEP_KEY"))
    .stderr(predicate::str::contains("E-CAP-014"));
}

#[test]
fn env_requirements_never_prints_a_variables_value() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    create_three_level_closure(&home, project.path());

    let output = delegating_doctor_passes(mur_doctor_with_env(
        &home,
        project.path(),
        &[
            ("ROOT_KEY", Some("x")),
            ("WORKER_KEY", Some("x")),
            ("DEEP_KEY", Some("sk-do-not-print-me-4c7e05b1")),
        ],
    ))
    .get_output()
    .clone();

    let streams = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(streams.contains("DEEP_KEY"), "{streams}");
    assert!(
        !streams.contains("sk-do-not-print-me-4c7e05b1"),
        "{streams}"
    );
}

#[test]
fn env_requirements_names_a_declaration_roost_will_refuse_on_both_sides() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    install_capsule(
        &global_store(&home),
        "local/worker",
        "0.1.0",
        "name: worker\nversion: 0.1.0\ncapabilities:\n  env:\n    allow: [ROOT_KEY, WORKER_ONLY]\n",
    );
    fs::write(
        project.path().join("murmur.yaml"),
        "name: root-capsule\nversion: 0.0.1\nartifacts: []\ncapabilities:\n  env:\n    \
         allow: [ROOT_KEY]\n  spawn:\n    allow: [local/worker]\n",
    )
    .unwrap();

    mur_doctor_with_env(
        &home,
        project.path(),
        &[("ROOT_KEY", Some("x")), ("WORKER_ONLY", Some("x"))],
    )
    .failure()
    .stdout(predicate::str::contains(
        "declarations mur-roost will refuse:",
    ))
    .stdout(predicate::str::contains(
        "local/worker@0.1.0 declares capabilities.env.allow 'WORKER_ONLY', which its parent \
         root-capsule@0.0.1 does not",
    ))
    .stdout(predicate::str::contains("Fix: root-capsule@0.0.1"))
    .stdout(predicate::str::contains("local/worker@0.1.0"))
    .stderr(predicate::str::contains(
        "error[E-CAP-015]: 1 declaration in the spawn closure exceeds the envelope the capsule \
         spawning it holds, and mur-roost refuses a spawn that widens one.",
    ));
}

#[test]
fn env_requirements_terminates_on_a_cyclic_spawn_allow_and_names_the_edge() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let global = global_store(&home);
    install_capsule(
        &global,
        "local/worker",
        "0.1.0",
        "name: worker\nversion: 0.1.0\ncapabilities:\n  env:\n    allow: [ROOT_KEY]\n  spawn:\n    \
         allow: [local/root-capsule]\n",
    );
    install_capsule(
        &global,
        "local/root-capsule",
        "0.0.1",
        "name: root-capsule\nversion: 0.0.1\ncapabilities:\n  env:\n    allow: [ROOT_KEY]\n  \
         spawn:\n    allow: [local/worker]\n",
    );
    fs::write(
        project.path().join("murmur.yaml"),
        "name: root-capsule\nversion: 0.0.1\nartifacts: []\ncapabilities:\n  env:\n    \
         allow: [ROOT_KEY]\n  spawn:\n    allow: [local/worker]\n",
    )
    .unwrap();

    let output = delegating_doctor_passes(mur_doctor_with_env(
        &home,
        project.path(),
        &[("ROOT_KEY", Some("x"))],
    ))
    .get_output()
    .clone();

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("spawn.allow cycle: local/root-capsule@0.0.1 \u{2192} local/worker@0.1.0"),
        "{stdout}"
    );
    // The root runs under its bare name, so the installed `local/root-capsule` is inspected
    // once before the edge back to `local/worker` closes the loop.
    let capsules_line = stdout
        .lines()
        .find(|line| line.trim_start().starts_with("capsules:"))
        .unwrap();
    assert_eq!(capsules_line.matches("local/root-capsule@0.0.1").count(), 1);
    assert_eq!(capsules_line.matches("local/worker@0.1.0").count(), 1);
}

#[test]
fn env_requirements_counts_and_names_a_capsule_it_could_not_inspect() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    install_capsule(
        &global_store(&home),
        "local/worker",
        "0.1.0",
        "name: worker\nversion: 0.1.0\ncapabilities:\n  env:\n    allow: [ROOT_KEY]\n",
    );
    fs::write(
        project.path().join("murmur.yaml"),
        "name: root-capsule\nversion: 0.0.1\nartifacts: []\ncapabilities:\n  env:\n    \
         allow: [ROOT_KEY]\n  spawn:\n    allow: [local/worker, local/ghost-worker]\n",
    )
    .unwrap();

    delegating_doctor_passes(mur_doctor_with_env(
        &home,
        project.path(),
        &[("ROOT_KEY", Some("x"))],
    ))
    .stdout(predicate::str::contains(
        "could not inspect 1 of 3 capsules in the spawn closure",
    ))
    .stdout(predicate::str::contains(
        "- local/ghost-worker (declared by root-capsule@0.0.1): not installed in the project or \
             global store",
    ))
    .stdout(predicate::str::contains("Fix: local/ghost-worker:"))
    .stderr(predicate::str::contains(
        "warning[W-REG-002]: 1 capsule in the spawn closure could not be inspected, so what it \
             declares is absent from the report above: local/ghost-worker",
    ));
}

/// The word no line of the `Environment requirements` block may print: a group of capsules
/// running together under one `formation_id` is a different thing from a closure nothing launches.
const FORMATION_WORD: &str = "formation";

/// Whether `text` holds [`FORMATION_WORD`] as a whole word, in any case. `mur doctor` prints
/// "information", which is a different word.
fn says_formation(text: &str) -> bool {
    let lowered = text.to_lowercase();
    lowered.match_indices(FORMATION_WORD).any(|(start, word)| {
        let before = lowered[..start].chars().next_back();
        let after = lowered[start + word.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// Checked across fixtures that between them light every line the block can print.
#[test]
fn env_requirements_output_never_says_formation() {
    assert!(says_formation(&format!(
        "in this {}:",
        FORMATION_WORD.to_uppercase()
    )));
    assert!(!says_formation("For more information, try '--help'."));

    // The three-level closure with one variable nothing sets: the capsules line, the variables
    // list with both marks, E-CAP-014 and its `Fix:` line.
    let unset_home = tempfile::tempdir().unwrap();
    let unset_project = tempfile::tempdir().unwrap();
    create_three_level_closure(&unset_home, unset_project.path());
    let unset = mur_doctor_with_env(
        &unset_home,
        unset_project.path(),
        &[
            ("ROOT_KEY", Some("x")),
            ("WORKER_KEY", Some("x")),
            ("DEEP_KEY", None),
        ],
    )
    .failure()
    .get_output()
    .clone();

    // A child widening its parent's `env.allow` (E-CAP-015), a `spawn.allow` naming a capsule no
    // store holds (W-REG-002), an edge back to the root (the cycle line) and a `.env` that does
    // not parse (the unreadable-`.env` line).
    let refused_home = tempfile::tempdir().unwrap();
    let refused_project = tempfile::tempdir().unwrap();
    let global = global_store(&refused_home);
    install_capsule(
        &global,
        "local/worker",
        "0.1.0",
        "name: worker\nversion: 0.1.0\ncapabilities:\n  env:\n    allow: [ROOT_KEY, WORKER_ONLY]\n  \
         spawn:\n    allow: [local/root-capsule]\n",
    );
    install_capsule(
        &global,
        "local/root-capsule",
        "0.0.1",
        "name: root-capsule\nversion: 0.0.1\ncapabilities:\n  env:\n    allow: [ROOT_KEY]\n  \
         spawn:\n    allow: [local/worker]\n",
    );
    fs::write(
        refused_project.path().join("murmur.yaml"),
        "name: root-capsule\nversion: 0.0.1\nartifacts: []\ncapabilities:\n  env:\n    \
         allow: [ROOT_KEY]\n  spawn:\n    allow: [local/worker, local/ghost-worker]\n",
    )
    .unwrap();
    fs::write(refused_project.path().join(".env"), "no-equals-here\n").unwrap();
    let refused = mur_doctor_with_env(
        &refused_home,
        refused_project.path(),
        &[("ROOT_KEY", Some("x")), ("WORKER_ONLY", Some("x"))],
    )
    .failure()
    .get_output()
    .clone();

    let lit = format!("{}{}", streams(&unset), streams(&refused));
    for line in [
        "Environment requirements",
        "capsules: root-capsule@0.0.1",
        "\u{2713}  ROOT_KEY",
        "\u{2717}  DEEP_KEY",
        "error[E-CAP-014]",
        "Fix: export DEEP_KEY",
        "declarations mur-roost will refuse:",
        "error[E-CAP-015]",
        // The root runs under its bare name, so the installed `local/root-capsule` its worker
        // spawns is a fourth capsule in the closure.
        "could not inspect 1 of 4 capsules in the spawn closure:",
        "- local/ghost-worker (declared by root-capsule@0.0.1)",
        "warning[W-REG-002]",
        "spawn.allow cycle: local/root-capsule@0.0.1 \u{2192} local/worker@0.1.0",
        "/.env could not be read",
    ] {
        assert!(lit.contains(line), "{line} not printed in:\n{lit}");
    }

    for output in [&unset, &refused] {
        for (stream, bytes) in [("stdout", &output.stdout), ("stderr", &output.stderr)] {
            // The Murmur home block's `formations` row names the directory formation members run
            // in, which is what the word means there.
            let text: String = String::from_utf8_lossy(bytes)
                .lines()
                .filter(|line| !line.trim_start().starts_with("formations: "))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                !says_formation(&text),
                "{stream} says {FORMATION_WORD}:\n{text}"
            );
        }
    }
}

#[test]
fn a_capsule_declaring_no_spawn_allow_gets_no_env_requirements_output_at_all() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    fs::write(
        project.path().join("murmur.yaml"),
        "name: plain\nversion: 0.0.1\nartifacts: []\ncapabilities:\n  env:\n    \
         allow: [SOMETHING_UNSET]\n",
    )
    .unwrap();

    let output = mur_doctor_with_env(&home, project.path(), &[("SOMETHING_UNSET", None)])
        .success()
        .stdout(predicate::str::contains("All checks passed."))
        .get_output()
        .clone();

    let streams = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    for absent in [
        "Environment requirements",
        "E-CAP-014",
        "E-CAP-015",
        "W-REG-002",
    ] {
        assert!(!streams.contains(absent), "{absent} in:\n{streams}");
    }
}

#[test]
fn the_workspace_dotenv_counts_a_variable_as_set() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    create_three_level_closure(&home, project.path());
    fs::write(project.path().join(".env"), "DEEP_KEY=from-dotenv\n").unwrap();

    let output = delegating_doctor_passes(mur_doctor_with_env(
        &home,
        project.path(),
        &[
            ("ROOT_KEY", Some("x")),
            ("WORKER_KEY", Some("x")),
            ("DEEP_KEY", None),
        ],
    ))
    .stdout(predicate::str::contains("\u{2713}  DEEP_KEY"))
    .stdout(predicate::str::contains("Fix: export DEEP_KEY").not())
    .get_output()
    .clone();

    let streams = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!streams.contains("from-dotenv"), "{streams}");
}

#[test]
fn two_installed_versions_with_nothing_pinning_which_is_uninspectable() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let global = global_store(&home);
    install_capsule(
        &global,
        "local/worker",
        "0.1.0",
        "name: worker\nversion: 0.1.0\ncapabilities:\n  env:\n    allow: [OLD_ONLY]\n",
    );
    install_capsule(
        &global,
        "local/worker",
        "0.2.0",
        "name: worker\nversion: 0.2.0\ncapabilities:\n  env:\n    allow: [NEW_ONLY]\n",
    );
    fs::write(
        project.path().join("murmur.yaml"),
        "name: root-capsule\nversion: 0.0.1\nartifacts: []\ncapabilities:\n  env:\n    \
         allow: [ROOT_KEY]\n  spawn:\n    allow: [local/worker]\n",
    )
    .unwrap();

    delegating_doctor_passes(mur_doctor_with_env(
        &home,
        project.path(),
        &[("ROOT_KEY", Some("x"))],
    ))
    .stdout(predicate::str::contains(
        "could not inspect 1 of 2 capsules in the spawn closure",
    ))
    .stdout(predicate::str::contains(
        "2 versions installed (0.1.0, 0.2.0) and nothing pins which one a run would get",
    ))
    .stdout(predicate::str::contains("OLD_ONLY").not())
    .stdout(predicate::str::contains("NEW_ONLY").not());
}

#[test]
fn the_lockfile_decides_which_version_the_walk_reads() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let global = global_store(&home);
    let pinned_sha256 = install_capsule(
        &global,
        "local/worker",
        "0.1.0",
        "name: worker\nversion: 0.1.0\ncapabilities:\n  env:\n    allow: [OLD_ONLY]\n",
    );
    install_capsule(
        &global,
        "local/worker",
        "0.2.0",
        "name: worker\nversion: 0.2.0\ncapabilities:\n  env:\n    allow: [NEW_ONLY]\n",
    );
    fs::write(
        project.path().join("murmur.yaml"),
        "name: root-capsule\nversion: 0.0.1\nartifacts: []\ncapabilities:\n  env:\n    \
         allow: [ROOT_KEY, OLD_ONLY]\n  spawn:\n    allow: [local/worker]\n",
    )
    .unwrap();
    write_lock(project.path(), "local/worker", "0.1.0", &pinned_sha256);

    let output = delegating_doctor_passes(mur_doctor_with_env(
        &home,
        project.path(),
        &[
            ("ROOT_KEY", Some("x")),
            ("OLD_ONLY", Some("x")),
            ("NEW_ONLY", None),
        ],
    ))
    .stdout(predicate::str::contains(
        "capsules: root-capsule@0.0.1, local/worker@0.1.0",
    ))
    .stdout(predicate::str::contains("OLD_ONLY"))
    .stdout(predicate::str::contains("NEW_ONLY").not())
    .stdout(predicate::str::contains("could not inspect").not())
    .get_output()
    .clone();

    // The walk reads the pinned version, which needs nothing unset, so no finding of its own adds a
    // `Fix:` line; the only one allowed is this host's `E-CAP-005`.
    let stdout = String::from_utf8_lossy(&output.stdout);
    let refused = namespace_refused_here();
    let fixes: Vec<&str> = stdout
        .lines()
        .filter(|line| line.starts_with("Fix:"))
        .filter(|line| {
            !(refused
                && line.starts_with(
                    "Fix: make this host able to create the capsule's network namespace",
                ))
        })
        .collect();
    assert!(fixes.is_empty(), "{stdout}");
}

#[test]
fn a_child_manifest_with_an_unresolvable_env_reference_is_still_read() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    install_capsule(
        &global_store(&home),
        "local/worker",
        "0.1.0",
        "name: worker\nversion: 0.1.0\nartifacts:\n  - name: local/murmur-driver-anthropic\n    \
         version: 0.1.0\n    runtime: driver\n    gateway:\n      \
         endpoint: http://127.0.0.1:8080\n      api_key: ${PROVIDER_KEY}\ninference:\n  \
         transport: http\n  model: claude-x\n  driver:\n    \
         artifact: local/murmur-driver-anthropic\ncapabilities:\n  env:\n    allow: [PROVIDER_KEY]\n",
    );
    fs::write(
        project.path().join("murmur.yaml"),
        "name: root-capsule\nversion: 0.0.1\nartifacts: []\ncapabilities:\n  env:\n    \
         allow: [ROOT_KEY, PROVIDER_KEY]\n  spawn:\n    allow: [local/worker]\n",
    )
    .unwrap();

    mur_doctor_with_env(
        &home,
        project.path(),
        &[("ROOT_KEY", Some("x")), ("PROVIDER_KEY", None)],
    )
    .failure()
    .stdout(predicate::str::contains(
        "capsules: root-capsule@0.0.1, local/worker@0.1.0",
    ))
    .stdout(predicate::str::contains("could not inspect").not())
    .stdout(predicate::str::contains("\u{2717}  PROVIDER_KEY"))
    .stdout(predicate::str::contains("local/worker@0.1.0"))
    .stderr(predicate::str::contains("E-CAP-014"));
}

/// The preflight that names a missing variable must not need that variable to run. `mur doctor`
/// parses the project manifest without resolving what it references, so a reference nothing sets
/// is a finding in the report rather than a refusal before it.
#[test]
fn an_unresolvable_reference_in_the_project_manifest_is_reported_not_refused() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    create_referencing_project(project.path(), "${SOLO_PROVIDER_KEY}");

    let output = mur_doctor_with_env(&home, project.path(), &[("SOLO_PROVIDER_KEY", None)])
        .failure()
        .stdout(predicate::str::contains("Environment requirements"))
        .stdout(predicate::str::contains("capsules: solo@0.0.1"))
        .stdout(predicate::str::contains("\u{2717}  SOLO_PROVIDER_KEY"))
        .stdout(predicate::str::contains("unset"))
        .stdout(predicate::str::contains(
            "solo@0.0.1 (artifacts.local/murmur-driver-anthropic.gateway.api_key)",
        ))
        .stdout(predicate::str::contains("Fix: export SOLO_PROVIDER_KEY"))
        .stdout(predicate::str::contains("murmur.yaml..."))
        .stderr(predicate::str::contains("E-CAP-014"))
        .get_output()
        .clone();

    assert!(
        !streams(&output).contains("E-MAN-003"),
        "{}",
        streams(&output)
    );
}

/// The walk collects; it does not stop at the first thing it cannot find. Three unset names reach
/// three lines and one aggregated error, whichever manifest key named each of them.
#[test]
fn every_unset_variable_is_reported_not_only_the_first() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    install_capsule(
        &global_store(&home),
        "local/worker",
        "0.1.0",
        "name: worker\nversion: 0.1.0\ncapabilities:\n  env:\n    allow: [SECOND_KEY, THIRD_KEY]\n",
    );
    fs::write(
        project.path().join("murmur.yaml"),
        "name: solo\nversion: 0.0.1\nartifacts:\n  - name: local/murmur-driver-anthropic\n    \
         version: 0.1.0\n    runtime: driver\n    gateway:\n      \
         endpoint: http://127.0.0.1:8080\n      api_key: ${SOLO_PROVIDER_KEY}\ninference:\n  \
         transport: http\n  model: test-model\n  driver:\n    \
         artifact: local/murmur-driver-anthropic\ncapabilities:\n  \
         env:\n    allow: [SOLO_PROVIDER_KEY, SECOND_KEY, THIRD_KEY]\n  spawn:\n    \
         allow: [local/worker]\n",
    )
    .unwrap();

    let output = mur_doctor_with_env(
        &home,
        project.path(),
        &[
            ("SOLO_PROVIDER_KEY", None),
            ("SECOND_KEY", None),
            ("THIRD_KEY", None),
        ],
    )
    .failure()
    .stdout(predicate::str::contains("\u{2717}  SOLO_PROVIDER_KEY"))
    .stdout(predicate::str::contains("\u{2717}  SECOND_KEY"))
    .stdout(predicate::str::contains("\u{2717}  THIRD_KEY"))
    .get_output()
    .clone();

    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let aggregated: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("error[E-CAP-014]"))
        .collect();
    assert_eq!(aggregated.len(), 1, "one aggregated line, got:\n{stderr}");
    for name in ["SOLO_PROVIDER_KEY", "SECOND_KEY", "THIRD_KEY"] {
        assert!(aggregated[0].contains(name), "{name} in:\n{stderr}");
    }
}

/// A directory where `mur run` works because the workspace `.env` declares the provider key: the
/// `.env` counts for doctor too, so a shell that does not set the name is not a finding.
#[test]
fn a_reference_the_workspace_dotenv_declares_is_not_a_finding() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    install_referenced_driver(&home);
    create_referencing_project(project.path(), "${SOLO_PROVIDER_KEY}");
    fs::write(
        project.path().join(".env"),
        "SOLO_PROVIDER_KEY=from-dotenv\n",
    )
    .unwrap();

    let output = mur_doctor_with_env(&home, project.path(), &[("SOLO_PROVIDER_KEY", None)])
        .success()
        .stdout(predicate::str::contains("All checks passed."))
        .get_output()
        .clone();

    let streams = streams(&output);
    for absent in ["E-MAN-003", "E-CAP-014", "SOLO_PROVIDER_KEY", "from-dotenv"] {
        assert!(!streams.contains(absent), "{absent} in:\n{streams}");
    }
}

/// Names only. A reference the shell does hold is read for its presence and never for its value.
#[test]
fn a_referenced_variables_value_is_never_printed() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    install_referenced_driver(&home);
    create_referencing_project(project.path(), "${SOLO_PROVIDER_KEY}");

    let output = mur_doctor_with_env(
        &home,
        project.path(),
        &[("SOLO_PROVIDER_KEY", Some("sk-do-not-print-me-f5081b3c"))],
    )
    .success()
    .get_output()
    .clone();

    let streams = streams(&output);
    assert!(
        !streams.contains("sk-do-not-print-me-f5081b3c"),
        "{streams}"
    );
}

/// One list, one heading, one error, however many manifest keys named the variables in it.
#[test]
fn the_roots_own_reference_joins_the_closures_variable_list() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    install_capsule(
        &global_store(&home),
        "local/worker",
        "0.1.0",
        "name: worker\nversion: 0.1.0\ncapabilities:\n  env:\n    allow: [WORKER_KEY]\n",
    );
    fs::write(
        project.path().join("murmur.yaml"),
        "name: root-capsule\nversion: 0.0.1\nartifacts:\n  - name: local/murmur-driver-anthropic\n    \
         version: 0.1.0\n    runtime: driver\n    gateway:\n      \
         endpoint: http://127.0.0.1:8080\n      api_key: ${ROOT_PROVIDER_KEY}\ninference:\n  \
         transport: http\n  model: test-model\n  driver:\n    \
         artifact: local/murmur-driver-anthropic\ncapabilities:\n  \
         env:\n    allow: [WORKER_KEY]\n  spawn:\n    allow: [local/worker]\n",
    )
    .unwrap();

    let output = mur_doctor_with_env(
        &home,
        project.path(),
        &[("ROOT_PROVIDER_KEY", None), ("WORKER_KEY", None)],
    )
    .failure()
    .stdout(predicate::str::contains(
        "capsules: root-capsule@0.0.1, local/worker@0.1.0",
    ))
    .stdout(predicate::str::contains(
        "\u{2717}  ROOT_PROVIDER_KEY   unset   \u{2014} root-capsule@0.0.1 \
         (artifacts.local/murmur-driver-anthropic.gateway.api_key)",
    ))
    .stdout(predicate::str::contains(
        "\u{2717}  WORKER_KEY          unset   \u{2014} root-capsule@0.0.1, local/worker@0.1.0",
    ))
    .get_output()
    .clone();

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    assert_eq!(
        stdout.matches("Environment requirements").count(),
        1,
        "one heading, got:\n{stdout}"
    );
    assert_eq!(
        stdout.matches("variables:").count(),
        1,
        "one list, got:\n{stdout}"
    );

    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let aggregated: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("error[E-CAP-014]"))
        .collect();
    assert_eq!(aggregated.len(), 1, "one aggregated line, got:\n{stderr}");
    assert!(aggregated[0].contains("ROOT_PROVIDER_KEY"), "{stderr}");
    assert!(aggregated[0].contains("WORKER_KEY"), "{stderr}");
}

/// A literal key is a value, not a reference. Nothing is looked up for it and nothing is reported
/// about it — and the value itself never reaches either stream.
#[test]
fn a_literal_api_key_is_not_mistaken_for_a_reference() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    install_referenced_driver(&home);
    create_referencing_project(project.path(), "not-a-reference");

    let output = mur_doctor(&home, project.path())
        .success()
        .stdout(predicate::str::contains("All checks passed."))
        .get_output()
        .clone();

    let streams = streams(&output);
    for absent in ["Environment requirements", "E-CAP-014", "not-a-reference"] {
        assert!(!streams.contains(absent), "{absent} in:\n{streams}");
    }
}

/// `mur run` needs the key's value, so it refuses at manifest load the same manifest `mur doctor`
/// reports on. The two commands ask different questions of one reference.
#[test]
fn mur_run_still_refuses_the_reference_mur_doctor_reports() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    install_referenced_driver(&home);
    create_referencing_project(project.path(), "${SOLO_PROVIDER_KEY}");

    Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .env_remove("SOLO_PROVIDER_KEY")
        .current_dir(project.path())
        .arg("run")
        .assert()
        .failure()
        .stderr(predicate::str::contains("E-MAN-003"))
        .stderr(predicate::str::contains(
            "gateway.api_key on artifact 'local/murmur-driver-anthropic'",
        ))
        .stderr(predicate::str::contains("${SOLO_PROVIDER_KEY}"));
}

/// AppArmor attaches profiles by executable path, so a `mur` at a bind mount, a build output or a
/// test fixture gets no profile however correctly the shipped one is installed — and the userns
/// grant alone cannot say so, because it reads `withheld` identically for "no profile is
/// installed" and "a profile is installed and does not attach here". Doctor therefore names the
/// running binary and what the kernel reports confining it.
///
/// The attachment is read from `/proc/self/attr/current`, never inferred from the path, so this
/// asserts the shape of the finding rather than which branch this host is in. The exit status is
/// unchanged: this block reaches no `fixes` entry.
#[test]
fn doctor_names_the_running_binary_and_what_attaches_to_it() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    create_project(project.path(), "  []\n");

    // Copied to an unusual path on purpose: no shipped profile attaches there, which is exactly
    // the case the grant line alone leaves unexplained.
    let unusual = project.path().join("mur-at-an-unusual-path");
    fs::copy(assert_cmd::cargo::cargo_bin("mur"), &unusual).unwrap();

    let mut command = Command::new(&unusual);
    command
        .env("HOME", home.path())
        .current_dir(project.path())
        .arg("doctor");

    // The kernel refuses to exec a file that any process still holds open for writing, and a
    // sibling test thread that forks while the copy above is mid-write inherits that descriptor
    // until it reaches its own exec. Retrying the spawn rides out that window; re-copying would
    // re-open the file and re-arm it.
    let mut busy_attempts = 0;
    let output = loop {
        match command.output() {
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && busy_attempts < 50 => {
                busy_attempts += 1;
                thread::sleep(Duration::from_millis(20));
            }
            result => break result.unwrap(),
        }
    };

    // A project whose capabilities declare nothing reaches no `fixes` entry, and the attachment
    // block adds none whichever profile the kernel reports — the one claim a regression in this
    // block could break silently.
    let assertion = Assert::new(output).success();
    let stdout = String::from_utf8(assertion.get_output().stdout.clone()).unwrap();

    assert!(
        stdout.contains("AppArmor / user namespaces"),
        "stdout was:\n{stdout}"
    );
    // Canonicalized, as doctor reports it: a `TMPDIR` with a symlink component would otherwise
    // fail this on the spelling rather than on the behaviour.
    let reported = fs::canonicalize(&unusual).unwrap_or_else(|_| unusual.clone());
    assert!(
        stdout.contains(&format!("this binary:  {}", reported.display())),
        "doctor must name the binary it is actually running as, stdout was:\n{stdout}"
    );
    assert!(
        stdout.contains("profile attached: "),
        "doctor must say which profile, if any, attaches, stdout was:\n{stdout}"
    );
}

/// `mur doctor` reports the mode of every entry under `~/.murmur`, warns `W-SEC-028` for each
/// owner-only entry or file beneath one that other accounts can read, and changes nothing.
#[test]
fn doctor_reports_murmur_home_permissions_and_warns_on_wide_private_entries() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    create_project(project.path(), "  []\n");

    let murmur = home.path().join(".murmur");
    let dir = |path: &Path, mode: u32| {
        fs::create_dir_all(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    let file = |path: &Path, contents: &str, mode: u32| {
        fs::write(path, contents).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    dir(&murmur, 0o755);
    file(
        &murmur.join("config.yaml"),
        "credentials:\n  K: secret-doctor-value\n",
        0o644,
    );
    dir(&murmur.join("deploy_keys/dep_x"), 0o700);
    dir(&murmur.join("deploy_keys"), 0o700);
    file(
        &murmur.join("deploy_keys/dep_x/id_ed25519"),
        "-----BEGIN PRIVATE KEY-----\n",
        0o644,
    );
    file(&murmur.join("deployments.json"), "[]", 0o644);
    dir(&murmur.join("spend"), 0o700);
    file(
        &murmur.join("spend/2026-09-13.jsonl"),
        "{\"ts\":1,\"session_id\":\"ses_x\",\"input_tokens\":1,\"output_tokens\":1}\n",
        0o600,
    );
    dir(&murmur.join("conversations"), 0o755);
    dir(&murmur.join("artifacts"), 0o755);
    file(&murmur.join("nexus-config.json"), "{}", 0o644);

    let modes = || -> Vec<(PathBuf, u32)> {
        let mut found = Vec::new();
        let mut stack = vec![murmur.clone()];
        while let Some(path) = stack.pop() {
            let metadata = fs::symlink_metadata(&path).unwrap();
            found.push((path.clone(), metadata.permissions().mode() & 0o777));
            if metadata.is_dir() {
                for entry in fs::read_dir(&path).unwrap() {
                    stack.push(entry.unwrap().path());
                }
            }
        }
        found.sort();
        found
    };
    let before = modes();

    let output = mur_doctor(&home, project.path())
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    println!("{stdout}\n{stderr}");

    assert!(
        stdout.contains(&format!("Murmur home ({})", murmur.display())),
        "{stdout}"
    );
    for line in [
        "  .: 0755  the murmur home, expected owner-only",
        "  config.yaml: 0644  provider credentials, expected owner-only",
        "  deploy_keys: 0700  SSH private keys, expected owner-only",
        "  deploy_staging: absent",
        "  deployments.json: 0644",
        "  spend: 0700",
        "  conversations: 0755",
        "  running: absent",
        "  state: absent",
        "  artifacts: 0755  installed artifacts\n",
        "  bin: absent",
        "  nexus-config.json: 0644  something not recognised by this build",
    ] {
        assert!(stdout.contains(line), "missing {line:?} in:\n{stdout}");
    }

    let warnings: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("warning[W-SEC-028]"))
        .collect();
    for (path, mode, chmod) in [
        (murmur.clone(), "0755", "700"),
        (murmur.join("config.yaml"), "0644", "600"),
        (murmur.join("deploy_keys/dep_x/id_ed25519"), "0644", "600"),
        (murmur.join("deployments.json"), "0644", "600"),
        (murmur.join("conversations"), "0755", "700"),
    ] {
        let path = path.display().to_string();
        assert!(
            warnings
                .iter()
                .any(|line| line.contains(&format!("{path} holds"))
                    && line.contains(&format!("mode {mode}"))
                    && line.contains(&format!("`chmod {chmod} {path}`"))),
            "no W-SEC-028 for {path}:\n{stderr}"
        );
    }
    assert_eq!(warnings.len(), 5, "{stderr}");
    for quiet in ["spend", "artifacts", "nexus-config.json"] {
        let path = murmur.join(quiet).display().to_string();
        assert!(
            !warnings.iter().any(|line| line.contains(&path)),
            "{quiet} must not warn:\n{stderr}"
        );
    }
    assert!(!streams(&output).contains("secret-doctor-value"));
    assert_eq!(modes(), before, "mur doctor changes no mode");
}

/// `mur doctor` lists `~/.murmur/compiled` as an owner-only entry of its own, absent until the
/// first `mur run` compiles a component, and flags a form wider than owner-only.
#[test]
fn doctor_reports_the_compiled_forms_directory_as_owner_only() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let components = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/run/components");
    create_project(
        project.path(),
        "  - name: local/echo-tool\n    version: 0.1.0\n",
    );
    fs::copy(
        components.join("capsule-allowlisted.wasm"),
        project.path().join("capsule.wasm"),
    )
    .unwrap();
    let artifact = project.path().join("echo-tool-0.1.0.mur.zip");
    {
        let mut zip = zip::ZipWriter::new(fs::File::create(&artifact).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("murmur.yaml", options).unwrap();
        zip.write_all(b"name: echo-tool\nversion: 0.1.0\nruntime: wasm\n")
            .unwrap();
        zip.start_file("tool.wasm", options).unwrap();
        zip.write_all(&fs::read(components.join("echo-tool.wasm")).unwrap())
            .unwrap();
        zip.finish().unwrap();
    }
    common::install_artifact_to_project(project.path(), &artifact).success();

    let doctor = || {
        let output = mur_doctor(&home, project.path())
            .success()
            .get_output()
            .clone();
        (
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    let (stdout, _) = doctor();
    assert!(
        stdout.contains(
            "  artifacts: absent  installed artifacts\n  compiled: absent  compiled WASM cache, safe \
             to delete, expected owner-only\n  host_facts: absent  facts about allowlisted host \
             binaries, safe to delete, expected owner-only\n"
        ),
        "{stdout}"
    );

    common::run_capsule(&home, &project.path().join("murmur.yaml"))
        .success()
        .stdout(predicate::str::contains("status:  ok"));
    let (stdout, _) = doctor();
    for line in [
        "  artifacts: absent  installed artifacts\n",
        "  compiled: 0700  compiled WASM cache, safe to delete, expected owner-only\n",
    ] {
        assert!(stdout.contains(line), "missing {line:?} in:\n{stdout}");
    }

    let compiled = home.path().join(".murmur").join("compiled");
    let form = fs::read_dir(&compiled)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "cwasm"))
        .expect("a compiled form");
    fs::set_permissions(&form, fs::Permissions::from_mode(0o644)).unwrap();
    let (stdout, stderr) = doctor();
    let name = form.file_name().unwrap().to_string_lossy();
    let line = format!("    wider than 0600: compiled/{name} is 0644");
    assert!(stdout.contains(&line), "missing {line:?} in:\n{stdout}");
    let warning = format!(
        "{} holds compiled WASM cache and is mode 0644",
        form.display()
    );
    assert!(
        stderr
            .lines()
            .any(|line| line.contains("warning[W-SEC-028]") && line.contains(&warning)),
        "no W-SEC-028 reading {warning:?}:\n{stderr}"
    );
}

// ── The door ──────────────────────────────────────────────────────────────────

fn w_sec_032_lines(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| line.contains("warning[W-SEC-032]"))
        .map(str::to_string)
        .collect()
}

fn doctor_stdout(home: &Path, project: &Path, args: &[&str]) -> String {
    let output = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home)
        .current_dir(project)
        .arg("doctor")
        .args(args)
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).to_string()
}

/// `mur doctor --bind` and `mur run --bind` render the public-door warning from the same manifest
/// with the same function, so the two lines are the same bytes.
#[test]
fn door_warning_from_doctor_is_byte_identical_to_mur_run() {
    use common::door_capsule::{agent_project, driver_home, MurRun, QUEUE_SLEEP_YAML};
    let server = common::ScriptedServer::start(vec![]);
    let home = driver_home();
    let project = agent_project(
        &server.endpoint,
        "doctor-door",
        "",
        &format!("{QUEUE_SLEEP_YAML}exports:\n  files:\n    root: out\n    mode: read-only\n"),
    );
    let manifest = project.path().join("murmur.yaml");

    let run = MurRun::start(home.path(), &manifest, true, &["--bind", "0.0.0.0"], &[]);
    thread::sleep(Duration::from_millis(500));
    let from_run = w_sec_032_lines(&run.stderr());
    drop(run);

    let doctor = doctor_stdout(home.path(), project.path(), &["--bind", "0.0.0.0"]);
    let from_doctor = w_sec_032_lines(&doctor);

    assert_eq!(from_run.len(), 1, "mur run printed {from_run:?}");
    assert_eq!(from_doctor.len(), 1, "mur doctor printed:\n{doctor}");
    assert!(!from_run[0].is_empty());
    assert_eq!(from_run[0].as_bytes(), from_doctor[0].as_bytes());
    assert!(
        doctor
            .lines()
            .any(|line| line == "door: public (no network.authentication)"),
        "{doctor}"
    );

    let loopback = doctor_stdout(home.path(), project.path(), &[]);
    assert!(w_sec_032_lines(&loopback).is_empty(), "{loopback}");
    assert!(
        loopback
            .lines()
            .any(|line| line == "door: public (no network.authentication)"),
        "{loopback}"
    );
}

/// An authenticated door is posture, not a warning: doctor names the operator token and every
/// declared credential with its scopes.
#[test]
fn door_posture_names_every_credential() {
    use common::door_capsule::{agent_project, driver_home, AUTHENTICATION_YAML};
    let home = driver_home();
    let project = agent_project("http://127.0.0.1:9", "doctor-auth", "", AUTHENTICATION_YAML);
    let doctor = doctor_stdout(home.path(), project.path(), &["--bind", "0.0.0.0"]);
    assert!(
        doctor.lines().any(|line| {
            line == "door: bearer — operator, reader (resources/files), watcher (GetTask, \
                murmur.WatchSession)"
        }),
        "{doctor}"
    );
    assert!(w_sec_032_lines(&doctor).is_empty(), "{doctor}");
}

/// `mur doctor` lists `~/.murmur/formations`, where formation peers run, as an owner-only entry
/// of its own, says how long each formation's directory is kept, never calls it safe to delete,
/// and flags a member directory wider than owner-only.
#[test]
fn doctor_reports_the_formations_directory_as_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    create_project(project.path(), "  []\n");
    let murmur = home.path().join(".murmur");
    for (dir, mode) in [
        (murmur.clone(), 0o700),
        (murmur.join("formations"), 0o700),
        (murmur.join("formations/frm_x"), 0o700),
        (murmur.join("formations/frm_x/worker"), 0o755),
    ] {
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
    }

    let output = mur_doctor(&home, project.path())
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let line = "  formations: 0700  formation members' working directories, each kept until its \
                formation has ended and the entry member's trace.retain expires it, expected \
                owner-only\n";
    assert!(stdout.contains(line), "{stdout}");
    let formations = stdout
        .lines()
        .find(|line| line.starts_with("  formations: "))
        .unwrap();
    assert!(!formations.contains("safe to delete"), "{formations}");
    assert!(
        stdout.contains("    wider than 0700: formations/frm_x/worker is 0755"),
        "{stdout}"
    );
    let worker = murmur.join("formations/frm_x/worker").display().to_string();
    assert!(
        stderr
            .lines()
            .any(|line| line.contains("warning[W-SEC-028]") && line.contains(&worker)),
        "{stderr}"
    );
}

// ── Empty records directories: mur doctor reports, mur trace sweep removes ───

/// A valid uuid-v7 session id.
const SWEEP_SESSION: &str = "ses_0192aaaa00007000800000000000cafe";

fn mur_trace_sweep(home: &TempDir) -> Assert {
    Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .args(["trace", "sweep"])
        .assert()
}

/// The line `doctor` prints right after the `records:` entry of its Murmur home block.
fn line_after_records(stdout: &str) -> Option<&str> {
    let mut lines = stdout.lines();
    lines.find(|line| line.starts_with("  records: "))?;
    lines.next()
}

/// Every entry beneath `root`, relative, directories with a trailing `/`, not following links.
fn tree_of(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let rel = entry
                .path()
                .strip_prefix(root)
                .unwrap()
                .display()
                .to_string();
            if entry.file_type().unwrap().is_dir() {
                found.push(format!("{rel}/"));
                stack.push(entry.path());
            } else {
                found.push(rel);
            }
        }
    }
    found.sort();
    found
}

/// `mur doctor` counts the empty directories under `~/.murmur/records` and removes nothing;
/// `mur trace sweep` removes exactly those, keeping session directories, files, links and what
/// links reach; both then report nothing left to remove.
#[test]
fn records_sweep_doctor_reports_and_sweep_removes_only_empty_directories() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    create_project(project.path(), "  []\n");
    fs::write(outside.path().join("keep.txt"), "keep").unwrap();

    let root = home.path().join(".murmur/records");
    for dir in ["x1/x2/x3", "y1", "z1", "v", "l"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    fs::create_dir_all(root.join("g").join(SWEEP_SESSION)).unwrap();
    fs::write(
        root.join("g").join(SWEEP_SESSION).join("trace.jsonl"),
        "{}\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("e").join(SWEEP_SESSION)).unwrap();
    fs::write(
        root.join("v/evr_0192aaaa00007000800000000000beef.json"),
        "{}",
    )
    .unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("l/link")).unwrap();
    let kept = [
        "e/".to_string(),
        format!("e/{SWEEP_SESSION}/"),
        "g/".to_string(),
        format!("g/{SWEEP_SESSION}/"),
        format!("g/{SWEEP_SESSION}/trace.jsonl"),
        "l/".to_string(),
        "l/link".to_string(),
        "v/".to_string(),
        "v/evr_0192aaaa00007000800000000000beef.json".to_string(),
    ];
    let before = tree_of(&root);

    // 1. doctor counts them, removes nothing, and keeps its exit status.
    let output = mur_doctor(&home, project.path())
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(
        line_after_records(&stdout),
        Some(
            "    empty directories: 5 hold no session and no file \u{2014} mur trace sweep \
             removes them"
        ),
        "{stdout}"
    );
    assert_eq!(tree_of(&root), before);

    // 2. the sweep removes the five and nothing else.
    let output = mur_trace_sweep(&home).success().get_output().clone();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(
        stdout.lines().collect::<Vec<_>>(),
        [
            format!("swept {}", root.display()).as_str(),
            "removed 5, left 0"
        ],
        "{stdout}"
    );
    assert_eq!(tree_of(&root), kept);
    assert_eq!(
        fs::read_to_string(outside.path().join("keep.txt")).unwrap(),
        "keep"
    );
    assert!(root.is_dir());

    // 3. nothing left to report or remove.
    let output = mur_doctor(&home, project.path())
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(!stdout.contains("empty directories:"), "{stdout}");
    assert!(line_after_records(&stdout).is_some(), "{stdout}");
    mur_trace_sweep(&home)
        .success()
        .stdout(predicate::str::ends_with("removed 0, left 0\n"));
    assert_eq!(tree_of(&root), kept);
}

/// With no records root at all, the sweep removes nothing, creates nothing and exits 0.
#[test]
fn records_sweep_without_a_records_root_removes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join(".murmur/records");
    mur_trace_sweep(&home)
        .success()
        .stdout(format!("swept {}\nremoved 0, left 0\n", root.display()));
    assert!(!root.exists());
}
