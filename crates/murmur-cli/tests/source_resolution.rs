//! How `mur install` finds an artifact: the one source of its scope, through the
//! `artifacts-index.json` on that source's latest release, matched by exact name and version, and
//! tied to the GitHub account that owns the scope.
//!
//! GitHub is a loopback stub reached through `MUR_GITHUB_API_BASE`; the `mur` binary, the stores,
//! the lock and `mur index` are real.

use crate::common;

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use assert_cmd::Command;
use capsule_runtime::SERVED_WIT_PACKAGES;
use common::github_release::{
    mur_index, publish_dir, release_assets, wasm_tool_zip, write_zip, MockGitHub,
};
use murmur_artifact::{read_lockfile, sha256_hex};
use serde_json::json;
use tempfile::TempDir;

const ANA: &str = "ana/artifacts";
const ANA_CONFIG: &str =
    "registry:\n  scopes:\n    allow: [murmur, ana]\n  sources:\n    - repo: ana/artifacts\n";
const DEFAULT_REPO: &str = "murmur-nexus/murmur-artifacts";
const MURMUR_OWNER_ID: u64 = 190_196_424;

/// `mur` under `home`, run from `cwd`, against `stub`, with no GitHub token in reach.
fn mur(home: &Path, cwd: &Path, stub: &MockGitHub) -> Command {
    let mut command = Command::cargo_bin("mur").unwrap();
    command
        .env("HOME", home)
        .env("MUR_GITHUB_API_BASE", &stub.api_base)
        .env_remove("GITHUB_TOKEN")
        .current_dir(cwd)
        .timeout(Duration::from_secs(120));
    command
}

/// `mur install --no-precompile <args>`.
fn install(home: &Path, cwd: &Path, stub: &MockGitHub, args: &[&str]) -> Command {
    let mut command = mur(home, cwd, stub);
    command.args(["install", "--no-precompile"]).args(args);
    command
}

fn write_config(dir: &Path, config: &str) -> PathBuf {
    let murmur = dir.join(".murmur");
    fs::create_dir_all(&murmur).unwrap();
    let path = murmur.join("config.yaml");
    fs::write(&path, config).unwrap();
    path
}

fn write_project(dir: &Path, artifacts: &[(&str, &str)]) {
    let mut manifest = "name: resolution-project\nversion: 0.0.1\nartifacts:\n".to_string();
    for (name, version) in artifacts {
        manifest.push_str(&format!(
            "  - name: {name}\n    version: {version}\n    runtime: tool\n"
        ));
    }
    if artifacts.is_empty() {
        manifest.push_str("  []\n");
    }
    fs::write(dir.join("murmur.yaml"), manifest).unwrap();
}

/// Every file under `dir`, relative to it.
fn files_under(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.push(path.strip_prefix(root).unwrap().display().to_string());
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn global_store(home: &Path) -> PathBuf {
    home.join(".murmur").join("artifacts")
}

fn stderr_of(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&assert.get_output().stderr).into_owned()
}

fn stdout_of(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&assert.get_output().stdout).into_owned()
}

/// Run `command`, expecting it refused with `code`: a non-zero exit, `error[<code>]` on stderr,
/// and nothing new in `stores`. Returns stderr.
fn refused(mut command: Command, code: &str, stores: &[&Path]) -> String {
    let before: Vec<Vec<String>> = stores.iter().map(|store| files_under(store)).collect();
    let assert = command.assert().failure();
    let stderr = stderr_of(&assert);
    assert!(
        stderr.contains(&format!("error[{code}]")),
        "expected {code}:\n{stderr}\n{}",
        stdout_of(&assert)
    );
    for (store, before) in stores.iter().zip(before) {
        assert_eq!(files_under(store), before, "{} changed", store.display());
    }
    stderr
}

fn assert_contains(text: &str, needles: &[&str]) {
    for needle in needles {
        assert!(text.contains(needle), "{needle:?} missing from:\n{text}");
    }
}

/// `ana/artifacts`, owner 1111:
/// - `v1` holds `tool-git-0.9.0.mur.zip`;
/// - `v2` (latest) lists `tool-git-validate-2.0.0`, `tool-git-validate-1.0.0`, `tool-git-1.0.0`
///   and an index merged over v1's, so `0.9.0` is kept with `release: v1`.
///
/// Returns the staging directory holding every fixture file.
fn ana_artifacts(stub: &MockGitHub) -> TempDir {
    let staging = tempfile::tempdir().unwrap();
    let v1 = staging.path().join("v1");
    let v2 = staging.path().join("v2");
    fs::create_dir_all(&v1).unwrap();
    fs::create_dir_all(&v2).unwrap();
    wasm_tool_zip(&v1, "tool-git", "0.9.0");
    for (name, version) in [
        ("tool-git-validate", "2.0.0"),
        ("tool-git-validate", "1.0.0"),
        ("tool-git", "1.0.0"),
    ] {
        wasm_tool_zip(&v2, name, version);
    }
    let v1_index = mur_index(&v1, ANA, "v1", None);
    let v1_index_path = staging.path().join("v1-index.json");
    fs::write(&v1_index_path, &v1_index).unwrap();
    let v2_index = mur_index(&v2, ANA, "v2", Some(&v1_index_path));

    stub.repository(ANA, 1111);
    let mut v1_assets = release_assets(&v1);
    v1_assets.push(("artifacts-index.json".to_string(), v1_index));
    stub.release(ANA, "v1", v1_assets);
    let file = |name: &str| (name.to_string(), fs::read(v2.join(name)).unwrap());
    stub.release(
        ANA,
        "v2",
        vec![
            file("tool-git-validate-2.0.0.mur.zip"),
            file("tool-git-validate-1.0.0.mur.zip"),
            file("tool-git-1.0.0.mur.zip"),
            ("artifacts-index.json".to_string(), v2_index),
        ],
    );
    staging
}

fn stored(home: &Path, full: &str, version: &str, file: &str) -> Vec<u8> {
    fs::read(global_store(home).join(full).join(version).join(file)).unwrap()
}

// ─── exact names ─────────────────────────────────────────────────────────────

