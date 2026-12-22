//! `mur run --roster`: a declared formation launched end to end, every member a real `mur run`
//! process against a scripted model, and torn down when the entry member's task ends.
//!
//! Every member carries the test's unique project path on its command line through `--workdir`,
//! which is how "no member process remains" is checked: no process on the host has that path on
//! its `/proc/<pid>/cmdline`, and every pid the launcher reported is dead.
//!
//! Every member holds a lifeline whose write end only the launcher holds, so however the
//! launcher ends — its own `SIGKILL` included — every member reads EOF, writes `formation_ended`
//! and winds down.

use crate::common;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use common::door_capsule::{driver_home, message, rpc, DRIVER_NAME, DRIVER_VERSION};
use common::formation::{alive, launch_lock, reported_pids, signal, Launcher, LAUNCH_LIMIT};
use common::{
    assert_wound_down_by_formation as assert_wound_down, event_kinds, publish_to_store,
    read_whole_trace as read_trace, tool_result_text, tool_use_response, ScriptedServer,
};
use murmur_artifact::{ArtifactName, LocalRegistry};
use serde_json::{json, Value};
use tempfile::TempDir;

const PROBE_TOOL: &str = "formation-probe";
const PROBE_VERSION: &str = "0.1.0";
const PROBE_CALL: &str = "toolu_formation_probe";

/// The scope every artifact a project here installs is filed under, as one installed from its
/// `.mur.zip` file is. Member capsules and [`PROBE_TOOL`] are named by their bare part elsewhere.
const SCOPE: &str = "local";

// ── Artifacts ─────────────────────────────────────────────────────────────────

/// An agent capsule's manifest body: its driver against `endpoint`, an authenticated door that
/// serves peers, `lifecycle`, `formation-probe` installed, `localhost` — where every member's
/// door is — in `capabilities.network.allow`, and the `session-status` grant.
fn member_manifest(endpoint: &str, lifecycle: &str, driver_version: &str) -> String {
    format!(
        "artifacts:\n  - name: {DRIVER_NAME}\n    version: {driver_version}\n    runtime: driver\n    \
         gateway:\n      endpoint: {endpoint}\n      api_key: test-key\n\
         \x20 - name: {SCOPE}/{PROBE_TOOL}\n    version: {PROBE_VERSION}\n    runtime: tool\n\
         capabilities:\n  network:\n    allow: [localhost]\n  session_status:\n    read: true\n\
         lifecycle:\n  {lifecycle}\n\
         inference:\n  transport: http\n  model: test-model\n  driver:\n    artifact: {DRIVER_NAME}\n\
         exports:\n  peer_tasks:\n    accept: true\n\
         network:\n  authentication:\n    scheme: bearer\n"
    )
}

const PEER_LIFECYCLE: &str = "task_acceptance: queue\n  after_task: sleep";

fn end_turn_response(text: &str) -> String {
    common::door_capsule::end_turn(1, text)
}

/// One member's scripted model, and how many requests it has received, counted on arrival.
struct MemberModel {
    server: ScriptedServer,
    arrived: Arc<AtomicUsize>,
}

/// The entry member's model: it calls `tool` with `input` once and then ends its turn, holding the
/// second reply until `release` is sent — so a case can look at a running formation before its
/// task ends.
fn entry_model(tool: &'static str, input: Value) -> (MemberModel, mpsc::Sender<()>) {
    let (release, released) = mpsc::channel::<()>();
    let released = Mutex::new(released);
    let arrived = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&arrived);
    let server = ScriptedServer::start_answering(2, move |_| {
        let calls = counter.fetch_add(1, Ordering::SeqCst) + 1;
        if calls == 1 {
            tool_use_response(PROBE_CALL, tool, input.clone())
        } else {
            let _ = released
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(120));
            end_turn_response("probed")
        }
    });
    (MemberModel { server, arrived }, release)
}

/// A peer's model: with `input`, it calls `formation-probe` with it on its first request; every
/// other request ends the turn.
fn peer_model(input: Option<Value>) -> MemberModel {
    let arrived = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&arrived);
    let server = ScriptedServer::start_answering(64, move |_| {
        let calls = counter.fetch_add(1, Ordering::SeqCst) + 1;
        match &input {
            Some(input) if calls == 1 => tool_use_response(PROBE_CALL, PROBE_TOOL, input.clone()),
            _ => end_turn_response("done"),
        }
    });
    MemberModel { server, arrived }
}

// ── A project holding a roster ────────────────────────────────────────────────

/// One member of a fixture roster.
struct Member {
    name: &'static str,
    /// The capsule it runs: its own name unless [`Member::running`] set another. Members running
    /// one capsule share its manifest, and with it the first such member's scripted model.
    capsule: &'static str,
    version: &'static str,
    entry: bool,
    /// A driver version nothing installed, so the member cannot start.
    broken: bool,
}

const fn peer(name: &'static str, version: &'static str) -> Member {
    Member {
        name,
        capsule: name,
        version,
        entry: false,
        broken: false,
    }
}

const fn entry(name: &'static str, version: &'static str) -> Member {
    Member {
        name,
        capsule: name,
        version,
        entry: true,
        broken: false,
    }
}

const fn broken(name: &'static str, version: &'static str) -> Member {
    Member {
        name,
        capsule: name,
        version,
        entry: false,
        broken: true,
    }
}

impl Member {
    /// This member, running `capsule` instead of a capsule of its own name.
    const fn running(self, capsule: &'static str) -> Member {
        Member { capsule, ..self }
    }
}

/// The scenario-1 roster's members.
const CODER: Member = peer("coder", "1.2.0");
const REVIEWER: Member = peer("reviewer", "0.9.0");
const PLANNER: Member = entry("planner", "0.3.0");

/// `member`'s entry under the roster's `members:`.
fn roster_line(member: &Member) -> String {
    format!(
        "  - name: {name}\n    capsule: {SCOPE}/{capsule}\n    version: {version}\n{entry}",
        name = member.name,
        capsule = member.capsule,
        version = member.version,
        entry = if member.entry {
            "    entry: true\n"
        } else {
            ""
        },
    )
}

/// A project directory with every member published into its store, a `roster.yaml`, and a scratch
/// `HOME` holding the driver. Every member has a scripted model of its own.
struct Project {
    dir: TempDir,
    home: TempDir,
    models: Vec<(&'static str, MemberModel)>,
    release: mpsc::Sender<()>,
}

impl Project {
    /// The entry member probes with `{}` — the names it was handed — and no peer probes.
    fn new(members: &[Member], reachability: &str) -> Self {
        Self::with_probes(members, reachability, &[])
    }

    /// As [`Self::new`], with `probes` naming the input each listed member's model calls
    /// `formation-probe` with.
    fn with_probes(members: &[Member], reachability: &str, probes: &[(&str, Value)]) -> Self {
        Self::build(members, reachability, probes, PROBE_TOOL)
    }

    /// As [`Self::new`], with the entry member's model calling `entry_tool` in place of
    /// `formation-probe`.
    fn with_entry_call(members: &[Member], reachability: &str, entry_tool: &'static str) -> Self {
        Self::build(members, reachability, &[], entry_tool)
    }

    fn build(
        members: &[Member],
        reachability: &str,
        probes: &[(&str, Value)],
        entry_tool: &'static str,
    ) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("formation-launch-")
            .tempdir()
            .unwrap();
        let home = driver_home();
        let store = dir.path().join(".murmur").join("artifacts");
        publish_to_store(
            &store,
            &common::local(PROBE_TOOL),
            PROBE_VERSION,
            "tool",
            "runtime: tool\n",
            Some((
                "tool.wasm",
                &common::fixture_path("formation-probe/tool/formation-probe.wasm"),
            )),
        );
        let probe_of = |name: &str| {
            probes
                .iter()
                .find(|(member, _)| *member == name)
                .map(|(_, input)| input.clone())
        };
        let mut models = Vec::new();
        let mut published = Vec::new();
        let mut release = None;
        let mut roster = String::from("roster_version: 1\nmembers:\n");
        for member in members {
            if published.contains(&member.capsule) {
                roster.push_str(&roster_line(member));
                continue;
            }
            published.push(member.capsule);
            let driver_version = if member.broken {
                "9.9.9"
            } else {
                DRIVER_VERSION
            };
            let (model, lifecycle) = if member.entry {
                let (model, sender) =
                    entry_model(entry_tool, probe_of(member.name).unwrap_or(json!({})));
                release = Some(sender);
                (model, "task_acceptance: single\n  after_task: exit")
            } else {
                (peer_model(probe_of(member.name)), PEER_LIFECYCLE)
            };
            let body = member_manifest(&model.server.endpoint, lifecycle, driver_version);
            publish_to_store(
                &store,
                &common::local(member.capsule),
                member.version,
                "capsule",
                &body,
                None,
            );
            models.push((member.name, model));
            roster.push_str(&roster_line(member));
        }
        roster.push_str(reachability);
        std::fs::write(dir.path().join("roster.yaml"), roster).unwrap();
        // A roster with no entry member still needs a sender to drop.
        let release = release.unwrap_or_else(|| mpsc::channel().0);
        Self {
            dir,
            home,
            models,
            release,
        }
    }

    /// The scripted model of the member `name`.
    fn model(&self, name: &str) -> &MemberModel {
        &self
            .models
            .iter()
            .find(|(member, _)| *member == name)
            .unwrap_or_else(|| panic!("no member {name}"))
            .1
    }

    /// The entry member's model.
    fn entry_model(&self) -> &ScriptedServer {
        &self.model("planner").server
    }

