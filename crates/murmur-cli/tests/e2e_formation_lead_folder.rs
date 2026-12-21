//! `mur run --roster --workdir <dir> --context <id>`: the entry member works in a given folder and
//! continues the conversation the id names, while every other member keeps a directory of its own
//! and starts fresh.
//!
//! Every case launches real `mur` processes against a scripted model on loopback. No provider key
//! is used.

use crate::common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::door_capsule::{driver_home, end_turn, DRIVER_NAME, DRIVER_VERSION};
use common::formation::{
    assert_no_member_remains, launch_lock, reported_pids, session_dirs, Launcher,
};
use common::{publish_to_store, read_whole_trace, ScriptedServer};
use serde_json::{json, Value};
use tempfile::TempDir;

/// A scripted model answering request `n` (from 1) with `answer(n, request)`, and every request it
/// has received, recorded on arrival.
struct Model {
    server: ScriptedServer,
    seen: Arc<Mutex<Vec<Value>>>,
}

impl Model {
    fn new(answer: impl Fn(usize, &Value) -> String + Send + 'static) -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        let server = ScriptedServer::start_answering(16, move |request| {
            let mut seen = record.lock().unwrap();
            seen.push(request.clone());
            answer(seen.len(), request)
        });
        Self { server, seen }
    }

    fn requests(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }
}

/// An agent capsule's manifest: the fixture driver against `endpoint`, then `rest`.
fn manifest(endpoint: &str, rest: &str) -> String {
    format!(
        "artifacts:\n  - name: {DRIVER_NAME}\n    version: {DRIVER_VERSION}\n    runtime: driver\n    \
         gateway:\n      endpoint: {endpoint}\n      api_key: test-key\n\
         inference:\n  transport: http\n  model: test-model\n  driver:\n    artifact: {DRIVER_NAME}\n\
         {rest}"
    )
}

/// `mur <args>` run from `cwd` under the scratch `home`, with no formation, door token or spawner
/// inherited from this process, started and read as it runs.
fn launch(home: &Path, cwd: &Path, args: &[&str]) -> Launcher {
    let mut command = Command::new(assert_cmd::cargo::cargo_bin("mur"));
    command
        .args(args)
        .current_dir(cwd)
        .env("HOME", home)
        .env_remove(capsule_runtime::DOOR_TOKEN_ENV)
        .env_remove(capsule_runtime::formation::FORMATION_ID_ENV)
        .env_remove(capsule_runtime::formation::FORMATION_PEERS_ENV)
        .env_remove(capsule_runtime::FORMATION_CHANNEL_ENV)
        .env_remove(capsule_runtime::delegation_plane::DELEGATION_TIMEOUT_ENV)
        .env_remove("MURMUR_SPAWNER");
    Launcher::spawn(command)
}

/// Every path under `root`, relative to it, sorted.
fn relative_paths(root: &Path) -> BTreeSet<PathBuf> {
    fn walk(root: &Path, dir: &Path, paths: &mut BTreeSet<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            paths.insert(path.strip_prefix(root).unwrap().to_path_buf());
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                walk(root, &path, paths);
            }
        }
    }
    let mut paths = BTreeSet::new();
    walk(root, root, &mut paths);
    paths
}

/// [`relative_paths`] of a session's records directory, each per-task `out/result_<task id>.txt`
/// named `out/result_<task>.txt`: task ids are minted per task.
fn session_files(session: &Path) -> BTreeSet<PathBuf> {
    relative_paths(session)
        .into_iter()
        .map(|path| match path.to_str() {
            Some(name) if name.starts_with("out/result_tsk_") => {
                PathBuf::from("out/result_<task>.txt")
            }
            _ => path,
        })
        .collect()
}

/// The conversation record `context` keeps under the record store `store`.
fn conversation_record(home: &Path, store: &str, context: &str) -> PathBuf {
    home.join(".murmur")
        .join("conversations")
        .join(store)
        .join(context)
        .join("conversation.jsonl")
}

fn tempdir(prefix: &str) -> TempDir {
    tempfile::Builder::new().prefix(prefix).tempdir().unwrap()
}