#[test]
fn a_name_resolves_to_exactly_its_own_file() {
    let stub = MockGitHub::start();
    let staging = ana_artifacts(&stub);
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    write_config(home.path(), ANA_CONFIG);

    let assert = install(
        home.path(),
        cwd.path(),
        &stub,
        &["-g", "ana/tool-git@1.0.0"],
    )
    .assert()
    .success();
    assert_contains(
        &stdout_of(&assert),
        &["Installed ana/tool-git@1.0.0 from github:ana/artifacts"],
    );
    assert_eq!(
        stored(
            home.path(),
            "ana/tool-git",
            "1.0.0",
            "tool-git-1.0.0.mur.zip"
        ),
        fs::read(staging.path().join("v2/tool-git-1.0.0.mur.zip")).unwrap()
    );
    assert_eq!(
        stub.paths(),
        [
            "/repos/ana/artifacts".to_string(),
            "/repos/ana/artifacts/releases/latest".to_string(),
            stub.asset_path(ANA, "v2", "artifacts-index.json"),
            stub.asset_path(ANA, "v2", "tool-git-1.0.0.mur.zip"),
        ]
    );

    stub.clear_requests();
    install(
        home.path(),
        cwd.path(),
        &stub,
        &["-g", "ana/tool-git-validate@1.0.0"],
    )
    .assert()
    .success();
    assert_eq!(
        stored(
            home.path(),
            "ana/tool-git-validate",
            "1.0.0",
            "tool-git-validate-1.0.0.mur.zip"
        ),
        fs::read(staging.path().join("v2/tool-git-validate-1.0.0.mur.zip")).unwrap()
    );

    // No version: the newest that fits, and never a validate file.
    let fresh = tempfile::tempdir().unwrap();
    write_config(fresh.path(), ANA_CONFIG);
    stub.clear_requests();
    let assert = install(fresh.path(), cwd.path(), &stub, &["-g", "ana/tool-git"])
        .assert()
        .success();
    assert_contains(&stdout_of(&assert), &["Installed ana/tool-git@1.0.0"]);
    let validate_paths = [
        stub.asset_path(ANA, "v2", "tool-git-validate-2.0.0.mur.zip"),
        stub.asset_path(ANA, "v2", "tool-git-validate-1.0.0.mur.zip"),
    ];
    assert!(
        stub.paths().iter().all(|p| !validate_paths.contains(p)),
        "{:?}",
        stub.paths()
    );
    assert_eq!(
        files_under(&global_store(fresh.path()).join("ana")),
        [
            "tool-git/1.0.0/tool-git-1.0.0.meta.json",
            "tool-git/1.0.0/tool-git-1.0.0.mur.zip",
            "tool-git/1.0.0/tool-git-1.0.0.sha256",
        ]
    );

    // A version on an older release is fetched from that release.
    stub.clear_requests();
    install(
        home.path(),
        cwd.path(),
        &stub,
        &["-g", "ana/tool-git@0.9.0"],
    )
    .assert()
    .success();
    assert!(stub
        .paths()
        .contains(&"/repos/ana/artifacts/releases/tags/v1".to_string()));
    assert_eq!(
        stored(
            home.path(),
            "ana/tool-git",
            "0.9.0",
            "tool-git-0.9.0.mur.zip"
        ),
        fs::read(staging.path().join("v1/tool-git-0.9.0.mur.zip")).unwrap()
    );
}

#[test]
fn a_version_or_name_the_index_does_not_list_is_refused() {
    let stub = MockGitHub::start();
    let _staging = ana_artifacts(&stub);
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    write_config(home.path(), ANA_CONFIG);
    let store = global_store(home.path());

    let stderr = refused(
        install(
            home.path(),
            cwd.path(),
            &stub,
            &["-g", "ana/tool-git@2.0.0"],
        ),
        "E-REG-001",
        &[&store],
    );
    assert_contains(
        &stderr,
        &["ana/tool-git@2.0.0", "github:ana/artifacts", "1.0.0, 0.9.0"],
    );

    let stderr = refused(
        install(home.path(), cwd.path(), &stub, &["-g", "ana/tool-gi@1.0.0"]),
        "E-REG-001",
        &[&store],
    );
    assert_contains(&stderr, &["ana/tool-gi@1.0.0", "lists no ana/tool-gi"]);
    assert!(!stub.downloaded_a_payload(), "{:?}", stub.paths());
}

// ─── a source that claims another scope ─────────────────────────────────────

#[test]
fn an_index_claiming_another_scope_is_refused() {
    let stub = MockGitHub::start();
    let staging = tempfile::tempdir().unwrap();
    wasm_tool_zip(staging.path(), "tool-git", "1.0.0");

    // ana/claims-bob publishes an index built for bob/x.
    stub.repository("ana/claims-bob", 1111);
    let mut assets = release_assets(staging.path());
    assets.push((
        "artifacts-index.json".to_string(),
        mur_index(staging.path(), "bob/x", "v1", None),
    ));
    stub.release("ana/claims-bob", "v1", assets);

    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    write_config(
        home.path(),
        "registry:\n  scopes:\n    allow: [ana]\n  sources:\n    - repo: ana/claims-bob\n",
    );
    let stderr = refused(
        install(
            home.path(),
            cwd.path(),
            &stub,
            &["-g", "ana/tool-git@1.0.0"],
        ),
        "E-REG-009",
        &[&global_store(home.path())],
    );
    assert_contains(
        &stderr,
        &[
            "github:ana/claims-bob publishes an index listing scope 'bob'",
            "serves scope 'ana'",
        ],
    );
    assert!(!stub.downloaded_a_payload(), "{:?}", stub.paths());

    // murmur-nexus/other publishes an index for the murmur scope.
    stub.repository("murmur-nexus/other", MURMUR_OWNER_ID);
    let mut assets = release_assets(staging.path());
    assets.push((
        "artifacts-index.json".to_string(),
        mur_index(staging.path(), DEFAULT_REPO, "v1", None),
    ));
    stub.release("murmur-nexus/other", "v1", assets);
    write_config(
        home.path(),
        "registry:\n  scopes:\n    allow: [murmur-nexus]\n  sources:\n    - repo: murmur-nexus/other\n",
    );
    let stderr = refused(
        install(
            home.path(),
            cwd.path(),
            &stub,
            &["-g", "murmur-nexus/tool-git@1.0.0"],
        ),
        "E-REG-009",
        &[&global_store(home.path())],
    );
    assert_contains(
        &stderr,
        &[
            "scope 'murmur'",
            "murmur-nexus/murmur-artifacts",
            "scope 'murmur-nexus'",
        ],
    );
    assert!(!stub.downloaded_a_payload(), "{:?}", stub.paths());
}

// ─── owner identity ─────────────────────────────────────────────────────────

fn meta_owner_id(store: &Path, full: &str, version: &str, stem: &str) -> Option<u64> {
    let raw = fs::read_to_string(
        store
            .join(full)
            .join(version)
            .join(format!("{stem}.meta.json")),
    )
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
    value["meta"]["owner_id"].as_u64()
}

