//! A roster folder built into one `.mur.zip` with its private member and a generated
//! `murmur-summary.json`, published through a source, installed by name in a clean home with
//! everything it pins, and run by name; an archive whose summary differs from its files, and an
//! artifact needing a later `mur`, are refused before anything is stored.
//!
//! GitHub is the loopback `MockGitHub` reached through `MUR_GITHUB_API_BASE`, with no token in
//! reach; the models are `ScriptedServer`s.

use crate::common;

use std::{
    fs,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    process::Output,
};

use common::door_capsule::end_turn;
use common::formation::{launch_lock, Launcher};
use common::github_release::{publish_dir, write_zip, MockGitHub};
use common::ScriptedServer;
use serde_json::{json, Value};
use std::process::Command;
use tempfile::TempDir;

const REPO: &str = "ana/murmur-artifacts";
const OWNER: u64 = 4242;
const TAG: &str = "v1";
const DRIVER: &str = "ana/driver-anthropic";
const HELPER: &str = "ana/helper-capsule";
const ROSTER: &str = "ana/roster-review";
const VERSION: &str = "0.1.0";
const ZIP: &str = "roster-review-0.1.0.mur.zip";

const LEAD_ONLY: &str = "roster_version: 1
members:
  - name: lead
    source: ./capsules/lead
    entry: true
";

const HELPER_MEMBER: &str = "  - name: helper
    capsule: ana/helper-capsule
    version: 0.1.0
";

/// A scratch `HOME` whose config allows the `ana` scope, with empty stores.
fn scratch_home() -> TempDir {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir_all(home.path().join(".murmur")).unwrap();
    fs::write(
        home.path().join(".murmur/config.yaml"),
        "registry:\n  scopes:\n    allow: [ana]\n",
    )
    .unwrap();
    home
}

/// `mur <args>` in `cwd` under `home`, against `stub` when given, with no GitHub token and no
/// formation inherited from this process.
fn mur_command(home: &Path, cwd: &Path, stub: Option<&MockGitHub>, args: &[&str]) -> Command {
    let mut command = Command::new(assert_cmd::cargo::cargo_bin("mur"));
    command
        .env("HOME", home)
        .env_remove("GITHUB_TOKEN")
        .env_remove("MURMUR_ROOST_URL")
        .env_remove(capsule_runtime::DOOR_TOKEN_ENV)
        .env_remove(capsule_runtime::formation::FORMATION_ID_ENV)
        .env_remove(capsule_runtime::formation::FORMATION_PEERS_ENV)
        .env_remove(capsule_runtime::FORMATION_CHANNEL_ENV)
        .env_remove(capsule_runtime::HOST_WARNINGS_REPORTED_ENV)
        .env_remove("MURMUR_SPAWNER")
        .current_dir(cwd)
        .args(args);
    if let Some(stub) = stub {
        command.env("MUR_GITHUB_API_BASE", &stub.api_base);
    }
    command
}

