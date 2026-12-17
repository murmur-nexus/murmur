//! A delegating capsule killed outright takes its delegated children with it, and one that ends
//! on its own ends them first.
//!
//! Every case runs the real thing: `mur-roost` on a loopback port over a real registry, the
//! delegating capsule as its own `mur run` process — alone, or as a formation's entry member under
//! `mur run --roster` — and its children launched by its own runtime. The delegating process is
//! then ended by `SIGKILL`, by `SIGTERM`, or by its own clean exit, and what is measured is how
//! long its children take to go: through their spawner lifelines when the parent is killed, and
//! through the delegating task itself otherwise.
//!
//! Every child's directory is unique and is on its command line as `--workdir`, so "the child is
//! gone" is "no process on the host names that directory".

#![cfg(target_os = "linux")]

use crate::common;

use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use common::door_capsule::{message, returning_immediately, rpc, DRIVER_NAME, DRIVER_VERSION};
use common::formation::{launch_lock, processes_mentioning};
use common::{
    event_kinds as kinds, never_replying, publish_to_store, read_whole_trace as read_trace, signal,
    tool_use_response, ScriptedServer,
};
use mur_roost::{authority::SpawnAuthority, State};
use serde_json::{json, Value};
use tempfile::TempDir;

const VERSION: &str = "0.1.0";
/// The sub-capsule whose model never answers: its task never leaves `working`, so nothing but its
/// spawner lifeline ends it.
const MUTE: &str = "mute-worker";
/// The sub-capsule that delegates to [`MUTE`] in its turn.
const RELAY: &str = "relay";
/// The sub-capsule that answers, after [`SLOW_ANSWER_DELAY`], and exits.
const SLOW: &str = "slow-worker";
/// How long [`SLOW`]'s model takes to answer.
const SLOW_ANSWER_DELAY: Duration = Duration::from_secs(3);
/// What [`SLOW`]'s model answers: it lands in the child's result file and nowhere in its parent's
/// context.
const SLOW_ANSWER: &str = "SLOW-WORKER-ANSWER-7Q2X";

/// How long a child may take to go once its spawner has: the runtime's teardown deadline, with
/// room for a loaded host.
const ONE_LEVEL: Duration = Duration::from_secs(30);
/// The same for a grandchild, two levels below the process that was killed.
const TWO_LEVELS: Duration = Duration::from_secs(60);
/// How long a delegation may take to start.
const START_LIMIT: Duration = Duration::from_secs(240);

const SPAWNER_CLOSED: &str = "spawner lifeline closed — the session that delegated to this one \
                              has ended";

// ── A daemon, a registry and a HOME ───────────────────────────────────────────

/// One case's world: a scratch `HOME` whose store is the daemon's registry, the daemon, and the
/// mute worker's endpoint.
struct World {
    home: TempDir,
    registry: PathBuf,
    roost_url: String,
    _state: Arc<State>,
}

/// An agent capsule's manifest body against `endpoint`, reaching every loopback port, with
/// `extra` spliced into `capabilities` and `tail` appended.
fn agent_body(endpoint: &str, capabilities_extra: &str, lifecycle: &str, tail: &str) -> String {
    format!(
        "artifacts:\n  - name: {DRIVER_NAME}\n    version: {DRIVER_VERSION}\n    runtime: driver\n    \
         gateway:\n      endpoint: {endpoint}\n      api_key: test-key\n\
         capabilities:\n  network:\n    allow: [localhost, 127.0.0.1]\n{capabilities_extra}\
         {lifecycle}\
         inference:\n  transport: http\n  model: test-model\n  driver:\n    artifact: {DRIVER_NAME}\n\
         {tail}"
    )
}

const QUEUE_SLEEP: &str = "lifecycle:\n  task_acceptance: queue\n  after_task: sleep\n";

fn spawn_allow(names: &[&str]) -> String {
    let entries: Vec<String> = names.iter().map(|name| common::local(name)).collect();
    format!("  spawn:\n    allow: [{}]\n", entries.join(", "))
}

impl World {
    /// A daemon that admits `top_level` as registrants, over a registry holding the driver and the
    /// mute worker.
    fn new(top_level: &[&str]) -> Self {
        let home = TempDir::new().unwrap();
        let registry = home.path().join(".murmur").join("artifacts");
        std::fs::create_dir_all(&registry).unwrap();
        publish_to_store(
            &registry,
            DRIVER_NAME,
            DRIVER_VERSION,
            "driver",
            &format!(
                "runtime: driver\nupstream_auth:\n  header: x-api-key\n  value: \"{{key}}\"\n{}",
                common::FIXTURE_DRIVER_MODELS
            ),
            Some((
                "tool.wasm",
                &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
            )),
        );
        publish_to_store(
            &registry,
            &common::local(MUTE),
            VERSION,
            "capsule",
            &agent_body(&never_replying(), "", QUEUE_SLEEP, ""),
            None,
        );

        let state = Arc::new(State {
            jobs: Arc::new(Mutex::new(std::collections::HashMap::new())),
            registry_path: registry.clone(),
            spawn_allow: top_level.iter().map(|name| common::local(name)).collect(),
            max_depth: mur_roost::bounds::DEFAULT_MAX_DEPTH,
            max_concurrent: mur_roost::bounds::DEFAULT_MAX_CONCURRENT,
            max_live_capsules: u32::MAX,
            inherited: Default::default(),
            authority: Arc::new(SpawnAuthority::generate().unwrap()),
        });
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let roost_url = format!("http://{}", listener.local_addr().unwrap());
        let accept = Arc::clone(&state);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = Arc::clone(&accept);
                thread::spawn(move || mur_roost::handle_connection(stream, state));
            }
        });
        Self {
            home,
            registry,
            roost_url,
            _state: state,
        }
    }

    /// Compile the driver into this world's `HOME`, so no session compiles it while a deadline
    /// counts down.
    fn precompile_driver(&self) {
        let driver = murmur_artifact::LocalRegistry::new(&self.registry).artifact_path_for(
            &murmur_artifact::ArtifactName::parse(DRIVER_NAME).unwrap(),
            DRIVER_VERSION,
        );
        let output = self
            .mur(self.home.path(), &["precompile", driver.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn publish(&self, name: &str, body: &str) {
        publish_to_store(
            &self.registry,
            &common::local(name),
            VERSION,
            "capsule",
            body,
            None,
        );
    }

    /// `mur <args>` in `dir`, under this world's `HOME` and daemon, with nothing a launch could
    /// mistake for a formation, a spawner or a lifeline inherited from this process.
    fn mur(&self, dir: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin("mur"));
        command
            .args(args)
            .current_dir(dir)
            .env("HOME", self.home.path())
            .env("MURMUR_ROOST_URL", &self.roost_url)
            .env_remove(capsule_runtime::MUR_BINARY_ENV)
            .env_remove(capsule_runtime::DOOR_TOKEN_ENV)
            .env_remove(capsule_runtime::formation::FORMATION_ID_ENV)
            .env_remove(capsule_runtime::formation::FORMATION_PEERS_ENV)
            .env_remove(capsule_runtime::FORMATION_CHANNEL_ENV)
            .env_remove(capsule_runtime::FORMATION_LIFELINE_ENV)
            .env_remove(capsule_runtime::SPAWNER_LIFELINE_ENV)
            .env_remove(capsule_runtime::delegation::SPAWNER_ENV);
        command
    }
}

/// A model whose first reply calls `delegate-task` on `capsule`, and whose every later request
/// is answered by `then` — or, with `None`, held unanswered for as long as the test runs.
fn delegating_model(capsule: &str, then: Option<String>) -> ScriptedServer {
    let calls = AtomicUsize::new(0);
    let capsule = capsule.to_string();
    ScriptedServer::start_answering(8, move |_| {
        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return tool_use_response(
                "toolu_delegate",
                "delegate-task",
                json!({"capsule": capsule, "version": VERSION, "task": "hold the line"}),
            );
        }
        match &then {
            Some(reply) => reply.clone(),
            None => {
                thread::sleep(Duration::from_secs(900));
                common::door_capsule::end_turn(9, "too late")
            }
        }
    })
}