    /// Block until `member`'s model has received `count` requests.
    fn await_requests(&self, member: &str, count: usize) {
        let deadline = Instant::now() + LAUNCH_LIMIT;
        while self.model(member).arrived.load(Ordering::SeqCst) < count {
            assert!(
                Instant::now() < deadline,
                "{member}'s model never received {count} requests"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Block until the entry member is mid-task: its model holds the reply to the probe's result.
    fn await_entry_mid_task(&self) {
        self.await_requests("planner", 2);
    }

    /// `mur <args>` in the project directory, under the scratch `HOME`, with no formation, door
    /// token or provider key inherited from this process.
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin("mur"));
        command
            .args(args)
            .current_dir(self.path())
            .env("HOME", self.home.path())
            .env_remove(capsule_runtime::DOOR_TOKEN_ENV)
            .env_remove(capsule_runtime::formation::FORMATION_ID_ENV)
            .env_remove(capsule_runtime::formation::FORMATION_PEERS_ENV)
            .env_remove(capsule_runtime::FORMATION_CHANNEL_ENV)
            .env_remove(capsule_runtime::HOST_WARNINGS_REPORTED_ENV)
            .env_remove("MURMUR_SPAWNER");
        command
    }

    /// `mur <args>` run to completion.
    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Finished {
        let mut command = self.command(args);
        command.envs(env.iter().copied());
        let output = command.output().unwrap();
        Finished {
            status: output.status,
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    /// `mur run --roster --json --task probe <extra>`, started and read as it runs.
    fn launch(&self, extra: &[&str], env: &[(&str, &str)]) -> Launcher {
        self.launch_with(extra, env, false)
    }

    /// [`Project::launch`], with the launcher leading a process group of its own when
    /// `own_group`, so the group can be killed without killing this test.
    fn launch_with(&self, extra: &[&str], env: &[(&str, &str)], own_group: bool) -> Launcher {
        let mut args = vec!["run", "--roster", "--json", "--task", "probe"];
        args.extend_from_slice(extra);
        let mut command = self.command(&args);
        command.envs(env.iter().copied());
        if own_group {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        Launcher::spawn(command)
    }

    /// The records directory of every session members created: the entry member's in the records
    /// group of the project, each peer's in the records group of its own directory in the scratch
    /// `HOME`.
    fn sessions(&self) -> Vec<PathBuf> {
        let peer_dirs = common::formation::peer_workdirs(self.home.path());
        std::iter::once(self.path().to_path_buf())
            .chain(peer_dirs)
            .flat_map(|dir| {
                common::formation::session_dirs(&common::records_group(self.home.path(), &dir))
            })
            .collect()
    }

    /// The records directory whose trace names `capsule` as the capsule it ran.
    fn sessions_of(&self, capsule: &str) -> Vec<PathBuf> {
        self.sessions()
            .into_iter()
            .filter(|session| {
                std::fs::read_to_string(session.join("trace.jsonl"))
                    .ok()
                    .and_then(|trace| trace.lines().next().map(str::to_string))
                    .and_then(|line| serde_json::from_str::<Value>(&line).ok())
                    .is_some_and(|start| start["capsule_name"] == capsule)
            })
            .collect()
    }

    /// The records directory of the one session `capsule` ran in this project.
    fn session_of(&self, capsule: &str) -> PathBuf {
        let sessions = self.sessions_of(capsule);
        assert_eq!(sessions.len(), 1, "{capsule}: {sessions:?}");
        sessions.into_iter().next().unwrap()
    }

    /// The records directory of the one session the roster member `member` ran, found by its
    /// `session_start`.
    fn session_of_member(&self, member: &str) -> PathBuf {
        let sessions: Vec<PathBuf> = self
            .sessions()
            .into_iter()
            .filter(|session| {
                read_trace(&session.join("trace.jsonl"))
                    .first()
                    .is_some_and(|start| start["formation_member"] == member)
            })
            .collect();
        assert_eq!(sessions.len(), 1, "{member}: {sessions:?}");
        sessions.into_iter().next().unwrap()
    }

    /// Every record of `capsule`'s `trace.jsonl`, each line of which parses, ending in a newline.
    fn trace_of(&self, capsule: &str) -> Vec<Value> {
        read_trace(&self.session_of(capsule).join("trace.jsonl"))
    }

    /// `capsule`'s `logs/bootstrap.log`, where a diagnostic lands once its stderr is a broken pipe.
    fn bootstrap_log_of(&self, capsule: &str) -> String {
        std::fs::read_to_string(self.session_of(capsule).join("logs").join("bootstrap.log"))
            .unwrap_or_default()
    }

    /// The operator token the running record of `session_id` holds.
    fn door_token(&self, session_id: &str) -> String {
        common::formation::door_token(self.home.path(), session_id)
    }

    /// Fail unless no process on the host carries this project's path on its command line within
    /// `limit`.
    fn assert_no_member_remains(&self, pids: &[u32], limit: Duration) {
        common::formation::assert_no_member_remains(self.path(), pids, limit);
    }
}

struct Finished {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

/// No line of `stdout` — the entry member's readiness line included — and nothing on `stderr`
/// carries a door token: the launcher's output is the operator's, and `mur token` is how a token
/// is read.
fn assert_no_door_token(stdout: &[String], stderr: &str) {
    for (index, line) in stdout.iter().enumerate() {
        assert!(
            !line.contains("mdt1."),
            "stdout line {index} carries a token: {line}"
        );
    }
    assert!(!stderr.contains("mdt1."), "stderr carries a token");
}

fn assert_formation_line(formation: &Value, entry: &str, peers: &[&str]) {
    assert_eq!(formation["entry"], entry, "{formation}");
    let id = formation["formation_id"].as_str().unwrap();
    assert!(
        id.len() == 36
            && id.starts_with("frm_")
            && id[4..]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "{id}"
    );
    let names: Vec<&str> = formation["peers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|peer| peer["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, peers, "{formation}");
    for peer in formation["peers"].as_array().unwrap() {
        let keys: Vec<&String> = peer.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            ["lead_folder", "name", "pid", "session_id", "url", "workdir"],
            "{peer}"
        );
        assert!(peer["session_id"].as_str().unwrap().starts_with("ses_"));
        assert!(peer["url"].as_str().unwrap().starts_with("http://"));
        // The peer's own directory, `<home>/.murmur/formations/<frm_id>/<member>`, owner-only.
        let workdir = Path::new(peer["workdir"].as_str().unwrap());
        assert!(
            workdir.ends_with(
                Path::new("formations")
                    .join(id)
                    .join(peer["name"].as_str().unwrap())
            ),
            "{peer}"
        );
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(workdir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "{peer}");
        // The peer's session keeps its records in the records group of that directory.
        assert!(!workdir.join(".murmur").exists(), "{peer}");
    }
    let keys: Vec<&String> = formation.as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        ["deadline", "entry", "formation_id", "peers"],
        "{formation}"
    );
}

/// Every line of every peer's `trace.jsonl` parses: none was torn by the teardown. The entry
/// member's session, `entry_session`, is skipped: a case that `SIGKILL`s it may tear its own.
fn assert_traces_intact(project: &Project, entry_session: &str) {
    let sessions: Vec<PathBuf> = project
        .sessions()
        .into_iter()
        .filter(|session| !session.ends_with(entry_session))
        .collect();
    assert_eq!(sessions.len(), 2, "one session per peer: {sessions:?}");
    for session in sessions {
        let trace = std::fs::read_to_string(session.join("trace.jsonl")).unwrap_or_default();
        for (number, line) in trace.lines().enumerate() {
            assert!(
                serde_json::from_str::<Value>(line).is_ok(),
                "{}: line {} does not parse: {line}",
                session.display(),
                number + 1
            );
        }
    }
}

const FULL_REACH: &str = "reachability:\n  - from: planner\n    to: [coder, reviewer]\n";

/// What a member logs when its lifeline reads EOF.
const LIFELINE_CLOSED: &str = "[capsule-runtime] formation lifeline closed";

/// The entry member's in-flight task ended cancelled.
fn assert_task_canceled(events: &[Value]) {
    let kinds = event_kinds(events);
    assert!(kinds.contains(&"task_canceled"), "{kinds:?}");
    assert!(
        events
            .iter()
            .any(|event| event["event_type"] == "task_end" && event["exit_status"] == "canceled"),
        "{kinds:?}"
    );
}

#[allow(unsafe_code)]
fn signal_group(pgid: u32, signal: i32) {
    // SAFETY: `kill` takes two integers and dereferences nothing; `pgid` is the group of a child
    // this test started in a group of its own.
    unsafe {
        libc::kill(-(pgid as libc::pid_t), signal);
    }
}

// ── Scenarios ─────────────────────────────────────────────────────────────────

/// A chain: `planner` may call `coder`, and `coder` may call `reviewer`.
const CHAIN_REACH: &str =
    "reachability:\n  - from: planner\n    to: [coder]\n  - from: coder\n    to: [reviewer]\n";

/// The chain's probes: `planner` tries a callee, a member it may not call and a name that is no member;
/// `coder`, on the task `planner` sends it, tries its callee and the entry member.
fn chain_probes() -> [(&'static str, Value); 2] {
    [
        ("planner", json!({"names": ["coder", "reviewer", "nosuch"]})),
        ("coder", json!({"names": ["reviewer", "planner"]})),
    ]
}

/// The probe's line for `name`, with the name taken off: what a refusal says, compared across
/// names.
fn outcome_of<'a>(lines: &'a [&'a str], name: &str) -> &'a str {
    lines
        .iter()
        .find_map(|line| line.strip_prefix(&format!("{name} ")))
        .unwrap_or_else(|| panic!("no line for {name}: {lines:?}"))
}

/// The `session_start` and every `a2a_task_received` of the one session `capsule` ran.
fn member_trace(project: &Project, capsule: &str) -> (Value, Vec<Value>) {
    let sessions = project.sessions_of(capsule);
    assert_eq!(sessions.len(), 1, "{capsule}: {sessions:?}");
    let trace = std::fs::read_to_string(sessions[0].join("trace.jsonl")).unwrap();
    let events: Vec<Value> = trace
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let received = events
        .iter()
        .filter(|event| event["event_type"] == "a2a_task_received")
        .cloned()
        .collect();
    (events[0].clone(), received)
}

/// Every file under `root` holding `needle`.
fn files_holding(root: &Path, needle: &str) -> Vec<PathBuf> {
    common::door_capsule::files_containing(root, needle)
}

/// The roster's reachability is enforced end to end. `planner` reaches
/// `coder` and cannot address `reviewer`; `coder` reaches `reviewer` and cannot address the entry
/// member; every door answers an unauthenticated or forged call `401`; no token appears in
/// anything the run produced; and once the launcher exits, every door is gone.
#[test]
fn a_formation_reaches_exactly_what_its_roster_lets_it() {
    let _lock = launch_lock();
    let project = Project::with_probes(&[CODER, REVIEWER, PLANNER], CHAIN_REACH, &chain_probes());
    let mut launcher = project.launch(&[], &[]);

    let (_, formation) = launcher.next_json();
    assert_formation_line(&formation, "planner", &["coder", "reviewer"]);
    let (_, planner) = launcher.next_json();
    assert_eq!(
        planner["formation_id"], formation["formation_id"],
        "{planner}"
    );
    assert_eq!(planner["name"], "planner");

    // While up, every door refuses a caller with no credential, and one presenting a formation
    // token that does not verify, with the ordinary bodies.
    let mut doors: Vec<String> = formation["peers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|peer| {
            peer["url"]
                .as_str()
                .unwrap()
                .trim_start_matches("http://")
                .to_string()
        })
        .collect();
    doors.push(planner["url"].as_str().unwrap().to_string());
    for (token, code) in [
        (None, "unauthenticated"),
        (Some("mft1.x.y"), "invalid_token"),
    ] {
        let mut bodies = Vec::new();
        for door in &doors {
            let refused = rpc(door, token, "SendMessage", message("msg_s2", "hello"));
            assert_eq!(refused.status, 401, "{door} {token:?}: {}", refused.body);
            assert_eq!(refused.json()["error"], code, "{door}: {}", refused.body);
            bodies.push(refused.body);
        }
        // Only the challenge's realm names the member; the body is the same at every door.
        assert!(
            bodies.windows(2).all(|pair| pair[0] == pair[1]),
            "{bodies:?}"
        );
    }

    // Each peer's door answers as the session the formation line names, to its operator token.
    for peer in formation["peers"].as_array().unwrap() {
        let session_id = peer["session_id"].as_str().unwrap();
        let addr = peer["url"].as_str().unwrap().trim_start_matches("http://");
        let token = project.door_token(session_id);
        let card = rpc(addr, Some(&token), "GetExtendedAgentCard", json!({}));
        assert_eq!(card.status, 200, "{}", card.body);
        assert!(card.body.contains(session_id), "{}", card.body);
    }

    // `coder` has run `planner`'s task and probed; `reviewer` has taken `coder`'s.
    project.await_requests("coder", 2);
    project.await_requests("reviewer", 1);
    // While every member runs, its running record and session directory hold no formation token.
    for root in [project.path(), project.home.path()] {
        let holding = files_holding(root, "mft1.");
        assert!(holding.is_empty(), "while up: {holding:?}");
    }
    project.release.send(()).unwrap();
    let status = launcher.wait();
    assert_eq!(status.code(), Some(0), "stderr:\n{}", launcher.stderr());

    let planner_result = tool_result_text(&project.entry_model().requests(), PROBE_CALL)
        .expect("planner's probe result reached its model");
    println!("planner's probe:\n{planner_result}");
    let lines: Vec<&str> = planner_result.lines().collect();
    assert_eq!(lines.len(), 4, "{planner_result}");
    assert_eq!(outcome_of(&lines, "coder"), "card=200 send=200");
    let reviewer = outcome_of(&lines, "reviewer");
    assert!(reviewer.starts_with("card=refused:"), "{reviewer}");
    assert_eq!(reviewer, outcome_of(&lines, "nosuch"), "{planner_result}");
    assert_eq!(lines[3], "peers=coder=http://coder.formation.invalid");

    let coder_result = tool_result_text(&project.model("coder").server.requests(), PROBE_CALL)
        .expect("coder's probe result reached its model");
    println!("coder's probe:\n{coder_result}");
    let lines: Vec<&str> = coder_result.lines().collect();
    assert_eq!(lines.len(), 3, "{coder_result}");
    assert_eq!(outcome_of(&lines, "reviewer"), "card=200 send=200");
    assert_eq!(
        outcome_of(&lines, "planner"),
        reviewer,
        "the entry member is refused as an unknown name is"
    );
    assert_eq!(lines[2], "peers=reviewer=http://reviewer.formation.invalid");

    // The trace names each member, its callees, and who called it.
    for (capsule, callees, callers) in [
        ("planner", json!(["coder"]), Vec::<&str>::new()),
        ("coder", json!(["reviewer"]), vec!["planner"]),
        ("reviewer", json!([]), vec!["coder"]),
    ] {
        let (start, received) = member_trace(&project, capsule);
        assert_eq!(start["formation_member"], capsule, "{start}");
        assert_eq!(start["formation_callees"], callees, "{start}");
        let seen: Vec<&str> = received
            .iter()
            .map(|event| event["caller_member"].as_str().unwrap_or("<none>"))
            .collect();
        assert_eq!(seen, callers, "{capsule}");
    }

    let stderr = launcher.stderr();
    assert!(!stderr.contains("W-RUN-005"), "{stderr}");
    assert!(!stderr.contains("W-RUN-006"), "{stderr}");

    // No formation token anywhere the run wrote, and no door token on its output: the entry
    // member's readiness line says its door is authenticated and carries none.
    let stdout = launcher.stdout();
    assert_eq!(stdout.len(), 2, "{stdout:?}");
    assert_no_formation_token(&project, &stdout, &stderr);
    assert_no_door_token(&stdout, &stderr);
    let entry_line: Value = serde_json::from_str(&stdout[1]).unwrap();
    assert_eq!(entry_line["auth"], "bearer", "{entry_line}");
    assert!(entry_line.get("tokens").is_none(), "{entry_line}");

    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );

    // The entry member ended on its own; its exit is what closed the peers' lifelines.
    let id = formation["formation_id"].as_str().unwrap();
    for peer in ["coder", "reviewer"] {
        assert_wound_down(&project.trace_of(peer), id);
    }
    let planner_kinds = event_kinds(&project.trace_of("planner")).join(" ");
    assert!(
        !planner_kinds.contains("formation_ended"),
        "{planner_kinds}"
    );
    assert!(
        !stderr.contains("SIGTERM received"),
        "the launcher signalled a member: {stderr}"
    );

    // Once the launcher has exited, no reported door answers.
    for door in &doors {
        assert!(
            std::net::TcpStream::connect(door).is_err(),
            "{door} still accepts connections"
        );
    }
    // A second launch of the same roster is a new formation.
    let again = Project::with_probes(
        &[CODER, REVIEWER, PLANNER],
        CHAIN_REACH,
        &[("planner", json!({"names": []}))],
    );
    let mut relaunched = again.launch(&[], &[]);
    let (_, second) = relaunched.next_json();
    assert_ne!(second["formation_id"], formation["formation_id"]);
    let (_, second_planner) = relaunched.next_json();
    again.release.send(()).unwrap();
    assert_eq!(relaunched.wait().code(), Some(0), "{}", relaunched.stderr());
    again.assert_no_member_remains(
        &reported_pids(&second, Some(&second_planner)),
        Duration::from_secs(30),
    );
}

/// The `member_request` lines of one trace, in file order.
fn member_requests(trace: &[Value]) -> Vec<&Value> {
    trace
        .iter()
        .filter(|event| event["event_type"] == "member_request")
        .collect()
}

/// Whether `id` is `mrq_` and 32 lowercase hex digits.
fn is_member_request_id(id: &Value) -> bool {
    id.as_str()
        .and_then(|id| id.strip_prefix("mrq_"))
        .is_some_and(|hex| {
            hex.len() == 32
                && hex
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

/// The ids a line carries, which a port number may appear inside by chance.
const ID_FIELDS: &[&str] = &[
    "event_id",
    "parent_id",
    "session_id",
    "call_id",
    "task_id",
    "member_task_id",
    "context_id",
    "message_id",
    "member_request_id",
    "message_sha256",
    "traceparent_from_caller",
];

/// `line` holds no formation token, no `Bearer`, no loopback address and none of `ports`.
fn assert_holds_no_secret(line: &Value, ports: &[u16]) {
    let text = line.to_string();
    for needle in ["mft1.", "Bearer", "127.0.0.1:", "localhost:"] {
        assert!(!text.contains(needle), "{needle} in {text}");
    }
    for (key, value) in line.as_object().unwrap() {
        for port in ports {
            match value {
                Value::Number(number) => {
                    assert_ne!(number.as_u64(), Some(u64::from(*port)), "{key}: {text}")
                }
                Value::String(string) if !ID_FIELDS.contains(&key.as_str()) => {
                    assert!(!string.contains(&port.to_string()), "{key}: {text}")
                }
                _ => {}
            }
        }
    }
}

/// Every request a member's probe routes to a virtual address is one `member_request` line in its
/// own trace, refusals included, and the callee's `a2a_task_received` records the id of the one
/// that started its task. `mur trace show frm_<id>` — and the entry member's own `mur trace show`
/// — join the two into a call row, and print each refusal as a row of its own. No line names a
/// token, a door address or a door port.
#[test]
fn every_member_request_is_one_line_the_formation_view_joins() {
    let _lock = launch_lock();
    let project = Project::with_probes(&[CODER, REVIEWER, PLANNER], CHAIN_REACH, &chain_probes());
    let mut launcher = project.launch(&[], &[]);
    let (_, formation) = launcher.next_json();
    let (_, planner) = launcher.next_json();
    project.await_requests("coder", 2);
    project.await_requests("reviewer", 1);
    project.release.send(()).unwrap();
    let status = launcher.wait();
    assert_eq!(status.code(), Some(0), "stderr:\n{}", launcher.stderr());
    let formation_id = formation["formation_id"].as_str().unwrap().to_string();

    let planner_trace = project.trace_of("planner");
    let coder_trace = project.trace_of("coder");
    let reviewer_trace = project.trace_of("reviewer");
    let planner_task = planner_trace
        .iter()
        .find(|event| event["event_type"] == "task_start")
        .unwrap()["task_id"]
        .clone();
    let coder_received: Vec<&Value> = coder_trace
        .iter()
        .filter(|event| event["event_type"] == "a2a_task_received")
        .collect();
    assert_eq!(coder_received.len(), 1, "{coder_trace:?}");
    let coder_task = coder_received[0]["task_id"].clone();

    // planner: a card fetch and a SendMessage to coder, sent; two refusals each for reviewer and
    // nosuch.
    let planner_requests = member_requests(&planner_trace);
    println!("planner's member_request lines:");
    for line in &planner_requests {
        println!("{line}");
    }
    let to = |requests: &[&Value], member: &str| -> Vec<Value> {
        requests
            .iter()
            .filter(|line| line["member"] == member)
            .map(|line| (*line).clone())
            .collect()
    };
    let to_coder = to(&planner_requests, "coder");
    assert_eq!(to_coder.len(), 2, "{planner_requests:?}");
    for line in planner_requests.iter() {
        assert!(is_member_request_id(&line["call_id"]), "{line}");
        assert_eq!(line["component"], "formation-probe", "{line}");
        assert_eq!(line["role"], "tool", "{line}");
        assert_eq!(line["via"], "wasi_http", "{line}");
        assert_eq!(line["task_id"], planner_task, "{line}");
    }
    let (card, send) = (&to_coder[0], &to_coder[1]);
    assert_eq!(card["outcome"], "sent", "{card}");
    assert_eq!(card["http_status"], 200, "{card}");
    assert!(card.get("member_task_id").is_none(), "{card}");
    assert!(card.get("reason").is_none(), "{card}");
    assert_eq!(send["outcome"], "sent", "{send}");
    assert_eq!(send["http_status"], 200, "{send}");
    assert_eq!(send["member_task_id"], coder_task, "{send}");
    assert_eq!(
        coder_received[0]["member_request_id"], send["call_id"],
        "{coder_received:?}"
    );
    assert_eq!(coder_received[0]["caller_member"], "planner");
    for member in ["reviewer", "nosuch"] {
        let refused = to(&planner_requests, member);
        assert_eq!(refused.len(), 2, "{member}: {planner_requests:?}");
        for line in &refused {
            assert_eq!(line["outcome"], "refused", "{line}");
            assert_eq!(line["reason"], "not_a_callee", "{line}");
            assert!(line.get("http_status").is_none(), "{line}");
        }
    }
    assert_eq!(planner_requests.len(), 6, "{planner_requests:?}");

    // coder: two sent to reviewer, from the task planner handed it; two refused for planner.
    let coder_requests = member_requests(&coder_trace);
    println!("coder's member_request lines:");
    for line in &coder_requests {
        println!("{line}");
    }
    assert_eq!(coder_requests.len(), 4, "{coder_requests:?}");
    let refused = to(&coder_requests, "planner");
    assert_eq!(refused.len(), 2, "{coder_requests:?}");
    assert!(refused
        .iter()
        .all(|line| line["outcome"] == "refused" && line["reason"] == "not_a_callee"));
    let to_reviewer = to(&coder_requests, "reviewer");
    assert!(to_reviewer.iter().all(|line| line["task_id"] == coder_task));
    let reviewer_received: Vec<&Value> = reviewer_trace
        .iter()
        .filter(|event| event["event_type"] == "a2a_task_received")
        .collect();
    assert_eq!(
        reviewer_received[0]["member_request_id"], to_reviewer[1]["call_id"],
        "{reviewer_received:?}"
    );

    // No line names a token, a door address or a door port.
    let mut ports: Vec<u16> = formation["peers"]
        .as_array()
        .unwrap()
        .iter()
        .chain(std::iter::once(&planner))
        .filter_map(|peer| peer["url"].as_str())
        .filter_map(|url| url.rsplit(':').next()?.trim_end_matches('/').parse().ok())
        .collect();
    ports.sort_unstable();
    assert_eq!(ports.len(), 3, "{formation} {planner}");
    for trace in [&planner_trace, &coder_trace, &reviewer_trace] {
        for line in trace.iter().filter(|line| {
            line["event_type"] == "member_request" || line["event_type"] == "a2a_task_received"
        }) {
            assert_holds_no_secret(line, &ports);
        }
    }
    let stdout = launcher.stdout();
    assert_no_formation_token(&project, &stdout, &launcher.stderr());

    // The formation view joins the SendMessage to coder's task and lists every refusal.
    let coder_end = coder_trace
        .iter()
        .find(|event| event["event_type"] == "task_end" && event["task_id"] == coder_task)
        .expect("coder's task ended");
    let status = coder_end["exit_status"].as_str().unwrap();
    let duration_ms = coder_end["duration_ms"].as_u64().unwrap();
    let duration = if duration_ms < 1000 {
        format!("{duration_ms}ms")
    } else {
        format!("{:.1}s", duration_ms as f64 / 1000.0)
    };
    let send_id = send["call_id"].as_str().unwrap();
    let planner_trace_path = project.session_of("planner").join("trace.jsonl");
    for args in [
        vec!["trace", "show", formation_id.as_str()],
        vec!["trace", "show", planner_trace_path.to_str().unwrap()],
    ] {
        let shown = project.run(&args, &[]);
        println!("$ mur {}\n{}", args.join(" "), shown.stdout);
        assert!(shown.status.success(), "{}\n{}", shown.stdout, shown.stderr);
        let row = shown
            .stdout
            .lines()
            .find(|line| line.trim_start().starts_with(send_id))
            .unwrap_or_else(|| panic!("no row for {send_id}:\n{}", shown.stdout));
        let cells: Vec<&str> = row
            .split("  ")
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .collect();
        assert_eq!(cells[1], "planner → coder", "{row}");
        assert_eq!(cells[2], status, "{row}");
        assert_eq!(cells[3], duration, "{row}");
        assert!(cells[4].starts_with("via tool formation-probe"), "{row}");
        assert!(!shown.stdout.contains("(no call id)"), "{}", shown.stdout);
        let unknown: Vec<&str> = shown
            .stdout
            .lines()
            .filter(|line| line.contains(" → ") && line.contains(" unknown "))
            .collect();
        assert!(unknown.is_empty(), "{unknown:?}");
        let refused_rows = shown
            .stdout
            .lines()
            .filter(|line| {
                line.contains(" refused ")
                    && line.contains("via tool formation-probe; not_a_callee")
            })
            .count();
        assert_eq!(refused_rows, 6, "{}", shown.stdout);
        for pair in ["planner → reviewer", "planner → nosuch", "coder → planner"] {
            assert_eq!(
                shown
                    .stdout
                    .lines()
                    .filter(|line| line.contains(pair) && line.contains(" refused "))
                    .count(),
                2,
                "{pair}:\n{}",
                shown.stdout
            );
        }
    }
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );
}

/// `mft1.` appears nowhere the run produced — the launcher's two streams, any file under the
/// project or the scratch `HOME` (every session directory, records directory and running record
/// among them), or any request any member's model was sent.
fn assert_no_formation_token(project: &Project, stdout: &[String], stderr: &str) {
    assert!(
        !stdout.iter().any(|line| line.contains("mft1.")),
        "{stdout:?}"
    );
    assert!(
        !stderr.contains("mft1."),
        "stderr carries a formation token"
    );
    for root in [project.path(), project.home.path()] {
        let holding = files_holding(root, "mft1.");
        assert!(
            holding.is_empty(),
            "files hold a formation token: {holding:?}"
        );
    }
    for (member, model) in &project.models {
        let requests = serde_json::to_string(&model.server.requests()).unwrap();
        assert!(
            !requests.contains("mft1."),
            "{member}'s model was sent a formation token"
        );
    }
}

/// A formation launched with its output redirected to a file, as `mur run --roster … >
/// formation.log 2>&1` does, writes no door token there in either output mode, and its entry
/// task ends `ok`. The entry member's door is authenticated and says so instead.
#[test]
fn a_redirected_formation_log_holds_no_door_token() {
    let _lock = launch_lock();
    for json in [false, true] {
        let project = Project::with_probes(
            &[CODER, REVIEWER, PLANNER],
            FULL_REACH,
            &[("planner", json!({"names": []}))],
        );
        // The entry model holds its last reply until released; released up front, it answers at
        // once.
        project.release.send(()).unwrap();
        let log_path = project.path().join("formation.log");
        let log = std::fs::File::create(&log_path).unwrap();
        let mut args = vec!["run", "--roster", "--task", "probe"];
        if json {
            args.push("--json");
        }
        let status = project
            .command(&args)
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .status()
            .unwrap();
        let written = std::fs::read_to_string(&log_path).unwrap();
        assert_eq!(status.code(), Some(0), "json={json}:\n{written}");
        assert!(
            !written.contains("mdt1."),
            "json={json}: the log holds a token:\n{written}"
        );
        if json {
            let entry_line = written
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .find(|value| value.get("session_id").is_some() && value.get("pid").is_some())
                .unwrap_or_else(|| panic!("no entry readiness line:\n{written}"));
            assert_eq!(entry_line["auth"], "bearer", "{entry_line}");
        } else {
            assert!(
                written
                    .lines()
                    .any(|line| line.starts_with("murmur: auth bearer (mur token ses_")),
                "{written}"
            );
            assert!(
                written.lines().any(|line| line.trim() == "status:  ok"),
                "{written}"
            );
        }
    }
}

/// The entry member's task is written to the project directory and left behind there. A peer
/// runs in a directory of its own and takes work only at its door: a `task.md` already in the
/// project — an earlier launch's — is never run by a peer.
#[test]
fn a_task_file_in_the_project_is_never_a_peers_task() {
    let _lock = launch_lock();
    let project = Project::with_probes(
        &[CODER, REVIEWER, PLANNER],
        FULL_REACH,
        &[("planner", json!({"names": []}))],
    );
    std::fs::write(project.path().join("task.md"), "an earlier launch's task").unwrap();
    let mut launcher = project.launch(&[], &[]);
    let (_, formation) = launcher.next_json();
    let (_, planner) = launcher.next_json();
    project.release.send(()).unwrap();
    assert_eq!(launcher.wait().code(), Some(0), "{}", launcher.stderr());

    for peer in ["coder", "reviewer"] {
        let sessions = project.sessions_of(peer);
        assert_eq!(sessions.len(), 1, "{peer}: {sessions:?}");
        let trace = std::fs::read_to_string(sessions[0].join("trace.jsonl")).unwrap();
        assert!(
            !trace.contains("\"task_start\""),
            "{peer} ran a task it was never sent: {trace}"
        );
    }
    let planner_trace =
        std::fs::read_to_string(project.sessions_of("planner")[0].join("trace.jsonl")).unwrap();
    assert!(planner_trace.contains("\"task_start\""), "{planner_trace}");
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );
}

/// The launcher's reader — a `tee`, a supervisor — goes away mid-task. Every member runs on to its
/// own end: the entry member finishes its task and writes `session_end`, its exit winds the peers
/// down, and the launcher exits 0 with nothing left running.
#[test]
fn a_formation_runs_to_its_end_after_its_reader_goes_away() {
    use std::os::unix::process::ExitStatusExt;
    let _lock = launch_lock();
    let project = Project::with_probes(
        &[CODER, REVIEWER, PLANNER],
        FULL_REACH,
        &[("planner", json!({"names": []}))],
    );
    let mut launcher = project.launch(&[], &[]);
    let (_, formation) = launcher.next_json();
    let (_, planner) = launcher.next_json();
    project.await_entry_mid_task();
    launcher.close_output();
    project.release.send(()).unwrap();
    let status = launcher.wait();
    assert_eq!(status.signal(), None, "stderr:\n{}", launcher.stderr());
    assert_eq!(status.code(), Some(0), "stderr:\n{}", launcher.stderr());

    let planner_trace = project.trace_of("planner");
    let kinds = event_kinds(&planner_trace);
    assert!(kinds.contains(&"task_end"), "{kinds:?}");
    assert_eq!(kinds.last(), Some(&"session_end"), "{kinds:?}");
    assert_traces_intact(&project, planner["session_id"].as_str().unwrap());
    let id = formation["formation_id"].as_str().unwrap();
    for peer in ["coder", "reviewer"] {
        assert_wound_down(&project.trace_of(peer), id);
    }
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );
}

/// Three members may call `tester`, which holds two tasks at once under [`PEER_LIFECYCLE`]: the
/// launcher warns with `W-ROS-001` on stderr before its `formation:` block, and the formation
/// launches and runs to its end all the same.
#[test]
fn a_member_with_more_callers_than_it_holds_is_warned_about_and_still_launched() {
    let _lock = launch_lock();
    let project = Project::new(
        &[CODER, REVIEWER, peer("tester", "0.4.0"), PLANNER],
        "reachability:\n  - from: planner\n    to: [coder, reviewer, tester]\n  \
         - from: coder\n    to: [tester]\n  - from: reviewer\n    to: [tester]\n",
    );
    let mut launcher = Launcher::spawn(project.command(&["run", "--roster", "--task", "probe"]));
    project.release.send(()).unwrap();
    let status = launcher.wait();
    let stderr = launcher.stderr();
    assert_eq!(status.code(), Some(0), "stderr:\n{stderr}");

    let lines: Vec<&str> = stderr.lines().collect();
    let warning = "[mur run] warning[W-ROS-001]: roster.yaml lets 3 members call 'tester' \
                   (coder, reviewer, planner), but it holds 2 tasks at once \u{2014} one running \
                   and lifecycle.queue_depth: 1 waiting \u{2014} so a call that arrives while it is \
                   full waits and is offered again, and is rejected only if it stays full until \
                   the call's deadline; lifecycle.queue_depth: 2 would hold them all \
                   (https://docs.murmur.nexus/reference/diagnostics/#w-ros-001)";
    let warned = lines
        .iter()
        .position(|line| *line == warning)
        .unwrap_or_else(|| panic!("no W-ROS-001 line on stderr:\n{stderr}"));
    let announced = lines
        .iter()
        .position(|line| line.starts_with("formation: frm_"))
        .unwrap_or_else(|| panic!("no formation block on stderr:\n{stderr}"));
    assert!(warned < announced, "{stderr}");
    assert_eq!(stderr.matches("W-ROS-001").count(), 1, "one line: {stderr}");
    for peer in ["coder", "reviewer", "tester"] {
        assert!(
            lines
                .iter()
                .any(|line| line.trim_start().starts_with(&format!("peer   {peer} "))),
            "{peer} was not launched:\n{stderr}"
        );
    }

    let planner_trace = project.trace_of("planner");
    let kinds = event_kinds(&planner_trace);
    assert!(kinds.contains(&"task_end"), "{kinds:?}");
    assert_eq!(kinds.last(), Some(&"session_end"), "{kinds:?}");
    project.assert_no_member_remains(&[], Duration::from_secs(30));
}

/// A host-level warning is printed once per launch, by the launcher and unprefixed, however many
/// members start; every member still records the host's grant in its `session_start`.
#[test]
fn a_formation_states_a_host_warning_once() {
    let _lock = launch_lock();
    let project = Project::new(&[CODER, REVIEWER, PLANNER], FULL_REACH);
    let mut launcher = project.launch(&[], &[]);
    let (_, formation) = launcher.next_json();
    let (_, planner) = launcher.next_json();
    project.release.send(()).unwrap();
    assert_eq!(launcher.wait().code(), Some(0), "{}", launcher.stderr());

    let stderr = launcher.stderr();
    let warnings: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("warning[W-SEC-013]"))
        .collect();
    let host_wide = capsule_runtime::detect_userns_grant()
        == Some(capsule_runtime::UsernsGrant::RestrictionDisabledHostWide);
    assert_eq!(warnings.len(), usize::from(host_wide), "{stderr}");
    for line in warnings {
        assert!(
            line.starts_with("[capsule-runtime] warning[W-SEC-013]"),
            "printed by the launcher, not relayed from a member: {line}"
        );
    }
    for capsule in ["coder", "reviewer", "planner"] {
        let start = &project.trace_of(capsule)[0];
        assert_eq!(start["event_type"], "session_start", "{capsule}: {start}");
        assert!(
            start.get("userns_grant").is_some(),
            "{capsule} records the host's grant: {start}"
        );
    }
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );
}

/// `mur run --roster --unconfined` passes `--unconfined` to every member, and each member records
/// the unconfined stance.
#[test]
fn an_unconfined_roster_runs_every_member_unconfined() {
    let _lock = launch_lock();
    let project = Project::new(&[CODER, PLANNER], "");
    let mut launcher = project.launch(&["--unconfined"], &[]);
    let (_, formation) = launcher.next_json();
    let (_, planner) = launcher.next_json();
    project.release.send(()).unwrap();
    assert_eq!(launcher.wait().code(), Some(0), "{}", launcher.stderr());
    for capsule in ["coder", "planner"] {
        let start = &project.trace_of(capsule)[0];
        assert_eq!(start["event_type"], "session_start", "{capsule}: {start}");
        assert_eq!(
            start["containment_achieved"], "unconfined",
            "{capsule}: {start}"
        );
    }
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );
}

