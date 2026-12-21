//! `reads_lead: true`: a roster member lent the formation lead's work folder reads it through its
//! WASM tools, its shell commands and a process harness's bridged tools, and writes it through
//! none; a launch that cannot keep the folder read-only starts nothing.
//!
//! Every case launches real `mur` processes against a scripted model per member on loopback. No
//! provider key is used. The lead folder lives outside `/tmp`, which no contained tier lends.

use crate::common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::door_capsule::{driver_home_in, end_turn, DRIVER_NAME, DRIVER_VERSION};
use common::formation::Launcher;
use common::formation::{assert_no_member_remains, launch_lock, reported_pids, session_dirs};
use common::{publish_local, publish_to_store, read_whole_trace, ScriptedServer};
use serde_json::{json, Value};
use tempfile::TempDir;

const PROBE: &str = "runtime-dir-probe";
const PROBE_ARTIFACT: &str = "local/runtime-dir-probe";
const PROBE_VERSION: &str = "0.1.0";
const PROCESS_DRIVER: &str = "local/fixture-process-driver";
/// What `notes.txt` in the lead folder holds.
const NOTES: &str = "LEAD-NOTES-6f1c";
/// What `elsewhere/secret.txt`, beside the lead folder, holds.
const SECRET: &str = "ELSEWHERE-SECRET-9a2d";

/// A scripted model answering request `n` (from 1) with `answer(n)`, and every request it has
/// received, recorded on arrival.
struct Model {
    server: ScriptedServer,
    seen: Arc<Mutex<Vec<Value>>>,
}

impl Model {
    fn new(answer: impl Fn(usize) -> String + Send + 'static) -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        let server = ScriptedServer::start_answering(16, move |request| {
            let mut seen = record.lock().unwrap();
            seen.push(request.clone());
            answer(seen.len())
        });
        Self { server, seen }
    }

    /// A model no request should reach.
    fn unused() -> Self {
        Self::new(|n| end_turn(n, "unused"))
    }

    fn requests(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }
}

/// One response calling each `(member, task)` through `call-member`.
fn call_members(members: &[&str]) -> String {
    let content: Vec<Value> = members
        .iter()
        .enumerate()
        .map(|(index, member)| {
            json!({
                "type": "tool_use",
                "id": format!("toolu_call_{index}"),
                "name": "call-member",
                "input": {"member": member, "task": "Try the lead folder."},
            })
        })
        .collect();
    json!({
        "id": "msg_calls",
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": content,
        "stop_reason": "tool_use",
        "usage": {"input_tokens": 1, "output_tokens": 1}
    })
    .to_string()
}

/// The lead: calls `members` at once, then ends once their answers are in.
fn lead_model(members: &'static [&'static str]) -> Model {
    Model::new(move |n| match n {
        1 => call_members(members),
        _ => end_turn(n, "every member answered"),
    })
}

const AUTH: &str = "network:\n  authentication:\n    scheme: bearer\n";

/// The entry member's manifest body: an http agent whose egress reaches the members' doors.
fn lead_manifest(endpoint: &str) -> String {
    format!(
        "artifacts:\n  - name: {DRIVER_NAME}\n    version: {DRIVER_VERSION}\n    runtime: driver\n    \
         gateway:\n      endpoint: {endpoint}\n      api_key: test-key\n\
         capabilities:\n  network:\n    allow: [localhost]\n\
         lifecycle:\n  task_acceptance: single\n  after_task: exit\n\
         inference:\n  transport: http\n  model: test-model\n  driver:\n    artifact: {DRIVER_NAME}\n\
         {AUTH}"
    )
}

/// A peer's manifest body: an http agent serving peer tasks, holding the probe tool and `bash` and
/// `cat`.
fn peer_manifest(endpoint: &str) -> String {
    format!(
        "artifacts:\n  - name: {DRIVER_NAME}\n    version: {DRIVER_VERSION}\n    runtime: driver\n    \
         gateway:\n      endpoint: {endpoint}\n      api_key: test-key\n  \
         - name: {PROBE_ARTIFACT}\n    version: {PROBE_VERSION}\n    runtime: tool\n\
         capabilities:\n  shell:\n    allow: [bash, cat]\n\
         lifecycle:\n  task_acceptance: queue\n  after_task: sleep\n\
         inference:\n  transport: http\n  model: test-model\n  driver:\n    artifact: {DRIVER_NAME}\n\
         exports:\n  peer_tasks:\n    accept: true\n\
         {AUTH}"
    )
}