// ── A process this test started ───────────────────────────────────────────────

/// A `mur` process, its stdout lines as they arrive and its stderr kept.
struct Proc {
    child: Child,
    lines: mpsc::Receiver<String>,
    stderr: Arc<Mutex<String>>,
}

impl Proc {
    fn spawn(mut command: Command, tag: &'static str) -> Self {
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let (line_tx, lines) = mpsc::channel::<String>();
        let stdout = child.stdout.take().unwrap();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = line_tx.send(line);
            }
        });
        let stderr = Arc::new(Mutex::new(String::new()));
        let sink = Arc::clone(&stderr);
        let err = child.stderr.take().unwrap();
        thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                eprintln!("[{tag}] {line}");
                let mut sink = sink.lock().unwrap();
                sink.push_str(&line);
                sink.push('\n');
            }
        });
        Self {
            child,
            lines,
            stderr,
        }
    }

    /// The next stdout line that is a JSON object.
    fn next_json(&self) -> Value {
        let deadline = Instant::now() + START_LIMIT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let line = self
                .lines
                .recv_timeout(remaining)
                .unwrap_or_else(|_| panic!("no JSON line; stderr:\n{}", self.stderr()));
            if let Ok(value @ Value::Object(_)) = serde_json::from_str::<Value>(&line) {
                return value;
            }
        }
    }

    fn stderr(&self) -> String {
        self.stderr.lock().unwrap().clone()
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    /// `SIGKILL`, and reap.
    fn kill(&mut self) {
        signal(self.pid(), libc::SIGKILL);
        let _ = self.child.wait();
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A standalone delegating capsule: `mur run --manifest <project>/murmur.yaml --json`.
struct Parent {
    _project: TempDir,
    proc: Proc,
    startup: Value,
    _model: ScriptedServer,
}

impl Parent {
    /// Publish `name` with `body` (its daemon envelope), write the same manifest into a project of
    /// its own, start it, and wait for its readiness line. `prepare` adjusts the command first.
    fn start(
        world: &World,
        name: &str,
        body: &str,
        model: ScriptedServer,
        prepare: impl FnOnce(&mut Command),
    ) -> Self {
        world.publish(name, body);
        let project = tempfile::Builder::new()
            .prefix("spawner-parent-")
            .tempdir()
            .unwrap();
        std::fs::write(
            project.path().join("murmur.yaml"),
            format!("name: {name}\nversion: {VERSION}\n{body}"),
        )
        .unwrap();
        let mut command = world.mur(
            project.path(),
            &["run", "--manifest", "murmur.yaml", "--json"],
        );
        prepare(&mut command);
        let proc = Proc::spawn(command, "parent");
        let startup = proc.next_json();
        Self {
            _project: project,
            proc,
            startup,
            _model: model,
        }
    }

    fn url(&self) -> String {
        self.startup["url"].as_str().unwrap().to_string()
    }

    fn session_id(&self) -> String {
        self.startup["session_id"].as_str().unwrap().to_string()
    }

    fn records_dir(&self) -> PathBuf {
        PathBuf::from(self.startup["records_dir"].as_str().unwrap())
    }

    fn submit(&self) {
        let sent = rpc(
            &self.url(),
            None,
            "SendMessage",
            returning_immediately(message("m-delegate", "delegate")),
        );
        assert_eq!(sent.status, 200, "{sent:?}");
    }
}

// ── Finding what a delegation left on disk ────────────────────────────────────

/// One delegation as the delegating session recorded it, and where its child lives.
struct Delegation {
    delegation_id: String,
    child_session_id: String,
    /// The child's `--workdir`: `children/<capsule>-<16 hex>` in the delegating session's records
    /// directory, as its `delegation_start` names it.
    child_workdir: PathBuf,
    /// The child's records directory, as `delegation_start` names it: its trace, its bootstrap log
    /// and its `completion.json`.
    child_records: PathBuf,
}

impl Delegation {
    /// The child's own directory, its `--workdir`.
    fn child_dir(&self) -> PathBuf {
        self.child_workdir.clone()
    }

    fn trace(&self) -> Vec<Value> {
        read_trace(&self.child_records.join("trace.jsonl"))
    }

    fn bootstrap_log(&self) -> String {
        std::fs::read_to_string(self.child_records.join("logs").join("bootstrap.log"))
            .unwrap_or_default()
    }

    /// The child's own `mur run`: the one process whose `--workdir` is its directory.
    fn processes(&self) -> Vec<(u32, String)> {
        processes_mentioning(&format!(
            "{} --workdir-identity",
            self.child_dir().display()
        ))
    }
}

/// Wait until the delegated child has started its task.
///
/// [`await_delegation`] returns once the child's `session_start` is on disk, which is before the
/// task has been handed over and begun. A spawner that dies in between leaves the child no task to
/// cancel, so a test that asserts the child's cancelled task waits for this first. How long the
/// hand-over takes depends on the load of the host.
fn await_child_task(delegation: &Delegation) {
    let deadline = Instant::now() + START_LIMIT;
    while !delegation
        .trace()
        .iter()
        .any(|event| event["event_type"] == "task_start")
    {
        assert!(
            Instant::now() < deadline,
            "the child never started its task: {:?}",
            kinds(&delegation.trace())
        );
        thread::sleep(Duration::from_millis(50));
    }
}

/// Wait for the session whose records directory is `records` to record a `delegation_start`
/// whose child has written its own `session_start`.
fn await_delegation(records: &Path) -> Delegation {
    let deadline = Instant::now() + START_LIMIT;
    loop {
        let trace = std::fs::read_to_string(records.join("trace.jsonl")).unwrap_or_default();
        let events: Vec<Value> = trace
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        assert!(
            !events
                .iter()
                .any(|event| event["event_type"] == "delegation"
                    && (event["outcome"] == "failed" || event["outcome"] == "refused")),
            "the delegation never started: {trace}"
        );
        if let Some(start) = events
            .iter()
            .find(|event| event["event_type"] == "delegation_start")
        {
            let child_records = PathBuf::from(start["child_records_dir"].as_str().unwrap());
            if child_records.join("trace.jsonl").exists() {
                return Delegation {
                    delegation_id: start["delegation_id"].as_str().unwrap().to_string(),
                    child_session_id: start["child_session_id"].as_str().unwrap().to_string(),
                    child_workdir: PathBuf::from(start["child_workdir"].as_str().unwrap()),
                    child_records,
                };
            }
        }
        assert!(
            Instant::now() < deadline,
            "{} never started a delegation",
            records.display()
        );
        thread::sleep(Duration::from_millis(100));
    }
}

/// The running record of `session_id` under `world`'s `HOME`, once it is there: a session writes
/// it after its `session_start`.
fn await_running_record(world: &World, session_id: &str) -> Value {
    let path = world
        .home
        .path()
        .join(".murmur")
        .join("running")
        .join(format!("{session_id}.json"));
    let deadline = Instant::now() + START_LIMIT;
    loop {
        if let Some(record) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|body| serde_json::from_str(&body).ok())
        {
            return record;
        }
        assert!(
            Instant::now() < deadline,
            "{session_id} never wrote {path:?}"
        );
        thread::sleep(Duration::from_millis(100));
    }
}

/// `mur trace show` on the child's own trace: it opens, exits 0, and returns what it printed.
fn trace_show(delegation: &Delegation) -> String {
    let output = Command::new(assert_cmd::cargo::cargo_bin("mur"))
        .args(["trace", "show"])
        .arg(delegation.child_records.join("trace.jsonl"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success(),
        "mur trace show refused the child's trace:\n{}\n{stdout}",
        String::from_utf8_lossy(&output.stderr)
    );
    stdout
}

/// `mur trace show` names how the child ended: its trace's own `session_end.exit_status`, and
/// for a child wound down by its spawner lifeline, the `Spawner ended` row too.
fn assert_trace_show_names_the_ending(delegation: &Delegation, by_spawner: bool) {
    let events = delegation.trace();
    let ended = events
        .iter()
        .rev()
        .find(|event| event["event_type"] == "session_end")
        .unwrap_or_else(|| panic!("the child wrote no session_end: {:?}", kinds(&events)));
    let status = ended["exit_status"].as_str().unwrap();
    let shown = trace_show(delegation);
    assert!(
        shown
            .lines()
            .any(|line| line == format!("status:     {status}")),
        "{shown}"
    );
    assert_eq!(
        shown
            .lines()
            .any(|line| line.starts_with("spawner_ended  ")),
        by_spawner,
        "{shown}"
    );
}

/// How long until no process names `delegation`'s directory, failing past `limit`.
fn gone_within(delegation: &Delegation, since: Instant, limit: Duration) -> Duration {
    loop {
        if delegation.processes().is_empty() {
            return since.elapsed();
        }
        assert!(
            since.elapsed() < limit,
            "{} was still running {limit:?} later: {:?}",
            delegation.child_dir().display(),
            delegation.processes()
        );
        thread::sleep(Duration::from_millis(50));
    }
}

/// A child wound down because its spawner ended: one `spawner_ended` naming `spawned_by` and
/// `delegation_id`, ahead of its cancelled task, its task's end and `session_end`, which is last;
/// no `formation_ended`; and the reason in its `logs/bootstrap.log`, its stderr having gone with
/// its spawner.
fn assert_wound_down_by_spawner(delegation: &Delegation, spawned_by: &str) {
    let events = delegation.trace();
    let kinds = kinds(&events);
    let ended: Vec<usize> = kinds
        .iter()
        .enumerate()
        .filter(|(_, kind)| **kind == "spawner_ended")
        .map(|(index, _)| index)
        .collect();
    assert_eq!(ended.len(), 1, "{kinds:?}");
    let record = &events[ended[0]];
    assert_eq!(record["spawned_by"], spawned_by, "{record}");
    assert_eq!(
        record["delegation_id"],
        delegation.delegation_id.as_str(),
        "{record}"
    );
    let canceled = kinds.iter().position(|kind| *kind == "task_canceled");
    let task_end = events
        .iter()
        .position(|event| event["event_type"] == "task_end" && event["exit_status"] == "canceled");
    let session_end = kinds.iter().position(|kind| *kind == "session_end");
    match (canceled, task_end, session_end) {
        (Some(canceled), Some(task_end), Some(session_end)) => assert!(
            ended[0] < canceled && canceled < task_end && task_end < session_end,
            "{kinds:?}"
        ),
        _ => panic!("the wind-down is incomplete: {kinds:?}"),
    }
    assert_eq!(kinds.last(), Some(&"session_end"), "{kinds:?}");
    assert!(!kinds.contains(&"formation_ended"), "{kinds:?}");
    let log = delegation.bootstrap_log();
    assert!(log.contains(SPAWNER_CLOSED), "{log}");
}

// ── A parent in no formation ──────────────────────────────────────────────────

/// `SIGKILL` of a delegating capsule in no formation, mid-task: its child — mid-task too — is gone
/// within one teardown deadline, its trace saying why.
#[test]
fn a_parent_killed_outright_takes_its_child_with_it() {
    if common::skip_without_host_support("a_parent_killed_outright_takes_its_child_with_it") {
        return;
    }
    let world = World::new(&["lone-parent"]);
    let model = delegating_model(MUTE, None);
    let body = agent_body(&model.endpoint, &spawn_allow(&[MUTE]), QUEUE_SLEEP, "");
    let mut parent = Parent::start(&world, "lone-parent", &body, model, |_| {});
    parent.submit();
    let delegation = await_delegation(&parent.records_dir());
    assert!(
        !delegation.processes().is_empty(),
        "the child is not running"
    );
    await_child_task(&delegation);

    let killed = Instant::now();
    parent.proc.kill();
    let took = gone_within(&delegation, killed, ONE_LEVEL);
    eprintln!(
        "[measure] parent SIGKILL to child exit: {} ms",
        took.as_millis()
    );
    assert_wound_down_by_spawner(&delegation, &parent.session_id());
    assert_trace_show_names_the_ending(&delegation, true);
    let start = &delegation.trace()[0];
    assert_eq!(start["event_type"], "session_start");
    assert!(start.get("formation_id").is_none(), "{start}");
    // A parent with no deadline hands its child none.
    assert_eq!(start["deadline"], Value::Null, "{start}");
}

// ── A child of a child ────────────────────────────────────────────────────────

/// Parent → relay → mute worker, at the daemon's default depth bound. `SIGKILL` of the parent
/// ends the relay through its lifeline; the relay's wind-down cancels its task, and the task ends
/// the grandchild before the relay exits.
#[test]
fn a_grandchild_winds_down_once_its_parent_has() {
    if common::skip_without_host_support("a_grandchild_winds_down_once_its_parent_has") {
        return;
    }
    let world = World::new(&["root-parent"]);
    let relay_model = delegating_model(MUTE, None);
    world.publish(
        RELAY,
        &agent_body(
            &relay_model.endpoint,
            &spawn_allow(&[MUTE]),
            QUEUE_SLEEP,
            "",
        ),
    );
    let model = delegating_model(RELAY, None);
    let body = agent_body(
        &model.endpoint,
        &spawn_allow(&[RELAY, MUTE]),
        QUEUE_SLEEP,
        "",
    );
    let mut parent = Parent::start(&world, "root-parent", &body, model, |_| {});
    parent.submit();
    let relay = await_delegation(&parent.records_dir());
    let grandchild = await_delegation(&relay.child_records);
    assert!(!relay.processes().is_empty() && !grandchild.processes().is_empty());
    await_child_task(&relay);
    await_child_task(&grandchild);

    let killed = Instant::now();
    parent.proc.kill();
    let relay_took = gone_within(&relay, killed, ONE_LEVEL);
    let grandchild_took = gone_within(&grandchild, killed, TWO_LEVELS);
    eprintln!(
        "[measure] parent SIGKILL to relay exit: {} ms; to grandchild exit: {} ms",
        relay_took.as_millis(),
        grandchild_took.as_millis()
    );
    assert_wound_down_by_spawner(&relay, &parent.session_id());
    assert_ended_by_its_parents_task(&grandchild, &relay);
}

/// A child its parent's task ended because the task was cancelled: the parent's trace closes the
/// delegation `terminated` with that reason, after the cancel; the child's own record says its
/// launcher ended it; and the child never heard its spawner lifeline close.
fn assert_ended_by_its_parents_task(child: &Delegation, parent: &Delegation) {
    let events = parent.trace();
    let canceled = events
        .iter()
        .position(|event| event["event_type"] == "task_canceled")
        .unwrap_or_else(|| panic!("the parent's task was not cancelled: {:?}", kinds(&events)));
    let ended = events
        .iter()
        .position(|event| {
            event["event_type"] == "delegation"
                && event["delegation_id"] == child.delegation_id.as_str()
        })
        .unwrap_or_else(|| {
            panic!(
                "the parent never closed the delegation: {:?}",
                kinds(&events)
            )
        });
    assert!(canceled < ended, "{:?}", kinds(&events));
    assert_eq!(events[ended]["outcome"], "terminated", "{}", events[ended]);
    assert_eq!(
        events[ended]["reason"], "the delegating task was cancelled",
        "{}",
        events[ended]
    );
    let completion: Value = serde_json::from_str(
        &std::fs::read_to_string(child.child_records.join("completion.json"))
            .expect("the ended child's outcome is recorded"),
    )
    .unwrap();
    assert_eq!(completion["status"], "terminated", "{completion}");
    assert_eq!(completion["reported_by"], "launcher", "{completion}");
    let child_kinds = kinds_of(&child.trace());
    assert!(
        !child_kinds.iter().any(|kind| kind == "spawner_ended"),
        "{child_kinds:?}"
    );
    common::assert_trace_ends_canceled(&child.child_records.join("trace.jsonl"));
}

// ── A parent that exits on its own ────────────────────────────────────────────

/// The delegating session's own trace, in file order.
fn parent_trace(parent: &Parent) -> Vec<Value> {
    read_trace(&parent.records_dir().join("trace.jsonl"))
}

/// The last user message's text in one provider request.
fn last_user_text(request: &Value) -> String {
    let messages = request["messages"].as_array().cloned().unwrap_or_default();
    let last = messages
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .unwrap_or_else(|| panic!("no user message in {request}"));
    match &last["content"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        other => panic!("unreadable content: {other}"),
    }
}

/// Wait for the process to exit, returning its status and the instant it was seen gone.
fn await_exit(proc: &mut Proc, limit: Duration) -> (std::process::ExitStatus, Instant) {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = proc.child.try_wait().unwrap() {
            return (status, Instant::now());
        }
        assert!(Instant::now() < deadline, "the parent never exited");
        thread::sleep(Duration::from_millis(20));
    }
}

/// A capsule on the default lifecycle — no `lifecycle` block at all — delegates to a sub-capsule
/// that takes a few seconds, and ends its turn. Its task waits, continues with the sub-capsule's
/// outcome, and only then ends; `mur run` exits 0 with the sub-capsule already gone, and nothing
/// warns about a lifecycle that cannot hear back.
#[test]
fn a_parent_that_exits_after_its_task_has_its_childs_answer_first() {
    if common::skip_without_host_support(
        "a_parent_that_exits_after_its_task_has_its_childs_answer_first",
    ) {
        return;
    }
    let world = World::new(&["exiting-parent"]);
    let slow_model = ScriptedServer::start_with_delay(
        vec![common::door_capsule::end_turn(1, SLOW_ANSWER)],
        SLOW_ANSWER_DELAY,
    );
    world.publish(
        SLOW,
        &agent_body(
            &slow_model.endpoint,
            "",
            "lifecycle:\n  task_acceptance: single\n  after_task: exit\n",
            "",
        ),
    );
    // Delegate, end the turn, then answer the continuation — recording when each request came.
    let arrivals = Arc::new(Mutex::new(Vec::<Instant>::new()));
    let seen = Arc::clone(&arrivals);
    let model = ScriptedServer::start_answering(8, move |_| {
        let mut seen = seen.lock().unwrap();
        seen.push(Instant::now());
        match seen.len() {
            1 => tool_use_response(
                "toolu_delegate",
                "delegate-task",
                json!({"capsule": SLOW, "version": VERSION, "task": "answer slowly"}),
            ),
            2 => common::door_capsule::end_turn(2, "delegated"),
            _ => common::door_capsule::end_turn(3, "the worker has answered"),
        }
    });
    let body = agent_body(&model.endpoint, &spawn_allow(&[SLOW]), "", "");
    let mut parent = Parent::start(&world, "exiting-parent", &body, model, |_| {});
    parent.submit();

    let (status, exited) = await_exit(&mut parent.proc, START_LIMIT);
    assert!(status.success(), "{status}: {}", parent.proc.stderr());
    let delegation = await_delegation(&parent.records_dir());
    let running = delegation.processes();
    eprintln!(
        "[measure] processes naming the child dir {} ms after the parent exited: {}",
        exited.elapsed().as_millis(),
        running.len()
    );
    assert!(
        running.is_empty(),
        "the child outlived the parent that had its answer: {running:?}"
    );
    let stderr = parent.proc.stderr();
    assert!(!stderr.contains("W-SEC-020"), "{stderr}");

    // One task, which waited for the delegation and closed it before it ended.
    let trace = parent_trace(&parent);
    let kinds = kinds(&trace);
    let started = kinds.iter().position(|kind| *kind == "delegation_start");
    let ended = trace
        .iter()
        .position(|event| event["event_type"] == "delegation");
    let task_ends: Vec<usize> = kinds
        .iter()
        .enumerate()
        .filter(|(_, kind)| **kind == "task_end")
        .map(|(index, _)| index)
        .collect();
    assert_eq!(task_ends.len(), 1, "{kinds:?}");
    match (started, ended) {
        (Some(started), Some(ended)) => {
            assert!(started < ended && ended < task_ends[0], "{kinds:?}")
        }
        _ => panic!("the delegation is not recorded start to end: {kinds:?}"),
    }
    let line = &trace[ended.unwrap()];
    assert_eq!(line["outcome"], "ok", "{line}");
    assert_eq!(line["reason"], Value::Null, "{line}");
    assert_eq!(line["delegation_id"], delegation.delegation_id.as_str());
    assert_eq!(
        trace[task_ends[0]]["exit_status"], "ok",
        "{}",
        trace[task_ends[0]]
    );
    assert!(
        !trace
            .iter()
            .any(|event| event["event_type"] == "task_start" && event["origin"] == "completion"),
        "the outcome became a task of its own: {kinds:?}"
    );

    // The continuation: the runtime's line, then the fenced outcome ending with the child's
    // answer, which the parent's runtime read once the child had exited.
    let requests = parent._model.requests();
    assert_eq!(requests.len(), 3, "{requests:?}");
    let continued = last_user_text(&requests[2]);
    for said in [
        format!(
            "[delegate-task] delegation {} to {SLOW}@{VERSION} ended ok:",
            delegation.delegation_id
        ),
        format!("source=delegation:{SLOW}"),
        "status: ok".to_string(),
    ] {
        assert!(continued.contains(&said), "missing {said:?}: {continued}");
    }
    assert!(
        continued.ends_with(&format!("result:\n{SLOW_ANSWER}\n</untrusted-content>")),
        "the outcome carries the child's answer: {continued}"
    );
    let arrivals = arrivals.lock().unwrap().clone();
    let waited = arrivals[2].duration_since(arrivals[1]);
    eprintln!(
        "[measure] child answer delay (second to third parent request): {} ms",
        waited.as_millis()
    );
    assert!(
        waited >= Duration::from_millis(2500),
        "the continuation came {waited:?} after the turn ended, before the child could answer"
    );

    // The child finished on its own, reported, and was not wound down by its spawner.
    let completion: Value = serde_json::from_str(
        &std::fs::read_to_string(delegation.child_records.join("completion.json"))
            .expect("the child recorded its outcome"),
    )
    .unwrap();
    assert_eq!(completion["status"], "ok", "{completion}");
    assert_eq!(completion["reported_by"], "child", "{completion}");
    assert_eq!(completion["delivered"], true, "{completion}");
    let child_kinds: Vec<String> = kinds_of(&delegation.trace());
    assert!(
        child_kinds.iter().any(|kind| kind == "session_end"),
        "{child_kinds:?}"
    );
    assert!(
        !child_kinds.iter().any(|kind| kind == "spawner_ended"),
        "{child_kinds:?}"
    );
    drop(slow_model);
}

/// Every event's kind, owned.
fn kinds_of(events: &[Value]) -> Vec<String> {
    kinds(events).into_iter().map(str::to_string).collect()
}

// ── A parent stopped while it waits ───────────────────────────────────────────

/// `SIGTERM` to a default-lifecycle capsule whose task is waiting on a sub-capsule. Termination
/// cancels the task, the task ends its delegation, and only then does the process go: by the time
/// it has exited, no process names the child's directory, and the child was ended by its parent
/// rather than by its lifeline.
#[test]
fn a_parent_stopped_while_it_waits_ends_its_child_first() {
    if common::skip_without_host_support("a_parent_stopped_while_it_waits_ends_its_child_first") {
        return;
    }
    let world = World::new(&["stopped-parent"]);
    let calls = AtomicUsize::new(0);
    let model =
        ScriptedServer::start_answering(8, move |_| match calls.fetch_add(1, Ordering::SeqCst) {
            0 => tool_use_response(
                "toolu_delegate",
                "delegate-task",
                json!({"capsule": MUTE, "version": VERSION, "task": "hold the line"}),
            ),
            _ => common::door_capsule::end_turn(2, "delegated"),
        });
    let body = agent_body(&model.endpoint, &spawn_allow(&[MUTE]), "", "");
    let mut parent = Parent::start(&world, "stopped-parent", &body, model, |_| {});
    parent.submit();
    let delegation = await_delegation(&parent.records_dir());
    let deadline = Instant::now() + START_LIMIT;
    while parent._model.requests().len() < 2 {
        assert!(Instant::now() < deadline, "the turn never ended");
        thread::sleep(Duration::from_millis(50));
    }
    // The turn has been answered; give the task a moment to reach its wait.
    thread::sleep(Duration::from_secs(1));
    assert!(
        !delegation.processes().is_empty(),
        "the child is not running"
    );

    let stopped = Instant::now();
    signal(parent.proc.pid(), libc::SIGTERM);
    let (_, exited) = await_exit(&mut parent.proc, ONE_LEVEL);
    let running = delegation.processes();
    eprintln!(
        "[measure] parent SIGTERM to parent exit: {} ms; processes naming the child dir \
         then: {}",
        exited.duration_since(stopped).as_millis(),
        running.len()
    );
    assert!(
        running.is_empty(),
        "the child outlived its stopped parent: {running:?}"
    );

    let trace = parent_trace(&parent);
    let canceled = trace
        .iter()
        .position(|event| event["event_type"] == "task_canceled")
        .unwrap_or_else(|| panic!("no task_canceled: {:?}", kinds(&trace)));
    assert!(
        trace[canceled]["delegation_ids"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id == delegation.delegation_id.as_str())),
        "{}",
        trace[canceled]
    );
    let ended = trace
        .iter()
        .position(|event| event["event_type"] == "delegation")
        .unwrap_or_else(|| panic!("no delegation line: {:?}", kinds(&trace)));
    assert!(canceled < ended, "{:?}", kinds(&trace));
    assert_eq!(trace[ended]["outcome"], "terminated", "{}", trace[ended]);
    assert_eq!(
        trace[ended]["reason"], "the delegating task was cancelled",
        "{}",
        trace[ended]
    );

    let child_kinds = kinds_of(&delegation.trace());
    assert!(
        !child_kinds.iter().any(|kind| kind == "spawner_ended"),
        "the child was wound down by its lifeline rather than ended by its parent: \
         {child_kinds:?}"
    );
    let completion: Value = serde_json::from_str(
        &std::fs::read_to_string(delegation.child_records.join("completion.json"))
            .expect("the ended child's outcome is recorded"),
    )
    .unwrap();
    assert_eq!(completion["status"], "terminated", "{completion}");
    assert_eq!(completion["reported_by"], "launcher", "{completion}");
    common::assert_trace_ends_canceled(&delegation.child_records.join("trace.jsonl"));
}