fn records<'a>(trace: &'a [Value], kind: &str) -> Vec<&'a Value> {
    trace
        .iter()
        .filter(|record| record["event_type"] == kind)
        .collect()
}

/// A threaded one-member roster launched with `--workdir` and `--context` leaves what `mur run --capsule`
/// given the same flags leaves: an untouched work folder, one session in that folder's records
/// group after retention, the same files in it, the same answer and the same conversation record,
/// and the second task continues the first's conversation on either side.
#[test]
fn ns_a_one_member_roster_in_a_given_folder_leaves_what_the_capsule_run_leaves() {
    // The answer depends on nothing but the task, so the same task gets the same answer from
    // either side.
    let model = Model::new(|n, request| {
        end_turn(n, &format!("ANSWER: {}", common::last_user_text(request)))
    });
    let home = driver_home();
    publish_to_store(
        &home.path().join(".murmur").join("artifacts"),
        "local/lead",
        "0.1.0",
        "capsule",
        &manifest(
            &model.server.endpoint,
            "lifecycle:\n  task_acceptance: single\n  after_task: exit\n  conversation: threaded\n\
             trace:\n  retain:\n    max_sessions: 1\n",
        ),
        None,
    );
    let project = tempdir("lead-folder-project-");
    std::fs::write(
        project.path().join("roster.yaml"),
        "roster_version: 1\nmembers:\n  - name: lead\n    capsule: local/lead\n    \
         version: 0.1.0\n    entry: true\n",
    )
    .unwrap();
    let roster_folder = tempdir("lead-folder-roster-");
    let capsule_folder = tempdir("lead-folder-capsule-");
    let cwd = tempdir("lead-folder-cwd-");
    let project_path = project.path().to_str().unwrap();
    let roster_path = roster_folder.path().to_str().unwrap();
    let capsule_path = capsule_folder.path().to_str().unwrap();

    let _lock = launch_lock();
    for task in ["first", "second"] {
        let mut launcher = launch(
            home.path(),
            cwd.path(),
            &[
                "run",
                "--roster",
                project_path,
                "--workdir",
                roster_path,
                "--context",
                "ctx-roster",
                "--task",
                task,
                "--json",
            ],
        );
        let formation = launcher.next_json().1;
        let readiness = launcher.next_json().1;
        assert_eq!(formation["peers"], json!([]), "{formation}");
        assert_eq!(readiness["workdir"], roster_path, "{readiness}");
        let status = launcher.wait();
        assert_eq!(status.code(), Some(0), "stderr:\n{}", launcher.stderr());
        assert_no_member_remains(
            roster_folder.path(),
            &reported_pids(&formation, Some(&readiness)),
            Duration::from_secs(30),
        );
    }
    for task in ["first", "second"] {
        let mut launcher = launch(
            home.path(),
            cwd.path(),
            &[
                "run",
                "--capsule",
                "local/lead",
                "--capsule-version",
                "0.1.0",
                "--workdir",
                capsule_path,
                "--context",
                "ctx-capsule",
                "--task",
                task,
                "--json",
            ],
        );
        let readiness = launcher.next_json().1;
        assert_eq!(readiness["workdir"], capsule_path, "{readiness}");
        let status = launcher.wait();
        assert_eq!(status.code(), Some(0), "stderr:\n{}", launcher.stderr());
    }

    // Neither side writes into its work folder.
    assert_eq!(
        relative_paths(roster_folder.path()),
        relative_paths(capsule_folder.path())
    );
    assert!(relative_paths(roster_folder.path()).is_empty());

    // `trace.retain` kept one session of each work folder's records group: the same files, the
    // same answer.
    let roster_sessions = session_dirs(&common::records_group(home.path(), roster_folder.path()));
    let capsule_sessions = session_dirs(&common::records_group(home.path(), capsule_folder.path()));
    assert_eq!(roster_sessions.len(), 1, "{roster_sessions:?}");
    assert_eq!(capsule_sessions.len(), 1, "{capsule_sessions:?}");
    assert_eq!(
        session_files(&roster_sessions[0]),
        session_files(&capsule_sessions[0])
    );
    let answer = |session: &Path| std::fs::read(session.join("out").join("result.txt")).unwrap();
    assert_eq!(answer(&roster_sessions[0]), answer(&capsule_sessions[0]));

    // The entry member resolved from the project and recorded nothing there; a roster with no
    // peers makes no formation directory.
    assert!(session_dirs(&common::records_group(home.path(), project.path())).is_empty());
    assert!(!home.path().join(".murmur").join("formations").exists());

    // Each side's second task carries its first task's conversation.
    let requests = model.requests();
    assert_eq!(requests.len(), 4, "{requests:?}");
    for second in [&requests[1], &requests[3]] {
        let text = second["messages"].to_string();
        assert!(text.contains("first"), "{text}");
        assert!(text.contains("ANSWER: first"), "{text}");
    }
    for context in ["ctx-roster", "ctx-capsule"] {
        let record = conversation_record(home.path(), "lead", context);
        assert!(record.is_file(), "{}", record.display());
    }
}

