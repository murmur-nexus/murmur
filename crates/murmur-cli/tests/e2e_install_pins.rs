//! Installing a capsule package also installs every artifact its packed `murmur.yaml` pins, each
//! held to `registry.scopes.allow` before anything of the capsule is stored; `mur install` with no
//! argument in a formation folder installs every roster member and its pins into that folder's
//! store, which is the project root of everything run in or below it.
//!
//! GitHub is the loopback `MockGitHub` reached through `MUR_GITHUB_API_BASE`, with no token in
//! reach; the model is a `ScriptedServer`.

use crate::common;

use std::{
    fs,
    path::{Path, PathBuf},
    process::Output,
    time::Duration,
};

use assert_cmd::Command;
use common::github_release::{publish_dir, wasm_tool_zip, write_zip, MockGitHub};
use common::ScriptedServer;
use serde_json::{json, Value};
use tempfile::TempDir;

const REPO: &str = "ana/murmur-artifacts";
const OWNER: u64 = 4242;
const TAG: &str = "v1";
const CAPSULE: &str = "ana/helper-capsule";
const DRIVER: &str = "ana/driver-anthropic";
const TOOL: &str = "ana/counter-tool";
const VERSION: &str = "0.1.0";
const UNREACHABLE: &str = "http://127.0.0.1:9";

/// A scratch `HOME` whose config allows the `murmur` and `ana` scopes, with empty stores.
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
fn mur(home: &Path, cwd: &Path, stub: &MockGitHub, args: &[&str]) -> Output {
    Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home)
        .env("MUR_GITHUB_API_BASE", &stub.api_base)
        .env_remove("GITHUB_TOKEN")
        .env_remove("MURMUR_ROOST_URL")
        .current_dir(cwd)
        .timeout(Duration::from_secs(300))
        .args(args)
        .output()
        .unwrap()
}

