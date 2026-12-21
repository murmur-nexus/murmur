//! A `roster.yaml` member named by `source:`, a capsule folder beside the roster, next to a member
//! named by `capsule:` and `version:`, through the real `mur doctor` and `mur run --roster`.
//!
//! The layout is a preset: `preset/roster.yaml` with the installed peer in `preset`'s own store,
//! and `capsules/lead/` holding the entry member's `murmur.yaml`, the `prompt.md` it names and the
//! `murmur.lock` that pins its driver from the scratch global store.

use crate::common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use common::door_capsule::{driver_home, end_turn, DRIVER_NAME, DRIVER_VERSION};
use common::formation::{launch_lock, reported_pids, Launcher};
use common::{publish_to_store, ScriptedServer};
use murmur_artifact::{
    write_lockfile_atomic, ArtifactName, LocalRegistry, LockOrigin, LockedArtifact, LockedSha256,
    MurmurLock, Registry, LOCK_VERSION,
};
use serde_json::Value;
use tempfile::TempDir;

/// A line of `prompt.md` no other text the lead is given contains.
const SENTINEL: &str = "Sentinel: the lead's prompt is read from its own folder.";

const ROSTER: &str = "roster_version: 1
members:
  - name: lead
    source: ../capsules/lead
    entry: true
  - name: helper
    capsule: local/helper
    version: 1.0.0
";

/// An agent capsule's manifest body on the fixture driver against `endpoint`, with `extra` added
/// under `inference:`.
fn agent_body(endpoint: &str, inference_extra: &str) -> String {
    format!(
        "artifacts:\n  - name: {DRIVER_NAME}\n    version: {DRIVER_VERSION}\n    runtime: driver\n    \
         gateway:\n      endpoint: {endpoint}\n      api_key: test-key\n\
         capabilities:\n  network:\n    allow: [localhost]\n\
         lifecycle:\n  task_acceptance: queue\n  after_task: sleep\n\
         inference:\n  transport: http\n  model: test-model\n{inference_extra}  driver:\n    \
         artifact: {DRIVER_NAME}\n\
         exports:\n  peer_tasks:\n    accept: true\n\
         network:\n  authentication:\n    scheme: bearer\n"
    )
}

/// The preset: a scratch `HOME` holding the driver, and a root holding `preset/` and
/// `capsules/lead/`.
struct Preset {
    root: TempDir,
    home: TempDir,
}

impl Preset {
    /// The layout with the lead's driver against `lead_endpoint` and the helper's against
    /// `helper_endpoint`.
    fn new(lead_endpoint: &str, helper_endpoint: &str) -> Self {
        let root = tempfile::Builder::new()
            .prefix("roster-source-")
            .tempdir()
            .unwrap();
        let home = driver_home();
        let preset = root.path().join("preset");
        fs::create_dir_all(&preset).unwrap();
        fs::write(preset.join("roster.yaml"), ROSTER).unwrap();
        publish_to_store(
            &preset.join(".murmur").join("artifacts"),
            &common::local("helper"),
            "1.0.0",
            "capsule",
            &agent_body(helper_endpoint, ""),
            None,
        );

        let lead = root.path().join("capsules").join("lead");
        fs::create_dir_all(&lead).unwrap();
        fs::write(
            lead.join("murmur.yaml"),
            format!(
                "name: lead\nversion: 0.2.0\n{}",
                agent_body(lead_endpoint, "  system_prompt_file: prompt.md\n")
            ),
        )
        .unwrap();
        fs::write(lead.join("prompt.md"), format!("{SENTINEL}\n")).unwrap();
        let driver = LocalRegistry::new(home.path().join(".murmur").join("artifacts"))
            .resolve(&ArtifactName::parse(DRIVER_NAME).unwrap(), DRIVER_VERSION)
            .unwrap();
        write_lockfile_atomic(
            &lead.join("murmur.lock"),
            &MurmurLock {
                lock_version: LOCK_VERSION,
                artifacts: vec![LockedArtifact {
                    name: DRIVER_NAME.to_string(),
                    resolved_version: DRIVER_VERSION.to_string(),
                    sha256: LockedSha256::any(driver.sha256),
                    origin: LockOrigin::Operator,
                    owner_id: None,
                    signer: None,
                    download: None,
                }],
            },
        )
        .unwrap();
        Self { root, home }
    }

    fn preset(&self) -> PathBuf {
        self.root.path().join("preset")
    }

    fn lead(&self) -> PathBuf {
        self.root.path().join("capsules").join("lead")
    }

    /// `mur <args>` in `preset/`, under the scratch `HOME`, with no formation, door token or
    /// spawner inherited from this process.
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin("mur"));
        command
            .args(args)
            .current_dir(self.preset())
            .env("HOME", self.home.path())
            .env_remove(capsule_runtime::DOOR_TOKEN_ENV)
            .env_remove(capsule_runtime::formation::FORMATION_ID_ENV)
            .env_remove(capsule_runtime::formation::FORMATION_PEERS_ENV)
            .env_remove(capsule_runtime::FORMATION_CHANNEL_ENV)
            .env_remove(capsule_runtime::HOST_WARNINGS_REPORTED_ENV)
            .env_remove("MURMUR_SPAWNER");
        command
    }

    fn output(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// The first record of every session trace under the scratch `HOME`'s records.
    fn session_starts(&self) -> Vec<Value> {
        files_named(
            &self.home.path().join(".murmur").join("records"),
            "trace.jsonl",
        )
        .into_iter()
        .filter_map(|trace| common::read_whole_trace(&trace).into_iter().next())
        .collect()
    }
}