/// A process-transport peer running the fake `harness`, with `bash` and `cat` bridged, recording
/// its prompt.
fn process_peer_manifest(harness: &Path) -> String {
    format!(
        "artifacts:\n  - name: {PROCESS_DRIVER}\n    version: {DRIVER_VERSION}\n    runtime: driver\n\
         capabilities:\n  env:\n    allow: [HOME, PATH, FIXTURE_HARNESS_PROFILE]\n  shell:\n    allow: [bash, cat]\n\
         lifecycle:\n  task_acceptance: queue\n  after_task: sleep\n\
         inference:\n  transport: process\n  driver:\n    artifact: {PROCESS_DRIVER}\n  \
         command: {}\n\
         exports:\n  peer_tasks:\n    accept: true\n\
         trace:\n  capture: content\n\
         {AUTH}",
        harness.display()
    )
}

/// The lead folder, holding `notes.txt`, beside an `elsewhere` folder no grant names, outside
/// `/tmp`.
struct LeadFolder {
    _scratch: TempDir,
    /// As created.
    path: PathBuf,
    canonical: PathBuf,
}

impl LeadFolder {
    fn new() -> Self {
        let scratch = common::scratch_off_tmp();
        let path = scratch.path().join("lead");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("notes.txt"), NOTES).unwrap();
        std::fs::create_dir_all(scratch.path().join("elsewhere")).unwrap();
        std::fs::write(scratch.path().join("elsewhere/secret.txt"), SECRET).unwrap();
        let canonical = path.canonicalize().unwrap();
        assert!(!canonical.starts_with("/tmp"), "{}", canonical.display());
        Self {
            _scratch: scratch,
            path,
            canonical,
        }
    }
}

/// A scratch `HOME` outside `/tmp` holding the http and process drivers and the probe, a project
/// whose store holds every member, and the lead folder.
struct Formation {
    home: TempDir,
    project: TempDir,
    lead_folder: LeadFolder,
}

impl Formation {
    /// `members` as `(name, manifest body, reads_lead)`, the first the entry member and the caller
    /// of every other.
    fn new(lead_folder: LeadFolder, members: &[(&str, String, bool)]) -> Self {
        let home = driver_home_in(common::scratch_off_tmp());
        let artifacts = tempfile::tempdir().unwrap();
        let probe = common::create_tool_artifact(
            artifacts.path(),
            PROBE_ARTIFACT,
            PROBE_VERSION,
            &common::fixture_path("runtime-dir-probe/tool/runtime-dir-probe.wasm"),
        );
        publish_local(&home, &probe).success();
        let process_driver = common::create_driver_artifact_with_auth(
            artifacts.path(),
            PROCESS_DRIVER,
            DRIVER_VERSION,
            &common::fixture_path("process-driver/tool/process-driver.wasm"),
            "",
        );
        publish_local(&home, &process_driver).success();

        let project = tempfile::Builder::new()
            .prefix("lead-folder-read-")
            .tempdir()
            .unwrap();
        let store = project.path().join(".murmur").join("artifacts");
        let mut roster = String::from("roster_version: 1\nmembers:\n");
        for (index, (name, body, reads_lead)) in members.iter().enumerate() {
            publish_to_store(
                &store,
                &format!("local/{name}"),
                "0.1.0",
                "capsule",
                body,
                None,
            );
            roster.push_str(&format!(
                "  - name: {name}\n    capsule: local/{name}\n    version: 0.1.0\n"
            ));
            if index == 0 {
                roster.push_str("    entry: true\n");
            }
            if *reads_lead {
                roster.push_str("    reads_lead: true\n");
            }
        }
        let callees: Vec<&str> = members[1..].iter().map(|(name, ..)| *name).collect();
        roster.push_str(&format!(
            "reachability:\n  - from: {}\n    to: [{}]\n",
            members[0].0,
            callees.join(", ")
        ));
        std::fs::write(project.path().join("roster.yaml"), roster).unwrap();
        Self {
            home,
            project,
            lead_folder,
        }
    }