fn assert_exit(output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A static agent capsule package `dir/<name>-<version>.mur.zip`, its driver `driver` pointed at
/// `endpoint`, pinning `driver` and every one of `tools`.
fn capsule_zip(
    dir: &Path,
    name: &str,
    version: &str,
    driver: &str,
    tools: &[&str],
    endpoint: &str,
) -> PathBuf {
    let bare = murmur_artifact::tool_name_of(name);
    let mut manifest = format!(
        "name: {bare}\nversion: {version}\nruntime: capsule\nexecution: static\nartifacts:\n  \
         - name: {driver}\n    version: {VERSION}\n    runtime: driver\n    gateway:\n      \
         endpoint: {endpoint}\n      api_key: test-key\n"
    );
    for tool in tools {
        let (tool, tool_version) = tool.split_once('@').unwrap_or((tool, VERSION));
        manifest.push_str(&format!(
            "  - name: {tool}\n    version: {tool_version}\n    runtime: tool\n"
        ));
    }
    manifest.push_str(&format!(
        "capabilities:\n  network:\n    allow:\n      - {endpoint}\ninference:\n  transport: http\n  \
         model: test-model\n  driver:\n    artifact: {driver}\n"
    ));
    let path = dir.join(format!("{bare}-{version}.mur.zip"));
    write_zip(&path, &manifest, &[]);
    path
}

/// The stub publishing, in release [`TAG`] of [`REPO`], the fixture driver as [`DRIVER`], the
/// counter tool as [`TOOL`] and [`CAPSULE`] pinning both plus `extra_pins`, its driver pointed at
/// `endpoint`.
fn published(endpoint: &str, extra_pins: &[&str]) -> (MockGitHub, TempDir) {
    let staging = tempfile::tempdir().unwrap();
    common::create_driver_artifact(
        staging.path(),
        DRIVER,
        VERSION,
        &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
    );
    common::create_tool_artifact(
        staging.path(),
        TOOL,
        VERSION,
        &common::fixture_path("counter-tool/tool/counter-tool.wasm"),
    );
    let mut tools = vec![TOOL];
    tools.extend_from_slice(extra_pins);
    capsule_zip(staging.path(), CAPSULE, VERSION, DRIVER, &tools, endpoint);
    let stub = MockGitHub::start();
    stub.repository(REPO, OWNER);
    publish_dir(&stub, REPO, TAG, staging.path());
    (stub, staging)
}

/// Where a store under `root` (a project, or a HOME) keeps `name@version`.
fn stored(root: &Path, name: &str, version: &str) -> PathBuf {
    let (scope, bare) = name.split_once('/').unwrap();
    root.join(".murmur/artifacts")
        .join(scope)
        .join(bare)
        .join(version)
        .join(format!("{bare}-{version}.mur.zip"))
}

/// The `installed[]` of an `install --json` report, as `[name, version, pinned_by]` triples.
fn installed(report: &Value) -> Vec<Value> {
    report["installed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| json!([entry["name"], entry["version"], entry["pinned_by"]]))
        .collect()
}

fn one_turn() -> String {
    json!({
        "id": "msg_1",
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": [{"type": "text", "text": "hello"}],
        "stop_reason": "end_turn",
        "stop_sequence": Value::Null,
        "usage": {"input_tokens": 1, "output_tokens": 1}
    })
    .to_string()
}

/// One global install of a published capsule brings its driver and its tool, so the capsule runs
/// at once and its model request lists the tool; installing it again downloads nothing.
#[test]
fn ns_one_install_then_run_works_for_a_capsule_with_a_driver_and_a_tool() {
    let server = ScriptedServer::start(vec![one_turn()]);
    let (stub, _staging) = published(&server.endpoint, &[]);
    let home = scratch_home();
    let workdir = tempfile::tempdir().unwrap();
    let capsule = format!("{CAPSULE}@{VERSION}");

    let output = mur(
        home.path(),
        workdir.path(),
        &stub,
        &["install", "-g", &capsule, "--json"],
    );
    assert_exit(&output, 0);
    let report = common::json_document(&output);
    assert_eq!(
        installed(&report),
        vec![
            json!([CAPSULE, VERSION, null]),
            json!([DRIVER, VERSION, capsule]),
            json!([TOOL, VERSION, capsule]),
        ],
        "{report:#}"
    );
    assert_eq!(report["failed"], json!([]), "{report:#}");

    stub.clear_requests();
    let output = mur(
        home.path(),
        workdir.path(),
        &stub,
        &["install", "-g", &capsule, "--json"],
    );
    assert_exit(&output, 0);
    assert!(!stub.downloaded_a_payload(), "{:?}", stub.paths());

    let output = mur(
        home.path(),
        workdir.path(),
        &stub,
        &[
            "run",
            "--capsule",
            CAPSULE,
            "--capsule-version",
            VERSION,
            "--workdir",
            workdir.path().to_str().unwrap(),
            "--no-env-file",
            "--task",
            "Say hello.",
            "--json",
        ],
    );
    assert_exit(&output, 0);
    let requests = server.requests();
    assert!(!requests.is_empty(), "the provider received no request");
    let tools = requests[0]["tools"].to_string();
    assert!(tools.contains("counter"), "{tools}");
}

/// A capsule pinning a tool from a scope the config refuses is refused whole, naming the pin and
/// the capsule; nothing of it is stored and the refused scope is never asked.
#[test]
fn a_pin_whose_scope_is_refused_refuses_its_capsule_and_names_both() {
    let pin = "zed/tool-x@1.0.0";
    let (stub, _staging) = published(UNREACHABLE, &[pin]);
    let home = scratch_home();
    let capsule = format!("{CAPSULE}@{VERSION}");

    let output = mur(
        home.path(),
        home.path(),
        &stub,
        &["install", "-g", &capsule, "--json"],
    );
    assert_exit(&output, 1);
    let report = common::json_document(&output);
    assert_eq!(report["installed"], json!([]), "{report:#}");
    let failed = report["failed"].as_array().unwrap();
    assert_eq!(failed.len(), 1, "{report:#}");
    assert_eq!(failed[0]["code"], "E-REG-018", "{report:#}");
    assert_eq!(failed[0]["subject"], pin, "{report:#}");
    assert_eq!(failed[0]["pinned_by"], capsule.as_str(), "{report:#}");
    let message = failed[0]["message"].as_str().unwrap();
    assert!(
        message.contains(pin) && message.contains(&capsule),
        "{message}"
    );

    for (name, version) in [(CAPSULE, VERSION), (DRIVER, VERSION), (TOOL, VERSION)] {
        assert!(!stored(home.path(), name, version).exists(), "{name}");
    }
    assert!(!home.path().join(".murmur/artifacts/zed").exists());
    let paths = stub.paths();
    assert!(!paths.iter().any(|path| path.contains("zed/")), "{paths:?}");
}

/// In a formation folder below a parent project, `mur install` fills the formation folder's own
/// store with every member and every pin, writing no lock; a named install there uses that folder
/// too, and `mur doctor` admits every member.
#[test]
fn install_in_a_roster_folder_fills_that_folder_with_every_member_and_its_pins() {
    let (stub, staging) = published(UNREACHABLE, &[]);
    let home = scratch_home();
    let helper = capsule_zip(
        staging.path(),
        "local/helper",
        "1.0.0",
        DRIVER,
        &[],
        UNREACHABLE,
    );
    let output = mur(
        home.path(),
        home.path(),
        &stub,
        &["publish", helper.to_str().unwrap()],
    );
    assert_exit(&output, 0);

    let parent = tempfile::tempdir().unwrap();
    fs::write(
        parent.path().join("murmur.yaml"),
        "name: parent\nversion: 0.0.1\n",
    )
    .unwrap();
    let crew = parent.path().join("crew");
    fs::create_dir_all(&crew).unwrap();
    fs::write(
        crew.join("roster.yaml"),
        format!(
            "roster_version: 1\nmembers:\n  - name: lead\n    capsule: {CAPSULE}\n    version: \
             {VERSION}\n    entry: true\n  - name: helper\n    capsule: local/helper\n    \
             version: 1.0.0\n"
        ),
    )
    .unwrap();

    let output = mur(home.path(), &crew, &stub, &["install", "--json"]);
    assert_exit(&output, 0);
    let report = common::json_document(&output);
    let capsule = format!("{CAPSULE}@{VERSION}");
    assert_eq!(
        installed(&report),
        vec![
            json!([CAPSULE, VERSION, null]),
            json!([DRIVER, VERSION, capsule]),
            json!([TOOL, VERSION, capsule]),
            json!(["local/helper", "1.0.0", null]),
        ],
        "{report:#}"
    );
    for (name, version) in [
        (CAPSULE, VERSION),
        (DRIVER, VERSION),
        (TOOL, VERSION),
        ("local/helper", "1.0.0"),
    ] {
        assert!(stored(&crew, name, version).is_file(), "{name}");
    }
    assert!(!parent.path().join(".murmur").exists());
    assert!(!crew.join("murmur.lock").exists());

    let other = wasm_tool_zip(&crew, "other", "1.0.0");
    let other = format!("./{}", other.file_name().unwrap().to_str().unwrap());
    let output = mur(home.path(), &crew, &stub, &["install", &other]);
    assert_exit(&output, 0);
    assert!(stored(&crew, "local/other", "1.0.0").is_file());
    assert!(crew.join("murmur.lock").is_file());
    assert!(!parent.path().join(".murmur").exists());

    let output = mur(home.path(), &crew, &stub, &["doctor", "--json"]);
    let doctor = common::json_document(&output);
    assert_eq!(doctor["exit_code"], 0, "{doctor:#}");
    assert!(!doctor.to_string().contains("E-ROS-007"), "{doctor:#}");

    let output = mur(home.path(), &crew, &stub, &["list", "--json"]);
    assert_exit(&output, 0);

    // A member that `murmur.yaml` beside the roster also declares still brings its pins.
    let both = parent.path().join("both");
    fs::create_dir_all(&both).unwrap();
    fs::write(
        both.join("murmur.yaml"),
        format!(
            "name: both\nversion: 0.0.1\nartifacts:\n  - name: {CAPSULE}\n    version: \
             {VERSION}\n    runtime: tool\n"
        ),
    )
    .unwrap();
    fs::write(
        both.join("roster.yaml"),
        format!(
            "roster_version: 1\nmembers:\n  - name: lead\n    capsule: {CAPSULE}\n    version: \
             {VERSION}\n    entry: true\n"
        ),
    )
    .unwrap();
    let output = mur(home.path(), &both, &stub, &["install", "--json"]);
    assert_exit(&output, 0);
    let report = common::json_document(&output);
    assert_eq!(
        installed(&report),
        vec![
            json!([CAPSULE, VERSION, null]),
            json!([DRIVER, VERSION, capsule]),
            json!([TOOL, VERSION, capsule]),
        ],
        "{report:#}"
    );
}