#[test]
fn an_owner_other_than_the_lock_records_is_refused() {
    let stub = MockGitHub::start();
    let _staging = ana_artifacts(&stub);
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    write_config(home.path(), ANA_CONFIG);
    write_project(
        project.path(),
        &[
            ("ana/tool-git", "1.0.0"),
            ("ana/tool-git-validate", "1.0.0"),
        ],
    );
    let project_store = project.path().join(".murmur").join("artifacts");

    install(home.path(), project.path(), &stub, &[])
        .assert()
        .success();
    let lock_path = project.path().join("murmur.lock");
    let lock = read_lockfile(&lock_path).unwrap();
    for name in ["ana/tool-git", "ana/tool-git-validate"] {
        assert_eq!(
            lock.artifact_for(name).unwrap().owner_id,
            Some(1111),
            "{name}"
        );
    }
    assert_eq!(
        meta_owner_id(&project_store, "ana/tool-git", "1.0.0", "tool-git-1.0.0"),
        Some(1111)
    );
    assert_eq!(
        meta_owner_id(
            &project_store,
            "ana/tool-git-validate",
            "1.0.0",
            "tool-git-validate-1.0.0"
        ),
        Some(1111)
    );

    // The account was renamed and its name registered again.
    stub.set_owner_id(ANA, 2222);
    write_project(
        project.path(),
        &[
            ("ana/tool-git", "0.9.0"),
            ("ana/tool-git-validate", "1.0.0"),
        ],
    );
    let lock_before = fs::read(&lock_path).unwrap();
    stub.clear_requests();
    let stderr = refused(
        install(home.path(), project.path(), &stub, &[]),
        "E-REG-010",
        &[&project_store, &global_store(home.path())],
    );
    assert_contains(
        &stderr,
        &[
            "scope 'ana'",
            "github:ana/artifacts",
            "owner id 1111 (entry ana/tool-git)",
            "account id 2222",
            "renamed",
            "delete the 'ana' entries from murmur.lock",
        ],
    );
    assert_eq!(fs::read(&lock_path).unwrap(), lock_before);
    assert!(!stub.downloaded_a_payload(), "{:?}", stub.paths());

    // The global store holds ana/tool-git@0.9.0 from the new owner; a project install served from
    // it is refused without a request.
    install(
        home.path(),
        project.path(),
        &stub,
        &["-g", "ana/tool-git@0.9.0"],
    )
    .assert()
    .success();
    assert_eq!(
        meta_owner_id(
            &global_store(home.path()),
            "ana/tool-git",
            "0.9.0",
            "tool-git-0.9.0"
        ),
        Some(2222)
    );
    stub.clear_requests();
    let stderr = refused(
        install(home.path(), project.path(), &stub, &["ana/tool-git@0.9.0"]),
        "E-REG-010",
        &[&project_store],
    );
    assert_contains(
        &stderr,
        &[
            "ana/tool-git@0.9.0 in the global store",
            "account id 2222",
            "owner id 1111",
        ],
    );
    let stderr = refused(
        install(home.path(), project.path(), &stub, &[]),
        "E-REG-010",
        &[&project_store],
    );
    assert_contains(&stderr, &["in the global store"]);
    assert_eq!(fs::read(&lock_path).unwrap(), lock_before);
    assert!(stub.paths().is_empty(), "{:?}", stub.paths());
}

/// The default source, `murmur-nexus/murmur-artifacts`, holding `tool-x@0.1.0` on release
/// `v0.25.0` with a `mur index` index, owned by `owner_id`.
fn default_source(stub: &MockGitHub, owner_id: u64) -> TempDir {
    let staging = tempfile::tempdir().unwrap();
    wasm_tool_zip(staging.path(), "tool-x", "0.1.0");
    stub.repository(DEFAULT_REPO, owner_id);
    publish_dir(stub, DEFAULT_REPO, "v0.25.0", staging.path());
    staging
}

#[test]
fn the_murmur_scope_refuses_any_owner_but_its_own() {
    let stub = MockGitHub::start();
    let _staging = default_source(&stub, 1);
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();

    let stderr = refused(
        install(
            home.path(),
            cwd.path(),
            &stub,
            &["-g", "murmur/tool-x@0.1.0"],
        ),
        "E-REG-010",
        &[&global_store(home.path())],
    );
    assert_contains(&stderr, &["190196424", "owner id 1"]);
    assert_eq!(
        stub.paths(),
        ["/repos/murmur-nexus/murmur-artifacts".to_string()]
    );
}

// ─── newest fitting ──────────────────────────────────────────────────────────

/// `murmur:tool/run` at the version this mur serves.
fn served_tool_run() -> String {
    let (package, version) = SERVED_WIT_PACKAGES
        .iter()
        .find(|(package, _)| *package == "murmur:tool")
        .unwrap();
    format!("{package}/run@{version}")
}

/// One version of a hand-written index: `(version, imports, [(file, bytes)])`. The first file is
/// the version's payload.
type HandVersion<'a> = (&'a str, Vec<String>, Vec<(String, Vec<u8>)>);