// ── A parent whose dispatched child outlives its task ─────────────────────────

/// `SIGTERM` to a `queue` + `sleep` capsule whose first task handed a sub-capsule its work with
/// `dispatch-task` and completed. Nothing waits for the sub-capsule, so only the session's end
/// stops it, and it does so before the process goes: by the time the parent has exited no process
/// names the child's directory, the parent has closed the delegation `terminated` for the
/// session's end ahead of `session_end`, and the child was ended by its parent rather than by its
/// lifeline.
#[test]
fn a_session_that_ends_ends_its_dispatched_child() {
    if common::skip_without_host_support("a_session_that_ends_ends_its_dispatched_child") {
        return;
    }
    let world = World::new(&["dispatching-parent"]);
    let calls = AtomicUsize::new(0);
    let model =
        ScriptedServer::start_answering(8, move |_| match calls.fetch_add(1, Ordering::SeqCst) {
            0 => tool_use_response(
                "toolu_dispatch",
                "dispatch-task",
                json!({"capsule": MUTE, "version": VERSION, "task": "hold the line"}),
            ),
            _ => common::door_capsule::end_turn(2, "dispatched"),
        });
    let body = agent_body(
        &model.endpoint,
        &format!("{}    dispatch: true\n", spawn_allow(&[MUTE])),
        QUEUE_SLEEP,
        "",
    );
    let mut parent = Parent::start(&world, "dispatching-parent", &body, model, |_| {});
    parent.submit();
    let delegation = await_delegation(&parent.records_dir());
    // The dispatching task ends on its own, with the child still running.
    let deadline = Instant::now() + START_LIMIT;
    let task_end = loop {
        if let Some(end) = parent_trace(&parent)
            .into_iter()
            .find(|event| event["event_type"] == "task_end")
        {
            break end;
        }
        assert!(
            Instant::now() < deadline,
            "the dispatching task never ended: {:?}",
            kinds_of(&parent_trace(&parent))
        );
        thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(task_end["exit_status"], "ok", "{task_end}");
    assert!(
        !delegation.processes().is_empty(),
        "the dispatched child did not outlive its task"
    );

    let stopped = Instant::now();
    signal(parent.proc.pid(), libc::SIGTERM);
    let (_, exited) = await_exit(&mut parent.proc, ONE_LEVEL);
    let running = delegation.processes();
    eprintln!(
        "[measure] parent SIGTERM to parent exit: {} ms; processes naming the child dir \
         then: {}",
        exited.duration_since(stopped).as_millis(),
        running.len()
    );
    assert!(
        running.is_empty(),
        "the dispatched child outlived its session: {running:?}"
    );

    let trace = parent_trace(&parent);
    let ended = trace
        .iter()
        .position(|event| {
            event["event_type"] == "delegation"
                && event["delegation_id"] == delegation.delegation_id.as_str()
        })
        .unwrap_or_else(|| panic!("no delegation line: {:?}", kinds_of(&trace)));
    assert_eq!(trace[ended]["outcome"], "terminated", "{}", trace[ended]);
    assert_eq!(
        trace[ended]["reason"], "the session ended before this sub-capsule finished",
        "{}",
        trace[ended]
    );
    let session_end = trace
        .iter()
        .position(|event| event["event_type"] == "session_end")
        .unwrap_or_else(|| panic!("no session_end: {:?}", kinds_of(&trace)));
    assert!(ended < session_end, "{:?}", kinds_of(&trace));

    let child_kinds = kinds_of(&delegation.trace());
    assert!(
        !child_kinds.iter().any(|kind| kind == "spawner_ended"),
        "the child was wound down by its lifeline rather than ended by its parent: \
         {child_kinds:?}"
    );
    let completion: Value = serde_json::from_str(
        &std::fs::read_to_string(delegation.child_records.join("completion.json"))
            .expect("the ended child's outcome is recorded"),
    )
    .unwrap();
    assert_eq!(completion["status"], "terminated", "{completion}");
    assert_eq!(completion["reported_by"], "launcher", "{completion}");
}

// ── A parent running a plan ───────────────────────────────────────────────────

/// A model whose first reply submits a one-step plan delegating to `capsule`, and whose every
/// later request ends the turn.
fn planning_model(capsule: &str) -> ScriptedServer {
    let calls = AtomicUsize::new(0);
    let capsule = capsule.to_string();
    ScriptedServer::start_answering(8, move |_| match calls.fetch_add(1, Ordering::SeqCst) {
        0 => tool_use_response(
            "toolu_plan",
            "submit-plan",
            json!({"plan": {"id": "p", "steps": [
                {"id": "hold", "capsule": capsule, "input": "hold the line"}
            ]}}),
        ),
        _ => common::door_capsule::end_turn(2, "planned"),
    })
}

/// The capabilities a planning parent declares beyond the network: the spawn grant its plan's
/// step delegates under, and the plan grant itself.
fn plan_capabilities(names: &[&str]) -> String {
    format!("{}  plan:\n    submit: true\n", spawn_allow(names))
}

/// `SIGTERM` to a default-lifecycle capsule whose plan is waiting on a `capsule` step's
/// sub-capsule. Termination cancels the task, the step ends its sub-capsule, and the task closes
/// the delegation before the process goes: by the time it has exited, no process names the
/// child's directory, and the child was ended by its parent rather than by its lifeline.
#[test]
fn a_parent_stopped_mid_plan_ends_the_plan_steps_child_first() {
    if common::skip_without_host_support(
        "a_parent_stopped_mid_plan_ends_the_plan_steps_child_first",
    ) {
        return;
    }
    let world = World::new(&["stopped-planner"]);
    let model = planning_model(MUTE);
    let body = agent_body(&model.endpoint, &plan_capabilities(&[MUTE]), "", "");
    let mut parent = Parent::start(&world, "stopped-planner", &body, model, |_| {});
    parent.submit();
    let delegation = await_delegation(&parent.records_dir());
    // The plan's step named the bare `mute-worker`; what was asked of the daemon, and recorded,
    // is the full name it stands for.
    let started = parent_trace(&parent)
        .into_iter()
        .find(|event| event["event_type"] == "delegation_start")
        .expect("a delegation_start record");
    assert_eq!(
        started["capsule"],
        common::local(MUTE).as_str(),
        "{started}"
    );
    assert!(
        !delegation.processes().is_empty(),
        "the child is not running"
    );

    let stopped = Instant::now();
    signal(parent.proc.pid(), libc::SIGTERM);
    let (_, exited) = await_exit(&mut parent.proc, Duration::from_secs(20));
    let running = delegation.processes();
    eprintln!(
        "[measure] parent SIGTERM mid-plan to parent exit: {} ms; processes naming the child \
         dir then: {}",
        exited.duration_since(stopped).as_millis(),
        running.len()
    );
    assert!(
        running.is_empty(),
        "the plan step's child outlived its stopped parent: {running:?}"
    );

    let trace = parent_trace(&parent);
    let canceled = trace
        .iter()
        .position(|event| event["event_type"] == "task_canceled")
        .unwrap_or_else(|| panic!("no task_canceled: {:?}", kinds(&trace)));
    assert!(
        trace[canceled]["delegation_ids"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id == delegation.delegation_id.as_str())),
        "{}",
        trace[canceled]
    );
    let ended: Vec<usize> = trace
        .iter()
        .enumerate()
        .filter(|(_, event)| event["event_type"] == "delegation")
        .map(|(at, _)| at)
        .collect();
    assert_eq!(ended.len(), 1, "{:?}", kinds(&trace));
    let ended = ended[0];
    let task_end = trace
        .iter()
        .position(|event| event["event_type"] == "task_end")
        .unwrap_or_else(|| panic!("no task_end: {:?}", kinds(&trace)));
    assert!(canceled < ended && ended < task_end, "{:?}", kinds(&trace));
    assert_eq!(trace[ended]["outcome"], "terminated", "{}", trace[ended]);
    assert_eq!(
        trace[ended]["reason"], "the delegating task was cancelled",
        "{}",
        trace[ended]
    );

    let child_kinds = kinds_of(&delegation.trace());
    assert!(
        !child_kinds.iter().any(|kind| kind == "spawner_ended"),
        "the child was wound down by its lifeline rather than ended by its parent: \
         {child_kinds:?}"
    );
    let completion: Value = serde_json::from_str(
        &std::fs::read_to_string(delegation.child_records.join("completion.json"))
            .expect("the ended child's outcome is recorded"),
    )
    .unwrap();
    assert_eq!(completion["status"], "terminated", "{completion}");
    assert_eq!(completion["reported_by"], "launcher", "{completion}");
    common::assert_trace_ends_canceled(&delegation.child_records.join("trace.jsonl"));
}