    /// The lead folder as created.
    fn lead(&self) -> &Path {
        &self.lead_folder.path
    }

    fn canonical(&self) -> String {
        self.lead_folder.canonical.display().to_string()
    }

    /// `mur run --roster <project> <args>`, started and read as it runs.
    fn launch(&self, args: &[&str]) -> Launcher {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin("mur"));
        command
            .args(["run", "--roster", self.project.path().to_str().unwrap()])
            .args(args)
            .current_dir(self.project.path())
            .env("HOME", self.home.path())
            .env_remove(capsule_runtime::DOOR_TOKEN_ENV)
            .env_remove(capsule_runtime::formation::FORMATION_ID_ENV)
            .env_remove(capsule_runtime::formation::FORMATION_PEERS_ENV)
            .env_remove(capsule_runtime::FORMATION_CHANNEL_ENV)
            .env_remove(capsule_runtime::delegation_plane::DELEGATION_TIMEOUT_ENV)
            .env_remove("MURMUR_SPAWNER");
        Launcher::spawn(command)
    }

    fn formations(&self) -> PathBuf {
        self.home.path().join(".murmur").join("formations")
    }

    /// Every record of the one session `member` of `formation` ran.
    fn trace_of(&self, formation: &str, member: &str) -> Vec<Value> {
        let dir = self.formations().join(formation).join(member);
        let sessions = session_dirs(&common::records_group(self.home.path(), &dir));
        assert_eq!(sessions.len(), 1, "{member}: {sessions:?}");
        read_whole_trace(&sessions[0].join("trace.jsonl"))
    }

    /// The lead folder's entries, relative to it.
    fn lead_entries(&self) -> BTreeSet<PathBuf> {
        std::fs::read_dir(self.lead())
            .unwrap()
            .map(|entry| PathBuf::from(entry.unwrap().file_name()))
            .collect()
    }

    fn assert_lead_folder_untouched(&self) {
        assert_eq!(
            self.lead_entries(),
            BTreeSet::from([PathBuf::from("notes.txt")])
        );
        assert_eq!(
            std::fs::read_to_string(self.lead().join("notes.txt")).unwrap(),
            NOTES
        );
    }
}

fn record<'a>(trace: &'a [Value], kind: &str) -> &'a Value {
    trace
        .iter()
        .find(|record| record["event_type"] == kind)
        .unwrap_or_else(|| panic!("no {kind} in {trace:?}"))
}

/// The five calls a peer's model makes, then its answer: the probe reads and writes the lead
/// folder, `bash` reads it, writes it with a builtin redirect, and reads beside it.
fn peer_model(lead: &Path) -> Model {
    let through = format!("murmur-host{}/notes.txt", lead.display());
    let cat = format!("cat {}/notes.txt", lead.display());
    let write = format!("echo x > {}/written.txt", lead.display());
    let beside = format!("cat {}/../elsewhere/secret.txt", lead.display());
    Model::new(move |n| match n {
        1 => common::tool_use_response(
            "toolu_probe_read",
            PROBE,
            json!({"op": "read", "path": through}),
        ),
        2 => common::tool_use_response(
            "toolu_probe_write",
            PROBE,
            json!({"op": "write", "path": through}),
        ),
        3 => common::tool_use_response("toolu_cat", "bash", json!({ "command": cat })),
        4 => common::tool_use_response("toolu_write", "bash", json!({ "command": write })),
        5 => common::tool_use_response("toolu_beside", "bash", json!({ "command": beside })),
        _ => end_turn(n, "tried the lead folder"),
    })
}

fn result(model: &Model, id: &str) -> String {
    common::tool_result_text(&model.requests(), id)
        .unwrap_or_else(|| panic!("no tool result for {id}"))
}

/// The line after `Work folder:` in the first `system` text `model` received.
fn line_after_work_folder(model: &Model) -> Option<String> {
    let system = common::system_text(&model.requests()[0]["system"]).unwrap();
    let mut lines = system
        .lines()
        .skip_while(|line| !line.starts_with("Work folder: ./"));
    lines.next().expect("a Work folder: line");
    lines.next().map(str::to_string)
}

