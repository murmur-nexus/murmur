use std::{io::Write, path::Path};

use assert_cmd::Command;
use murmur_artifact::{ArtifactMeta, ArtifactName, LocalRegistry, Registry, RuntimeType};
use predicates::prelude::*;
use tempfile::TempDir;

// ── Registry helpers ──────────────────────────────────────────────────────────

fn global_registry_root(home: &TempDir) -> std::path::PathBuf {
    home.path().join(".murmur/artifacts")
}

fn project_registry_root(project_dir: &Path) -> std::path::PathBuf {
    project_dir.join(".murmur/artifacts")
}

fn publish_to_global(home: &TempDir, meta: ArtifactMeta) {
    let reg = LocalRegistry::new(global_registry_root(home));
    reg.publish(meta, b"fake-artifact-bytes").unwrap();
}

fn publish_to_project(project_dir: &Path, meta: ArtifactMeta) {
    let reg = LocalRegistry::new(project_registry_root(project_dir));
    reg.publish(meta, b"fake-artifact-bytes").unwrap();
}

fn artifact_meta(name: &str, version: &str, runtime: RuntimeType) -> ArtifactMeta {
    ArtifactMeta {
        name: ArtifactName::parse(name).unwrap(),
        version: version.to_string(),
        artifact_runtime: runtime.as_str().to_string(),
        runtime,
        description: None,
        tags: vec![],
        wit_contracts: None,
        owner_id: None,
        built_at_level: None,
    }
}

/// Create a minimal murmur.yaml so find_project_root() recognises the dir.
fn create_project_manifest(dir: &Path) {
    let mut f = std::fs::File::create(dir.join("murmur.yaml")).unwrap();
    writeln!(f, "name: test-capsule").unwrap();
    writeln!(f, "version: 0.1.0").unwrap();
}

// ── Command runner ────────────────────────────────────────────────────────────

/// Run `mur list` with HOME set and the given extra args, from the workspace
/// default CWD (no explicit current_dir — used for global-store tests via -g).
fn mur_list(home: &TempDir, extra_args: &[&str]) -> assert_cmd::assert::Assert {
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.env("HOME", home.path()).arg("list");
    for arg in extra_args {
        cmd.arg(arg);
    }
    cmd.assert()
}

/// Run `mur list` from a specific project directory.
fn mur_list_in(
    home: &TempDir,
    project_dir: &Path,
    extra_args: &[&str],
) -> assert_cmd::assert::Assert {
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.env("HOME", home.path())
        .current_dir(project_dir)
        .arg("list");
    for arg in extra_args {
        cmd.arg(arg);
    }
    cmd.assert()
}

// ── Tests: global store (-g) ──────────────────────────────────────────────────

#[test]
fn list_empty_global_registry_prints_no_artifacts() {
    let home = tempfile::tempdir().unwrap();
    mur_list(&home, &["-g"])
        .success()
        .stdout(predicate::str::contains("No artifacts found."));
}

#[test]
fn list_global_shows_header_and_artifact_row() {
    let home = tempfile::tempdir().unwrap();
    publish_to_global(
        &home,
        artifact_meta("local/my-tool", "1.2.3", RuntimeType::Wasm),
    );

    mur_list(&home, &["-g"])
        .success()
        .stdout(predicate::str::contains("NAME"))
        .stdout(predicate::str::contains("VERSION"))
        .stdout(predicate::str::contains("RUNTIME"))
        .stdout(predicate::str::contains("PLATFORMS").not())
        .stdout(predicate::str::contains("local/my-tool"))
        .stdout(predicate::str::contains("1.2.3"))
        .stdout(predicate::str::contains("wasm"));
}

#[test]
fn list_global_shows_multiple_artifacts_sorted_by_name_then_version() {
    let home = tempfile::tempdir().unwrap();
    publish_to_global(
        &home,
        artifact_meta("local/zeta-tool", "0.1.0", RuntimeType::Wasm),
    );
    publish_to_global(
        &home,
        artifact_meta("local/alpha-tool", "2.0.0", RuntimeType::Static),
    );

    let output = mur_list(&home, &["-g"])
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(output).unwrap();

    let alpha_pos = text.find("local/alpha-tool").unwrap();
    let zeta_pos = text.find("local/zeta-tool").unwrap();
    assert!(
        alpha_pos < zeta_pos,
        "expected alpha-tool before zeta-tool in output"
    );
}