/// Publish a hand-written index of `scope` on release `tag` of `repo`, with the real SHA-256 of
/// every payload, and every file as an asset.
fn publish_hand_index(
    stub: &MockGitHub,
    repo: &str,
    scope: &str,
    tag: &str,
    artifacts: Vec<(&str, Vec<HandVersion<'_>>)>,
) {
    let mut assets = Vec::new();
    let mut listed = Vec::new();
    for (name, versions) in artifacts {
        let mut versions_json = Vec::new();
        for (version, imports, files) in versions {
            versions_json.push(json!({
                "version": version,
                "release": tag,
                "sha256": sha256_hex(&files[0].1),
                "exports": [],
                "imports": imports,
            }));
            assets.extend(files);
        }
        let mut artifact = json!({
            "scope": scope,
            "name": name,
            "kind": "tool",
            "description": "",
            "tags": ["tool"],
            "previous_versions": versions_json[1..],
        });
        for (key, value) in versions_json[0].as_object().unwrap() {
            artifact[key] = value.clone();
        }
        listed.push(artifact);
    }
    let index = json!({ "schema": 1, "artifacts": listed });
    assets.push((
        "artifacts-index.json".to_string(),
        serde_json::to_vec_pretty(&index).unwrap(),
    ));
    stub.release(repo, tag, assets);
}

fn zip_of(dir: &Path, name: &str, version: &str) -> Vec<u8> {
    fs::read(wasm_tool_zip(dir, name, version)).unwrap()
}

#[test]
fn an_unversioned_reference_installs_the_newest_version_that_fits() {
    let stub = MockGitHub::start();
    let staging = tempfile::tempdir().unwrap();
    let dir = staging.path();
    let served = served_tool_run();
    let unserved = "murmur:tool/run@9.9.9".to_string();
    stub.repository("ana/fits", 1111);
    publish_hand_index(
        &stub,
        "ana/fits",
        "ana",
        "v1",
        vec![
            (
                "tool-none",
                vec![(
                    "1.0.0",
                    vec![unserved.clone()],
                    vec![(
                        "tool-none-1.0.0.mur.zip".to_string(),
                        zip_of(dir, "tool-none", "1.0.0"),
                    )],
                )],
            ),
            (
                "tool-x",
                vec![
                    (
                        "0.3.0",
                        vec![unserved],
                        vec![(
                            "tool-x-0.3.0.mur.zip".to_string(),
                            zip_of(dir, "tool-x", "0.3.0"),
                        )],
                    ),
                    (
                        "0.1.1",
                        vec![served.clone()],
                        vec![(
                            "tool-x-0.1.1.mur.zip".to_string(),
                            zip_of(dir, "tool-x", "0.1.1"),
                        )],
                    ),
                    (
                        "0.1.0",
                        vec![served],
                        vec![(
                            "tool-x-0.1.0.mur.zip".to_string(),
                            zip_of(dir, "tool-x", "0.1.0"),
                        )],
                    ),
                ],
            ),
        ],
    );

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    write_config(
        home.path(),
        "registry:\n  scopes:\n    allow: [ana]\n  sources:\n    - repo: ana/fits\n",
    );
    write_project(project.path(), &[]);

    let assert = install(home.path(), project.path(), &stub, &["ana/tool-x"])
        .assert()
        .success();
    assert_contains(
        &stdout_of(&assert),
        &["Installed ana/tool-x@0.1.1 from github:ana/fits"],
    );
    let lock = read_lockfile(&project.path().join("murmur.lock")).unwrap();
    let entry = lock.artifact_for("ana/tool-x").unwrap();
    assert_eq!(entry.resolved_version, "0.1.1");
    assert_eq!(entry.owner_id, Some(1111));

    let stderr = refused(
        install(home.path(), project.path(), &stub, &["-g", "ana/tool-none"]),
        "E-REG-001",
        &[&global_store(home.path())],
    );
    let (package, version) = SERVED_WIT_PACKAGES
        .iter()
        .find(|(package, _)| *package == "murmur:tool")
        .unwrap();
    assert_contains(
        &stderr,
        &[
            "no version of ana/tool-none in github:ana/fits fits WIT level 9, the level this mur \
             serves",
            &format!(
                "ana/tool-none: 1.0.0 needs murmur:tool/run@9.9.9, this mur serves \
                 {package}@{version}"
            ),
            "hint: https://docs.murmur.nexus/reference/wit-levels/ lists which mur release serves \
             which WIT level",
        ],
    );
    assert!(!stderr.contains("without the fit check"), "{stderr}");

    // An explicit version is held to the same level.
    stub.clear_requests();
    let stderr = refused(
        install(
            home.path(),
            project.path(),
            &stub,
            &["-g", "ana/tool-x@0.3.0"],
        ),
        "E-WIT-LEVEL-001",
        &[&global_store(home.path())],
    );
    assert_contains(
        &stderr,
        &["'ana/tool-x@0.3.0'", "mur install ana/tool-x@0.1.1"],
    );
    assert!(!stub.downloaded_a_payload(), "{:?}", stub.paths());

    for reserved in ["latest", "stable", "edge"] {
        stub.clear_requests();
        let stderr = refused(
            install(
                home.path(),
                project.path(),
                &stub,
                &["-g", &format!("ana/tool-x@{reserved}")],
            ),
            "E-REG-004",
            &[&global_store(home.path())],
        );
        assert_contains(&stderr, &["omit the version", "mur install ana/tool-x"]);
        assert!(stub.paths().is_empty(), "{:?}", stub.paths());
    }
}

/// `ana/artifacts` listing `ana/tool-x` at 1.0.0, which fits, and 2.0.0, which names
/// `murmur:tool/run@9.9.9`, a version the served level does not have.
fn two_tool_x_versions(stub: &MockGitHub) {
    let staging = tempfile::tempdir().unwrap();
    let dir = staging.path();
    stub.repository(ANA, 1111);
    publish_hand_index(
        stub,
        ANA,
        "ana",
        "v1",
        vec![(
            "tool-x",
            vec![
                (
                    "2.0.0",
                    vec!["murmur:tool/run@9.9.9".to_string()],
                    vec![(
                        "tool-x-2.0.0.mur.zip".to_string(),
                        zip_of(dir, "tool-x", "2.0.0"),
                    )],
                ),
                (
                    "1.0.0",
                    vec![served_tool_run()],
                    vec![(
                        "tool-x-1.0.0.mur.zip".to_string(),
                        zip_of(dir, "tool-x", "1.0.0"),
                    )],
                ),
            ],
        )],
    );
}

/// `ana/tool-x@2.0.0` exporting `murmur:tool/run@9.9.9`, stored in `store` as a `mur` with no
/// install fit check stored it.
fn seed_unfitting_tool_x(store: &Path) {
    let staging = tempfile::tempdir().unwrap();
    let file = staging.path().join("tool-x-2.0.0.mur.zip");
    let component = wat::parse_str(
        r#"(component (instance $i) (export "murmur:tool/run@9.9.9" (instance $i)))"#,
    )
    .unwrap();
    write_zip(
        &file,
        "name: tool-x\nversion: 2.0.0\nruntime: tool\n",
        &[("tool.wasm", &component)],
    );
    let meta = murmur_artifact::ArtifactMeta {
        name: murmur_artifact::ArtifactName::parse("ana/tool-x").unwrap(),
        version: "2.0.0".to_string(),
        runtime: murmur_artifact::RuntimeType::Wasm,
        artifact_runtime: "tool".to_string(),
        description: None,
        tags: Vec::new(),
        wit_contracts: None,
        owner_id: Some(1111),
        built_at_level: None,
    };
    murmur_artifact::Registry::publish(
        &murmur_artifact::LocalRegistry::new(store),
        meta,
        &fs::read(&file).unwrap(),
    )
    .unwrap();
}

/// The refusal every non-fitting install gives: the artifact and its interface, the served level,
/// and the newest version the index lists that fits.
fn assert_does_not_fit(stderr: &str) {
    assert_contains(
        stderr,
        &[
            "error[E-WIT-LEVEL-001]: artifact 'ana/tool-x@2.0.0' does not fit WIT level 9, the \
             level this mur serves: ",
            "murmur:tool/run@9.9.9",
            "hint: ana/tool-x@1.0.0 is the newest version in github:ana/artifacts's index that \
             fits level 9; pin it in murmur.yaml and run `mur install`, or run `mur install \
             ana/tool-x@1.0.0`",
        ],
    );
}

#[test]
fn an_explicit_version_that_does_not_fit_is_refused_before_anything_is_fetched() {
    let stub = MockGitHub::start();
    two_tool_x_versions(&stub);
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    write_config(home.path(), ANA_CONFIG);
    let global = global_store(home.path());

    // From the source by name: the index is read, no payload is.
    let args = &["-g", "ana/tool-x@2.0.0"][..];
    {
        stub.clear_requests();
        let stderr = refused(
            install(home.path(), cwd.path(), &stub, args),
            "E-WIT-LEVEL-001",
            &[&global],
        );
        assert_does_not_fit(&stderr);
        // An index records no direction, so the clause claims none.
        assert_contains(&stderr, &["it names murmur:tool/run@9.9.9"]);
        assert!(!stub.downloaded_a_payload(), "{args:?}: {:?}", stub.paths());
        assert!(!global.exists(), "{args:?} created the global store");
    }

    // A project pinning 2.0.0: nothing fetched, no lock, no project store.
    let project = tempfile::tempdir().unwrap();
    write_project(project.path(), &[("ana/tool-x", "2.0.0")]);
    stub.clear_requests();
    let stderr = refused(
        install(home.path(), project.path(), &stub, &[]),
        "E-WIT-LEVEL-001",
        &[&global],
    );
    assert_does_not_fit(&stderr);
    assert!(!stub.downloaded_a_payload(), "{:?}", stub.paths());
    assert!(!project.path().join(".murmur").exists());
    assert!(!project.path().join("murmur.lock").exists());

    // The global store already holding 2.0.0, for `-g` and for the project's pin.
    seed_unfitting_tool_x(&global);
    for (cwd, args) in [
        (cwd.path(), &["-g", "ana/tool-x@2.0.0"][..]),
        (project.path(), &[][..]),
    ] {
        stub.clear_requests();
        let stderr = refused(
            install(home.path(), cwd, &stub, args),
            "E-WIT-LEVEL-001",
            &[&global],
        );
        assert_does_not_fit(&stderr);
        // A stored payload's component says which way it names the interface.
        assert_contains(&stderr, &["it exports murmur:tool/run@9.9.9"]);
        assert!(!stub.downloaded_a_payload(), "{args:?}: {:?}", stub.paths());
    }
    assert!(!project.path().join(".murmur").exists());
    assert!(!project.path().join("murmur.lock").exists());

    // The project store holding it.
    seed_unfitting_tool_x(&project.path().join(".murmur/artifacts"));
    let project_store = project.path().join(".murmur/artifacts");
    let stderr = refused(
        install(home.path(), project.path(), &stub, &[]),
        "E-WIT-LEVEL-001",
        &[&global, &project_store],
    );
    assert_does_not_fit(&stderr);
    assert!(!project.path().join("murmur.lock").exists());

    // The version that fits installs.
    let assert = install(home.path(), cwd.path(), &stub, &["-g", "ana/tool-x@1.0.0"])
        .assert()
        .success();
    assert_contains(
        &stdout_of(&assert),
        &["Installed ana/tool-x@1.0.0 from github:ana/artifacts"],
    );
}

// ─── digests and packed identity ────────────────────────────────────────────

#[test]
fn a_payload_other_than_the_index_describes_is_refused() {
    let stub = MockGitHub::start();
    let staging = tempfile::tempdir().unwrap();
    let dir = staging.path();
    stub.repository(ANA, 1111);
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    write_config(home.path(), ANA_CONFIG);
    let store = global_store(home.path());

    // A wrong digest in an index `mur index` wrote.
    let good = dir.join("good");
    fs::create_dir_all(&good).unwrap();
    wasm_tool_zip(&good, "tool-git", "1.0.0");
    let real = sha256_hex(&fs::read(good.join("tool-git-1.0.0.mur.zip")).unwrap());
    let wrong = "f".repeat(64);
    let index = String::from_utf8(mur_index(&good, ANA, "v1", None))
        .unwrap()
        .replace(&real, &wrong);
    let mut assets = release_assets(&good);
    assets.push(("artifacts-index.json".to_string(), index.into_bytes()));
    stub.release(ANA, "v1", assets);
    let stderr = refused(
        install(
            home.path(),
            cwd.path(),
            &stub,
            &["-g", "ana/tool-git@1.0.0"],
        ),
        "E-REG-002",
        &[&store],
    );
    assert_contains(&stderr, &["tool-git-1.0.0.mur.zip", &real, &wrong]);

    // A file packing another version than the index lists it under.
    let mislabelled = dir.join("mislabelled.mur.zip");
    write_zip(
        &mislabelled,
        "name: tool-git\nversion: 1.0.1\nruntime: tool\n",
        &[("tool.wasm", b"\0asm\x01\0\0\0")],
    );
    publish_hand_index(
        &stub,
        ANA,
        "ana",
        "v2",
        vec![(
            "tool-git",
            vec![(
                "1.0.0",
                Vec::new(),
                vec![(
                    "tool-git-1.0.0.mur.zip".to_string(),
                    fs::read(&mislabelled).unwrap(),
                )],
            )],
        )],
    );
    let stderr = refused(
        install(
            home.path(),
            cwd.path(),
            &stub,
            &["-g", "ana/tool-git@1.0.0"],
        ),
        "E-REG-002",
        &[&store],
    );
    assert_contains(&stderr, &["packs version '1.0.1'", "ana/tool-git@1.0.0"]);

    // A file packing another name.
    write_zip(
        &mislabelled,
        "name: tool-other\nversion: 1.0.0\nruntime: tool\n",
        &[("tool.wasm", b"\0asm\x01\0\0\0")],
    );
    publish_hand_index(
        &stub,
        ANA,
        "ana",
        "v3",
        vec![(
            "tool-git",
            vec![(
                "1.0.0",
                Vec::new(),
                vec![(
                    "tool-git-1.0.0.mur.zip".to_string(),
                    fs::read(&mislabelled).unwrap(),
                )],
            )],
        )],
    );
    let stderr = refused(
        install(
            home.path(),
            cwd.path(),
            &stub,
            &["-g", "ana/tool-git@1.0.0"],
        ),
        "E-REG-002",
        &[&store],
    );
    assert_contains(&stderr, &["declares name 'tool-other'"]);
}

// ─── no config ───────────────────────────────────────────────────────────────

#[test]
fn the_murmur_scope_is_served_with_no_config_file() {
    let stub = MockGitHub::start();
    let _staging = default_source(&stub, MURMUR_OWNER_ID);
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    install(
        home.path(),
        project.path(),
        &stub,
        &["-g", "murmur/tool-x@0.1.0"],
    )
    .assert()
    .success();
    assert!(global_store(home.path())
        .join("murmur/tool-x/0.1.0/tool-x-0.1.0.mur.zip")
        .exists());

    let other_home = tempfile::tempdir().unwrap();
    write_project(project.path(), &[("murmur/tool-x", "0.1.0")]);
    install(other_home.path(), project.path(), &stub, &[])
        .assert()
        .success();
    let lock = read_lockfile(&project.path().join("murmur.lock")).unwrap();
    assert_eq!(
        lock.artifact_for("murmur/tool-x").unwrap().owner_id,
        Some(MURMUR_OWNER_ID)
    );
    for home in [home.path(), other_home.path()] {
        assert!(!home.join(".murmur/config.yaml").exists());
    }
    assert!(!project.path().join(".murmur/config.yaml").exists());
}

#[test]
fn an_empty_source_list_leaves_other_scopes_to_their_murmur_artifacts_repository() {
    let stub = MockGitHub::start();
    let _staging = default_source(&stub, MURMUR_OWNER_ID);
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    common::write_scopes_config(home.path(), &["murmur", "ana"]);

    install(
        home.path(),
        cwd.path(),
        &stub,
        &["-g", "murmur/tool-x@0.1.0"],
    )
    .assert()
    .success();

    stub.clear_requests();
    let stderr = refused(
        install(home.path(), cwd.path(), &stub, &["-g", "ana/tool-x@1.0.0"]),
        "E-REG-001",
        &[&global_store(home.path())],
    );
    assert_contains(
        &stderr,
        &["could not resolve ana/tool-x@1.0.0: github:ana/murmur-artifacts has no such repository"],
    );
    assert_eq!(stub.paths(), ["/repos/ana/murmur-artifacts"]);

    stub.clear_requests();
    common::write_scopes_config(home.path(), &["*"]);
    let stderr = refused(
        install(home.path(), cwd.path(), &stub, &["-g", "core/tool-x@1.0.0"]),
        "E-REG-001",
        &[&global_store(home.path())],
    );
    assert_contains(&stderr, &["'core'"]);
    assert!(!stderr.contains("local/"), "{stderr}");
    assert!(stub.paths().is_empty(), "{:?}", stub.paths());
}

#[test]
fn a_murmur_artifacts_entry_lends_the_built_in_source_its_token() {
    let stub = MockGitHub::start();
    let _staging = default_source(&stub, MURMUR_OWNER_ID);
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    write_config(
        home.path(),
        "registry:\n  sources:\n    - repo: murmur-nexus/murmur-artifacts\n      token: ${MY_TOKEN}\n",
    );

    install(
        home.path(),
        cwd.path(),
        &stub,
        &["-g", "murmur/tool-x@0.1.0"],
    )
    .env("MY_TOKEN", "abc")
    .assert()
    .success();
    let requests = stub.requests();
    assert_eq!(requests.len(), 4, "{requests:?}");
    assert!(
        requests
            .iter()
            .all(|r| r.authorization.as_deref() == Some("Bearer abc")),
        "{requests:?}"
    );
}

// ─── config refusals ─────────────────────────────────────────────────────────

#[test]
fn every_removed_config_form_is_refused_naming_the_file() {
    let stub = MockGitHub::start();
    let cwd = tempfile::tempdir().unwrap();
    let reserved = common::RESERVED_SCOPES.map(|scope| {
        (
            format!("registry:\n  sources:\n    - repo: {scope}/x\n"),
            format!("reserved scope '{scope}'"),
        )
    });
    let reserved = reserved
        .each_ref()
        .map(|(config, needle)| (config.as_str(), [needle.as_str()]));
    let reserved = reserved
        .iter()
        .map(|(config, needles)| (*config, needles.as_slice()));
    for (config, needles) in reserved.chain([
        (
            "registry:\n  default: official\n",
            &["sets registry.default"][..],
        ),
        (
            "registry:\n  sources:\n    - name: official\n      repo: ana/a\n",
            &["registry.sources[0] sets name:"][..],
        ),
        (
            "registry:\n  sources:\n    - type: github\n      repo: ana/a\n",
            &["registry.sources[0] sets type:"][..],
        ),
        (
            "registry:\n  sources:\n    - url: https://example.com\n      repo: ana/a\n",
            &["registry.sources[0] sets url:"][..],
        ),
        (
            "registry:\n  sources:\n    - token: abc\n",
            &["registry.sources[0] names no repo"][..],
        ),
        (
            "registry:\n  sources:\n    - repo: ana\n",
            &["registry.sources[0] repo 'ana'"][..],
        ),
        (
            "registry:\n  sources:\n    - repo: ana/x/y\n",
            &["registry.sources[0] repo 'ana/x/y'"][..],
        ),
        (
            "registry:\n  sources:\n    - repo: ana/a\n    - repo: Ana/b\n",
            &[
                "registry.sources[0] (ana/a)",
                "registry.sources[1] (Ana/b)",
                "scope 'ana'",
                "keep one of them",
            ][..],
        ),
    ]) {
        let home = tempfile::tempdir().unwrap();
        let path = write_config(home.path(), config);
        stub.clear_requests();
        let stderr = refused(
            install(
                home.path(),
                cwd.path(),
                &stub,
                &["-g", "ana/tool-git@1.0.0"],
            ),
            "E-CFG-003",
            &[&global_store(home.path())],
        );
        assert_contains(&stderr, &[&path.display().to_string(), "hint: "]);
        assert_contains(&stderr, needles);
        if !needles[0].contains("reserved") && !needles[0].contains("[0] (ana/a)") {
            assert_contains(&stderr, &["- repo: <owner>/<repo>", "token:"]);
        }
        assert!(stub.paths().is_empty(), "{config}: {:?}", stub.paths());
    }
}

#[test]
fn a_project_source_replaces_the_global_one_for_its_scope() {
    let stub = MockGitHub::start();
    let staging = tempfile::tempdir().unwrap();
    wasm_tool_zip(staging.path(), "tool-git", "1.0.0");
    stub.repository("ana/b", 1111);
    publish_dir(&stub, "ana/b", "v1", staging.path());

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    write_config(
        home.path(),
        "registry:\n  scopes:\n    allow: [ana]\n  sources:\n    - repo: ana/a\n",
    );
    write_config(project.path(), "registry:\n  sources:\n    - repo: ana/b\n");

    let assert = install(
        home.path(),
        project.path(),
        &stub,
        &["-g", "ana/tool-git@1.0.0"],
    )
    .assert()
    .success();
    assert_contains(
        &stdout_of(&assert),
        &["Installed ana/tool-git@1.0.0 from github:ana/b"],
    );
    assert!(
        stub.paths()
            .iter()
            .all(|path| !path.starts_with("/repos/ana/a")),
        "{:?}",
        stub.paths()
    );
}

#[test]
fn config_set_refuses_the_removed_default_key() {
    let stub = MockGitHub::start();
    let home = tempfile::tempdir().unwrap();
    let assert = mur(home.path(), home.path(), &stub)
        .args(["config", "set", "-g", "registry.default", "official"])
        .assert()
        .failure();
    let stderr = stderr_of(&assert);
    assert_contains(&stderr, &["error[E-CFG-002]", "supported keys: "]);
    let hint = stderr.lines().find(|l| l.contains("hint:")).unwrap();
    assert!(!hint.contains("registry.default"), "{hint}");
}

// ─── no schema 2 index ───────────────────────────────────────────────────────

#[test]
fn a_source_without_a_usable_index_is_refused() {
    let stub = MockGitHub::start();
    let staging = tempfile::tempdir().unwrap();
    wasm_tool_zip(staging.path(), "tool-git", "1.0.0");
    stub.repository(ANA, 1111);
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    write_config(home.path(), ANA_CONFIG);
    let store = global_store(home.path());

    stub.release(ANA, "v2", release_assets(staging.path()));
    let stderr = refused(
        install(
            home.path(),
            cwd.path(),
            &stub,
            &["-g", "ana/tool-git@1.0.0"],
        ),
        "E-IDX-002",
        &[&store],
    );
    assert_contains(
        &stderr,
        &[
            "github:ana/artifacts publishes no artifacts-index.json on its latest release v2",
            "mur index <dir> --repo ana/artifacts --release v2",
            "uploads artifacts-index.json to release v2",
        ],
    );

    let mut assets = release_assets(staging.path());
    assets.push((
        "artifacts-index.json".to_string(),
        br#"{"schema_version":2,"scope":"ana","artifacts":[]}"#.to_vec(),
    ));
    stub.release(ANA, "v3", assets);
    let stderr = refused(
        install(
            home.path(),
            cwd.path(),
            &stub,
            &["-g", "ana/tool-git@1.0.0"],
        ),
        "E-IDX-002",
        &[&store],
    );
    assert_contains(
        &stderr,
        &[
            "github:ana/artifacts release v3 is a schema_version 2 index",
            "its publisher regenerates it with `mur index",
        ],
    );

    let index = String::from_utf8(mur_index(staging.path(), ANA, "v4", None)).unwrap();
    let mut value: serde_json::Value = serde_json::from_str(&index).unwrap();
    value["artifacts"][0]
        .as_object_mut()
        .unwrap()
        .remove("sha256");
    let mut assets = release_assets(staging.path());
    assets.push((
        "artifacts-index.json".to_string(),
        serde_json::to_vec(&value).unwrap(),
    ));
    stub.release(ANA, "v4", assets);
    let stderr = refused(
        install(
            home.path(),
            cwd.path(),
            &stub,
            &["-g", "ana/tool-git@1.0.0"],
        ),
        "E-IDX-002",
        &[&store],
    );
    assert_contains(
        &stderr,
        &["github:ana/artifacts release v4", "sha256", "--release v4"],
    );
    assert!(!stub.downloaded_a_payload(), "{:?}", stub.paths());
}

// ─── the github: form ────────────────────────────────────────────────────────

#[test]
fn a_github_release_install_records_and_checks_the_owner() {
    let stub = MockGitHub::start();
    let _staging = ana_artifacts(&stub);
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    write_project(project.path(), &[]);
    common::write_scopes_config(home.path(), &["ana"]);

    install(
        home.path(),
        project.path(),
        &stub,
        &["github:ana/artifacts@v2"],
    )
    .assert()
    .success();
    let lock_path = project.path().join("murmur.lock");
    let lock = read_lockfile(&lock_path).unwrap();
    let names: Vec<&str> = lock.artifacts.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["ana/tool-git-validate", "ana/tool-git"]);
    assert!(lock.artifacts.iter().all(|e| e.owner_id == Some(1111)));
    let project_store = project.path().join(".murmur").join("artifacts");
    assert!(project_store
        .join("ana/tool-git/1.0.0/tool-git-1.0.0.mur.zip")
        .exists());

    stub.set_owner_id(ANA, 2222);
    stub.clear_requests();
    let lock_before = fs::read(&lock_path).unwrap();
    let stderr = refused(
        install(
            home.path(),
            project.path(),
            &stub,
            &["github:ana/artifacts@v2"],
        ),
        "E-REG-010",
        &[&project_store],
    );
    assert_contains(&stderr, &["1111", "2222"]);
    assert_eq!(fs::read(&lock_path).unwrap(), lock_before);
    assert_eq!(stub.paths(), ["/repos/ana/artifacts".to_string()]);

    stub.clear_requests();
    refused(
        install(
            home.path(),
            project.path(),
            &stub,
            &["-g", "github:murmur/x@v1"],
        ),
        "E-REG-007",
        &[&global_store(home.path())],
    );
    assert!(stub.paths().is_empty(), "{:?}", stub.paths());
}

