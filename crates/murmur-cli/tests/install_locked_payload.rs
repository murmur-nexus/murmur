//! A manifest `mur install` whose `murmur.lock` entry records where its payload was downloaded
//! asks the source for that asset alone, and every payload a project install receives from a
//! source is also kept in the global store, so the next project pinning the same version under the
//! same HOME asks for nothing.
//!
//! GitHub is the loopback `MockGitHub` reached through `MUR_GITHUB_API_BASE`, with no token in
//! reach; each project gets its own scratch HOME unless a test shares one on purpose.

use crate::common;

use std::{fs, path::Path, time::Duration};

use assert_cmd::Command;
use common::github_release::{publish_dir, wasm_tool_zip, MockGitHub};
use murmur_artifact::{read_lockfile, sha256_hex, LockedDownload};
use tempfile::TempDir;

/// The `ana` scope's source when no config entry names one.
const REPO: &str = "ana/murmur-artifacts";
const OWNER: u64 = 4242;
const TAG: &str = "v1";
const VERSION: &str = "0.2.0";
const TOOLS: [&str; 2] = ["tool-alpha", "tool-beta"];

/// A scratch `HOME` whose config allows the `ana` scope, with empty stores.
fn scratch_home() -> TempDir {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir_all(home.path().join(".murmur")).unwrap();
    fs::write(
        home.path().join(".murmur/config.yaml"),
        "registry:\n  scopes:\n    allow: [murmur, ana]\n",
    )
    .unwrap();
    home
}

/// `mur <args>` in `cwd` under `home`, against `stub`, with no GitHub token in reach.
fn mur(home: &Path, cwd: &Path, stub: &MockGitHub, args: &[&str]) -> Command {
    let mut command = Command::cargo_bin("mur").unwrap();
    command
        .env("HOME", home)
        .env("MUR_GITHUB_API_BASE", &stub.api_base)
        .env_remove("GITHUB_TOKEN")
        .env_remove("MURMUR_ROOST_URL")
        .current_dir(cwd)
        .timeout(Duration::from_secs(180))
        .args(args);
    command
}

/// The stub publishing every tool of [`TOOLS`] at [`VERSION`] in release [`TAG`] of [`REPO`].
fn published() -> (MockGitHub, TempDir) {
    let staging = tempfile::tempdir().unwrap();
    for tool in TOOLS {
        wasm_tool_zip(staging.path(), tool, VERSION);
    }
    let stub = MockGitHub::start();
    stub.repository(REPO, OWNER);
    publish_dir(&stub, REPO, TAG, staging.path());
    (stub, staging)
}

fn file_of(tool: &str) -> String {
    format!("{tool}-{VERSION}.mur.zip")
}

fn declare(dir: &Path, tools: &[&str]) {
    let mut manifest = "name: locked-payload-project\nversion: 0.0.1\nartifacts:\n".to_string();
    for tool in tools {
        manifest.push_str(&format!(
            "  - name: ana/{tool}\n    version: {VERSION}\n    runtime: tool\n"
        ));
    }
    fs::write(dir.join("murmur.yaml"), manifest).unwrap();
}

/// A new project holding copies of `from`'s `murmur.yaml` and `murmur.lock`.
fn copied_project(from: &Path) -> TempDir {
    let project = tempfile::tempdir().unwrap();
    for file in ["murmur.yaml", "murmur.lock"] {
        fs::copy(from.join(file), project.path().join(file)).unwrap();
    }
    project
}

/// Where a store rooted at `root` (a project, or a HOME's `.murmur`) keeps `ana/<tool>`.
fn stored(root: &Path, tool: &str) -> std::path::PathBuf {
    root.join(".murmur/artifacts/ana")
        .join(tool)
        .join(VERSION)
        .join(file_of(tool))
}

fn sorted(mut paths: Vec<String>) -> Vec<String> {
    paths.sort();
    paths
}