#[test]
fn list_global_flag_shows_global_store() {
    let home = tempfile::tempdir().unwrap();
    publish_to_global(
        &home,
        artifact_meta("local/flag-tool", "0.1.0", RuntimeType::Wasm),
    );

    mur_list(&home, &["-g"])
        .success()
        .stdout(predicate::str::contains("local/flag-tool"));
}

// ── Tests: project store (default in project dir) ────────────────────────────

#[test]
fn list_defaults_to_project_store_in_project_dir() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    create_project_manifest(project.path());

    publish_to_project(
        project.path(),
        artifact_meta("local/proj-tool", "1.0.0", RuntimeType::Wasm),
    );
    // Also publish a different artifact to global — it should NOT appear.
    publish_to_global(
        &home,
        artifact_meta("local/global-only", "9.0.0", RuntimeType::Wasm),
    );

    mur_list_in(&home, project.path(), &[])
        .success()
        .stdout(predicate::str::contains("local/proj-tool"))
        .stdout(predicate::str::contains("1.0.0"))
        .stdout(predicate::str::contains("local/global-only").not());
}

#[test]
fn list_global_flag_in_project_dir_shows_global_not_project() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    create_project_manifest(project.path());

    publish_to_project(
        project.path(),
        artifact_meta("local/proj-tool", "1.0.0", RuntimeType::Wasm),
    );
    publish_to_global(
        &home,
        artifact_meta("local/global-only", "9.0.0", RuntimeType::Wasm),
    );

    mur_list_in(&home, project.path(), &["-g"])
        .success()
        .stdout(predicate::str::contains("local/global-only"))
        .stdout(predicate::str::contains("local/proj-tool").not());
}

#[test]
fn list_outside_project_dir_falls_back_to_global_store() {
    let home = tempfile::tempdir().unwrap();
    // No murmur.yaml in home dir → not a project
    publish_to_global(
        &home,
        artifact_meta("local/global-tool", "2.0.0", RuntimeType::Wasm),
    );

    // Run from home.path() which has no murmur.yaml
    mur_list_in(&home, home.path(), &[])
        .success()
        .stdout(predicate::str::contains("local/global-tool"));
}

#[test]
fn list_empty_project_store_prints_no_artifacts() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    create_project_manifest(project.path());
    // No artifacts published to project store

    mur_list_in(&home, project.path(), &[])
        .success()
        .stdout(predicate::str::contains("No artifacts found."));
}

// ── Tests: --all ─────────────────────────────────────────────────────────────

/// `--all` names each row's store in a `STORE` column, before the full artifact name.
#[test]
fn list_all_shows_store_column_with_both_stores() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    create_project_manifest(project.path());

    publish_to_project(
        project.path(),
        artifact_meta("local/proj-tool", "1.0.0", RuntimeType::Wasm),
    );
    publish_to_global(
        &home,
        artifact_meta("ana/global-tool", "2.0.0", RuntimeType::Wasm),
    );

    let output = mur_list_in(&home, project.path(), &["--all"])
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(output).unwrap();
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());

    let header = lines.next().unwrap();
    assert!(header.starts_with("STORE  "), "{text}");
    assert_eq!(
        header.split_whitespace().take(3).collect::<Vec<_>>(),
        ["STORE", "NAME", "VERSION"],
        "{text}"
    );
    assert!(!header.contains("SCOPE"), "{text}");

    let rows: Vec<Vec<&str>> = lines
        .map(|line| line.split_whitespace().take(3).collect())
        .collect();
    assert_eq!(
        rows,
        [
            ["project", "local/proj-tool", "1.0.0"],
            ["global", "ana/global-tool", "2.0.0"]
        ],
        "{text}"
    );
}