// ─── the lock follows the manifest ───────────────────────────────────────────

/// `ana/artifacts` listing `ana/tool-x` at 1.0.0 and 1.1.0, both of which fit.
fn two_fitting_tool_x_versions(stub: &MockGitHub) {
    let staging = tempfile::tempdir().unwrap();
    let dir = staging.path();
    stub.repository(ANA, 1111);
    let version = |version: &'static str| -> HandVersion<'static> {
        (
            version,
            vec![served_tool_run()],
            vec![(
                format!("tool-x-{version}.mur.zip"),
                zip_of(dir, "tool-x", version),
            )],
        )
    };
    publish_hand_index(
        stub,
        ANA,
        "ana",
        "v1",
        vec![("tool-x", vec![version("1.1.0"), version("1.0.0")])],
    );
}

/// A source-served artifact follows a manifest version change into `murmur.lock`, while the
/// version the lock pins, served with other bytes than it pins, is refused before anything is
/// stored — on the manifest install and on a named install alike.
#[test]
fn a_source_served_version_change_re_pins_but_new_bytes_for_the_pinned_version_are_refused() {
    let stub = MockGitHub::start();
    two_fitting_tool_x_versions(&stub);
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    write_config(home.path(), ANA_CONFIG);
    write_project(project.path(), &[("ana/tool-x", "1.0.0")]);
    install(home.path(), project.path(), &stub, &[])
        .assert()
        .success();
    let lock_path = project.path().join("murmur.lock");
    let project_store = project.path().join(".murmur/artifacts");

    // (a) The manifest moves to 1.1.0, and the lock with it.
    write_project(project.path(), &[("ana/tool-x", "1.1.0")]);
    let assert = install(home.path(), project.path(), &stub, &[])
        .assert()
        .success();
    let stdout = stdout_of(&assert);
    assert_eq!(
        stdout
            .matches("Updated murmur.lock: ana/tool-x 1.0.0 \u{2192} 1.1.0")
            .count(),
        1,
        "{stdout}"
    );
    let served = fs::read(project_store.join("ana/tool-x/1.1.0/tool-x-1.1.0.mur.zip")).unwrap();
    let lock = read_lockfile(&lock_path).unwrap();
    let entry = lock.artifact_for("ana/tool-x").unwrap();
    assert_eq!(entry.resolved_version, "1.1.0");
    assert_eq!(entry.sha256.any, sha256_hex(&served));
    assert_eq!(entry.owner_id, Some(1111));
    assert!(global_store(home.path())
        .join("ana/tool-x/1.1.0/tool-x-1.1.0.mur.zip")
        .exists());

    // (b) The pinned version's hash no longer matches what the source serves. Neither store holds
    // the version, so the source is asked.
    let mut lock = read_lockfile(&lock_path).unwrap();
    lock.artifacts
        .iter_mut()
        .find(|entry| entry.name == "ana/tool-x")
        .unwrap()
        .sha256 = murmur_artifact::LockedSha256::any("a-completely-different-hash");
    murmur_artifact::write_lockfile_atomic(&lock_path, &lock).unwrap();
    let lock_bytes = fs::read(&lock_path).unwrap();
    fs::remove_dir_all(&project_store).unwrap();
    fs::remove_dir_all(global_store(home.path()).join("ana/tool-x")).unwrap();

    let assert = install(home.path(), project.path(), &stub, &[])
        .assert()
        .failure();
    let stdout = stdout_of(&assert);
    assert_contains(
        &stderr_of(&assert),
        &[
            "error[E-REG-005]:",
            "murmur.lock conflict for 'ana/tool-x'",
            "a-completely-different-hash",
        ],
    );
    assert!(!stdout.contains("Updated murmur.lock"), "{stdout}");
    assert_eq!(fs::read(&lock_path).unwrap(), lock_bytes);
    assert!(!project_store.join("ana/tool-x/1.1.0").exists());

    // (c) A named install of that version is refused the same way.
    let stderr = refused(
        install(home.path(), project.path(), &stub, &["ana/tool-x@1.1.0"]),
        "E-REG-005",
        &[&project_store, &global_store(home.path())],
    );
    assert_contains(&stderr, &["murmur.lock conflict for 'ana/tool-x'"]);
    assert_eq!(fs::read(&lock_path).unwrap(), lock_bytes);
    assert!(!project_store.join("ana/tool-x/1.1.0").exists());
}

