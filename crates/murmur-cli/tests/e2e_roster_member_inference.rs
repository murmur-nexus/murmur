//! A roster member's `model`, `effort` and `thinking`: each key a member sets takes the place of
//! its manifest's `inference.model`, `inference.effort` or `inference.thinking` in the requests
//! its session sends and in its trace, and a value the member's driver does not take refuses the
//! roster at admission, `E-ROS-009`, before anything starts.
//!
//! Every case drives the real `mur` against the anthropic fixture driver and a scripted model on
//! loopback. No provider key is used.

use crate::common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use common::door_capsule::{end_turn, DRIVER_NAME, DRIVER_VERSION};
use common::formation::{
    assert_no_member_remains, launch_lock, peer_workdirs, processes_mentioning, reported_pids,
    session_dirs, Launcher,
};
use common::{publish_to_store, read_whole_trace, ScriptedServer};
use murmur_artifact::{
    write_lockfile_atomic, ArtifactName, LocalRegistry, LockOrigin, LockedArtifact, LockedSha256,
    MurmurLock, Registry, LOCK_VERSION,
};
use serde_json::{json, Value};
use tempfile::TempDir;

const LIMITS: &str = "max_output_tokens: 8192\n    context_window: 1000000";

/// The driver's `models:` table: `model-c` takes only `effort: low`.
fn models() -> String {
    format!(
        "models:\n  test-model:\n    {LIMITS}\n  model-a:\n    {LIMITS}\n  model-b:\n    \
         {LIMITS}\n  model-c:\n    {LIMITS}\n    effort: [low]\n"
    )
}

/// What the driver takes for every model its own entry does not restrict.
const SETTINGS: &str =
    "inference_settings:\n  effort: [low, high]\n  thinking: [enabled, disabled]\n";

/// A scratch `HOME` with the fixture driver published, its manifest declaring `declares`.
fn driver_home(declares: &str) -> TempDir {
    let home = TempDir::new().unwrap();
    let artifacts = TempDir::new().unwrap();
    let driver = common::create_driver_artifact_with_auth(
        artifacts.path(),
        DRIVER_NAME,
        DRIVER_VERSION,
        &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
        &format!("{}{declares}", common::FIXTURE_DRIVER_AUTH),
    );
    common::publish_local(&home, &driver).success();
    home
}

/// An agent capsule on `test-model` against `endpoint`, its driver at `driver_version`, with
/// `inference_extra` spliced into its `inference:` block. A peer keeps taking tasks until the
/// formation stops; the launcher decides the entry member's lifecycle.
fn agent(endpoint: &str, driver_version: &str, inference_extra: &str) -> String {
    format!(
        "artifacts:\n  - name: {DRIVER_NAME}\n    version: {driver_version}\n    runtime: driver\n    \
         gateway:\n      endpoint: {endpoint}\n      api_key: test-key\n\
         lifecycle:\n  task_acceptance: queue\n  after_task: sleep\n\
         inference:\n  transport: http\n  model: test-model\n{inference_extra}  driver:\n    \
         artifact: {DRIVER_NAME}\n"
    )
}

/// A capsule with no `inference:` block.
const NO_INFERENCE: &str = "lifecycle:\n  task_acceptance: queue\n  after_task: sleep\n";

/// A project directory holding `roster` and a store with `capsules`, each `(name, manifest body)`
/// at version 0.1.0 under `local/`.
fn project(roster: &str, capsules: &[(&str, String)]) -> TempDir {
    let dir = tempfile::Builder::new()
        .prefix("roster-member-inference-")
        .tempdir()
        .unwrap();
    let store = dir.path().join(".murmur").join("artifacts");
    for (name, body) in capsules {
        publish_to_store(&store, &common::local(name), "0.1.0", "capsule", body, None);
    }
    std::fs::write(
        dir.path().join("roster.yaml"),
        format!("roster_version: 1\nmembers:\n{roster}"),
    )
    .unwrap();
    dir
}

/// One `members:` entry running `local/<capsule>@0.1.0`, with `keys` as further lines.
fn member(name: &str, capsule: &str, entry: bool, keys: &str) -> String {
    let entry = if entry { "    entry: true\n" } else { "" };
    format!("  - name: {name}\n    capsule: local/{capsule}\n    version: 0.1.0\n{entry}{keys}")
}

/// One `members:` entry running the capsule folder `source`, relative to the roster, with `keys`
/// as further lines.
fn source_member(name: &str, source: &str, keys: &str) -> String {
    format!("  - name: {name}\n    source: {source}\n{keys}")
}