fn run_ok(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A lock written by one install sends a second project, under a fresh HOME, to the two payload
/// assets alone, and leaves its lock as it was; a third project under that HOME copies both from
/// the global store the second one filled.
#[test]
fn a_locked_install_fetches_only_the_payloads_and_the_next_project_none() {
    let (stub, _staging) = published();
    let first_home = scratch_home();
    let first = tempfile::tempdir().unwrap();
    declare(first.path(), &TOOLS);
    run_ok(&mut mur(
        first_home.path(),
        first.path(),
        &stub,
        &["install", "--no-precompile"],
    ));

    let lock = read_lockfile(&first.path().join("murmur.lock")).unwrap();
    let payload_paths: Vec<String> = TOOLS
        .iter()
        .map(|tool| stub.asset_path(REPO, TAG, &file_of(tool)))
        .collect();
    for (tool, path) in TOOLS.iter().zip(&payload_paths) {
        let asset_id = path.rsplit('/').next().unwrap().parse().unwrap();
        assert_eq!(
            lock.artifact_for(&format!("ana/{tool}")).unwrap().download,
            Some(LockedDownload {
                source: format!("github:{REPO}"),
                release: TAG.to_string(),
                file: file_of(tool),
                asset_id,
                attestation_asset_id: None,
            })
        );
    }

    let home = scratch_home();
    let second = copied_project(first.path());
    stub.clear_requests();
    run_ok(&mut mur(
        home.path(),
        second.path(),
        &stub,
        &["install", "--no-precompile"],
    ));
    assert_eq!(sorted(stub.paths()), sorted(payload_paths));
    assert_eq!(
        fs::read(second.path().join("murmur.lock")).unwrap(),
        fs::read(first.path().join("murmur.lock")).unwrap()
    );
    for tool in TOOLS {
        assert!(
            stored(home.path(), tool).exists(),
            "{tool} not kept globally"
        );
    }

    let third = copied_project(first.path());
    stub.clear_requests();
    run_ok(&mut mur(
        home.path(),
        third.path(),
        &stub,
        &["install", "--no-precompile"],
    ));
    assert_eq!(stub.paths(), Vec::<String>::new());
    for tool in TOOLS {
        assert!(stored(third.path(), tool).exists(), "{tool} not copied");
    }
}

/// Bytes the recorded asset serves that are not the pinned ones are refused with `E-REG-005`
/// after the one payload request, and neither store nor the lock changes.
#[test]
fn a_locked_payload_with_other_bytes_is_refused_and_nothing_is_stored() {
    let (stub, _staging) = published();
    let tool = TOOLS[0];
    let first = tempfile::tempdir().unwrap();
    declare(first.path(), &[tool]);
    let first_home = scratch_home();
    run_ok(&mut mur(
        first_home.path(),
        first.path(),
        &stub,
        &["install", "--no-precompile"],
    ));

    let project = copied_project(first.path());
    let lock_path = project.path().join("murmur.lock");
    let pinned = read_lockfile(&lock_path)
        .unwrap()
        .artifact_for(&format!("ana/{tool}"))
        .unwrap()
        .sha256
        .any
        .clone();
    let tampered = fs::read_to_string(&lock_path)
        .unwrap()
        .replace(&pinned, &"ab".repeat(32));
    fs::write(&lock_path, &tampered).unwrap();

    let home = scratch_home();
    stub.clear_requests();
    let output = mur(
        home.path(),
        project.path(),
        &stub,
        &["install", "--no-precompile"],
    )
    .output()
    .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("error[E-REG-005]"), "{stderr}");
    assert_eq!(
        stub.paths(),
        vec![stub.asset_path(REPO, TAG, &file_of(tool))]
    );
    assert!(!stored(project.path(), tool).exists());
    assert!(!stored(home.path(), tool).exists());
    assert_eq!(fs::read_to_string(&lock_path).unwrap(), tampered);
}

/// An entry with no recorded download is installed by the full lookup, and gains the location
/// and a copy in the global store.
#[test]
fn a_lock_without_a_download_is_looked_up_and_gains_one() {
    let (stub, staging) = published();
    let tool = TOOLS[0];
    let sha256 = sha256_hex(&fs::read(staging.path().join(file_of(tool))).unwrap());
    let project = tempfile::tempdir().unwrap();
    declare(project.path(), &[tool]);
    fs::write(
        project.path().join("murmur.lock"),
        format!(
            "lock_version: 3\nartifacts:\n- name: ana/{tool}\n  resolved_version: {VERSION}\n  \
             sha256:\n    any: {sha256}\n  origin: operator\n"
        ),
    )
    .unwrap();

    let home = scratch_home();
    run_ok(&mut mur(
        home.path(),
        project.path(),
        &stub,
        &["install", "--no-precompile"],
    ));
    let paths = stub.paths();
    for asked in [
        format!("/repos/{REPO}"),
        format!("/repos/{REPO}/releases/latest"),
        stub.asset_path(REPO, TAG, "artifacts-index.json"),
    ] {
        assert!(paths.contains(&asked), "{asked} not in {paths:?}");
    }
    let lock = read_lockfile(&project.path().join("murmur.lock")).unwrap();
    let download = lock
        .artifact_for(&format!("ana/{tool}"))
        .unwrap()
        .download
        .clone();
    assert_eq!(download.map(|download| download.file), Some(file_of(tool)));
    assert!(stored(home.path(), tool).exists());
}