// ── A parent with a deadline ──────────────────────────────────────────────────

/// The `--deadline` a bounded parent runs under: long enough for the parent and its child to stage
/// and the delegation to start under load, with the driver precompiled.
const PARENT_DEADLINE_SECS: u64 = 30;

/// A parent run with `--deadline`.
fn bounded_parent(world: &World, name: &str, body: &str, model: ScriptedServer) -> Parent {
    Parent::start(world, name, body, model, |command| {
        command.args(["--deadline", &PARENT_DEADLINE_SECS.to_string()]);
    })
}

/// The child ran under its parent's deadline, inherited, and ended at it `deadline_reached`; the
/// parent ended there too, exit 1 with `E-RUN-053`; and no process names the child's directory 30
/// seconds after the deadline.
fn assert_bounded_by_the_parents_deadline(
    parent: &mut Parent,
    delegation: &Delegation,
    started: Instant,
) {
    let deadline_falls = started + Duration::from_secs(PARENT_DEADLINE_SECS);
    let parent_start = parent_trace(parent)[0].clone();
    let deadline = &parent_start["deadline"];
    assert_eq!(deadline["source"], "own", "{deadline}");
    assert_eq!(deadline["secs"], PARENT_DEADLINE_SECS, "{deadline}");
    let child_start = &delegation.trace()[0];
    assert_eq!(child_start["event_type"], "session_start");
    assert_eq!(
        child_start["deadline"]["at"], deadline["at"],
        "{child_start}"
    );
    assert_eq!(
        child_start["deadline"]["source"], "inherited",
        "{child_start}"
    );
    assert!(
        Instant::now() < deadline_falls,
        "the deadline fell before the delegation started; raise PARENT_DEADLINE_SECS"
    );

    let (status, exited) = await_exit(
        &mut parent.proc,
        Duration::from_secs(PARENT_DEADLINE_SECS + 60),
    );
    let stderr = parent.proc.stderr();
    assert_eq!(status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("E-RUN-053"), "{stderr}");
    assert!(
        exited >= deadline_falls,
        "the parent exited before its deadline: {stderr}"
    );
    let took = gone_within(delegation, deadline_falls, ONE_LEVEL);
    eprintln!("[measure] deadline to child exit: {} ms", took.as_millis());

    let parent_events = parent_trace(parent);
    assert_eq!(
        parent_events.last().unwrap()["exit_status"],
        "deadline_reached",
        "{:?}",
        kinds(&parent_events)
    );
    let events = delegation.trace();
    let child_kinds = kinds(&events);
    let reached: Vec<&Value> = events
        .iter()
        .filter(|event| event["event_type"] == "deadline_reached")
        .collect();
    assert_eq!(reached.len(), 1, "{child_kinds:?}");
    assert_eq!(reached[0]["source"], "inherited", "{}", reached[0]);
    assert!(!child_kinds.contains(&"spawner_ended"), "{child_kinds:?}");
    let session_end = events.last().unwrap();
    assert_eq!(session_end["event_type"], "session_end", "{child_kinds:?}");
    assert_eq!(
        session_end["exit_status"], "deadline_reached",
        "{session_end}"
    );
}