// ─── registry.scopes.allow ───────────────────────────────────────────────────

/// With no config file only the `murmur` scope is fetched from: any other is refused before a
/// request, and the hint names the command that allows it, except for a reserved scope, which
/// nothing can allow.
#[test]
fn with_no_config_file_only_the_murmur_scope_is_fetched_from() {
    let stub = MockGitHub::start();
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();

    let stderr = refused(
        install(home.path(), cwd.path(), &stub, &["-g", "ana/tool-x@1.0.0"]),
        "E-REG-018",
        &[&global_store(home.path())],
    );
    assert_contains(
        &stderr,
        &[
            "ana/tool-x@1.0.0 cannot be fetched: the scope 'ana' is not allowed, because no \
             config file sets registry.scopes.allow, so only the murmur scope is allowed",
            "`mur config set -g registry.scopes.allow murmur,ana`",
        ],
    );
    assert!(stub.paths().is_empty(), "{:?}", stub.paths());

    let stderr = refused(
        install(home.path(), cwd.path(), &stub, &["-g", "core/tool-x@1.0.0"]),
        "E-REG-001",
        &[&global_store(home.path())],
    );
    assert_contains(&stderr, &["'core'"]);
    assert!(!stderr.contains("mur config set"), "{stderr}");
    assert!(stub.paths().is_empty(), "{:?}", stub.paths());
}