/// Scenario 2: only the members the entry member may call are handed to it; every member is
/// launched regardless.
#[test]
fn only_the_entry_members_callees_are_handed_to_it() {
    let _lock = launch_lock();
    for (reachability, expected) in [
        (
            "reachability:\n  - from: planner\n    to: [coder]\n",
            vec![
                "coder card=200 send=200",
                "peers=coder=http://coder.formation.invalid",
            ],
        ),
        ("", vec!["peers=absent"]),
    ] {
        let project = Project::new(&[CODER, REVIEWER, PLANNER], reachability);
        let mut launcher = project.launch(&[], &[]);
        let (_, formation) = launcher.next_json();
        assert_formation_line(&formation, "planner", &["coder", "reviewer"]);
        let (_, planner) = launcher.next_json();
        project.release.send(()).unwrap();
        assert_eq!(launcher.wait().code(), Some(0), "{}", launcher.stderr());

        let result = tool_result_text(&project.entry_model().requests(), PROBE_CALL).unwrap();
        assert_eq!(
            result.lines().collect::<Vec<_>>(),
            expected,
            "{reachability}"
        );
        project.assert_no_member_remains(
            &reported_pids(&formation, Some(&planner)),
            Duration::from_secs(30),
        );
    }
}

/// Two members running one capsule are each told their own roster name: MURMUR.md names the
/// member and its formation, and the entry member's system prompt names the member and never the
/// per-launch formation id.
#[test]
fn members_running_one_capsule_are_each_told_their_own_name() {
    const W1: Member = peer("w1", "0.2.0").running("worker");
    const W2: Member = peer("w2", "0.2.0").running("worker");
    let _lock = launch_lock();
    let project = Project::new(
        &[W1, W2, PLANNER],
        "reachability:\n  - from: planner\n    to: [w1, w2]\n",
    );
    let mut launcher = project.launch(&[], &[]);
    let (_, formation) = launcher.next_json();
    assert_formation_line(&formation, "planner", &["w1", "w2"]);
    let (_, planner) = launcher.next_json();
    project.await_entry_mid_task();
    // Read while every member runs: each MURMUR.md is in its session's runtime directory, and
    // each running record in `~/.murmur/running`, and both go when the session ends.
    let members = ["planner", "w1", "w2"];
    let id = formation["formation_id"].as_str().unwrap();
    let (murmur_mds, records): (Vec<String>, Vec<Value>) = members
        .iter()
        .map(|member| {
            let session = project.session_of_member(member);
            let session_id = session.file_name().unwrap();
            let path = project
                .home
                .path()
                .join(".murmur/sessions")
                .join(session_id)
                .join("runtime/MURMUR.md");
            let murmur_md =
                std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
            let record = project.running_record(session_id.to_str().unwrap());
            assert_eq!(record["formation_member"], *member, "{record}");
            assert_eq!(record["formation_id"], id, "{record}");
            (murmur_md, record)
        })
        .unzip();
    let (w1, w2) = (&records[1], &records[2]);
    assert_eq!(w1["capsule_name"], "worker", "{w1}");
    assert_eq!(w2["capsule_name"], "worker", "{w2}");
    assert_ne!(w1["formation_member"], w2["formation_member"]);
    project.release.send(()).unwrap();
    assert_eq!(launcher.wait().code(), Some(0), "{}", launcher.stderr());

    assert_eq!(project.sessions_of("worker").len(), 2);
    for ((member, murmur_md), record) in members.into_iter().zip(murmur_mds).zip(&records) {
        let session = project.session_of_member(member);
        let start = &read_trace(&session.join("trace.jsonl"))[0];
        assert_eq!(start["formation_id"], id, "{start}");
        assert_eq!(
            record["formation_member"], start["formation_member"],
            "{start}"
        );
        assert!(
            murmur_md.contains(&format!(
                "\n- Formation member: {member} (your name in this formation; other members may \
                 run the same capsule)\n- Formation ID: {id}\n- Session ID: "
            )),
            "{member}: {murmur_md}"
        );
        for other in members.iter().filter(|other| **other != member) {
            assert!(
                !murmur_md.contains(&format!("Formation member: {other} (")),
                "{member} is told {other}'s name: {murmur_md}"
            );
        }
    }

    let requests = project.entry_model().requests();
    assert!(!requests.is_empty());
    for request in &requests {
        let system = common::system_text(&request["system"]).expect("a system field");
        assert!(system.contains("\nFormation member: planner ("), "{system}");
        assert!(!system.contains("frm_"), "{system}");
    }
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );
}