/// A parent run with `--deadline` delegates with `delegate-task` to a child that never answers:
/// the child runs under the parent's deadline and ends at it.
#[test]
fn a_delegated_child_ends_at_its_parents_deadline() {
    if common::skip_without_host_support("a_delegated_child_ends_at_its_parents_deadline") {
        return;
    }
    let world = World::new(&["bounded-parent"]);
    let model = delegating_model(MUTE, None);
    let body = agent_body(&model.endpoint, &spawn_allow(&[MUTE]), QUEUE_SLEEP, "");
    world.precompile_driver();
    let started = Instant::now();
    let mut parent = bounded_parent(&world, "bounded-parent", &body, model);
    parent.submit();
    let delegation = await_delegation(&parent.records_dir());
    assert_bounded_by_the_parents_deadline(&mut parent, &delegation, started);
}

/// A parent run with `--deadline` runs a plan whose `capsule` step names a child that never
/// answers: the step's child runs under the parent's deadline and ends at it.
#[test]
fn a_plan_steps_child_ends_at_its_parents_deadline() {
    if common::skip_without_host_support("a_plan_steps_child_ends_at_its_parents_deadline") {
        return;
    }
    let world = World::new(&["bounded-planner"]);
    let model = planning_model(MUTE);
    let body = agent_body(&model.endpoint, &plan_capabilities(&[MUTE]), "", "");
    world.precompile_driver();
    let started = Instant::now();
    let mut parent = bounded_parent(&world, "bounded-planner", &body, model);
    parent.submit();
    let delegation = await_delegation(&parent.records_dir());
    assert_bounded_by_the_parents_deadline(&mut parent, &delegation, started);
}