/// A `registry.sources` entry says where a scope comes from, not that it may be fetched from.
#[test]
fn a_configured_source_does_not_allow_its_scope() {
    let stub = MockGitHub::start();
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    write_config(
        home.path(),
        "registry:\n  sources:\n    - repo: ana/artifacts\n",
    );

    let stderr = refused(
        install(home.path(), cwd.path(), &stub, &["-g", "ana/tool-git"]),
        "E-REG-018",
        &[&global_store(home.path())],
    );
    assert_contains(
        &stderr,
        &["ana/tool-git cannot be fetched: the scope 'ana' is not allowed"],
    );
    assert!(stub.paths().is_empty(), "{:?}", stub.paths());
}

/// A `github:` reference installs in its owner's scope, so the owner's scope is the one checked.
#[test]
fn a_github_release_install_is_held_to_its_owners_scope() {
    let stub = MockGitHub::start();
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let config = write_config(home.path(), "registry:\n  scopes:\n    allow: [murmur]\n");

    let stderr = refused(
        install(
            home.path(),
            cwd.path(),
            &stub,
            &["-g", "github:ana/artifacts@v1"],
        ),
        "E-REG-018",
        &[&global_store(home.path())],
    );
    assert_contains(
        &stderr,
        &[
            &format!(
                "github:ana/artifacts@v1 cannot be fetched: the scope 'ana' is not allowed, \
                 because {} allows only murmur",
                config.display()
            ),
            "`mur config set -g registry.scopes.allow ana,murmur`",
        ],
    );
    assert!(stub.paths().is_empty(), "{:?}", stub.paths());
}