#[test]
fn list_all_project_appears_before_global() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    create_project_manifest(project.path());

    publish_to_project(
        project.path(),
        artifact_meta("local/proj-tool", "1.0.0", RuntimeType::Wasm),
    );
    publish_to_global(
        &home,
        artifact_meta("local/global-tool", "2.0.0", RuntimeType::Wasm),
    );

    let output = mur_list_in(&home, project.path(), &["--all"])
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(output).unwrap();

    let proj_pos = text.find("local/proj-tool").unwrap();
    let global_pos = text.find("local/global-tool").unwrap();
    assert!(
        proj_pos < global_pos,
        "expected project artifact before global artifact"
    );
}

#[test]
fn list_all_conflicts_with_global_flag() {
    let home = tempfile::tempdir().unwrap();
    mur_list(&home, &["--all", "-g"]).failure();
}

// ── Tests: --json ─────────────────────────────────────────────────────────────

#[test]
fn list_json_tells_declared_from_installed() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("murmur.yaml"),
        "name: test-capsule\n\
         version: 0.1.0\n\
         artifacts:\n\
         \x20 - name: local/alpha\n\
         \x20   version: 1.0.0\n\
         \x20   runtime: tool\n\
         \x20   capabilities:\n\
         \x20     network:\n\
         \x20       allow: [\"https://operator.example\"]\n\
         \x20 - name: local/charlie\n\
         \x20   version: 3.0.0\n\
         \x20   runtime: hook\n",
    )
    .unwrap();
    let store = project_registry_root(project.path());
    crate::common::publish_to_store(
        &store,
        "local/alpha",
        "1.0.0",
        "tool",
        "description: Alpha does things.\n\
         capabilities:\n\
         \x20 network:\n\
         \x20   allow: [\"https://alpha.example\"]\n\
         \x20 state: {}\n",
        None,
    );
    crate::common::publish_to_store(
        &store,
        "local/bravo",
        "2.0.0",
        "tool",
        "description: Bravo.\ncapabilities: []\n",
        None,
    );

    let output = mur_list_in(&home, project.path(), &["--json"])
        .success()
        .get_output()
        .stdout
        .clone();
    let listing: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let text = String::from_utf8(output).unwrap();
    let first_row = &text[..text.find('}').unwrap()];
    let key_positions: Vec<usize> = [
        "name",
        "version",
        "runtime",
        "store",
        "installed",
        "declared",
        "source",
        "description",
        "declared_capabilities",
    ]
    .iter()
    .map(|key| first_row.find(&format!("\"{key}\":")).unwrap())
    .collect();
    assert!(key_positions.is_sorted(), "{text}");

    let row = |name: &str, version: &str, runtime: &str, store: serde_json::Value| {
        serde_json::json!({
            "name": name,
            "version": version,
            "runtime": runtime,
            "store": store,
        })
    };
    let mut alpha = row("local/alpha", "1.0.0", "tool", "project".into());
    let mut bravo = row("local/bravo", "2.0.0", "tool", "project".into());
    let mut charlie = row("local/charlie", "3.0.0", "hook", serde_json::Value::Null);
    for (row, installed, declared, description, capabilities) in [
        (
            &mut alpha,
            true,
            true,
            serde_json::json!("Alpha does things."),
            serde_json::json!({"network": {"allow": ["https://alpha.example"]}, "state": {}}),
        ),
        (
            &mut bravo,
            true,
            false,
            serde_json::json!("Bravo."),
            serde_json::Value::Null,
        ),
        (
            &mut charlie,
            false,
            true,
            serde_json::Value::Null,
            serde_json::Value::Null,
        ),
    ] {
        let object = row.as_object_mut().unwrap();
        object.insert("installed".into(), installed.into());
        object.insert("declared".into(), declared.into());
        object.insert("source".into(), serde_json::Value::Null);
        object.insert("description".into(), description);
        object.insert("declared_capabilities".into(), capabilities);
    }
    assert_eq!(
        listing,
        serde_json::json!({ "artifacts": [alpha, bravo, charlie] })
    );
}