/// Scenario 3: a peer that cannot start refuses the whole launch, leaves nothing running, and the
/// entry member never starts — wherever the broken member sits in the roster.
#[test]
fn a_peer_that_cannot_start_refuses_the_launch_and_leaves_nothing_running() {
    let _lock = launch_lock();
    for members in [
        [broken("broken", "0.1.0"), CODER, REVIEWER, PLANNER],
        [CODER, REVIEWER, PLANNER, broken("broken", "0.1.0")],
    ] {
        let project = Project::new(&members, FULL_REACH);
        let mut launcher = project.launch(&[], &[]);
        let status = launcher.wait();
        let stderr = launcher.stderr();
        assert_ne!(status.code(), Some(0), "{stderr}");
        assert!(launcher.stdout().is_empty(), "no formation line is printed");

        assert!(stderr.contains("error[E-RUN-045]"), "{stderr}");
        assert!(stderr.contains("'broken' (local/broken@0.1.0)"), "{stderr}");
        assert!(
            stderr.contains("exited with status 1 before reporting"),
            "{stderr}"
        );
        assert!(stderr.contains("its last stderr lines were:"), "{stderr}");
        assert!(stderr.contains("E-RUN-008"), "the tail is quoted: {stderr}");

        let stopped = stderr
            .lines()
            .find_map(|line| line.trim().strip_prefix("stopped: "))
            .unwrap_or_else(|| panic!("no stopped list: {stderr}"));
        let mut pids = Vec::new();
        for member in stopped.split(", ").filter(|member| *member != "none") {
            let (name, pid) = member.split_once(" (pid ").unwrap();
            assert!(["coder", "reviewer"].contains(&name), "{stopped}");
            pids.push(pid.trim_end_matches(')').parse::<u32>().unwrap());
        }
        for pid in &pids {
            assert!(!alive(*pid), "stopped member {pid} is alive");
        }
        assert!(
            project.sessions_of("planner").is_empty(),
            "planner never ran"
        );
        assert!(!stderr.contains("[planner]"), "{stderr}");
        assert!(
            project.entry_model().requests().is_empty(),
            "planner never asked its model"
        );
        project.assert_no_member_remains(&pids, Duration::from_secs(30));
        assert!(!stderr.contains("mdt1."), "{stderr}");

        // Every peer that got as far as a session heard its lifeline close, whether or not it had
        // become ready by the time the launch was refused. Peers start alongside `broken`, so the
        // refusal can land before either has staged one.
        let started: Vec<PathBuf> = ["coder", "reviewer"]
            .iter()
            .flat_map(|peer| project.sessions_of(peer))
            .collect();
        for session in started {
            let events = read_trace(&session.join("trace.jsonl"));
            let id = events[0]["formation_id"].as_str().unwrap().to_string();
            assert_wound_down(&events, &id);
        }
        assert!(!stderr.contains("SIGTERM received"), "{stderr}");
    }
}

/// Scenario 5: a signal to the launcher, and the entry member's own death, both end the whole
/// formation with the documented status, and no member's trace is torn.
#[test]
fn the_entry_members_end_or_the_launchers_signal_ends_the_formation() {
    let _lock = launch_lock();
    for (kill_launcher, expected) in [(true, 143), (false, 137)] {
        let project = Project::with_probes(
            &[CODER, REVIEWER, PLANNER],
            FULL_REACH,
            &[("planner", json!({"names": []}))],
        );
        let mut launcher = project.launch(&[], &[]);
        let (_, formation) = launcher.next_json();
        let (_, planner) = launcher.next_json();
        project.await_entry_mid_task();
        if kill_launcher {
            launcher.signal(libc::SIGTERM);
        } else {
            signal(planner["pid"].as_u64().unwrap() as u32, libc::SIGKILL);
        }
        let status = launcher.wait();
        assert_eq!(
            status.code(),
            Some(expected),
            "stderr:\n{}",
            launcher.stderr()
        );
        let _ = project.release.send(());
        project.assert_no_member_remains(
            &reported_pids(&formation, Some(&planner)),
            Duration::from_secs(30),
        );
        assert_traces_intact(&project, planner["session_id"].as_str().unwrap());

        let id = formation["formation_id"].as_str().unwrap();
        let stderr = launcher.stderr();
        for peer in ["coder", "reviewer"] {
            assert_wound_down(&project.trace_of(peer), id);
        }
        // With no --deadline, the formation has none and no member runs under one.
        assert_eq!(formation["deadline"], Value::Null, "{formation}");
        for peer in ["coder", "reviewer"] {
            let start = &project.trace_of(peer)[0];
            assert_eq!(start["deadline"], Value::Null, "{peer}: {start}");
        }
        if kill_launcher {
            // The entry member's lifeline is closed rather than a `SIGTERM` forwarded to it.
            let planner_trace = project.trace_of("planner");
            assert_eq!(planner_trace[0]["deadline"], Value::Null);
            assert_wound_down(&planner_trace, id);
            assert_task_canceled(&planner_trace);
            // The entry member is a member: its formation's end cancelled its task, which is not
            // an error of its own, while the launcher still reports the signal.
            let session_end = planner_trace
                .iter()
                .find(|event| event["event_type"] == "session_end")
                .unwrap();
            assert_eq!(
                session_end["exit_status"], "formation_ended",
                "{session_end}"
            );
            assert!(!stderr.contains("error[E-RUN-040]"), "{stderr}");
        } else {
            for peer in ["coder", "reviewer"] {
                assert!(
                    stderr.contains(&format!("[{peer}] {LIFELINE_CLOSED}")),
                    "{stderr}"
                );
            }
        }
        assert!(!stderr.contains("SIGTERM received"), "{stderr}");
    }
}

/// Publish the driver into the project's `HOME` compiled, so no member compiles it while the
/// formation's deadline runs.
fn precompile_driver(project: &Project) {
    let artifacts = TempDir::new().unwrap();
    let driver = common::create_driver_artifact(
        artifacts.path(),
        DRIVER_NAME,
        DRIVER_VERSION,
        &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
    );
    let output = project
        .command(&["precompile", driver.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// `--deadline` bounds the whole formation: every member runs under the one moment the launcher
/// fixed, every member ends itself there `deadline_reached` — the peers too, whose lifelines the
/// launcher closes only after — and the launcher exits 1 with `E-RUN-053`.
#[test]
fn a_roster_deadline_ends_every_member_at_it() {
    // Long enough to cover three members staging under load; the driver is precompiled.
    const DEADLINE_SECS: u64 = 30;
    let _lock = launch_lock();
    let project = Project::with_entry_call(
        &[CODER, REVIEWER, PLANNER],
        FULL_REACH,
        capsule_runtime::session_status::SESSION_STATUS_TOOL,
    );
    precompile_driver(&project);
    let mut launcher = project.launch(&["--deadline", &DEADLINE_SECS.to_string()], &[]);
    let begun = launcher.started;
    let deadline_falls = begun + Duration::from_secs(DEADLINE_SECS);
    let (formation_at, formation) =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| launcher.next_json()))
            .unwrap_or_else(|_| {
                panic!(
            "the {DEADLINE_SECS}s deadline fell during the launch, before the formation line; \
             stderr:\n{}",
            launcher.stderr()
        )
            });
    assert!(
        formation_at < deadline_falls,
        "the deadline fell during the launch: {formation}"
    );
    assert_formation_line(&formation, "planner", &["coder", "reviewer"]);
    assert_eq!(formation["deadline"]["secs"], DEADLINE_SECS, "{formation}");
    let at = formation["deadline"]["at"].as_str().unwrap().to_string();
    assert!(
        chrono::DateTime::parse_from_rfc3339(&at).is_ok() && at.ends_with('Z'),
        "{at}"
    );
    let (_, planner) = launcher.next_json();
    project.await_entry_mid_task();

    let status = launcher.wait();
    let took = begun.elapsed();
    let stderr = launcher.stderr();
    let stdout = launcher.stdout().join("\n");
    let _ = project.release.send(());
    assert_eq!(status.code(), Some(1), "stderr:\n{stderr}");
    assert!(
        stderr.contains("E-RUN-053") || stdout.contains("E-RUN-053"),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        took <= Duration::from_secs(DEADLINE_SECS + 25),
        "the launcher took {took:?}"
    );
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );

    for member in ["coder", "reviewer", "planner"] {
        let trace = project.trace_of(member);
        let kinds = event_kinds(&trace);
        let deadline = &trace[0]["deadline"];
        assert_eq!(deadline["at"], at.as_str(), "{member}: {deadline}");
        assert_eq!(deadline["source"], "inherited", "{member}: {deadline}");
        let reached: Vec<&Value> = trace
            .iter()
            .filter(|event| event["event_type"] == "deadline_reached")
            .collect();
        assert_eq!(reached.len(), 1, "{member}: {kinds:?}");
        assert_eq!(reached[0]["source"], "inherited", "{member}");
        assert_eq!(reached[0]["deadline_at"], at.as_str(), "{member}");
        assert!(!kinds.contains(&"formation_ended"), "{member}: {kinds:?}");
        let session_end = trace.last().unwrap();
        assert_eq!(
            session_end["event_type"], "session_end",
            "{member}: {kinds:?}"
        );
        assert_eq!(
            session_end["exit_status"], "deadline_reached",
            "{member}: {session_end}"
        );
    }

    let planner_trace = project.trace_of("planner");
    let status_record = planner_trace
        .iter()
        .find(|event| event["event_type"] == "session_status")
        .unwrap_or_else(|| {
            panic!(
                "no session_status record: {:?}",
                event_kinds(&planner_trace)
            )
        });
    let reported = &status_record["status"]["time"]["deadline"];
    assert_eq!(reported["at"], at.as_str(), "{reported}");
    assert!(
        reported["left_secs"].as_u64().unwrap() <= DEADLINE_SECS,
        "{reported}"
    );
    // The deadline cancelled the entry member's task, so its `task_end` names the deadline.
    let kinds = event_kinds(&planner_trace);
    assert!(kinds.contains(&"task_canceled"), "{kinds:?}");
    assert!(
        planner_trace
            .iter()
            .any(|event| event["event_type"] == "task_end"
                && event["exit_status"] == "deadline_reached"),
        "{kinds:?}"
    );
}