/// A project file narrows the global list: it refuses a scope the global file allows, and a
/// scope only it lists has no effect and is named in a warning.
#[test]
fn a_project_file_narrows_the_global_list_and_never_widens_it() {
    let stub = MockGitHub::start();
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    write_config(
        home.path(),
        "registry:\n  scopes:\n    allow: [murmur, ana]\n",
    );
    let project_config = write_config(
        project.path(),
        "registry:\n  scopes:\n    allow: [murmur, bob]\n",
    );

    let stderr = refused(
        install(
            home.path(),
            project.path(),
            &stub,
            &["-g", "ana/tool-x@1.0.0"],
        ),
        "E-REG-018",
        &[&global_store(home.path())],
    );
    assert_contains(
        &stderr,
        &[
            &format!(
                "the scope 'ana' is not allowed, because {} allows only bob, murmur",
                project_config.display()
            ),
            &format!(
                "warning: {} allows the scope 'bob' in registry.scopes.allow, which the files \
                 above it do not, so it has no effect",
                project_config.display()
            ),
        ],
    );
    let stderr = refused(
        install(
            home.path(),
            project.path(),
            &stub,
            &["-g", "bob/tool-x@1.0.0"],
        ),
        "E-REG-018",
        &[&global_store(home.path())],
    );
    assert_contains(&stderr, &["the scope 'bob' is not allowed, because"]);
    assert!(stub.paths().is_empty(), "{:?}", stub.paths());
}

/// The administrator's file is a ceiling over a user's `*`, and holds nothing but the list.
#[test]
fn the_system_file_is_a_ceiling_over_every_user_list() {
    let stub = MockGitHub::start();
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let etc = tempfile::tempdir().unwrap();
    let system = etc.path().join("config.yaml");
    fs::write(&system, "registry:\n  scopes:\n    allow: [murmur]\n").unwrap();
    write_config(home.path(), "registry:\n  scopes:\n    allow: ['*']\n");

    let mut command = install(home.path(), cwd.path(), &stub, &["-g", "ana/tool-x@1.0.0"]);
    command.env("MURMUR_DEBUG_SYSTEM_CONFIG", &system);
    let stderr = refused(command, "E-REG-018", &[&global_store(home.path())]);
    assert_contains(
        &stderr,
        &[
            &format!(
                "the scope 'ana' is not allowed, because {} allows only murmur",
                system.display()
            ),
            "this host's administrator sets registry.scopes.allow",
        ],
    );
    assert!(stub.paths().is_empty(), "{:?}", stub.paths());

    fs::write(
        &system,
        "registry:\n  scopes:\n    allow: [murmur]\n  index_url: https://example.com\n",
    )
    .unwrap();
    let mut command = install(home.path(), cwd.path(), &stub, &["-g", "ana/tool-x@1.0.0"]);
    command.env("MURMUR_DEBUG_SYSTEM_CONFIG", &system);
    let stderr = refused(command, "E-CFG-003", &[&global_store(home.path())]);
    assert_contains(&stderr, &[&format!("{} cannot be used", system.display())]);
}

/// `mur install` refuses a project whose manifest declares a refused scope before any payload is
/// downloaded, even for the artifacts it would have been allowed to fetch.
#[test]
fn a_manifest_install_refuses_a_disallowed_scope_before_any_download() {
    let stub = MockGitHub::start();
    let _staging = default_source(&stub, MURMUR_OWNER_ID);
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    write_project(
        project.path(),
        &[("murmur/tool-x", "0.1.0"), ("ana/tool-git", "1.0.0")],
    );

    let stderr = refused(
        install(home.path(), project.path(), &stub, &[]),
        "E-REG-018",
        &[&global_store(home.path()), &project.path().join(".murmur")],
    );
    assert_contains(
        &stderr,
        &["ana/tool-git@1.0.0 cannot be fetched: the scope 'ana' is not allowed"],
    );
    assert!(!stub.downloaded_a_payload(), "{:?}", stub.paths());
}

/// `mur config scopes` prints the scopes allowed, then each file read and what it sets.
#[test]
fn config_scopes_names_the_allowed_scopes_and_each_file() {
    let stub = MockGitHub::start();
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let etc = tempfile::tempdir().unwrap();
    let system = etc.path().join("config.yaml");
    let global = write_config(
        home.path(),
        "registry:\n  scopes:\n    allow: [murmur, ana]\n",
    );
    let project_config = write_config(project.path(), "registry:\n  scopes:\n    allow: [ana]\n");

    let assert = mur(home.path(), project.path(), &stub)
        .env("MURMUR_DEBUG_SYSTEM_CONFIG", &system)
        .args(["config", "scopes"])
        .assert()
        .success();
    let stdout = stdout_of(&assert);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 4, "{stdout}");
    assert_eq!(lines[0], "Allowed scopes: ana");
    for (line, (role, path, sets)) in lines[1..].iter().zip([
        ("system", &system, "no file"),
        ("global", &global, "ana, murmur"),
        ("project", &project_config, "ana"),
    ]) {
        assert!(
            line.trim_start().starts_with(role)
                && line.contains(&path.display().to_string())
                && line.ends_with(&format!("  {sets}")),
            "{line}"
        );
    }
    assert!(stub.paths().is_empty(), "{:?}", stub.paths());
}