/// A capsule folder at `folder` holding `body` as `worker@0.1.0`'s `murmur.yaml`, and a
/// `murmur.lock` pinning the driver as `driver_store` holds it.
fn source_folder(folder: &Path, body: &str, driver_store: &Path) {
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(
        folder.join("murmur.yaml"),
        format!("name: worker\nversion: 0.1.0\n{body}"),
    )
    .unwrap();
    let driver = LocalRegistry::new(driver_store)
        .resolve(&ArtifactName::parse(DRIVER_NAME).unwrap(), DRIVER_VERSION)
        .unwrap();
    write_lockfile_atomic(
        &folder.join("murmur.lock"),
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
}

/// The global store under `home`.
fn global_store(home: &Path) -> PathBuf {
    home.join(".murmur").join("artifacts")
}

/// Every file under `from`, copied to the same place under `to`.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// `mur <args>` in `project` under `home`, with nothing a formation hands its members inherited
/// from this process.
fn mur(home: &Path, project: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(assert_cmd::cargo::cargo_bin("mur"));
    command
        .args(args)
        .current_dir(project)
        .env("HOME", home)
        .env_remove(capsule_runtime::DOOR_TOKEN_ENV)
        .env_remove(capsule_runtime::formation::FORMATION_ID_ENV)
        .env_remove(capsule_runtime::formation::FORMATION_PEERS_ENV)
        .env_remove(capsule_runtime::FORMATION_CHANNEL_ENV)
        .env_remove(capsule_runtime::HOST_WARNINGS_REPORTED_ENV)
        .env_remove("MURMUR_SPAWNER");
    command
}

struct Finished {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Finished {
    fn of(mut command: Command) -> Self {
        let output = command.output().unwrap();
        Self {
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    fn context(&self) -> String {
        format!(
            "exit {:?}\nstdout:\n{}\nstderr:\n{}",
            self.code, self.stdout, self.stderr
        )
    }
}

/// The `trace.jsonl` of every session a formation launched in `project` left: the entry member's
/// in the project's records group, each peer's in its own directory's.
fn member_traces(home: &Path, project: &Path) -> Vec<PathBuf> {
    std::iter::once(project.to_path_buf())
        .chain(peer_workdirs(home))
        .flat_map(|dir| session_dirs(&common::records_group(home, &dir)))
        .map(|session| session.join("trace.jsonl"))
        .collect()
}

/// The trace of the one session the roster member `name` ran.
fn trace_of(home: &Path, project: &Path, name: &str) -> (PathBuf, Vec<Value>) {
    let found: Vec<(PathBuf, Vec<Value>)> = member_traces(home, project)
        .into_iter()
        .map(|path| {
            let trace = read_whole_trace(&path);
            (path, trace)
        })
        .filter(|(_, trace)| {
            trace
                .first()
                .is_some_and(|start| start["formation_member"] == name)
        })
        .collect();
    let paths: Vec<&PathBuf> = found.iter().map(|(path, _)| path).collect();
    assert_eq!(found.len(), 1, "{name}: {paths:?}");
    found.into_iter().next().unwrap()
}

/// `session_start`'s model, and its `effective_grants.inference` effort, thinking and keys set by
/// the roster.
fn started_with(trace: &[Value]) -> (Value, Value, Value, Value) {
    let start = &trace[0];
    assert_eq!(start["event_type"], "session_start", "{start}");
    let inference = &start["effective_grants"]["inference"];
    (
        start["model"].clone(),
        inference["effort"].clone(),
        inference["thinking"].clone(),
        inference["from_roster"].clone(),
    )
}

/// Every `inference` line's effort and thinking, after checking that a line naming its model
/// names `model`. A capsule with one driver choice writes no `model` on the line. Never empty.
fn inference_lines(trace: &[Value], model: &str) -> Vec<(Value, Value)> {
    let lines: Vec<(Value, Value)> = trace
        .iter()
        .filter(|line| line["event_type"] == "inference")
        .map(|line| {
            let named = line.get("model").filter(|named| !named.is_null());
            assert!(named.is_none_or(|named| named == model), "{line}");
            (
                line.get("effort").cloned().expect("effort is written"),
                line.get("thinking").cloned().expect("thinking is written"),
            )
        })
        .collect();
    assert!(!lines.is_empty(), "no inference line: {trace:?}");
    lines
}

/// The line `mur doctor` prints under the member row of `name`, if it is an inference line.
fn doctor_inference_line<'a>(stdout: &'a str, name: &str) -> Option<&'a str> {
    let lines: Vec<&str> = stdout.lines().collect();
    let row = lines
        .iter()
        .position(|line| line.trim_start().starts_with(&format!("{name} ")))
        .unwrap_or_else(|| panic!("no row for {name}:\n{stdout}"));
    lines
        .get(row + 1)
        .copied()
        .filter(|line| line.trim_start().starts_with("runs:"))
}

/// The `inference:` line `mur trace show` prints for the trace at `path`, if any.
fn trace_show_line(home: &Path, project: &Path, path: &Path) -> Option<String> {
    let shown = Finished::of(mur(
        home,
        project,
        &["trace", "show", path.to_str().unwrap()],
    ));
    assert_eq!(shown.code, Some(0), "{}", shown.context());
    shown
        .stdout
        .lines()
        .find(|line| line.starts_with("inference:"))
        .map(str::to_string)
}

/// `mur run --roster --json --task hi` in `project`, run to its end; every member it started is
/// gone afterwards.
fn launch(home: &Path, project: &Path) {
    let mut launcher = Launcher::spawn(mur(
        home,
        project,
        &["run", "--roster", "--json", "--task", "hi"],
    ));
    let formation = launcher.next_json().1;
    let entry = launcher.next_json().1;
    let status = launcher.wait();
    assert_eq!(status.code(), Some(0), "stderr:\n{}", launcher.stderr());
    assert_no_member_remains(
        project,
        &reported_pids(&formation, Some(&entry)),
        Duration::from_secs(30),
    );
}

/// Two rosters run one capsule on their own model, effort and thinking: each member's requests
/// and trace carry what its roster entry set, an installed member and a capsule folder alike, a
/// member that sets nothing runs its manifest, and `mur doctor` and `mur trace show` name the
/// values and where they came from.
#[test]
fn ns_two_rosters_run_one_capsule_on_their_own_model_effort_and_thinking() {
    let _lock = launch_lock();
    let home = driver_home(&format!("{}{SETTINGS}", models()));
    let home_path = home.path();

    let planner = ScriptedServer::start(vec![end_turn(1, "planned")]);
    let worker = ScriptedServer::start(Vec::new());
    let first = project(
        &[
            source_member("w1", "w1", "    model: model-a\n    effort: low\n"),
            member("w2", "worker", false, ""),
            member(
                "planner",
                "planner",
                true,
                "    model: model-b\n    effort: high\n    thinking: enabled\n",
            ),
        ]
        .concat(),
        &[
            ("planner", agent(&planner.endpoint, DRIVER_VERSION, "")),
            ("worker", agent(&worker.endpoint, DRIVER_VERSION, "")),
        ],
    );
    // `w1` runs the worker from a capsule folder beside the roster.
    source_folder(
        &first.path().join("w1"),
        &agent(&worker.endpoint, DRIVER_VERSION, ""),
        &global_store(home_path),
    );

    let doctor = Finished::of(mur(home_path, first.path(), &["doctor"]));
    assert_eq!(doctor.code, Some(0), "{}", doctor.context());
    let w1 = doctor_inference_line(&doctor.stdout, "w1").expect("an inference line under w1");
    for part in [
        "model model-a (roster)",
        "effort low (roster)",
        "thinking unset (manifest)",
    ] {
        assert!(w1.contains(part), "{part}: {w1}");
    }
    assert_eq!(doctor_inference_line(&doctor.stdout, "w2"), None);
    let entry =
        doctor_inference_line(&doctor.stdout, "planner").expect("an inference line under planner");
    for part in [
        "model model-b (roster)",
        "effort high (roster)",
        "thinking enabled (roster)",
    ] {
        assert!(entry.contains(part), "{part}: {entry}");
    }

    launch(home_path, first.path());
    let requests = planner.requests();
    assert!(!requests.is_empty());
    for request in &requests {
        assert_eq!(request["model"], "model-b", "{request}");
    }
    assert!(worker.requests().is_empty());

    let (path, trace) = trace_of(home_path, first.path(), "planner");
    assert_eq!(
        started_with(&trace),
        (
            json!("model-b"),
            json!("high"),
            json!("enabled"),
            json!(["model", "effort", "thinking"])
        )
    );
    for line in inference_lines(&trace, "model-b") {
        assert_eq!(line, (json!("high"), json!("enabled")));
    }
    let shown = trace_show_line(home_path, first.path(), &path).expect("a roster line");
    assert!(
        shown.ends_with("roster.yaml set model, effort, thinking"),
        "{shown}"
    );
    assert_eq!(
        started_with(&trace_of(home_path, first.path(), "w1").1),
        (
            json!("model-a"),
            json!("low"),
            Value::Null,
            json!(["model", "effort"])
        )
    );
    let (w2_path, w2) = trace_of(home_path, first.path(), "w2");
    assert_eq!(
        started_with(&w2),
        (json!("test-model"), Value::Null, Value::Null, json!([]))
    );
    assert_eq!(trace_show_line(home_path, first.path(), &w2_path), None);

    // The same capsule under a second roster that sets the model alone.
    let planner = ScriptedServer::start(vec![end_turn(1, "planned")]);
    let second = project(
        &member("planner", "planner", true, "    model: model-a\n"),
        &[("planner", agent(&planner.endpoint, DRIVER_VERSION, ""))],
    );
    launch(home_path, second.path());
    for request in &planner.requests() {
        assert_eq!(request["model"], "model-a", "{request}");
    }
    let (path, trace) = trace_of(home_path, second.path(), "planner");
    assert_eq!(
        started_with(&trace),
        (json!("model-a"), Value::Null, Value::Null, json!(["model"]))
    );
    for line in inference_lines(&trace, "model-a") {
        assert_eq!(line, (Value::Null, Value::Null));
    }
    let shown = trace_show_line(home_path, second.path(), &path).expect("a roster line");
    assert!(shown.ends_with("roster.yaml set model"), "{shown}");
}

/// A value a member's driver does not take refuses the roster at admission, `E-ROS-009`, naming
/// the member and the key, whether the roster or the manifest wrote the value, before any session,
/// formation directory or member process exists. A capsule folder's driver is read from the
/// folder's own store. A roster that sets no key is admitted without its members' drivers being
/// read.
#[test]
fn a_value_the_members_driver_does_not_take_is_refused_at_admission() {
    let driver = format!("{}@{DRIVER_VERSION}", DRIVER_NAME);
    let declares = format!("{}{SETTINGS}", models());
    let no_thinking = format!(
        "{}inference_settings:\n  effort: [low, high]\n  thinking: []\n",
        models()
    );
    /// Where the driver is installed.
    enum Driver {
        /// In the global store, declaring this.
        Global(String),
        /// Only in the worker's capsule folder's own store, declaring this.
        Folder(String),
        Nowhere,
    }
    struct Row {
        name: &'static str,
        driver: Driver,
        /// Whether `w1` runs the worker from a capsule folder rather than the project store.
        worker_source: bool,
        /// The worker's manifest `inference:` lines, or `None` for a capsule with no
        /// `inference:` block.
        worker_inference: Option<&'static str>,
        worker_driver: &'static str,
        worker_keys: &'static str,
        planner_keys: &'static str,
        /// The refused member, key and value, whether the manifest wrote it, and whether the
        /// refusal names the driver. `None` for a roster that is admitted.
        refused: Option<(&'static str, &'static str, &'static str, bool, bool)>,
    }
    let row = |name, driver, worker_inference, worker_keys, refused| Row {
        name,
        driver,
        worker_source: false,
        worker_inference,
        worker_driver: DRIVER_VERSION,
        worker_keys,
        planner_keys: "",
        refused,
    };
    let rows = [
        row(
            "a peer's effort the driver does not declare",
            Driver::Global(declares.clone()),
            Some(""),
            "    effort: max\n",
            Some(("w1", "effort", "max", false, true)),
        ),
        row(
            "thinking on a driver that declares none",
            Driver::Global(no_thinking),
            Some(""),
            "    thinking: enabled\n",
            Some(("w1", "thinking", "enabled", false, true)),
        ),
        Row {
            planner_keys: "    model: model-z\n",
            ..row(
                "the entry member's model the driver does not serve",
                Driver::Global(declares.clone()),
                Some(""),
                "",
                Some(("planner", "model", "model-z", false, true)),
            )
        },
        row(
            "the manifest's effort on the roster's model",
            Driver::Global(declares.clone()),
            Some("  effort: high\n"),
            "    model: model-c\n",
            Some(("w1", "effort", "high", true, true)),
        ),
        row(
            "the manifest's compaction effort on the roster's model",
            Driver::Global(declares.clone()),
            Some("  compaction:\n    effort: high\n"),
            "    model: model-c\n",
            Some(("w1", "inference.compaction.effort", "high", true, true)),
        ),
        row(
            "the manifest's compaction cap above the model's output ceiling",
            Driver::Global(declares.clone()),
            Some("  compaction:\n    max_tokens: 9000\n"),
            "    effort: low\n",
            Some(("w1", "inference.compaction.max_tokens", "9000", true, true)),
        ),
        row(
            "a key on a capsule with no inference block",
            Driver::Global(declares.clone()),
            None,
            "    effort: low\n",
            Some(("w1", "effort", "low", false, false)),
        ),
        Row {
            worker_driver: "9.9.9",
            ..row(
                "a key on a member whose driver no store holds",
                Driver::Global(declares.clone()),
                Some(""),
                "    model: model-a\n",
                Some(("w1", "model", "model-a", false, false)),
            )
        },
        row(
            "no key and no driver anywhere",
            Driver::Nowhere,
            Some(""),
            "",
            None,
        ),
        Row {
            worker_source: true,
            ..row(
                "a capsule folder's effort the driver does not declare",
                Driver::Global(declares.clone()),
                Some(""),
                "    effort: max\n",
                Some(("w1", "effort", "max", false, true)),
            )
        },
        Row {
            worker_source: true,
            ..row(
                "a capsule folder whose driver only its own store holds",
                Driver::Folder(declares.clone()),
                Some(""),
                "    effort: low\n",
                None,
            )
        },
    ];
    for row in rows {
        let name = row.name;
        let home = match &row.driver {
            Driver::Global(declares) => driver_home(declares),
            Driver::Folder(_) | Driver::Nowhere => TempDir::new().unwrap(),
        };
        let unused = "http://127.0.0.1:9";
        let worker = match row.worker_inference {
            Some(extra) => agent(unused, row.worker_driver, extra),
            None => NO_INFERENCE.to_string(),
        };
        let planner = ("planner", agent(unused, DRIVER_VERSION, ""));
        let w1 = if row.worker_source {
            source_member("w1", "worker", row.worker_keys)
        } else {
            member("w1", "worker", false, row.worker_keys)
        };
        let dir = project(
            &[w1, member("planner", "planner", true, row.planner_keys)].concat(),
            &if row.worker_source {
                vec![planner]
            } else {
                vec![planner, ("worker", worker.clone())]
            },
        );
        // The folder's own store is `worker/.murmur/artifacts`, apart from the project's.
        if row.worker_source {
            let folder = dir.path().join("worker");
            let driver_store = match &row.driver {
                Driver::Folder(declares) => {
                    let store = folder.join(".murmur").join("artifacts");
                    copy_tree(&global_store(driver_home(declares).path()), &store);
                    store
                }
                Driver::Global(_) | Driver::Nowhere => global_store(home.path()),
            };
            source_folder(&folder, &worker, &driver_store);
        }

        let doctor = Finished::of(mur(home.path(), dir.path(), &["doctor"]));
        let Some((member, key, value, from_manifest, names_driver)) = row.refused else {
            assert_eq!(doctor.code, Some(0), "{name}\n{}", doctor.context());
            assert!(!doctor.stderr.contains("E-ROS-009"), "{name}");
            continue;
        };
        assert_eq!(doctor.code, Some(1), "{name}\n{}", doctor.context());
        let findings: Vec<&str> = doctor
            .stderr
            .lines()
            .filter(|line| line.contains("error[E-ROS-009]"))
            .collect();
        assert_eq!(findings.len(), 1, "{name}\n{}", doctor.context());

        let run = Finished::of(mur(
            home.path(),
            dir.path(),
            &["run", "--roster", "--task", "hi"],
        ));
        let context = format!("{name}\n{}", run.context());
        assert_eq!(run.code, Some(1), "{context}");
        let refusals: Vec<&str> = run
            .stderr
            .lines()
            .filter(|line| line.contains("error[E-ROS-009]"))
            .collect();
        assert_eq!(refusals.len(), 1, "{context}");
        let refusal = refusals[0];
        let source = if from_manifest {
            "the manifest"
        } else {
            "roster.yaml"
        };
        for part in [
            format!("member '{member}'"),
            format!("{key} '{value}' from {source}"),
        ] {
            assert!(refusal.contains(&part), "{part}: {context}");
            assert!(
                findings[0].contains(&part),
                "{part}: {name}\n{}",
                doctor.context()
            );
        }
        if names_driver {
            assert!(refusal.contains(&driver), "{context}");
        }
        assert!(
            run.stderr.lines().any(|line| line.contains("hint:")),
            "{context}"
        );

        let murmur = home.path().join(".murmur");
        assert!(!murmur.join("formations").exists(), "{context}");
        assert!(!common::records_root(home.path()).exists(), "{context}");
        assert!(
            member_traces(home.path(), dir.path()).is_empty(),
            "{context}"
        );
        assert!(
            processes_mentioning(&dir.path().to_string_lossy()).is_empty(),
            "{context}"
        );
    }
}