/// The kill path: `SIGKILL` of the launcher leaves nothing to stop the members, and every member
/// — the entry member mid-task included — reads EOF on its lifeline and winds down in order.
#[test]
fn a_killed_launcher_winds_down_every_member() {
    let _lock = launch_lock();
    let project = Project::new(&[CODER, REVIEWER, PLANNER], FULL_REACH);
    let mut launcher = project.launch(&[], &[]);
    let (_, formation) = launcher.next_json();
    let (_, planner) = launcher.next_json();
    project.await_entry_mid_task();

    let killed = Instant::now();
    launcher.signal(libc::SIGKILL);
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(launcher.wait().signal(), Some(libc::SIGKILL));
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );
    eprintln!(
        "[measure] launcher SIGKILL to the last member's exit: {} ms",
        killed.elapsed().as_millis()
    );

    let id = formation["formation_id"].as_str().unwrap();
    for capsule in ["coder", "reviewer", "planner"] {
        assert_wound_down(&project.trace_of(capsule), id);
    }
    assert_task_canceled(&project.trace_of("planner"));

    // A peer's stderr was the dead launcher's pipe, so its diagnostics fell back to its
    // bootstrap log. The entry member inherited the launcher's stderr, which this test still reads.
    for peer in ["coder", "reviewer"] {
        let log = project.bootstrap_log_of(peer);
        assert!(log.contains(LIFELINE_CLOSED), "{peer}: {log}");
        assert!(!log.contains("SIGTERM received"), "{peer}: {log}");
    }
    let planner_said = format!(
        "{}{}",
        project.bootstrap_log_of("planner"),
        launcher.stderr()
    );
    assert!(planner_said.contains(LIFELINE_CLOSED), "{planner_said}");
    assert!(!planner_said.contains("SIGTERM received"), "{planner_said}");
}

/// `SIGKILL` of the launcher's whole process group takes the launcher and the entry member at once;
/// both peers wind down on their lifelines.
#[test]
fn a_killed_launcher_group_winds_down_both_peers() {
    let _lock = launch_lock();
    let project = Project::new(&[CODER, REVIEWER, PLANNER], FULL_REACH);
    let mut launcher = project.launch_with(&[], &[], true);
    let (_, formation) = launcher.next_json();
    let (_, planner) = launcher.next_json();
    project.await_entry_mid_task();

    signal_group(launcher.child.id(), libc::SIGKILL);
    launcher.wait();
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );
    let id = formation["formation_id"].as_str().unwrap();
    for peer in ["coder", "reviewer"] {
        assert_wound_down(&project.trace_of(peer), id);
        let log = project.bootstrap_log_of(peer);
        assert!(log.contains(LIFELINE_CLOSED), "{peer}: {log}");
    }
}

/// One descriptor on `/proc/<pid>/fd`: its number, what it points at, and its open flags.
#[cfg(target_os = "linux")]
struct OpenFd {
    fd: u32,
    target: String,
    flags: u32,
}

#[cfg(target_os = "linux")]
impl OpenFd {
    /// The inode of the pipe this descriptor is an end of.
    fn pipe_inode(&self) -> Option<u64> {
        self.target
            .strip_prefix("pipe:[")
            .and_then(|rest| rest.strip_suffix(']'))
            .and_then(|inode| inode.parse().ok())
    }

    fn access_mode(&self) -> u32 {
        self.flags & libc::O_ACCMODE as u32
    }

    fn close_on_exec(&self) -> bool {
        self.flags & libc::O_CLOEXEC as u32 != 0
    }
}

/// Every descriptor `pid` holds, read from `/proc/<pid>/fd` and `/proc/<pid>/fdinfo`.
#[cfg(target_os = "linux")]
fn open_fds(pid: u32) -> Vec<OpenFd> {
    let mut fds = Vec::new();
    let dir = format!("/proc/{pid}/fd");
    for entry in std::fs::read_dir(&dir)
        .unwrap_or_else(|error| panic!("{dir}: {error}"))
        .flatten()
    {
        let Some(fd) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(target) = std::fs::read_link(entry.path()) else {
            continue;
        };
        let Ok(info) = std::fs::read_to_string(format!("/proc/{pid}/fdinfo/{fd}")) else {
            continue;
        };
        let flags = info
            .lines()
            .find_map(|line| line.strip_prefix("flags:"))
            .and_then(|flags| u32::from_str_radix(flags.trim(), 8).ok())
            .unwrap();
        fds.push(OpenFd {
            fd,
            target: target.to_string_lossy().into_owned(),
            flags,
        });
    }
    fds
}

/// The value of `name` in `pid`'s initial environment.
#[cfg(target_os = "linux")]
fn environ_value(pid: u32, name: &str) -> Option<String> {
    let raw = std::fs::read(format!("/proc/{pid}/environ")).unwrap();
    raw.split(|byte| *byte == 0).find_map(|pair| {
        let pair = String::from_utf8_lossy(pair);
        pair.strip_prefix(&format!("{name}=")).map(str::to_string)
    })
}

/// While a formation is up, the launcher holds exactly one write end of each member's lifeline and
/// no read end; each member holds exactly its own read end, close-on-exec, at the number its
/// environment names; and no member or descendant holds any other end.
#[cfg(target_os = "linux")]
#[test]
fn lifeline_ends_are_held_once() {
    let _lock = launch_lock();
    // `mur` makes itself non-dumpable, which hands `/proc/<pid>/fd` and `environ` to root.
    let shim_dir = TempDir::new().unwrap();
    let shim = build_dumpable_shim(shim_dir.path());
    let project = Project::new(&[CODER, REVIEWER, PLANNER], FULL_REACH);
    let mut launcher = project.launch(&[], &[("LD_PRELOAD", shim.to_str().unwrap())]);
    let (_, formation) = launcher.next_json();
    let (_, planner) = launcher.next_json();
    project.await_entry_mid_task();

    let mut members: Vec<(String, u32)> = formation["peers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|peer| {
            (
                peer["name"].as_str().unwrap().to_string(),
                peer["pid"].as_u64().unwrap() as u32,
            )
        })
        .collect();
    members.push((
        "planner".to_string(),
        planner["pid"].as_u64().unwrap() as u32,
    ));

    // Each member's own read end.
    let mut lifelines: std::collections::HashMap<u64, (String, u32)> = Default::default();
    for (name, pid) in &members {
        let named: u32 = environ_value(*pid, capsule_runtime::FORMATION_LIFELINE_ENV)
            .unwrap_or_else(|| panic!("{name} was handed no lifeline"))
            .parse()
            .unwrap();
        let fds = open_fds(*pid);
        let own = fds
            .iter()
            .find(|fd| fd.fd == named)
            .unwrap_or_else(|| panic!("{name} does not hold descriptor {named}"));
        let inode = own
            .pipe_inode()
            .unwrap_or_else(|| panic!("{name}'s lifeline is {}", own.target));
        assert_eq!(own.access_mode(), libc::O_RDONLY as u32, "{name}");
        assert!(
            own.close_on_exec(),
            "{name}'s read end is inherited by what it spawns"
        );
        assert_eq!(
            fds.iter()
                .filter(|fd| fd.pipe_inode() == Some(inode))
                .count(),
            1,
            "{name} holds its lifeline twice"
        );
        assert!(
            lifelines.insert(inode, (name.clone(), named)).is_none(),
            "two members share a lifeline"
        );
    }

    // The launcher: one write end per lifeline, and no read end.
    let launcher_fds = open_fds(launcher.child.id());
    for (inode, (name, _)) in &lifelines {
        let held: Vec<&OpenFd> = launcher_fds
            .iter()
            .filter(|fd| fd.pipe_inode() == Some(*inode))
            .collect();
        assert_eq!(held.len(), 1, "the launcher's ends of {name}'s lifeline");
        assert_eq!(held[0].access_mode(), libc::O_WRONLY as u32, "{name}");
    }

    // No member, nor anything a member started, holds any other end of any lifeline. A member's
    // guest workers are skipped: they are non-dumpable, so their descriptors cannot be read from
    // here, and they hold none past fd 3 by construction, which
    // `guest_worker::tests::a_worker_inherits_no_descriptor_past_its_connection` proves.
    for (name, pid) in &members {
        for process in process_tree(*pid)
            .into_iter()
            .filter(|process| !is_guest_worker(*process))
        {
            for fd in open_fds(process) {
                let Some((owner, number)) = fd.pipe_inode().and_then(|inode| lifelines.get(&inode))
                else {
                    continue;
                };
                assert!(
                    process == *pid && owner == name && fd.fd == *number,
                    "process {process} under {name} holds descriptor {} of {owner}'s lifeline",
                    fd.fd
                );
            }
        }
    }

    project.release.send(()).unwrap();
    assert_eq!(launcher.wait().code(), Some(0), "{}", launcher.stderr());
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );
}

/// `MURMUR_FORMATION_PEERS` in `mur run`'s own environment, with or without a formation id, is
/// refused before any session exists.
#[test]
fn an_unreadable_or_orphaned_peers_variable_refuses_with_e_run_046() {
    let project = Project::new(&[CODER, PLANNER], "");
    let id = capsule_runtime::FormationId::mint();
    for env in [
        vec![(
            capsule_runtime::formation::FORMATION_PEERS_ENV,
            "coder=http://localhost:41873".to_string(),
        )],
        vec![
            (capsule_runtime::formation::FORMATION_ID_ENV, id.to_string()),
            (
                capsule_runtime::formation::FORMATION_PEERS_ENV,
                "coder=http://localhost:41873  reviewer=http://localhost:1".to_string(),
            ),
        ],
    ] {
        let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let run = project.run(
            &[
                "run",
                "--capsule",
                "local/planner",
                "--capsule-version",
                "0.3.0",
                "--json",
            ],
            &env,
        );
        assert_eq!(run.status.code(), Some(1), "{}", run.stderr);
        assert!(run.stderr.contains("error[E-RUN-046]"), "{}", run.stderr);
        assert!(run.stdout.is_empty(), "{}", run.stdout);
        assert!(
            project.sessions().is_empty(),
            "a refused launch left a session"
        );
    }
}

/// Scenario 7: a member runs the bytes admission bound it to, or refuses with `E-RUN-047`.
#[test]
fn a_member_whose_bytes_changed_since_admission_is_refused() {
    let _lock = launch_lock();
    let project = Project::new(&[CODER, PLANNER], "");
    let wrong = "0".repeat(64);
    let run = project.run(
        &[
            "run",
            "--capsule",
            "local/coder",
            "--capsule-version",
            "1.2.0",
            "--capsule-sha256",
            &wrong,
        ],
        &[],
    );
    assert_eq!(run.status.code(), Some(1), "{}", run.stderr);
    assert!(run.stderr.contains("error[E-RUN-047]"), "{}", run.stderr);
    let coder = ArtifactName::parse(&common::local("coder")).unwrap();
    let installed = std::fs::read_to_string(
        LocalRegistry::new(project.path().join(".murmur").join("artifacts"))
            .sha256_path_for(&coder, "1.2.0"),
    )
    .unwrap();
    assert!(run.stderr.contains(installed.trim()), "{}", run.stderr);
    assert!(run.stderr.contains(&wrong), "{}", run.stderr);
    assert!(project.sessions().is_empty(), "refused before staging");

    let help = project.run(&["run", "--help"], &[]);
    assert!(!help.stdout.contains("capsule-sha256"), "{}", help.stdout);

    // A reinstall between admission and the member's spawn: a stand-in `mur` swaps coder's bytes
    // for a different build of the same version, then runs the real binary.
    let alternate = TempDir::new().unwrap();
    publish_to_store(
        alternate.path(),
        coder.as_str(),
        "1.2.0",
        "capsule",
        &format!(
            "{}description: rebuilt\n",
            member_manifest(
                &project.entry_model().endpoint,
                PEER_LIFECYCLE,
                DRIVER_VERSION
            )
        ),
        None,
    );
    let from = LocalRegistry::new(alternate.path());
    let to = LocalRegistry::new(project.path().join(".murmur").join("artifacts"));
    let wrapper = alternate.path().join("mur");
    // Every command line the launcher starts a member with, one per line.
    let argv_log = alternate.path().join("argv.log");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n\
             case \"$*\" in *'--capsule local/coder '*) \
             cp '{}' '{}'; cp '{}' '{}';; esac\n\
             exec '{}' \"$@\"\n",
            argv_log.display(),
            from.artifact_path_for(&coder, "1.2.0").display(),
            to.artifact_path_for(&coder, "1.2.0").display(),
            from.sha256_path_for(&coder, "1.2.0").display(),
            to.sha256_path_for(&coder, "1.2.0").display(),
            assert_cmd::cargo::cargo_bin("mur").display(),
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut launcher = project.launch(&[], &[("MURMUR_MUR_BINARY", wrapper.to_str().unwrap())]);
    let status = launcher.wait();
    let stderr = launcher.stderr();
    assert_ne!(status.code(), Some(0), "{stderr}");
    assert!(stderr.contains("error[E-RUN-045]"), "{stderr}");
    assert!(stderr.contains("'coder' (local/coder@1.2.0)"), "{stderr}");
    assert!(
        stderr.contains("E-RUN-047"),
        "the member's refusal is quoted: {stderr}"
    );
    // The roster's `capsule: local/coder` reaches the member's command line as its full name.
    let argv = std::fs::read_to_string(&argv_log).unwrap();
    assert!(
        argv.lines()
            .any(|line| line.contains("--capsule local/coder --capsule-version 1.2.0")),
        "{argv}"
    );
    assert!(launcher.stdout().is_empty());
    project.assert_no_member_remains(&[], Duration::from_secs(30));
}