/// The worker's answer `WORKER-<n>` in `text`, if it holds one.
fn worker_answer(text: &str) -> Option<String> {
    let start = text.find("WORKER-")?;
    let digits: String = text[start + "WORKER-".len()..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    (!digits.is_empty()).then(|| format!("WORKER-{digits}"))
}

/// Whether the last user message of `request` carries a tool result.
fn answers_a_tool(request: &Value) -> bool {
    request["messages"]
        .as_array()
        .and_then(|messages| messages.iter().rev().find(|m| m["role"] == "user"))
        .and_then(|message| message["content"].as_array())
        .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "tool_result"))
}

/// Launched twice with the same `--context`, a two-member roster's threaded lead continues its
/// conversation inside a new formation and still calls its worker, which starts fresh in a
/// directory of the new formation. The lead records under the given folder, never the project's.
#[test]
fn ns_a_resumed_lead_still_calls_its_member_and_its_member_starts_fresh() {
    // A new task calls the worker; the call's started result ends the turn; the worker's answer
    // ends the task with `LEAD-<n>` and that answer.
    let lead = Model::new(|n, request| {
        let text = common::last_user_text(request);
        if let Some(answer) = worker_answer(&text) {
            end_turn(n, &format!("LEAD-{n} heard {answer}"))
        } else if answers_a_tool(request) {
            end_turn(n, "waiting")
        } else {
            common::tool_use_response(
                &format!("toolu_call_{n}"),
                "call-member",
                json!({"member": "worker", "task": "Write one line."}),
            )
        }
    });
    let worker = Model::new(|n, _| end_turn(n, &format!("WORKER-{n}")));
    let home = driver_home();
    let project = tempdir("lead-folder-team-");
    let store = project.path().join(".murmur").join("artifacts");
    let door = "network:\n  authentication:\n    scheme: bearer\n";
    publish_to_store(
        &store,
        "local/lead",
        "0.1.0",
        "capsule",
        &manifest(
            &lead.server.endpoint,
            &format!(
                "capabilities:\n  network:\n    allow: [localhost]\n\
                 lifecycle:\n  task_acceptance: single\n  after_task: exit\n  \
                 conversation: threaded\n{door}"
            ),
        ),
        None,
    );
    publish_to_store(
        &store,
        "local/worker",
        "0.1.0",
        "capsule",
        &manifest(
            &worker.server.endpoint,
            &format!(
                "lifecycle:\n  task_acceptance: queue\n  after_task: sleep\n  \
                 conversation: threaded\n\
                 exports:\n  peer_tasks:\n    accept: true\n{door}"
            ),
        ),
        None,
    );
    std::fs::write(
        project.path().join("roster.yaml"),
        "roster_version: 1\nmembers:\n  - name: lead\n    capsule: local/lead\n    \
         version: 0.1.0\n    entry: true\n  - name: worker\n    capsule: local/worker\n    \
         version: 0.1.0\nreachability:\n  - from: lead\n    to: [worker]\n",
    )
    .unwrap();
    let folder = tempdir("lead-folder-work-");
    let folder_path = folder.path().to_str().unwrap();
    let lead_records = common::records_group(home.path(), folder.path());

    let _lock = launch_lock();
    let mut formations = Vec::new();
    let mut lead_requests_before = 0;
    let mut sessions_before = Vec::new();
    for task in ["first", "second"] {
        let mut launcher = launch(
            home.path(),
            project.path(),
            &[
                "run",
                "--roster",
                ".",
                "--workdir",
                folder_path,
                "--context",
                "ctx-team",
                "--task",
                task,
                "--json",
            ],
        );
        let formation = launcher.next_json().1;
        let readiness = launcher.next_json().1;
        assert_eq!(readiness["workdir"], folder_path, "{readiness}");
        let status = launcher.wait();
        assert_eq!(status.code(), Some(0), "stderr:\n{}", launcher.stderr());
        let pids = reported_pids(&formation, Some(&readiness));
        assert_no_member_remains(folder.path(), &pids, Duration::from_secs(30));
        assert_no_member_remains(project.path(), &pids, Duration::from_secs(30));
        if task == "first" {
            lead_requests_before = lead.requests().len();
            sessions_before = session_dirs(&lead_records);
        }
        formations.push(formation);
    }
    let formation_ids: Vec<&str> = formations
        .iter()
        .map(|formation| formation["formation_id"].as_str().unwrap())
        .collect();
    assert_ne!(formation_ids[0], formation_ids[1]);

    // The second launch's first lead request carries the first launch's whole conversation and
    // still offers `call-member`.
    let requests = lead.requests();
    let first_answer = common::last_user_text(&requests[lead_requests_before - 1]);
    let first_answer = worker_answer(&first_answer).expect("the worker's first answer");
    assert_eq!(first_answer, "WORKER-1");
    let resumed = &requests[lead_requests_before];
    let messages = resumed["messages"].to_string();
    let first_ending = format!("LEAD-{lead_requests_before} heard WORKER-1");
    for carried in ["first", "second", first_ending.as_str(), "WORKER-1"] {
        assert!(messages.contains(carried), "{carried}: {messages}");
    }
    let tools: Vec<&str> = resumed["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool["name"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert!(tools.contains(&"call-member"), "{tools:?}");
    let last = requests.last().unwrap();
    assert!(common::last_user_text(last).contains("WORKER-2"), "{last}");

    // The second lead session records under the given folder and called its worker again.
    let sessions = session_dirs(&lead_records);
    let second: Vec<&PathBuf> = sessions
        .iter()
        .filter(|session| !sessions_before.contains(session))
        .collect();
    assert_eq!(second.len(), 1, "{sessions:?}");
    let trace = read_whole_trace(&second[0].join("trace.jsonl"));
    let calls = records(&trace, "member_call");
    assert_eq!(calls.len(), 1, "{trace:?}");
    assert_eq!(calls[0]["status"], "completed", "{}", calls[0]);
    assert!(session_dirs(&common::records_group(home.path(), project.path())).is_empty());
    assert!(relative_paths(folder.path()).is_empty());

    // The worker started fresh in a directory of the second formation. It is threaded, so a
    // context carried over from the first launch would put that launch's turns in its request.
    let worker_requests = worker.requests();
    assert_eq!(worker_requests.len(), 2, "{worker_requests:?}");
    let fresh = &worker_requests[1];
    let user_turns = fresh["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .count();
    assert_eq!(user_turns, 1, "{fresh}");
    let fresh_text = fresh["messages"].to_string();
    assert!(!fresh_text.contains("WORKER-1"), "{fresh_text}");
    assert!(!fresh_text.contains("LEAD-"), "{fresh_text}");
    let worker_dir = home
        .path()
        .join(".murmur")
        .join("formations")
        .join(formation_ids[1])
        .join("worker");
    assert_eq!(
        formations[1]["peers"][0]["workdir"],
        worker_dir.display().to_string()
    );
}