/// Every file named `name` under `root`, at any depth.
fn files_named(root: &Path, name: &str) -> Vec<PathBuf> {
    snapshot(root)
        .into_keys()
        .filter(|path| path.file_name().is_some_and(|file| file == name))
        .collect()
}

/// Every file under `root` with its bytes, and every directory, keyed by path.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut seen = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                seen.insert(path.clone(), None);
                pending.push(path);
            } else {
                seen.insert(path.clone(), Some(fs::read(&path).unwrap()));
            }
        }
    }
    seen
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `mur doctor` in the preset passes, and its `Roster` block names both members, the source
/// member with the folder it was named by.
#[test]
fn a_source_member_and_an_installed_member_pass_doctor() {
    let preset = Preset::new("http://127.0.0.1:1", "http://127.0.0.1:1");
    let doctor = preset.output(&["doctor"]);
    let stdout = text(&doctor.stdout);
    assert!(
        doctor.status.success(),
        "stdout:\n{stdout}\nstderr:\n{}",
        text(&doctor.stderr)
    );
    let block: Vec<&str> = stdout
        .lines()
        .skip_while(|line| *line != "Roster")
        .take_while(|line| !line.is_empty())
        .collect();
    let row = |name: &str| {
        block
            .iter()
            .find(|line| line.split_whitespace().next() == Some(name))
            .unwrap_or_else(|| panic!("no row for {name} in:\n{stdout}"))
            .to_string()
    };
    let lead = row("lead");
    assert!(lead.contains("lead@0.2.0"), "{lead}");
    assert!(lead.contains("../capsules/lead"), "{lead}");
    let helper = row("helper");
    assert!(helper.contains("local/helper@1.0.0"), "{helper}");
}

/// The source member runs from its own folder as the entry member, the installed member as a
/// peer, and the folder is left exactly as it was.
#[test]
fn ns_a_source_member_and_an_installed_member_run_as_one_formation() {
    let _lock = launch_lock();
    let lead_model = ScriptedServer::start_answering(8, |_| end_turn(1, "led"));
    let helper_model = ScriptedServer::start_answering(8, |_| end_turn(1, "helped"));
    let preset = Preset::new(&lead_model.endpoint, &helper_model.endpoint);
    let lead_before = snapshot(&preset.lead());

    let mut launcher =
        Launcher::spawn(preset.command(&["run", "--roster", "--json", "--task", "hello"]));
    let (_, formation) = launcher.next_json();
    let (_, entry) = launcher.next_json();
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

    // The manifest's relative `system_prompt_file` resolved from the folder.
    assert!(
        lead_model
            .requests()
            .iter()
            .any(|request| request["system"].to_string().contains(SENTINEL)),
        "no lead request carried prompt.md: {:?}",
        lead_model.requests()
    );
    assert!(
        !helper_model
            .requests()
            .iter()
            .any(|request| request.to_string().contains(SENTINEL)),
        "the helper was handed the lead's prompt"
    );

    let starts = preset.session_starts();
    let lead_start = starts
        .iter()
        .find(|start| start["formation_member"] == "lead")
        .unwrap_or_else(|| panic!("no session of lead: {starts:?}"));
    assert_eq!(lead_start["capsule_name"], "lead", "{lead_start}");
    assert!(
        starts
            .iter()
            .any(|start| start["formation_member"] == "helper"),
        "no session of helper: {starts:?}"
    );

    // Every member carries the unique root on its command line: the lead through its manifest
    // path and `--workdir`, the helper through `--store-root`.
    common::formation::assert_no_member_remains(
        preset.root.path(),
        &reported_pids(&formation, Some(&entry)),
        Duration::from_secs(30),
    );
    assert_eq!(
        snapshot(&preset.lead()),
        lead_before,
        "the source folder changed"
    );
}

/// A roster whose source member cannot be admitted is refused by `mur doctor` and by
/// `mur run --roster`, before anything starts.
#[test]
fn a_source_member_that_cannot_be_admitted_is_refused() {
    /// The case, how it breaks the preset, and the code both commands refuse with.
    type Case = (&'static str, fn(&Preset), &'static str);
    let cases: [Case; 3] = [
        (
            "both forms",
            |preset| {
                fs::write(
                    preset.preset().join("roster.yaml"),
                    ROSTER.replace(
                        "    source: ../capsules/lead\n",
                        "    source: ../capsules/lead\n    capsule: local/helper\n",
                    ),
                )
                .unwrap()
            },
            "E-ROS-001",
        ),
        (
            "neither form",
            |preset| {
                fs::write(
                    preset.preset().join("roster.yaml"),
                    ROSTER.replace("    source: ../capsules/lead\n", ""),
                )
                .unwrap()
            },
            "E-ROS-001",
        ),
        (
            "no murmur.lock",
            |preset| fs::remove_file(preset.lead().join("murmur.lock")).unwrap(),
            "E-ROS-007",
        ),
    ];
    for (case, break_it, code) in cases {
        let preset = Preset::new("http://127.0.0.1:1", "http://127.0.0.1:1");
        break_it(&preset);
        let lead_before = snapshot(&preset.lead());
        for args in [&["doctor"][..], &["run", "--roster", "--task", "hello"][..]] {
            let output = preset.output(args);
            let stderr = text(&output.stderr);
            assert!(!output.status.success(), "{case}: {args:?} passed");
            assert!(
                stderr.contains(&format!("error[{code}]")),
                "{case}: {args:?} expected {code}:\n{stderr}"
            );
        }
        assert!(
            !preset
                .home
                .path()
                .join(".murmur")
                .join("formations")
                .exists(),
            "{case}: a refused roster started a formation"
        );
        assert_eq!(snapshot(&preset.lead()), lead_before, "{case}");
    }
}