/// Scenario 8: every refusal that needs no process is made before any process starts.
#[test]
fn refusals_before_anything_starts() {
    let project = Project::new(&[CODER, peer("planner", "0.3.0")], "");
    let launch = |args: &[&str], env: &[(&str, &str)]| {
        let mut full = vec!["run"];
        full.extend_from_slice(args);
        project.run(&full, env)
    };

    let no_entry = launch(&["--roster"], &[]);
    assert_eq!(no_entry.status.code(), Some(1));
    assert!(
        no_entry.stderr.contains("error[E-ROS-002]"),
        "{}",
        no_entry.stderr
    );

    let minted = capsule_runtime::FormationId::mint();
    let inside = launch(
        &["--roster"],
        &[(
            capsule_runtime::formation::FORMATION_ID_ENV,
            minted.as_str(),
        )],
    );
    assert_eq!(inside.status.code(), Some(1));
    assert!(
        inside.stderr.contains("error[E-RUN-046]"),
        "{}",
        inside.stderr
    );

    for conflicting in [
        &["--bind", "0.0.0.0"][..],
        &["--port", "9000"],
        &["--capsule", "local/coder", "--capsule-version", "1.2.0"],
        &["--resume"],
        &["--context", "ctx", "--forget-session"],
        &["--task", "t", "--output", "out.txt"],
        &["--spawn-grant-stdin"],
        &["--system-prompt", "x"],
        &["--lifecycle-task-acceptance", "queue"],
        &["--lifecycle-after-task", "sleep"],
        &["--explain-scope"],
        &["--roster-model", "x"],
    ] {
        let mut args = vec!["--roster"];
        args.extend_from_slice(conflicting);
        let refused = launch(&args, &[]);
        assert_eq!(
            refused.status.code(),
            Some(2),
            "{conflicting:?}: {}",
            refused.stderr
        );
        assert!(
            refused.stderr.contains("cannot be used with"),
            "{conflicting:?}: {}",
            refused.stderr
        );
    }

    // A bad --workdir or --context is refused with the code `mur run --capsule` gives it.
    let scratch = tempfile::tempdir().unwrap();
    let file = scratch.path().join("file");
    std::fs::write(&file, "").unwrap();
    let no_folder = scratch.path().join("absent");
    for (bad, code) in [
        (&["--workdir", no_folder.to_str().unwrap()][..], "E-IO-003"),
        (&["--workdir", file.to_str().unwrap()], "E-IO-003"),
        (&["--context", "a/b"], "E-CAP-011"),
    ] {
        let mut args = vec!["--roster"];
        args.extend_from_slice(bad);
        let refused = launch(&args, &[]);
        assert_eq!(
            refused.status.code(),
            Some(1),
            "{bad:?}: {}",
            refused.stderr
        );
        assert!(
            refused.stderr.contains(&format!("error[{code}]")),
            "{bad:?}: {}",
            refused.stderr
        );
    }

    let empty = tempfile::tempdir().unwrap();
    let missing = launch(&["--roster", empty.path().to_str().unwrap()], &[]);
    assert!(
        missing.stderr.contains("error[E-ROS-001]"),
        "{}",
        missing.stderr
    );
    assert!(
        missing.stderr.contains("roster.yaml not found"),
        "{}",
        missing.stderr
    );

    let other = launch(&["--roster", "./other.yaml"], &[]);
    assert!(
        other.stderr.contains("error[E-ROS-001]"),
        "{}",
        other.stderr
    );
    assert!(
        other
            .stderr
            .contains("a roster is read from roster.yaml in its project directory"),
        "{}",
        other.stderr
    );

    assert!(project.sessions().is_empty(), "a refusal created a session");
    let formations = project.home.path().join(".murmur").join("formations");
    assert!(
        !formations.exists(),
        "a refusal created {}",
        formations.display()
    );
    project.assert_no_member_remains(&[], Duration::from_secs(1));
}

/// An edge into the entry member is refused at admission, `E-ROS-008`, naming the rule's caller
/// and the entry member, with the turned-around edge as the fix. Nothing starts, nothing is
/// minted and nothing is written.
#[test]
fn an_edge_into_the_entry_member_is_refused_before_anything_starts() {
    let _lock = launch_lock();
    let project = Project::with_probes(
        &[CODER, REVIEWER, PLANNER],
        "reachability:\n  - from: planner\n    to: [coder]\n  - from: coder\n    to: [reviewer, planner]\n",
        &[
            ("planner", json!({"names": ["coder"]})),
            ("coder", json!({"names": ["reviewer", "planner", "nosuch"]})),
        ],
    );
    let mut launcher = project.launch(&[], &[]);
    let status = launcher.wait();
    let stderr = launcher.stderr();
    assert_eq!(status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("error[E-ROS-008]"), "{stderr}");
    assert!(
        stderr.contains("the reachability rule from 'coder' lists the entry member 'planner'"),
        "{stderr}"
    );
    let hint = &stderr[stderr.find("hint: ").expect("a hint")..];
    assert!(hint.contains("- from: planner"), "{stderr}");
    assert!(hint.contains("to: [coder]"), "{stderr}");
    assert!(!stderr.contains("W-RUN-006"), "{stderr}");
    let stdout = launcher.stdout();
    assert!(
        !stdout.iter().any(|line| line.contains("formation_id")),
        "{stdout:?}"
    );

    for member in ["planner", "coder", "reviewer"] {
        assert!(
            project.model(member).server.requests().is_empty(),
            "{member}'s model was called"
        );
    }
    assert!(project.sessions().is_empty(), "a refusal created a session");
    let formations = project.home.path().join(".murmur").join("formations");
    assert!(
        std::fs::read_dir(&formations).map_or(true, |mut entries| entries.next().is_none()),
        "a refusal created a formation directory under {}",
        formations.display()
    );
    project.assert_no_member_remains(&[], Duration::from_secs(1));
}

/// Scenario 10: without `--roster`, `mur run` never reads `roster.yaml`, however broken.
#[test]
fn mur_run_without_roster_ignores_an_invalid_roster() {
    let project = Project::new(&[CODER, PLANNER], "");
    std::fs::write(project.path().join("roster.yaml"), "not: [a roster").unwrap();
    let run = project.run(
        &[
            "run",
            "--capsule",
            "local/coder",
            "--capsule-version",
            "1.2.0",
            "--explain-scope",
        ],
        &[],
    );
    assert_eq!(run.status.code(), Some(0), "{}", run.stderr);
    assert!(!run.stderr.contains("E-ROS"), "{}", run.stderr);
}

// ── The four-member cost ──────────────────────────────────────────────────────

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    values[values.len() / 2]
}

/// Whether `pid` is a `mur __guest-worker` process.
#[cfg(target_os = "linux")]
fn is_guest_worker(pid: u32) -> bool {
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .map(|cmdline| {
            cmdline
                .split(|byte| *byte == 0)
                .nth(1)
                .is_some_and(|arg| arg == b"__guest-worker")
        })
        .unwrap_or(false)
}

/// Every descendant of `root`, `root` included.
fn process_tree(root: u32) -> Vec<u32> {
    let mut parents: Vec<(u32, u32)> = Vec::new();
    for entry in std::fs::read_dir("/proc").unwrap().flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) {
            if let Some(ppid) = stat
                .rsplit_once(')')
                .and_then(|(_, rest)| rest.split_whitespace().nth(1))
                .and_then(|ppid| ppid.parse::<u32>().ok())
            {
                parents.push((pid, ppid));
            }
        }
    }
    let mut tree = vec![root];
    let mut index = 0;
    while index < tree.len() {
        let parent = tree[index];
        tree.extend(
            parents
                .iter()
                .filter(|(_, ppid)| *ppid == parent)
                .map(|(pid, _)| *pid),
        );
        index += 1;
    }
    tree
}

/// Summed `Pss` of `pids`, in MB, and how many of them had no readable `smaps_rollup`.
fn pss_mb(pids: &[u32]) -> (f64, usize) {
    let rollups: Vec<Option<String>> = pids
        .iter()
        .map(|pid| std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok())
        .collect();
    let unreadable = rollups.iter().filter(|rollup| rollup.is_none()).count();
    let kb: u64 = rollups
        .iter()
        .flatten()
        .filter_map(|rollup| {
            rollup.lines().find_map(|line| {
                line.strip_prefix("Pss:").and_then(|rest| {
                    rest.trim()
                        .trim_end_matches("kB")
                        .trim()
                        .parse::<u64>()
                        .ok()
                })
            })
        })
        .sum();
    (kb as f64 / 1024.0, unreadable)
}

/// `mur` makes itself non-dumpable, which hands its `smaps_rollup` to root. Preloaded into the
/// launcher, and inherited by every member, this turns that one `prctl` into a no-op so an
/// unprivileged run can read each process's `Pss`. The flag moves no memory.
const DUMPABLE_SHIM: &str = r#"
#define _GNU_SOURCE
#include <stdarg.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <unistd.h>

int prctl(int option, ...)
{
    va_list ap;
    va_start(ap, option);
    unsigned long a2 = va_arg(ap, unsigned long);
    unsigned long a3 = va_arg(ap, unsigned long);
    unsigned long a4 = va_arg(ap, unsigned long);
    unsigned long a5 = va_arg(ap, unsigned long);
    va_end(ap);
    if (option == PR_SET_DUMPABLE && a2 == 0)
        return 0;
    return (int)syscall(SYS_prctl, option, a2, a3, a4, a5);
}
"#;

/// [`DUMPABLE_SHIM`], built with the host's `cc` into `dir`.
fn build_dumpable_shim(dir: &Path) -> PathBuf {
    let source = dir.join("dumpable-shim.c");
    let library = dir.join("dumpable-shim.so");
    std::fs::write(&source, DUMPABLE_SHIM).unwrap();
    let built = Command::new("cc")
        .args(["-shared", "-fPIC", "-O2", "-o"])
        .arg(&library)
        .arg(&source)
        .status()
        .expect("cc builds the dumpable shim");
    assert!(built.success(), "cc failed to build the dumpable shim");
    library
}

#[allow(unsafe_code)]
fn children_cpu_seconds() -> f64 {
    // SAFETY: `getrusage` writes one `rusage` into the zeroed struct it is handed.
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_CHILDREN, &mut usage);
        usage
    };
    let seconds = |time: libc::timeval| time.tv_sec as f64 + time.tv_usec as f64 / 1e6;
    seconds(usage.ru_utime) + seconds(usage.ru_stime)
}

/// An entry member and three peers, measured end to end: run with
/// `cargo test --release -p murmur-cli --features beta-all --test in_process_a_l -- --ignored
/// --nocapture formation_launch::four_member_formation_cost`.
#[test]
#[ignore]
fn four_member_formation_cost() {
    let _lock = launch_lock();
    let reps = 5;
    let mut runs: Vec<Value> = Vec::new();
    let shim_dir = TempDir::new().unwrap();
    let shim = build_dumpable_shim(shim_dir.path());
    for _ in 0..reps {
        let project = Project::new(
            &[CODER, REVIEWER, peer("tester", "0.1.0"), PLANNER],
            "reachability:\n  - from: planner\n    to: [coder, reviewer, tester]\n",
        );
        let cpu_before = children_cpu_seconds();
        let mut launcher = project.launch(&[], &[("LD_PRELOAD", shim.to_str().unwrap())]);
        let (peers_ready, formation) = launcher.next_json();
        let (entry_ready, planner) = launcher.next_json();
        project.await_entry_mid_task();
        let tree = process_tree(launcher.child.id());
        let (pss, smaps_unreadable) = pss_mb(&tree);
        let entry_pid = planner["pid"].as_u64().unwrap() as u32;
        project.release.send(()).unwrap();
        while alive(entry_pid) {
            thread::sleep(Duration::from_millis(5));
        }
        let entry_gone = Instant::now();
        let status = launcher.wait();
        let launcher_gone = Instant::now();
        assert_eq!(status.code(), Some(0), "{}", launcher.stderr());
        let cpu = children_cpu_seconds() - cpu_before;
        let containment: Vec<Value> = project
            .sessions()
            .iter()
            .filter_map(|session| std::fs::read_to_string(session.join("trace.jsonl")).ok())
            .filter_map(|trace| {
                trace
                    .lines()
                    .next()
                    .and_then(|line| serde_json::from_str::<Value>(line).ok())
            })
            .map(|start| json!({start["capsule_name"].as_str().unwrap_or("?"): start["containment_achieved"]}))
            .collect();
        let ms = |from: Instant, to: Instant| (to - from).as_millis() as u64;
        let run = json!({
            "to_peers_ready_ms": ms(launcher.started, peers_ready),
            "to_entry_ready_ms": ms(launcher.started, entry_ready),
            "teardown_ms": ms(entry_gone, launcher_gone),
            "total_ms": ms(launcher.started, launcher_gone),
            "pss_mb": (pss * 10.0).round() / 10.0,
            "cpu_s": (cpu * 100.0).round() / 100.0,
            "processes": tree.len(),
            "smaps_unreadable": smaps_unreadable,
            "containment": containment,
        });
        println!("{run}");
        project.assert_no_member_remains(
            &reported_pids(&formation, Some(&planner)),
            Duration::from_secs(30),
        );
        runs.push(run);
    }
    let field = |name: &str| -> f64 {
        median(
            &mut runs
                .iter()
                .map(|run| run[name].as_f64().unwrap())
                .collect::<Vec<_>>(),
        )
    };
    println!(
        "{}",
        json!({
            "median": {
                "to_peers_ready_ms": field("to_peers_ready_ms"),
                "to_entry_ready_ms": field("to_entry_ready_ms"),
                "teardown_ms": field("teardown_ms"),
                "total_ms": field("total_ms"),
                "pss_mb": field("pss_mb"),
                "cpu_s": field("cpu_s"),
            }
        })
    );
}

/// The member flags a launcher passes: `--ignore-task-file` is an unknown argument, and the hidden
/// `--store-root` is not shown, needs `--capsule` and `--workdir`, and conflicts with `--roster`.
#[test]
fn the_hidden_member_flags_are_exactly_what_a_launcher_passes() {
    let dir = tempfile::tempdir().unwrap();
    let mur = |args: &[&str]| {
        Command::new(assert_cmd::cargo::cargo_bin("mur"))
            .args(args)
            .current_dir(dir.path())
            .env("HOME", dir.path())
            .output()
            .unwrap()
    };
    let removed = mur(&[
        "run",
        "--ignore-task-file",
        "--capsule",
        "c",
        "--capsule-version",
        "1",
    ]);
    assert_eq!(removed.status.code(), Some(2), "{removed:?}");
    assert!(
        String::from_utf8_lossy(&removed.stderr)
            .contains("unexpected argument '--ignore-task-file'"),
        "{removed:?}"
    );

    let help = mur(&["run", "--help"]);
    assert!(help.status.success());
    assert!(!String::from_utf8_lossy(&help.stdout).contains("--store-root"));

    let store = dir.path().display().to_string();
    for (args, refusal) in [
        (
            vec!["run", "--store-root", &store],
            "the following required arguments were not provided",
        ),
        (
            vec!["run", "--store-root", &store, "--workdir", &store],
            "the following required arguments were not provided",
        ),
        (
            vec![
                "run",
                "--store-root",
                &store,
                "--capsule",
                "c",
                "--capsule-version",
                "1",
            ],
            "the following required arguments were not provided",
        ),
        // Every argument `--store-root` requires is given, so only the conflict can refuse it.
        (
            vec![
                "run",
                "--roster",
                &store,
                "--store-root",
                &store,
                "--capsule",
                "c",
                "--workdir",
                &store,
            ],
            "'--roster [<PATH>]' cannot be used with",
        ),
    ] {
        let refused = mur(&args);
        assert_eq!(refused.status.code(), Some(2), "{args:?}: {refused:?}");
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains(refusal),
            "{args:?}: {refused:?}"
        );
    }
}