/// `SIGKILL` of a capsule whose plan is waiting on a `capsule` step's sub-capsule. Nothing in the
/// parent runs to end the child, so its spawner lifeline does: the child goes within one teardown
/// deadline, recording that its spawner ended, and no launcher recorded its ending.
#[test]
fn a_parent_killed_mid_plan_takes_the_plan_steps_child_with_it() {
    if common::skip_without_host_support(
        "a_parent_killed_mid_plan_takes_the_plan_steps_child_with_it",
    ) {
        return;
    }
    let world = World::new(&["killed-planner"]);
    let model = planning_model(MUTE);
    let body = agent_body(
        &model.endpoint,
        &plan_capabilities(&[MUTE]),
        QUEUE_SLEEP,
        "",
    );
    let mut parent = Parent::start(&world, "killed-planner", &body, model, |_| {});
    parent.submit();
    let delegation = await_delegation(&parent.records_dir());
    assert!(
        !delegation.processes().is_empty(),
        "the child is not running"
    );
    await_child_task(&delegation);

    let killed = Instant::now();
    parent.proc.kill();
    let took = gone_within(&delegation, killed, ONE_LEVEL);
    eprintln!(
        "[measure] parent SIGKILL mid-plan to child exit: {} ms",
        took.as_millis()
    );
    assert_wound_down_by_spawner(&delegation, &parent.session_id());
    assert_trace_show_names_the_ending(&delegation, true);
    assert!(
        !delegation.child_records.join("completion.json").exists(),
        "a launcher killed outright recorded nothing, and the child reports to nobody"
    );
}