fn mur(home: &Path, cwd: &Path, stub: Option<&MockGitHub>, args: &[&str]) -> Output {
    mur_command(home, cwd, stub, args).output().unwrap()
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

/// This `mur`'s release: its version without pre-release.
fn this_release() -> String {
    let version = semver::Version::parse(env!("CARGO_PKG_VERSION")).unwrap();
    format!("{}.{}.{}", version.major, version.minor, version.patch)
}

/// A static agent capsule `name` on `driver` against `endpoint` that serves peer tasks.
fn agent_manifest(name: &str, driver: &str, endpoint: &str) -> String {
    format!(
        "name: {name}\nversion: {VERSION}\nruntime: capsule\nexecution: static\nartifacts:\n  \
         - name: {driver}\n    version: {VERSION}\n    runtime: driver\n    gateway:\n      \
         endpoint: {endpoint}\n      api_key: test-key\n\
         capabilities:\n  network:\n    allow: [localhost]\n\
         lifecycle:\n  task_acceptance: queue\n  after_task: sleep\n\
         inference:\n  transport: http\n  model: test-model\n  driver:\n    artifact: {driver}\n\
         exports:\n  peer_tasks:\n    accept: true\n\
         network:\n  authentication:\n    scheme: bearer\n"
    )
}

/// `root/roster-review/`: the roster's `murmur.yaml` and `roster.yaml`, and `capsules/lead/`
/// holding the lead's manifest on `driver`, with no lock yet.
fn roster_folder(
    root: &Path,
    roster_yaml: &str,
    driver: &str,
    endpoint: &str,
    requires: &str,
) -> PathBuf {
    let folder = root.join("roster-review");
    let lead = folder.join("capsules/lead");
    fs::create_dir_all(&lead).unwrap();
    fs::write(
        folder.join("murmur.yaml"),
        format!(
            "name: roster-review\nversion: {VERSION}\nruntime: roster\ndescription: Reviews a \
             change with a helper.\n{requires}"
        ),
    )
    .unwrap();
    fs::write(folder.join("roster.yaml"), roster_yaml).unwrap();
    fs::write(
        lead.join("murmur.yaml"),
        agent_manifest("lead-capsule", driver, endpoint),
    )
    .unwrap();
    folder
}

/// Every entry of the zip `bytes`, by name.
fn entries(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    (0..archive.len())
        .map(|index| {
            let mut entry = archive.by_index(index).unwrap();
            let mut content = Vec::new();
            entry.read_to_end(&mut content).unwrap();
            (entry.name().unwrap().into_owned(), content)
        })
        .collect()
}

/// A zip of `entries`, in order.
fn zip_of(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options: zip::write::SimpleFileOptions = zip::write::FileOptions::default();
    for (name, bytes) in entries {
        zip.start_file(name.as_str(), options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn summary_of(bytes: &[u8]) -> Value {
    let (_, summary) = entries(bytes)
        .into_iter()
        .find(|(name, _)| name == "murmur-summary.json")
        .expect("a packed summary");
    serde_json::from_slice(&summary).unwrap()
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

/// Built in one home against a source, installed by name in a clean one, run by name: the
/// archive holds the private member's files and the summary its files give, the index records the
/// roster's kind and the `mur` it needs, and the install brings the published member and the
/// private member's driver.
#[test]
fn ns_a_roster_built_in_one_home_installs_from_a_source_in_a_clean_home_and_runs() {
    let _lock = launch_lock();
    let lead_model = ScriptedServer::start_answering(8, |_| end_turn(1, "led"));
    let helper_model = ScriptedServer::start_answering(8, |_| end_turn(1, "helped"));
    let staging = tempfile::tempdir().unwrap();
    common::create_driver_artifact(
        staging.path(),
        DRIVER,
        VERSION,
        &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
    );
    write_zip(
        &staging.path().join("helper-capsule-0.1.0.mur.zip"),
        &agent_manifest("helper-capsule", DRIVER, &helper_model.endpoint),
        &[],
    );
    let stub = MockGitHub::start();
    stub.repository(REPO, OWNER);
    publish_dir(&stub, REPO, TAG, staging.path());

    // Home A: the lead's lock from `mur install` in its folder, then one build.
    let home_a = scratch_home();
    let work_a = tempfile::tempdir().unwrap();
    let requires = format!("requires:\n  mur: {}\n", this_release());
    let folder = roster_folder(
        work_a.path(),
        &format!("{LEAD_ONLY}{HELPER_MEMBER}"),
        DRIVER,
        &lead_model.endpoint,
        &requires,
    );
    let lead = folder.join("capsules/lead");
    assert_exit(&mur(home_a.path(), &lead, Some(&stub), &["install"]), 0);
    let output = mur(
        home_a.path(),
        work_a.path(),
        Some(&stub),
        &[
            "build",
            "roster-review",
            "-o",
            staging.path().to_str().unwrap(),
        ],
    );
    assert_exit(&output, 0);
    let archive = fs::read(staging.path().join(ZIP)).unwrap();
    let packed = entries(&archive);
    let names: Vec<&str> = packed.iter().map(|(name, _)| name.as_str()).collect();
    for name in [
        "murmur.yaml",
        "roster.yaml",
        "murmur-summary.json",
        "capsules/lead/murmur.yaml",
        "capsules/lead/murmur.lock",
    ] {
        assert!(names.contains(&name), "{name} not in {names:?}");
    }
    let roster_bytes = &packed.iter().find(|(n, _)| n == "roster.yaml").unwrap().1;
    assert_eq!(roster_bytes, &fs::read(folder.join("roster.yaml")).unwrap());
    let lock = murmur_artifact::read_lockfile(&lead.join("murmur.lock")).unwrap();
    let digest = lock.artifact_for(DRIVER).unwrap().sha256.any.clone();
    let summary = summary_of(&archive);
    let members = &summary["roster"]["members"];
    assert_eq!(members[0]["name"], "lead", "{summary:#}");
    assert_eq!(
        members[0]["pins"],
        json!([{"name": DRIVER, "version": VERSION, "sha256": digest}]),
        "{summary:#}"
    );
    assert_eq!(
        members[1],
        json!({"name": "helper", "entry": false, "reads_lead": false, "overrides": {},
               "published": {"name": HELPER, "version": VERSION}}),
        "{summary:#}"
    );

    let index: Value =
        serde_json::from_slice(&publish_dir(&stub, REPO, TAG, staging.path())).unwrap();
    let listed = index["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|artifact| artifact["name"] == "roster-review")
        .expect("the roster in the index")
        .clone();
    assert_eq!(listed["kind"], "roster", "{listed:#}");
    assert_eq!(
        listed["requires"],
        json!({"mur": this_release()}),
        "{listed:#}"
    );

    // Home B: a clean home installs it by name, and runs it by name.
    let home_b = scratch_home();
    let project = tempfile::tempdir().unwrap();
    let roster = format!("{ROSTER}@{VERSION}");
    let output = mur(
        home_b.path(),
        project.path(),
        Some(&stub),
        &["install", "-g", &roster, "--json"],
    );
    assert_exit(&output, 0);
    let report = common::json_document(&output);
    let triples = installed(&report);
    assert_eq!(triples[0], json!([ROSTER, VERSION, null]), "{report:#}");
    assert!(
        triples.contains(&json!([HELPER, VERSION, roster])),
        "{report:#}"
    );
    let drivers: Vec<&Value> = triples.iter().filter(|t| t[0] == DRIVER).collect();
    assert_eq!(drivers, [&json!([DRIVER, VERSION, roster])], "{report:#}");
    assert_eq!(report["failed"], json!([]), "{report:#}");

    let mut launcher = Launcher::spawn(mur_command(
        home_b.path(),
        project.path(),
        None,
        &[
            "run",
            "--roster",
            ROSTER,
            "--roster-version",
            VERSION,
            "--task",
            "hello",
            "--json",
        ],
    ));
    let (_, formation) = launcher.next_json();
    let status = launcher.wait();
    assert_eq!(status.code(), Some(0), "stderr:\n{}", launcher.stderr());
    assert_eq!(formation["entry"], "lead", "{formation}");
    let peers: Vec<&str> = formation["peers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|peer| peer["name"].as_str().unwrap())
        .collect();
    assert_eq!(peers, ["helper"], "{formation}");
    assert!(
        !lead_model.requests().is_empty(),
        "the lead's model received no request"
    );
}

/// An archive whose packed summary is not the one its files give is refused by `mur install` and
/// `mur publish` with `E-REG-019`, and nothing of it is stored; the archive as built installs.
#[test]
fn a_roster_whose_summary_differs_from_its_files_is_refused_and_nothing_is_stored() {
    let home = scratch_home();
    let work = tempfile::tempdir().unwrap();
    let driver_zip = common::create_driver_artifact(
        work.path(),
        "local/driver-anthropic",
        VERSION,
        &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
    );
    assert_exit(
        &mur(
            home.path(),
            work.path(),
            None,
            &["publish", driver_zip.to_str().unwrap()],
        ),
        0,
    );
    let folder = roster_folder(
        work.path(),
        LEAD_ONLY,
        "local/driver-anthropic",
        "http://127.0.0.1:9",
        "",
    );
    assert_exit(
        &mur(
            home.path(),
            &folder.join("capsules/lead"),
            None,
            &["install"],
        ),
        0,
    );
    let built = work.path().join("built");
    fs::create_dir_all(&built).unwrap();
    assert_exit(
        &mur(
            home.path(),
            work.path(),
            None,
            &["build", "roster-review", "-o", built.to_str().unwrap()],
        ),
        0,
    );
    let archive = fs::read(built.join(ZIP)).unwrap();
    let packed = entries(&archive);

    let changed_summary: Vec<(String, Vec<u8>)> = packed
        .iter()
        .map(|(name, bytes)| {
            let mut bytes = bytes.clone();
            if name == "murmur-summary.json" {
                let at = bytes.iter().position(|b| *b == b'1').unwrap();
                bytes[at] = b'2';
            }
            (name.clone(), bytes)
        })
        .collect();
    let changed_roster: Vec<(String, Vec<u8>)> = packed
        .iter()
        .map(|(name, bytes)| {
            let bytes = if name == "roster.yaml" {
                LEAD_ONLY
                    .replace(
                        "    entry: true\n",
                        "    entry: true\n    model: other-model\n",
                    )
                    .into_bytes()
            } else {
                bytes.clone()
            };
            (name.clone(), bytes)
        })
        .collect();
    let no_summary: Vec<(String, Vec<u8>)> = packed
        .iter()
        .filter(|(name, _)| name != "murmur-summary.json")
        .cloned()
        .collect();

    let stored = home.path().join(".murmur/artifacts/local/roster-review");
    for (case, entries) in [
        ("a changed summary byte", changed_summary),
        ("a changed roster.yaml", changed_roster),
        ("no summary", no_summary),
    ] {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(ZIP), zip_of(&entries)).unwrap();
        let path = format!("./{ZIP}");

        let output = mur(
            home.path(),
            dir.path(),
            None,
            &["install", "-g", &path, "--json"],
        );
        assert_exit(&output, 1);
        let report = common::json_document(&output);
        assert_eq!(
            report["failed"][0]["code"], "E-REG-019",
            "{case}: {report:#}"
        );
        assert!(!stored.exists(), "{case}: install stored the roster");

        let output = mur(home.path(), dir.path(), None, &["publish", &path]);
        assert_exit(&output, 1);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("E-REG-019"), "{case}: {stderr}");
        assert!(!stored.exists(), "{case}: publish stored the roster");
    }

    let output = mur(
        home.path(),
        &built,
        None,
        &["install", "-g", &format!("./{ZIP}"), "--json"],
    );
    assert_exit(&output, 0);
    assert!(stored.join(VERSION).join(ZIP).exists());
}

/// A payload whose `requires.mur` is later than this `mur` is refused at install with
/// `E-REG-020`, and nothing is stored.
#[test]
fn an_artifact_needing_a_later_mur_is_refused_at_install() {
    let home = scratch_home();
    let dir = tempfile::tempdir().unwrap();
    write_zip(
        &dir.path().join("tool-later-0.1.0.mur.zip"),
        "name: tool-later\nversion: 0.1.0\nruntime: tool\nexecution: static\nrequires:\n  mur: \
         999.0.0\n",
        &[],
    );

    let output = mur(
        home.path(),
        dir.path(),
        None,
        &["install", "-g", "./tool-later-0.1.0.mur.zip", "--json"],
    );
    assert_exit(&output, 1);
    let report = common::json_document(&output);
    assert_eq!(report["failed"][0]["code"], "E-REG-020", "{report:#}");
    assert_eq!(report["installed"], json!([]), "{report:#}");
    assert!(!home
        .path()
        .join(".murmur/artifacts/local/tool-later")
        .exists());
}