// ── mur stop <formation id> ───────────────────────────────────────────────────

/// What a member prints when it is ended by a `SIGTERM` rather than by its lifeline.
const SIGTERM_RECEIVED: &str = "SIGTERM received";

/// `<session_id>  <capsule>@<version>` of every member a formation line and the entry member's
/// readiness line reported, entry member last.
fn launched_members(formation: &Value, planner: &Value) -> Vec<(String, String)> {
    let version_of = |name: &str| {
        [CODER, REVIEWER, PLANNER]
            .iter()
            .find(|member| member.name == name)
            .map(|member| member.version)
            .unwrap()
    };
    let mut members: Vec<(String, String)> = formation["peers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|peer| {
            let name = peer["name"].as_str().unwrap();
            (
                peer["session_id"].as_str().unwrap().to_string(),
                format!("{name}@{}", version_of(name)),
            )
        })
        .collect();
    members.push((
        planner["session_id"].as_str().unwrap().to_string(),
        format!("planner@{}", PLANNER.version),
    ));
    members
}

impl Project {
    /// The running record of `session_id` under the scratch `HOME`.
    fn running_record(&self, session_id: &str) -> Value {
        let path = self
            .home
            .path()
            .join(".murmur")
            .join("running")
            .join(format!("{session_id}.json"));
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
    }

    /// A successful `mur ps`'s stdout.
    fn ps(&self) -> String {
        let ps = self.run(&["ps"], &[]);
        assert!(ps.status.success(), "{}", ps.stderr);
        ps.stdout
    }

    /// Fail if any member's diagnostics, on the launcher's stderr or in a bootstrap log, say it
    /// was ended by a `SIGTERM`.
    fn assert_no_member_was_sent_sigterm(&self, launcher: &Launcher) {
        let stderr = launcher.stderr();
        assert!(!stderr.contains(SIGTERM_RECEIVED), "{stderr}");
        for capsule in ["coder", "reviewer", "planner"] {
            let log = self.bootstrap_log_of(capsule);
            assert!(!log.contains(SIGTERM_RECEIVED), "{capsule}: {log}");
        }
    }
}

/// `mur run --capsule local/coder` started by hand from the project, outside any launcher: in the
/// formation `formation_id` names, when one is given, which is what prints `W-RUN-007`.
struct HandStarted {
    child: std::process::Child,
    startup: Value,
    stderr: Arc<Mutex<String>>,
}

impl HandStarted {
    fn start(project: &Project, formation_id: Option<&str>) -> Self {
        use std::io::BufRead;
        let mut command = project.command(&[
            "run",
            "--capsule",
            "local/coder",
            "--capsule-version",
            CODER.version,
            "--json",
        ]);
        if let Some(id) = formation_id {
            command.env(capsule_runtime::formation::FORMATION_ID_ENV, id);
        }
        command
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = command.spawn().unwrap();
        let (tx, rx) = mpsc::channel::<Value>();
        let stdout = child.stdout.take().unwrap();
        thread::spawn(move || {
            for line in std::io::BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
            {
                if let Ok(value) = serde_json::from_str::<Value>(line.trim()) {
                    if value.get("url").is_some() && value.get("session_id").is_some() {
                        let _ = tx.send(value);
                    }
                }
            }
        });
        let stderr = Arc::new(Mutex::new(String::new()));
        let sink = Arc::clone(&stderr);
        let err = child.stderr.take().unwrap();
        thread::spawn(move || {
            for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
                eprintln!("[by hand] {line}");
                let mut sink = sink.lock().unwrap();
                sink.push_str(&line);
                sink.push('\n');
            }
        });
        let startup = match rx.recv_timeout(LAUNCH_LIMIT) {
            Ok(startup) => startup,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "the hand-started member printed no readiness line; stderr:\n{}",
                    stderr.lock().unwrap()
                );
            }
        };
        Self {
            child,
            startup,
            stderr,
        }
    }

    fn session_id(&self) -> String {
        self.startup["session_id"].as_str().unwrap().to_string()
    }

    fn stderr(&self) -> String {
        self.stderr.lock().unwrap().clone()
    }

    /// Whether the process has exited, reaped through this test's own handle.
    fn has_exited(&mut self) -> bool {
        self.child.try_wait().unwrap().is_some()
    }

    /// Whether the process exits within `within`, reaped through this test's own handle.
    fn wait_exited(&mut self, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        while !self.has_exited() {
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(20));
        }
        true
    }
}

impl Drop for HandStarted {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Every `member:` line of a `mur stop <formation id>` report.
fn member_lines(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .filter(|line| line.starts_with("member:   "))
        .collect()
}

/// The session ids of `member:` lines, which come newest session first.
fn assert_members_newest_first(lines: &[&str]) {
    let sessions: Vec<&str> = lines
        .iter()
        .map(|line| line.split_whitespace().nth(1).unwrap())
        .collect();
    let mut sorted = sessions.clone();
    sorted.sort_unstable_by(|left, right| right.cmp(left));
    assert_eq!(sessions, sorted, "{lines:?}");
}

/// The started-by-hand member's `member:` line, its blank line, and the per-session block that
/// follows it, exactly as `mur stop <session>` prints one.
fn assert_stopped_by_hand(stdout: &str, session_id: &str) {
    let lines: Vec<&str> = stdout.lines().collect();
    let member = format!(
        "member:   {session_id}  coder@{}  started by hand — stopped as one session below",
        CODER.version
    );
    assert!(lines.contains(&member.as_str()), "{stdout}");
    let block = lines
        .iter()
        .position(|line| *line == format!("stopped: {session_id}"))
        .unwrap_or_else(|| panic!("no block for {session_id}: {stdout}"));
    assert_eq!(lines[block - 1], "", "{stdout}");
    assert_eq!(
        lines[block + 1],
        format!("capsule: coder@{}", CODER.version),
        "{stdout}"
    );
    assert_eq!(lines[block + 2], "signal:  SIGTERM", "{stdout}");
    assert!(
        lines[block + 3..]
            .iter()
            .any(|line| line.starts_with("residue: ")),
        "{stdout}"
    );
}

/// The acceptance case: `mur stop <formation id>` sends the launcher `SIGTERM`, the launcher
/// closes every lifeline, and every member — the entry member mid-task included — records
/// `formation_ended` and exits. No member is sent a signal. Before the stop, every member's
/// running record names the launcher and its lifeline, and a standalone session's record carries
/// none of the formation keys.
#[test]
fn mur_stop_ends_a_formation_through_its_launcher() {
    let _lock = launch_lock();
    let project = Project::with_probes(
        &[CODER, REVIEWER, PLANNER],
        FULL_REACH,
        &[("planner", json!({"names": []}))],
    );
    let mut launcher = project.launch(&[], &[]);
    let (_, formation) = launcher.next_json();
    let (_, planner) = launcher.next_json();
    project.await_entry_mid_task();
    let id = formation["formation_id"].as_str().unwrap();
    let launcher_pid = launcher.child.id();
    let members = launched_members(&formation, &planner);

    let launcher_start = capsule_runtime::running::process_start_token(launcher_pid).unwrap();
    for (session_id, capsule) in &members {
        let record = project.running_record(session_id);
        assert_eq!(record["formation_id"], id, "{record}");
        // Each member of this roster runs the capsule of its own name.
        let (member, _) = capsule.split_once('@').unwrap();
        assert_eq!(record["formation_member"], member, "{record}");
        assert_eq!(record["formation_lifeline"], true, "{record}");
        assert_eq!(
            record["formation_launcher"]["pid"], launcher_pid,
            "{record}"
        );
        assert_eq!(
            record["formation_launcher"]["process_start"], launcher_start,
            "{record}"
        );
        assert!(record.get("spawned_by").is_none(), "{record}");
    }
    {
        let standalone = HandStarted::start(&project, None);
        let record = project.running_record(&standalone.session_id());
        for key in [
            "formation_lifeline",
            "formation_launcher",
            "spawned_by",
            "formation_id",
            "formation_member",
        ] {
            assert!(record.get(key).is_none(), "{key}: {record}");
        }
    }

    let stopped = project.run(&["stop", id], &[]);
    assert!(
        stopped.status.success(),
        "{}\n{}",
        stopped.stdout,
        stopped.stderr
    );
    eprintln!("[mur stop]\n{}", stopped.stdout);
    let lines: Vec<&str> = stopped.stdout.lines().collect();
    assert_eq!(lines[0], format!("stopped:  {id}"));
    assert_eq!(lines[1], format!("launcher: pid {launcher_pid}, SIGTERM"));
    let member_lines = member_lines(&stopped.stdout);
    assert_eq!(member_lines.len(), 3, "{}", stopped.stdout);
    for (session_id, capsule) in &members {
        let line = format!("member:   {session_id}  {capsule}  formation_ended");
        assert!(member_lines.contains(&line.as_str()), "{}", stopped.stdout);
    }
    assert_members_newest_first(&member_lines);
    assert_eq!(lines.len(), 5, "{}", stopped.stdout);

    assert_eq!(
        launcher.wait().code(),
        Some(143),
        "stderr:\n{}",
        launcher.stderr()
    );
    let _ = project.release.send(());
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );
    let ps = project.ps();
    assert!(!ps.contains(id), "{ps}");
    for (session_id, _) in &members {
        assert!(!ps.contains(session_id.as_str()), "{ps}");
    }
    for capsule in ["coder", "reviewer", "planner"] {
        assert_wound_down(&project.trace_of(capsule), id);
    }
    assert_task_canceled(&project.trace_of("planner"));
    project.assert_no_member_was_sent_sigterm(&launcher);
}

/// `mur stop <session>` on one member is the per-session stop it always was: that member alone
/// ends, and the rest of the formation runs on until `mur stop <formation id>` ends it.
#[test]
fn mur_stop_of_one_member_stops_that_member_alone() {
    let _lock = launch_lock();
    let project = Project::with_probes(
        &[CODER, REVIEWER, PLANNER],
        FULL_REACH,
        &[("planner", json!({"names": []}))],
    );
    let mut launcher = project.launch(&[], &[]);
    let (_, formation) = launcher.next_json();
    let (_, planner) = launcher.next_json();
    project.await_entry_mid_task();
    let id = formation["formation_id"].as_str().unwrap();
    let peer = |name: &str| {
        formation["peers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|peer| peer["name"] == name)
            .unwrap()
            .clone()
    };
    let (coder, reviewer) = (peer("coder"), peer("reviewer"));
    let coder_session = coder["session_id"].as_str().unwrap();

    let stopped = project.run(&["stop", coder_session], &[]);
    assert!(stopped.status.success(), "{}", stopped.stderr);
    let lines: Vec<&str> = stopped.stdout.lines().collect();
    assert_eq!(lines[0], format!("stopped: {coder_session}"));
    assert_eq!(lines[1], format!("capsule: coder@{}", CODER.version));
    assert_eq!(lines[2], "signal:  SIGTERM");
    assert!(lines[3..].iter().any(|line| line.starts_with("residue: ")));
    assert!(
        !lines
            .iter()
            .any(|line| line.starts_with("launcher:") || line.starts_with("member:")),
        "{}",
        stopped.stdout
    );
    assert!(!alive(coder["pid"].as_u64().unwrap() as u32));
    assert!(alive(reviewer["pid"].as_u64().unwrap() as u32));
    assert!(alive(planner["pid"].as_u64().unwrap() as u32));
    let ps = project.ps();
    assert!(!ps.contains(coder_session), "{ps}");
    assert!(
        ps.contains(reviewer["session_id"].as_str().unwrap()),
        "{ps}"
    );
    assert!(ps.contains(planner["session_id"].as_str().unwrap()), "{ps}");

    let stopped = project.run(&["stop", id], &[]);
    assert!(
        stopped.status.success(),
        "{}\n{}",
        stopped.stdout,
        stopped.stderr
    );
    let member_lines = member_lines(&stopped.stdout);
    assert_eq!(member_lines.len(), 2, "{}", stopped.stdout);
    for line in &member_lines {
        assert!(line.ends_with("  formation_ended"), "{}", stopped.stdout);
    }
    launcher.wait();
    let _ = project.release.send(());
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );
}

/// One member stopped and one killed outright: `mur ps --json` lists the survivor as `running`
/// and counts the two it lost in the formation's `not_listed` — the stopped one `ended`, the
/// killed one `gone_without_ending` with its record kept and untouched. A plain `mur ps` then
/// counts the same members, pruning the kept record, and the next `--json` counts the killed
/// member from its trace alone.
///
/// This is also the check that the plain summary line and the JSON count the same members for
/// the same records, read `--json` first and plain second.
#[test]
fn ps_json_counts_the_members_a_formation_lost() {
    let _lock = launch_lock();
    let project = Project::with_probes(
        &[CODER, REVIEWER, PLANNER],
        FULL_REACH,
        &[("planner", json!({"names": []}))],
    );
    let mut launcher = project.launch(&[], &[]);
    let (_, formation) = launcher.next_json();
    let (_, planner) = launcher.next_json();
    project.await_entry_mid_task();
    let id = formation["formation_id"].as_str().unwrap();
    let peer = |name: &str| {
        formation["peers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|peer| peer["name"] == name)
            .unwrap()
            .clone()
    };
    let (coder, reviewer) = (peer("coder"), peer("reviewer"));
    let coder_session = coder["session_id"].as_str().unwrap();
    let reviewer_session = reviewer["session_id"].as_str().unwrap();
    let planner_session = planner["session_id"].as_str().unwrap();

    let stopped = project.run(&["stop", coder_session], &[]);
    assert!(stopped.status.success(), "{}", stopped.stderr);
    let reviewer_pid = reviewer["pid"].as_u64().unwrap() as u32;
    signal(reviewer_pid, libc::SIGKILL);
    let deadline = Instant::now() + Duration::from_secs(30);
    while alive(reviewer_pid) {
        assert!(Instant::now() < deadline, "reviewer outlived its SIGKILL");
        thread::sleep(Duration::from_millis(50));
    }
    let reviewer_record = project
        .home
        .path()
        .join(".murmur")
        .join("running")
        .join(format!("{reviewer_session}.json"));
    let reviewer_bytes = std::fs::read(&reviewer_record)
        .expect("a member killed outright leaves its running record behind");

    let ps_json = || {
        let ps = project.run(&["ps", "--json"], &[]);
        assert!(ps.status.success(), "{}", ps.stderr);
        assert!(ps.stderr.is_empty(), "{}", ps.stderr);
        println!("mur ps --json:\n{}", ps.stdout);
        serde_json::from_str::<Value>(&ps.stdout).unwrap()
    };
    let summary_line = |ps: &str| -> Vec<String> {
        ps.lines()
            .filter(|line| line.starts_with("formation "))
            .map(str::to_string)
            .collect()
    };
    let not_listed = |reviewer_kept: bool| {
        let mut members = vec![
            json!({"session_id": coder_session, "formation_member": "coder",
                   "reason": "ended", "record_kept": false}),
            json!({"session_id": reviewer_session, "formation_member": "reviewer",
                   "reason": "gone_without_ending", "record_kept": reviewer_kept}),
        ];
        members.sort_by(|a, b| {
            b["session_id"]
                .as_str()
                .unwrap()
                .cmp(a["session_id"].as_str().unwrap())
        });
        Value::Array(members)
    };
    let check_formations = |listing: &Value, reviewer_kept: bool| {
        let capsules = listing["capsules"].as_array().unwrap();
        let planner_entry = capsules
            .iter()
            .find(|capsule| capsule["session_id"] == planner_session)
            .unwrap_or_else(|| panic!("planner is not listed: {listing:#}"));
        assert_eq!(planner_entry["status"], "running", "{listing:#}");
        for gone in [coder_session, reviewer_session] {
            assert!(
                !capsules.iter().any(|capsule| capsule["session_id"] == gone),
                "{gone} is listed: {listing:#}"
            );
        }
        let formations = listing["formations"].as_array().unwrap();
        assert_eq!(formations.len(), 1, "{listing:#}");
        let entry = &formations[0];
        assert_eq!(entry["formation_id"], id, "{listing:#}");
        assert_eq!(entry["listed"], 1, "{listing:#}");
        assert_eq!(entry["ended"], 1, "{listing:#}");
        assert_eq!(entry["gone_without_ending"], 1, "{listing:#}");
        assert_eq!(entry["unreadable_roots"], 0, "{listing:#}");
        assert!(
            entry["searched_roots"].as_u64().unwrap() >= 1,
            "{listing:#}"
        );
        assert_eq!(
            entry["not_listed"],
            not_listed(reviewer_kept),
            "{listing:#}"
        );
    };

    check_formations(&ps_json(), true);
    assert_eq!(
        std::fs::read(&reviewer_record).unwrap(),
        reviewer_bytes,
        "mur ps --json changed the killed member's record"
    );
    assert_eq!(
        summary_line(&project.ps()),
        [format!(
            "formation {id}: 1 listed (1 running), 1 pruned now; not listed: 1 ended"
        )]
    );
    assert!(!reviewer_record.exists(), "plain mur ps prunes the record");

    check_formations(&ps_json(), false);
    assert_eq!(
        summary_line(&project.ps()),
        [format!(
            "formation {id}: 1 listed (1 running); not listed: 1 ended, 1 with no record"
        )]
    );

    let stopped = project.run(&["stop", id], &[]);
    assert!(
        stopped.status.success(),
        "{}\n{}",
        stopped.stdout,
        stopped.stderr
    );
    launcher.wait();
    let _ = project.release.send(());
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );
}