// ── A formation member killed outright ────────────────────────────────────────

/// `mur run --roster` whose entry member delegates to the mute worker; `SIGKILL` of that member
/// leaves the child to its spawner lifeline, and it goes, joined to the formation and recording
/// that its spawner — not its formation — ended.
#[test]
fn a_formation_member_killed_outright_takes_its_child_with_it() {
    if common::skip_without_host_support(
        "a_formation_member_killed_outright_takes_its_child_with_it",
    ) {
        return;
    }
    let _lock = launch_lock();
    let world = World::new(&["planner"]);
    let project = tempfile::Builder::new()
        .prefix("spawner-formation-")
        .tempdir()
        .unwrap();
    let store = project.path().join(".murmur").join("artifacts");
    let member_tail = "exports:\n  peer_tasks:\n    accept: true\n\
                       network:\n  authentication:\n    scheme: bearer\n";
    let planner_model = delegating_model(MUTE, None);
    // A capsule that may delegate declares no door authentication: its children post their
    // outcomes to that door.
    let planner = agent_body(
        &planner_model.endpoint,
        &spawn_allow(&[MUTE]),
        "lifecycle:\n  task_acceptance: single\n  after_task: exit\n",
        "",
    );
    let coder_model =
        ScriptedServer::start_answering(8, |_| common::door_capsule::end_turn(1, "done"));
    let coder = agent_body(
        &coder_model.endpoint,
        "",
        "lifecycle:\n  task_acceptance: queue\n  after_task: sleep\n",
        member_tail,
    );
    // The daemon reads the entry member's envelope from its own registry; the launcher runs the
    // members from the project's store.
    world.publish("planner", &planner);
    publish_to_store(
        &store,
        &common::local("planner"),
        VERSION,
        "capsule",
        &planner,
        None,
    );
    publish_to_store(
        &store,
        &common::local("coder"),
        VERSION,
        "capsule",
        &coder,
        None,
    );
    std::fs::write(
        project.path().join("roster.yaml"),
        format!(
            "roster_version: 1\nmembers:\n  - name: coder\n    capsule: local/coder\n    version: \
             {VERSION}\n  - name: planner\n    capsule: local/planner\n    version: {VERSION}\n    \
             entry: true\n"
        ),
    )
    .unwrap();

    let launcher = Proc::spawn(
        world.mur(
            project.path(),
            &["run", "--roster", "--json", "--task", "delegate"],
        ),
        "launcher",
    );
    let formation = launcher.next_json();
    let entry = launcher.next_json();
    let formation_id = formation["formation_id"].as_str().unwrap().to_string();
    let entry_session = entry["session_id"].as_str().unwrap().to_string();
    let entry_pid = entry["pid"].as_u64().unwrap() as u32;
    let entry_records = PathBuf::from(entry["records_dir"].as_str().unwrap());
    let delegation = await_delegation(&entry_records);
    assert!(
        !delegation.processes().is_empty(),
        "the child is not running"
    );
    await_child_task(&delegation);
    // The child is joined to the formation and has no roster name; the member that delegated has.
    let child_session = delegation.child_session_id.as_str();
    let child_record = await_running_record(&world, child_session);
    assert_eq!(
        child_record["formation_id"],
        formation_id.as_str(),
        "{child_record}"
    );
    assert_eq!(
        child_record["spawned_by"],
        entry_session.as_str(),
        "{child_record}"
    );
    assert!(
        child_record.get("formation_member").is_none(),
        "{child_record}"
    );
    let entry_record = await_running_record(&world, &entry_session);
    assert_eq!(
        entry_record["formation_member"], "planner",
        "{entry_record}"
    );

    let killed = Instant::now();
    signal(entry_pid, libc::SIGKILL);
    let took = gone_within(&delegation, killed, ONE_LEVEL);
    eprintln!(
        "[measure] entry member SIGKILL to child exit: {} ms",
        took.as_millis()
    );
    assert_wound_down_by_spawner(&delegation, &entry_session);
    let start = &delegation.trace()[0];
    assert_eq!(start["event_type"], "session_start");
    assert_eq!(start["formation_id"], formation_id.as_str(), "{start}");
    drop(launcher);
    drop((planner_model, coder_model));
}