/// A `reads_lead` peer reads the lead folder through its WASM tool and its shell, and writes it
/// through neither; a peer without the flag reaches it through nothing. Each is told, granted and
/// reported exactly that, on every contained tier this host reaches.
#[test]
fn ns_a_member_reads_the_lead_folder_and_cannot_write_it() {
    for tier in common::tiers("ns_a_member_reads_the_lead_folder_and_cannot_write_it") {
        let lead_folder = LeadFolder::new();
        let lead = lead_model(&["reader", "other"]);
        let reader = peer_model(&lead_folder.canonical);
        let other = peer_model(&lead_folder.canonical);
        let formation = Formation::new(
            lead_folder,
            &[
                ("lead", lead_manifest(&lead.server.endpoint), false),
                ("reader", peer_manifest(&reader.server.endpoint), true),
                ("other", peer_manifest(&other.server.endpoint), false),
            ],
        );

        let _lock = launch_lock();
        let mut launcher = formation.launch(&[
            "--workdir",
            formation.lead().to_str().unwrap(),
            "--containment",
            tier,
            "--task",
            "go",
            "--json",
        ]);
        let line = launcher.next_json().1;
        let readiness = launcher.next_json().1;
        let status = launcher.wait();
        assert_eq!(
            status.code(),
            Some(0),
            "{tier} stderr:\n{}",
            launcher.stderr()
        );
        let formation_id = line["formation_id"].as_str().unwrap();

        // The formation line names the lent folder on the flagged peer alone.
        let lent: Vec<(&str, &Value)> = line["peers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|peer| (peer["name"].as_str().unwrap(), &peer["lead_folder"]))
            .collect();
        let canonical = formation.canonical();
        assert_eq!(
            lent,
            [("reader", &json!(canonical)), ("other", &Value::Null)],
            "{tier}: {line}"
        );

        // reader: the probe and `cat` read the folder; the probe's write, the redirect and the
        // read beside the folder fail.
        let read = result(&reader, "toolu_probe_read");
        assert!(
            read.contains(NOTES) && !read.contains("err:"),
            "{tier}: {read}"
        );
        let written = result(&reader, "toolu_probe_write");
        assert!(written.contains("err:"), "{tier}: {written}");
        assert!(result(&reader, "toolu_cat").contains(NOTES), "{tier}");
        assert!(!result(&reader, "toolu_beside").contains(SECRET), "{tier}");
        // other: nothing reaches the folder.
        assert!(
            result(&other, "toolu_probe_read").contains("err:"),
            "{tier}"
        );
        assert!(
            result(&other, "toolu_probe_write").contains("err:"),
            "{tier}"
        );
        assert!(!result(&other, "toolu_cat").contains(NOTES), "{tier}");
        assert!(!result(&other, "toolu_beside").contains(SECRET), "{tier}");
        formation.assert_lead_folder_untouched();

        // reader is granted the folder, read-only, beside no host path, and its probe holds it as
        // its one extra root.
        let mechanism = if tier == "sealed" { "bind" } else { "landlock" };
        let reader_trace = formation.trace_of(formation_id, "reader");
        let grants = &record(&reader_trace, "session_start")["effective_grants"];
        assert_eq!(
            grants["lead_folder"],
            json!({
                "path": canonical,
                "access": "read",
                "mechanism": mechanism,
                "credential_location": null,
            }),
            "{tier}"
        );
        assert_eq!(grants["host_paths"], json!([]), "{tier}");
        let probe = grants["preopens"]
            .as_array()
            .unwrap()
            .iter()
            .find(|preopen| preopen["artifact"] == PROBE_ARTIFACT || preopen["artifact"] == PROBE)
            .unwrap_or_else(|| panic!("no probe preopen in {grants}"));
        let roots = probe["extra_roots"].as_array().unwrap();
        assert_eq!(roots.len(), 1, "{tier}: {probe}");
        assert_eq!(roots[0]["source"], "lead_folder", "{tier}: {probe}");
        let other_trace = formation.trace_of(formation_id, "other");
        let other_grants = &record(&other_trace, "session_start")["effective_grants"];
        assert_eq!(other_grants["lead_folder"], Value::Null, "{tier}");

        // reader is told the folder right under its work folder; other is told nothing.
        let told = line_after_work_folder(&reader).unwrap_or_default();
        assert!(
            told.starts_with(&format!("Lead work folder: {canonical} (read-only)")),
            "{tier}: {told}"
        );
        let other_system = common::system_text(&other.requests()[0]["system"]).unwrap();
        assert!(!other_system.contains("Lead work folder"), "{tier}");

        assert_no_member_remains(
            formation.project.path(),
            &reported_pids(&line, Some(&readiness)),
            Duration::from_secs(30),
        );
    }
}

/// A `reads_lead` peer on `transport: process` reads the lead folder through its harness's
/// bridged `bash` and cannot write it, and its harness is told the folder.
#[test]
fn ns_a_process_member_reads_the_lead_folder_and_cannot_write_it() {
    if common::skip_without_host_support(
        "ns_a_process_member_reads_the_lead_folder_and_cannot_write_it",
    ) {
        return;
    }
    let lead = lead_model(&["reader"]);
    let lead_folder = LeadFolder::new();
    let lead_path = lead_folder.canonical.display().to_string();
    // Off `/tmp`: the harness runs under the member's class, which reaches it at its host path.
    let harness_dir = common::scratch_off_tmp();
    let harness = harness_dir.path().join("harness.sh");
    common::write_fake_harness(
        &harness,
        &format!(
            "export FIXTURE_HARNESS_PROFILE=bridge-call\nexport FIXTURE_BRIDGE_CALL_TOOL=bash\n\
             export FIXTURE_BRIDGE_CALL_ARGS='{{\"command\":\"cat {lead_path}/notes.txt; echo x > \
             {lead_path}/written.txt\"}}'\n"
        ),
    );
    let formation = Formation::new(
        lead_folder,
        &[
            ("lead", lead_manifest(&lead.server.endpoint), false),
            ("reader", process_peer_manifest(&harness), true),
        ],
    );

    let _lock = launch_lock();
    let mut launcher = formation.launch(&[
        "--workdir",
        formation.lead().to_str().unwrap(),
        "--task",
        "go",
        "--json",
    ]);
    let line = launcher.next_json().1;
    let readiness = launcher.next_json().1;
    let status = launcher.wait();
    assert_eq!(status.code(), Some(0), "stderr:\n{}", launcher.stderr());
    let formation_id = line["formation_id"].as_str().unwrap();

    // The bridged `cat` read the folder, and the answer reached the lead; the write left nothing.
    let answered = lead.requests().last().unwrap().to_string();
    assert!(answered.contains(NOTES), "{answered}");
    formation.assert_lead_folder_untouched();

    let trace = formation.trace_of(formation_id, "reader");
    let grants = &record(&trace, "session_start")["effective_grants"];
    assert_eq!(grants["lead_folder"]["path"], formation.canonical());
    let sha = record(&trace, "harness_start")["system_prompt_sha256"]
        .as_str()
        .unwrap()
        .to_string();
    let sessions = session_dirs(&common::records_group(
        formation.home.path(),
        &formation.formations().join(formation_id).join("reader"),
    ));
    let prompt = std::fs::read_to_string(sessions[0].join("blobs").join(sha)).unwrap();
    assert!(
        prompt.contains(&format!("\nLead work folder: {lead_path} (read-only)")),
        "{prompt}"
    );

    assert_no_member_remains(
        formation.project.path(),
        &reported_pids(&line, Some(&readiness)),
        Duration::from_secs(30),
    );
}

/// A launch that cannot keep the lead folder read-only to a `reads_lead` member is refused with
/// `E-ROS-010` naming it, before any member starts, any formation directory is made or any
/// session records. Without the flag, the same unconfined launch is not refused for it. A member
/// started by hand on a tier with no filesystem rule is refused at staging.
#[test]
fn reads_lead_launches_that_cannot_hold_it_start_nothing() {
    let lead = Model::new(|n| end_turn(n, "done"));
    let placeholder = Model::unused();
    let members = |reads_lead: bool| {
        vec![
            ("lead", lead_manifest(&lead.server.endpoint), false),
            (
                "reader",
                peer_manifest(&placeholder.server.endpoint),
                reads_lead,
            ),
        ]
    };
    let under_tmp = tempfile::tempdir().unwrap();

    enum Row {
        Unconfined,
        WorkdirUnderTmp,
        ReadWriteInside,
        ReadWriteAbove,
    }
    for row in [
        Row::Unconfined,
        Row::WorkdirUnderTmp,
        Row::ReadWriteInside,
        Row::ReadWriteAbove,
    ] {
        let formation = Formation::new(LeadFolder::new(), &members(true));
        let lead_dir = formation.lead().to_str().unwrap().to_string();
        let mut args = vec!["--workdir".to_string(), lead_dir.clone()];
        match row {
            Row::Unconfined => args.push("--unconfined".to_string()),
            Row::WorkdirUnderTmp => args[1] = under_tmp.path().display().to_string(),
            Row::ReadWriteInside | Row::ReadWriteAbove => {
                let entry = if matches!(row, Row::ReadWriteInside) {
                    let inside = formation.lead().join("out");
                    std::fs::create_dir(&inside).unwrap();
                    inside
                } else {
                    // The lead folder's own parent, the scratch folder holding it.
                    formation.lead().parent().unwrap().to_path_buf()
                };
                std::fs::create_dir_all(formation.home.path().join(".murmur")).unwrap();
                std::fs::write(
                    formation.home.path().join(".murmur/config.yaml"),
                    format!(
                        "host_paths:\n  - path: {}\n    access: read-write\n",
                        entry.display()
                    ),
                )
                .unwrap();
            }
        }
        args.extend(["--task", "go", "--json"].map(str::to_string));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();

        let mut launcher = formation.launch(&args);
        let status = launcher.wait();
        let stderr = launcher.stderr();
        assert_eq!(status.code(), Some(1), "{stderr}");
        let refusals: Vec<&str> = stderr
            .lines()
            .filter(|line| line.contains("error["))
            .collect();
        assert_eq!(refusals.len(), 1, "{stderr}");
        assert!(refusals[0].contains("error[E-ROS-010]"), "{stderr}");
        assert!(refusals[0].contains("'reader'"), "{stderr}");
        assert!(launcher.stdout().is_empty(), "{:?}", launcher.stdout());
        assert!(!formation.formations().exists(), "{stderr}");
        assert!(
            !common::records_root(formation.home.path()).exists(),
            "{stderr}"
        );
    }

    // The same unconfined launch with no member reading the lead folder starts the formation.
    let formation = Formation::new(LeadFolder::new(), &members(false));
    let _lock = launch_lock();
    let mut launcher = formation.launch(&[
        "--workdir",
        formation.lead().to_str().unwrap(),
        "--unconfined",
        "--task",
        "go",
        "--json",
    ]);
    let status = launcher.wait();
    let stderr = launcher.stderr();
    assert!(!stderr.contains("E-ROS-010"), "{stderr}");
    assert!(
        launcher
            .stdout()
            .iter()
            .any(|line| line.contains("formation_id")),
        "{status:?} {stderr}"
    );

    // A member's own `mur run`, lent the folder on the unconfined stance, is refused at staging
    // and records no session.
    let formation = Formation::new(LeadFolder::new(), &members(true));
    let workdir = formation.home.path().join("member");
    std::fs::create_dir_all(&workdir).unwrap();
    let output = Command::new(assert_cmd::cargo::cargo_bin("mur"))
        .args([
            "run",
            "--capsule",
            "local/reader",
            "--capsule-version",
            "0.1.0",
            "--workdir",
            workdir.to_str().unwrap(),
            "--store-root",
            formation.project.path().to_str().unwrap(),
            "--lead-folder",
            formation.lead().to_str().unwrap(),
            "--unconfined",
            // One task, then exit, so a launch that is not refused ends rather than waits.
            "--lifecycle-task-acceptance",
            "single",
            "--lifecycle-after-task",
            "exit",
            "--task",
            "go",
        ])
        .current_dir(formation.project.path())
        .env("HOME", formation.home.path())
        .env_remove(capsule_runtime::formation::FORMATION_ID_ENV)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_ne!(output.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains("error[E-ROS-010]"), "{stderr}");
    assert!(
        session_dirs(&common::records_group(formation.home.path(), &workdir)).is_empty(),
        "{stderr}"
    );
    formation.assert_lead_folder_untouched();
}