/// The entry member is killed, the launcher tears the formation down and exits, and a member
/// started by hand in the formation is all that is left: it holds no lifeline, so `mur stop
/// <formation id>` stops it as one session, and names no launcher.
#[test]
fn mur_stop_stops_a_hand_started_member_left_behind_as_one_session() {
    let _lock = launch_lock();
    let project = Project::with_probes(
        &[CODER, REVIEWER, PLANNER],
        FULL_REACH,
        &[("planner", json!({"names": []}))],
    );
    let mut launcher = project.launch(&[], &[]);
    let (_, formation) = launcher.next_json();
    let (_, planner) = launcher.next_json();
    project.await_entry_mid_task();
    let id = formation["formation_id"].as_str().unwrap();

    let mut by_hand = HandStarted::start(&project, Some(id));
    let by_hand_session = by_hand.session_id();
    let record = project.running_record(&by_hand_session);
    assert_eq!(record["formation_id"], id, "{record}");
    for key in [
        "formation_lifeline",
        "formation_launcher",
        "spawned_by",
        "formation_member",
    ] {
        assert!(record.get(key).is_none(), "{key}: {record}");
    }
    assert!(
        by_hand.stderr().contains("W-RUN-007"),
        "{}",
        by_hand.stderr()
    );

    signal(planner["pid"].as_u64().unwrap() as u32, libc::SIGKILL);
    assert_eq!(
        launcher.wait().code(),
        Some(137),
        "stderr:\n{}",
        launcher.stderr()
    );
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );
    let ps = project.ps();
    assert!(ps.contains(&by_hand_session), "{ps}");
    for (session_id, _) in launched_members(&formation, &planner) {
        assert!(!ps.contains(&session_id), "{ps}");
    }

    let stopped = project.run(&["stop", id], &[]);
    assert!(
        stopped.status.success(),
        "{}\n{}",
        stopped.stdout,
        stopped.stderr
    );
    eprintln!("[mur stop]\n{}", stopped.stdout);
    let lines: Vec<&str> = stopped.stdout.lines().collect();
    assert_eq!(lines[0], format!("stopped:  {id}"));
    assert_eq!(lines[1], "launcher: none — no running member records one");
    assert_eq!(member_lines(&stopped.stdout).len(), 1, "{}", stopped.stdout);
    assert_stopped_by_hand(&stopped.stdout, &by_hand_session);
    // `mur stop` answers once the session has been told to stop; the process itself may still be
    // winding down, so wait for it rather than look once.
    assert!(by_hand.wait_exited(Duration::from_secs(30)));
    let ps = project.ps();
    assert!(!ps.contains(id), "{ps}");
}

/// The launcher is already dead and a member is still winding down on its closed lifeline: `mur
/// stop` signals nothing, waits for the member, and reports `formation_ended` for every one.
#[test]
fn mur_stop_waits_out_members_of_a_dead_launcher_without_signalling_them() {
    if !cfg!(debug_assertions) {
        eprintln!(
            "[SKIP] mur_stop_waits_out_members_of_a_dead_launcher_without_signalling_them: the \
             task-end delay seam exists only in debug builds"
        );
        return;
    }
    let _lock = launch_lock();
    let project = Project::with_probes(
        &[CODER, REVIEWER, PLANNER],
        FULL_REACH,
        &[("planner", json!({"names": []}))],
    );
    let mut launcher = project.launch(&[], &[("MURMUR_DEBUG_TASK_END_DELAY_MS", "5000")]);
    let (_, formation) = launcher.next_json();
    let (_, planner) = launcher.next_json();
    project.await_entry_mid_task();
    let id = formation["formation_id"].as_str().unwrap();
    let launcher_pid = launcher.child.id();
    let planner_pid = planner["pid"].as_u64().unwrap() as u32;

    launcher.signal(libc::SIGKILL);
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(launcher.wait().signal(), Some(libc::SIGKILL));
    assert!(
        alive(planner_pid),
        "the entry member must still be winding down"
    );

    let stopped = project.run(&["stop", id], &[]);
    assert!(
        !alive(planner_pid),
        "mur stop returned before the entry member exited"
    );
    assert!(
        stopped.status.success(),
        "{}\n{}",
        stopped.stdout,
        stopped.stderr
    );
    eprintln!("[mur stop]\n{}", stopped.stdout);
    let lines: Vec<&str> = stopped.stdout.lines().collect();
    assert_eq!(lines[0], format!("stopped:  {id}"));
    assert_eq!(
        lines[1],
        format!(
            "launcher: none — pid {launcher_pid} had already exited, so every lifeline was \
             already closed"
        )
    );
    // An idle peer winds down at once and removes its own record, so it may be gone before the
    // records are read; the entry member, still holding its task, is listed.
    let member_lines = member_lines(&stopped.stdout);
    let planner_line = format!(
        "member:   {}  planner@{}  formation_ended",
        planner["session_id"].as_str().unwrap(),
        PLANNER.version
    );
    assert!(
        member_lines.contains(&planner_line.as_str()),
        "{}",
        stopped.stdout
    );
    for line in &member_lines {
        assert!(line.ends_with("  formation_ended"), "{}", stopped.stdout);
    }
    let _ = project.release.send(());
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );
    let planner_trace = project.trace_of("planner");
    assert!(
        planner_trace
            .iter()
            .any(|event| event["event_type"] == "task_end" && event["exit_status"] == "canceled"),
        "{:?}",
        event_kinds(&planner_trace)
    );
    for capsule in ["coder", "reviewer", "planner"] {
        assert_wound_down(&project.trace_of(capsule), id);
    }
    project.assert_no_member_was_sent_sigterm(&launcher);
    let ps = project.ps();
    assert!(!ps.contains(id), "{ps}");
}

/// Both routes in one stop: the launcher's members end on their lifelines, and the member started
/// by hand is stopped as one session — the only one sent a `SIGTERM`.
#[test]
fn mur_stop_ends_launched_and_hand_started_members_together() {
    let _lock = launch_lock();
    let project = Project::with_probes(
        &[CODER, REVIEWER, PLANNER],
        FULL_REACH,
        &[("planner", json!({"names": []}))],
    );
    let mut launcher = project.launch(&[], &[]);
    let (_, formation) = launcher.next_json();
    let (_, planner) = launcher.next_json();
    project.await_entry_mid_task();
    let id = formation["formation_id"].as_str().unwrap();
    let launcher_pid = launcher.child.id();
    let mut by_hand = HandStarted::start(&project, Some(id));
    let by_hand_session = by_hand.session_id();

    let stopped = project.run(&["stop", id], &[]);
    assert!(
        stopped.status.success(),
        "{}\n{}",
        stopped.stdout,
        stopped.stderr
    );
    eprintln!("[mur stop]\n{}", stopped.stdout);
    let lines: Vec<&str> = stopped.stdout.lines().collect();
    assert_eq!(lines[1], format!("launcher: pid {launcher_pid}, SIGTERM"));
    let member_lines = member_lines(&stopped.stdout);
    assert_eq!(member_lines.len(), 4, "{}", stopped.stdout);
    assert_members_newest_first(&member_lines);
    for (session_id, capsule) in launched_members(&formation, &planner) {
        let line = format!("member:   {session_id}  {capsule}  formation_ended");
        assert!(member_lines.contains(&line.as_str()), "{}", stopped.stdout);
    }
    assert_stopped_by_hand(&stopped.stdout, &by_hand_session);

    assert_eq!(launcher.wait().code(), Some(143));
    let _ = project.release.send(());
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );
    // Waits for the exit it asserts, as `assert_no_member_remains` does for the others: the member
    // was sent `SIGTERM` and tears down at its own pace, which a loaded host stretches.
    assert!(by_hand.wait_exited(Duration::from_secs(30)));
    project.assert_no_member_was_sent_sigterm(&launcher);
    assert!(
        by_hand.stderr().contains(SIGTERM_RECEIVED),
        "{}",
        by_hand.stderr()
    );
    let ps = project.ps();
    assert!(!ps.contains(id), "{ps}");
}

/// `--timeout 0` kills the launcher at once. The kernel closes every lifeline it held, so every
/// member still records `formation_ended` and none is sent a signal.
#[test]
fn mur_stop_with_no_grace_kills_the_launcher_and_every_member_still_winds_down() {
    let _lock = launch_lock();
    let project = Project::with_probes(
        &[CODER, REVIEWER, PLANNER],
        FULL_REACH,
        &[("planner", json!({"names": []}))],
    );
    let mut launcher = project.launch(&[], &[]);
    let (_, formation) = launcher.next_json();
    let (_, planner) = launcher.next_json();
    project.await_entry_mid_task();
    let id = formation["formation_id"].as_str().unwrap();
    let launcher_pid = launcher.child.id();

    let stopped = project.run(&["stop", "--timeout", "0", id], &[]);
    assert!(
        stopped.status.success(),
        "{}\n{}",
        stopped.stdout,
        stopped.stderr
    );
    let lines: Vec<&str> = stopped.stdout.lines().collect();
    assert_eq!(
        lines[1],
        format!("launcher: pid {launcher_pid}, SIGKILL after 0s")
    );
    let member_lines = member_lines(&stopped.stdout);
    assert_eq!(member_lines.len(), 3, "{}", stopped.stdout);
    for line in &member_lines {
        assert!(line.ends_with("  formation_ended"), "{}", stopped.stdout);
    }
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(launcher.wait().signal(), Some(libc::SIGKILL));
    let _ = project.release.send(());
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );
    for capsule in ["coder", "reviewer", "planner"] {
        assert_wound_down(&project.trace_of(capsule), id);
    }
    project.assert_no_member_was_sent_sigterm(&launcher);
}

/// `mur watch <member session>` attaches to one member of a running formation as it does to any
/// capsule, and `mur stop <formation id>` ends the watch along with the member, within the stop's
/// grace.
///
/// An exiting capsule closes its door, which ends an observer's stream without `capsule-closed`,
/// so the watch reports the connection lost, as it does for a single capsule that stops.
#[test]
fn mur_watch_attaches_to_a_formation_member() {
    use std::io::{BufRead, Read};

    let _lock = launch_lock();
    let project = Project::with_probes(
        &[CODER, PLANNER],
        "reachability:\n  - from: planner\n    to: [coder]\n",
        &[("planner", json!({"names": []}))],
    );
    let mut launcher = project.launch(&[], &[]);
    let (_, formation) = launcher.next_json();
    let (_, planner) = launcher.next_json();
    project.await_entry_mid_task();
    let id = formation["formation_id"].as_str().unwrap();
    let coder = formation["peers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|peer| peer["name"] == "coder")
        .unwrap()
        .clone();
    let coder_session = coder["session_id"].as_str().unwrap();

    let mut watch = project
        .command(&["watch", coder_session])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("mur watch should start");
    let mut stdout = watch.stdout.take().unwrap();
    let stdout_reader = thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let (line_tx, line_rx) = mpsc::channel::<String>();
    let stderr = watch.stderr.take().unwrap();
    thread::spawn(move || {
        for line in std::io::BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
        {
            let _ = line_tx.send(line);
        }
    });
    let mut stderr_lines = Vec::new();
    let banner = line_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("mur watch printed no banner");
    assert!(
        banner.contains("watching") && banner.contains(coder_session),
        "{banner}"
    );
    stderr_lines.push(banner);

    const GRACE_SECS: u64 = 10;
    let stopped = project.run(&["stop", id, "--timeout", &GRACE_SECS.to_string()], &[]);
    assert!(
        stopped.status.success(),
        "{}\n{}",
        stopped.stdout,
        stopped.stderr
    );
    let deadline = Instant::now() + Duration::from_secs(GRACE_SECS + 10);
    let status = loop {
        if let Some(status) = watch.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let _ = watch.kill();
            panic!("mur watch was still running {GRACE_SECS} s + 10 s after the formation stopped");
        }
        thread::sleep(Duration::from_millis(50));
    };
    while let Ok(line) = line_rx.recv_timeout(Duration::from_secs(2)) {
        stderr_lines.push(line);
    }
    let stderr = stderr_lines.join("\n");
    let watched = stdout_reader.join().unwrap();
    eprintln!("[mur watch] {status}\nstdout:\n{watched}\nstderr:\n{stderr}");

    assert_eq!(status.code(), Some(1), "{stderr}");
    let errors: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("error["))
        .collect();
    assert_eq!(
        errors,
        [format!(
            "error[E-IO-003]: connection to {coder_session} lost before any event — the capsule \
             may still be running; run mur watch again to reattach"
        )],
        "{stderr}"
    );
    assert!(watched.is_empty(), "the member ran no task: {watched}");

    launcher.wait();
    let _ = project.release.send(());
    project.assert_no_member_remains(
        &reported_pids(&formation, Some(&planner)),
        Duration::from_secs(30),
    );
}