// ── A kernel without CLOSE_RANGE_CLOEXEC ──────────────────────────────────────

/// A seccomp filter that answers `close_range` with `ENOSYS` and allows everything else: the view
/// a process has of a kernel older than 5.11. Built once, before any fork, and never freed.
fn close_range_enosys_filter() -> &'static [libc::sock_filter] {
    // `BPF_LD | BPF_W | BPF_ABS`, `BPF_JMP | BPF_JEQ | BPF_K` and `BPF_RET | BPF_K`.
    const BPF_LD_W_ABS: u16 = 0x20;
    const BPF_JMP_JEQ_K: u16 = 0x15;
    const BPF_RET_K: u16 = 0x06;
    const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
    const SECCOMP_RET_ERRNO: u32 = 0x0005_0000;
    // `struct seccomp_data`: `nr` at 0, `arch` at 4.
    const NR: u32 = 0;
    const ARCH: u32 = 4;
    #[cfg(target_arch = "x86_64")]
    const AUDIT_ARCH: u32 = 0xc000_003e;
    #[cfg(target_arch = "aarch64")]
    const AUDIT_ARCH: u32 = 0xc000_00b7;
    let statement = |code: u16, jt: u8, jf: u8, k: u32| libc::sock_filter { code, jt, jf, k };
    Box::leak(Box::new([
        statement(BPF_LD_W_ABS, 0, 0, ARCH),
        statement(BPF_JMP_JEQ_K, 1, 0, AUDIT_ARCH),
        statement(BPF_RET_K, 0, 0, SECCOMP_RET_ALLOW),
        statement(BPF_LD_W_ABS, 0, 0, NR),
        statement(BPF_JMP_JEQ_K, 0, 1, libc::SYS_close_range as u32),
        statement(BPF_RET_K, 0, 0, SECCOMP_RET_ERRNO | libc::ENOSYS as u32),
        statement(BPF_RET_K, 0, 0, SECCOMP_RET_ALLOW),
    ]))
}

/// Install `filter` in the process `command` starts, just before it execs. Filters are inherited
/// by every process it starts in turn.
#[allow(unsafe_code)]
fn under_filter(command: &mut Command, filter: &'static [libc::sock_filter]) {
    use std::os::unix::process::CommandExt;
    let (address, len) = (filter.as_ptr() as usize, filter.len() as u16);
    // SAFETY: the closure runs between `fork` and `exec` and makes two `prctl` calls, which are
    // async-signal-safe; the program it points at was built before the fork and is never freed.
    unsafe {
        command.pre_exec(move || {
            let program = libc::sock_fprog {
                len,
                filter: address as *mut libc::sock_filter,
            };
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                || libc::prctl(
                    libc::PR_SET_SECCOMP,
                    libc::SECCOMP_MODE_FILTER,
                    &program as *const libc::sock_fprog,
                ) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// What `close_range(3, ~0, CLOSE_RANGE_CLOEXEC)` returns in a process under `filter`, or under
/// none: `Ok` when it succeeded, the error otherwise. The call is made in the started process
/// itself, after the filter is installed, and its error is how the spawn fails.
#[allow(unsafe_code)]
fn close_range_in_a_process(filter: Option<&'static [libc::sock_filter]>) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    let mut command = Command::new("true");
    if let Some(filter) = filter {
        under_filter(&mut command, filter);
    }
    // SAFETY: one raw `close_range` syscall on integers, between `fork` and `exec`.
    unsafe {
        command.pre_exec(|| {
            const CLOSE_RANGE_CLOEXEC: libc::c_uint = 1 << 2;
            if libc::syscall(
                libc::SYS_close_range,
                3 as libc::c_uint,
                libc::c_uint::MAX,
                CLOSE_RANGE_CLOEXEC,
            ) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command.status().map(|_| ())
}

/// The parent-in-no-formation flow on a host that, as far as the parent and its child can tell, has no
/// `close_range`: the child is still launched — the parent-to-child path calls no `close_range` —
/// and still ends when its parent is killed.
#[test]
fn without_close_range_a_child_is_launched_and_still_ends_with_its_parent() {
    if common::skip_without_host_support(
        "without_close_range_a_child_is_launched_and_still_ends_with_its_parent",
    ) {
        return;
    }
    let filter = close_range_enosys_filter();
    close_range_in_a_process(None).expect("close_range works on this host unfiltered");
    let refused =
        close_range_in_a_process(Some(filter)).expect_err("close_range succeeded under the filter");
    assert_eq!(refused.raw_os_error(), Some(libc::ENOSYS), "{refused}");

    let world = World::new(&["filtered-parent"]);
    let model = delegating_model(MUTE, None);
    let body = agent_body(&model.endpoint, &spawn_allow(&[MUTE]), QUEUE_SLEEP, "");
    let mut parent = Parent::start(&world, "filtered-parent", &body, model, |command| {
        under_filter(command, filter)
    });
    parent.submit();
    let delegation = await_delegation(&parent.records_dir());
    await_child_task(&delegation);
    let (child_pid, _) = delegation.processes()[0].clone();
    let status = std::fs::read_to_string(format!("/proc/{child_pid}/status")).unwrap();
    assert!(
        status.lines().any(|line| line == "Seccomp:\t2"),
        "the child is not under a filter: {status}"
    );

    let killed = Instant::now();
    parent.proc.kill();
    let took = gone_within(&delegation, killed, ONE_LEVEL);
    eprintln!(
        "[measure] (close_range -> ENOSYS) parent SIGKILL to child exit: {} ms",
        took.as_millis()
    );
    assert_wound_down_by_spawner(&delegation, &parent.session_id());
}
