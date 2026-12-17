//! Listing the capsules running on this machine, and ending one of them.
//!
//! Every capsule here is its own `mur run` process rather than one launched inside this binary.
//! That is the shape under test — `mur stop` sends `SIGTERM` to the pid a record names, and a
//! record written by an in-process launch names *this* process. It is also the only shape where
//! an ordinal means anything: each case gets its own scratch `HOME`, so `@1` in one case never
//! counts another case's capsule.

use crate::common;

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{mpsc, Arc},
    thread,
    time::{Duration, Instant},
};

use assert_cmd::Command;
use serde_json::{json, Value};
use tempfile::TempDir;

const DRIVER_NAME: &str = "local/murmur-driver-anthropic";
const DRIVER_VERSION: &str = "0.1.4";

// ── Scripted provider responses ───────────────────────────────────────────────

fn end_turn_response(id: &str, text: &str) -> String {
    json!({
        "id": id,
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": [{"type": "text", "text": text}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 1, "output_tokens": 1}
    })
    .to_string()
}

/// A turn that asks for a tool, so the loop would make a second request if it were not stopped.
fn tool_call_response(id: &str, tool_use_id: &str, name: &str, input: Value) -> String {
    json!({
        "id": id,
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": [{"type": "tool_use", "id": tool_use_id, "name": name, "input": input}],
        "stop_reason": "tool_use",
        "usage": {"input_tokens": 1, "output_tokens": 1}
    })
    .to_string()
}

// ── Projects and homes ────────────────────────────────────────────────────────

/// A scratch `$HOME` with the fixture inference driver published into it.
///
/// One per case. Records land under `$HOME/.murmur/running/`, and a home shared between cases
/// would mean `mur stop @1` in one case signalling whatever another case happened to start.
fn driver_home() -> Arc<TempDir> {
    let home = tempfile::tempdir().unwrap();
    let artifacts = tempfile::tempdir().unwrap();
    let driver = common::create_driver_artifact(
        artifacts.path(),
        DRIVER_NAME,
        DRIVER_VERSION,
        &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
    );
    let mut publish = Command::cargo_bin("mur").unwrap();
    publish
        .env("HOME", home.path())
        .args(["publish", driver.to_str().unwrap()])
        .assert()
        .success();
    Arc::new(home)
}

/// An agent capsule that sleeps between tasks, with `extra` spliced into its capability block.
fn agent_project(endpoint: &str, name: &str, extra: &str) -> TempDir {
    let project = tempfile::tempdir().unwrap();
    fs::write(
        project.path().join("murmur.yaml"),
        format!(
            "name: {name}\nversion: 0.1.0\n\
             artifacts:\n  - name: {DRIVER_NAME}\n    version: {DRIVER_VERSION}\n    runtime: driver\n    gateway:\n      endpoint: {endpoint}\n      api_key: test-key\n\
             capabilities:\n  network:\n    allow:\n      - {endpoint}\n{extra}\
             lifecycle:\n  task_acceptance: queue\n  after_task: sleep\n  queue_depth: 8\n  \
             shell_grace_secs: 1\n\
             inference:\n  transport: http\n  model: test-model\n  driver:\n    artifact: {DRIVER_NAME}\n"
        ),
    )
    .unwrap();
    project
}

/// The capability and lifecycle block a capsule needs to demote a long shell command.
fn shell_extra() -> &'static str {
    "  shell:\n    allow:\n      - bash\n      - sleep\n"
}

// ── A capsule running as its own process ──────────────────────────────────────

struct Capsule {
    child: Child,
    /// Held so the manifest outlives the process reading it, and shared by capsules launched from
    /// one project.
    _project: Arc<TempDir>,
    /// The `mur run --json` startup line: `url`, `pid`, `session_id`, `name`, `version`,
    /// `workdir`, `records_dir`.
    startup: Value,
}

impl Capsule {
    fn url(&self) -> String {
        self.startup["url"].as_str().unwrap().to_string()
    }

    fn session_id(&self) -> String {
        self.startup["session_id"].as_str().unwrap().to_string()
    }

    fn pid(&self) -> u32 {
        self.startup["pid"].as_u64().unwrap() as u32
    }

    fn trace_path(&self) -> PathBuf {
        PathBuf::from(self.startup["records_dir"].as_str().unwrap()).join("trace.jsonl")
    }
}

impl Drop for Capsule {
    fn drop(&mut self) {
        // A case that ended the capsule on purpose has nothing here to kill; one that failed
        // halfway leaves a process holding a port and a scratch home about to be removed.
        // Through the child handle only: once the child has been reaped its pid number may belong
        // to another case's process, and `Child::kill` on a reaped child signals nothing.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Starts `mur run` on `project` and blocks until it has printed where its door is.
fn start_agent(home: &Arc<TempDir>, server: &common::ScriptedServer, name: &str) -> Capsule {
    start_agent_with(home, server, name, "")
}

fn start_agent_with(
    home: &Arc<TempDir>,
    server: &common::ScriptedServer,
    name: &str,
    extra: &str,
) -> Capsule {
    start_agent_with_env(home, server, name, extra, &[])
}

/// [`start_agent_with`], with `env` added to the capsule process's environment.
fn start_agent_with_env(
    home: &Arc<TempDir>,
    server: &common::ScriptedServer,
    name: &str,
    extra: &str,
    env: &[(&str, &str)],
) -> Capsule {
    let project = Arc::new(agent_project(&server.endpoint, name, extra));
    start_in_project(home, project, env)
}

/// Starts `mur run` on the manifest in `project`, which other capsules may be launched from too:
/// each launch is its own session under the project's `workdir/`.
fn start_in_project(home: &Arc<TempDir>, project: Arc<TempDir>, env: &[(&str, &str)]) -> Capsule {
    start_in_project_with(home, project, env, &[])
}

/// [`start_in_project`], with `args` added to the `mur run` command line.
fn start_in_project_with(
    home: &Arc<TempDir>,
    project: Arc<TempDir>,
    env: &[(&str, &str)],
    args: &[&str],
) -> Capsule {
    let manifest = project.path().join("murmur.yaml");
    let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("mur"))
        .args(["run", "--manifest"])
        .arg(&manifest)
        .arg("--json")
        .args(args)
        .current_dir(project.path())
        .env("HOME", home.path())
        .envs(env.iter().copied())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("mur run should start");

    let (startup_tx, startup_rx) = mpsc::channel::<Value>();
    let stdout = child.stdout.take().unwrap();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(value) = serde_json::from_str::<Value>(line.trim()) {
                if value.get("url").is_some() {
                    let _ = startup_tx.send(value);
                }
            }
        }
    });
    let stderr = child.stderr.take().unwrap();
    thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            eprintln!("[capsule] {line}");
        }
    });

    // No `Capsule` exists yet, so its drop cannot end the child: a bare `Child` is not killed on
    // drop, and an unkilled `mur run` outlives the test and its scratch home.
    let startup = match startup_rx.recv_timeout(Duration::from_secs(120)) {
        Ok(startup) => startup,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            panic!("timed out waiting for the capsule to print where its door is");
        }
    };

    Capsule {
        child,
        _project: project,
        startup,
    }
}

// ── The record directory ──────────────────────────────────────────────────────

fn running_dir(home: &Path) -> PathBuf {
    home.join(".murmur").join("running")
}

fn record_for(home: &Path, session_id: &str) -> PathBuf {
    running_dir(home).join(format!("{session_id}.json"))
}

/// A record naming a process this case started, for the cases that need one the runtime would
/// never write.
fn write_record(home: &Path, session_id: &str, url: &str, pid: u32, process_start: &str) {
    let dir = running_dir(home);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join(format!("{session_id}.json")),
        serde_json::to_vec_pretty(&json!({
            "session_id": session_id,
            "url": url,
            "pid": pid,
            "process_start": process_start,
            "capsule_name": "fabricated",
            "capsule_version": "0.1.0",
            "workdir": "/tmp/fabricated",
            "records_dir": "/tmp/fabricated/records",
            "outlives_launcher": true,
            "started_at": "2026-01-01T00:00:00Z",
        }))
        .unwrap(),
    )
    .unwrap();
}

/// A record of a member of `formation_id` that holds a formation lifeline and names `launcher` as
/// the process that started it: the keys a formation member's runtime writes beside the ten.
fn write_launched_member_record(
    home: &Path,
    session_id: &str,
    member: (u32, &str),
    formation_id: &str,
    launcher: (u32, &str),
) {
    write_record(home, session_id, "127.0.0.1:1", member.0, member.1);
    let path = record_for(home, session_id);
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["formation_id"] = json!(formation_id);
    record["formation_lifeline"] = json!(true);
    record["formation_launcher"] = json!({"pid": launcher.0, "process_start": launcher.1});
    fs::write(&path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();
}

/// A pid the kernel never hands out, so a record naming it is always pruned.
const DEAD_PID: u32 = 0x7FFF_FFFE;

/// A 36-character session id ending in `suffix`, so a fabricated record sorts predictably against
/// its siblings.
fn fabricated_id(suffix: &str) -> String {
    let body = format!("{:0>32}", suffix);
    format!("ses_{body}")
}

// ── Host processes a case can safely signal ───────────────────────────────────

/// A long-lived process of this case's own, and the start-time token the host reports for it.
struct Stray {
    child: Child,
}

impl Stray {
    /// `sleep 300`, which ends on `SIGTERM`.
    fn sleeping() -> Self {
        Self {
            child: std::process::Command::new("sleep")
                .arg("300")
                .spawn()
                .expect("sleep should start"),
        }
    }

    /// A process that ignores `SIGTERM`, so only `SIGKILL` ends it.
    ///
    /// `exec` keeps it one process: an ignored signal stays ignored across exec, and the pid the
    /// record names is the `sleep` itself. A forked `sleep` would outlive the `SIGKILL` sent to
    /// its shell, holding this test's stdout and stderr open for the rest of its 300 seconds.
    fn deaf_to_term() -> Self {
        Self {
            child: std::process::Command::new("sh")
                .args(["-c", "trap \"\" TERM; exec sleep 300"])
                .spawn()
                .expect("sh should start"),
        }
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn token(&self) -> String {
        // Let the kernel publish the process before its start time is read.
        thread::sleep(Duration::from_millis(200));
        capsule_runtime::running::process_start_token(self.pid())
            .expect("a freshly started process has a start time")
    }

    /// Reaped through this case's own child handle: a signalled `sleep` stays in the process
    /// table as a zombie until it is waited on, and a `/proc` or `kill -0` probe would read that
    /// as alive.
    fn is_alive(&mut self) -> bool {
        self.child
            .try_wait()
            .expect("the child is waitable")
            .is_none()
    }
}

impl Drop for Stray {
    fn drop(&mut self) {
        // Through the child handle, for the same reason as `Capsule`'s drop.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ── Talking to the door ───────────────────────────────────────────────────────

fn http_post_json(addr: &str, body: &str) -> Value {
    let stream = TcpStream::connect(addr).expect("should connect");
    stream.set_read_timeout(Some(Duration::from_secs(30))).ok();
    let mut writer = &stream;
    let request = format!(
        "POST / HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nA2A-Version: 1.0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    writer.write_all(request.as_bytes()).unwrap();
    writer.flush().unwrap();

    let mut reader = BufReader::new(&stream);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
            break;
        }
    }
    let mut response_body = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        response_body.push_str(&line);
    }
    serde_json::from_str(&response_body).unwrap_or_else(|_| json!({"_raw": response_body}))
}

fn submit(addr: &str, message_id: &str, text: &str) -> String {
    let response = http_post_json(
        addr,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "SendMessage",
            "params": {"configuration": {"returnImmediately": true}, "message": {
                "messageId": message_id,
                "role": "ROLE_USER",
                "parts": [{"text": text, "mediaType": "text/plain"}]
            }}
        })
        .to_string(),
    );
    response["result"]["task"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("the door did not accept the task: {response}"))
        .to_string()
}

fn tasks_get(addr: &str, task_id: &str) -> Value {
    http_post_json(
        addr,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "GetTask", "params": {"id": task_id}})
            .to_string(),
    )
}

fn stop_session(addr: &str) -> Value {
    http_post_json(
        addr,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "murmur.StopSession", "params": {}})
            .to_string(),
    )
}

// ── Small helpers ─────────────────────────────────────────────────────────────

fn kill(pid: u32, signal: i32) {
    let _ = std::process::Command::new("kill")
        .arg(format!("-{signal}"))
        .arg(pid.to_string())
        .status();
}

/// Whether this user may signal anything. Root is excluded from the `EPERM` case: there is no pid
/// it cannot signal, so there would be nothing to report.
fn running_as_root() -> bool {
    std::process::Command::new("id")
        .arg("-u")
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim() == "0")
        .unwrap_or(false)
}

fn mur(home: &Path) -> Command {
    let mut command = Command::cargo_bin("mur").unwrap();
    command.env("HOME", home);
    command
}

fn ps_stdout(home: &Path) -> String {
    ps_output(home).0
}

/// A successful `mur ps`'s stdout and stderr. Stderr carries one line counting the records
/// unlinked, when there were any.
fn ps_output(home: &Path) -> (String, String) {
    ps_output_with(home, &[])
}

/// A successful `mur ps --verbose`'s stdout and stderr. Stderr carries one `pruned:` line per
/// record unlinked.
fn ps_output_verbose(home: &Path) -> (String, String) {
    ps_output_with(home, &["--verbose"])
}

fn ps_output_with(home: &Path, args: &[&str]) -> (String, String) {
    let output = mur(home)
        .arg("ps")
        .args(args)
        .assert()
        .success()
        .get_output()
        .clone();
    (
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    )
}

/// How many `pruned:` lines a `mur ps` stderr carries.
fn pruned_lines(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|line| line.starts_with("pruned:"))
        .collect()
}

/// The count line a default `mur ps` prints for `n` records unlinked.
fn pruned_summary(n: usize) -> String {
    let records = if n == 1 { "record" } else { "records" };
    format!("pruned {n} stale {records}; mur ps --verbose names each")
}

/// Every `pruned <N> …` count line a `mur ps` stderr carries.
fn pruned_summaries(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|line| line.starts_with("pruned "))
        .collect()
}

/// Every line of a `mur ps` listing below the header.
fn ps_rows(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with("SESSION"))
        .collect()
}

/// `rows` with the UPTIME value (`HH:MM:SS`, after `<days>d` past a day) left out: it ticks
/// between two `mur ps` calls, so two listings of the same sessions differ only there.
fn without_uptime(rows: &[&str]) -> Vec<String> {
    let is_uptime = |field: &str| {
        let days = field
            .strip_suffix('d')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        let clock = field.matches(':').count() == 2
            && field.bytes().all(|b| b.is_ascii_digit() || b == b':');
        days || clock
    };
    rows.iter()
        .map(|row| {
            row.split_whitespace()
                .filter(|field| !is_uptime(field))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

fn wait_for_requests(server: &common::ScriptedServer, count: usize, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while server.requests().len() < count {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {count} provider request(s); saw {}",
            server.requests().len()
        );
        thread::sleep(Duration::from_millis(50));
    }
}

fn read_trace(trace_path: &Path) -> Vec<Value> {
    fs::read_to_string(trace_path)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn wait_for_trace(
    trace_path: &Path,
    timeout: Duration,
    what: &str,
    predicate: impl Fn(&[Value]) -> bool,
) -> Vec<Value> {
    let deadline = Instant::now() + timeout;
    loop {
        let events = read_trace(trace_path);
        if predicate(&events) {
            return events;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(100));
    }
}

// ── 1. `mur ps` — happy path ──────────────────────────────────────────────────

/// One running capsule, every column of its row, and the record left exactly as it was: listing
/// a live capsule reads the record and disturbs nothing.
///
/// A listing with no row has three explanations, and the failure message tells them apart: the
/// capsule process had exited before `mur ps` ran, its record was already gone, or `mur ps` pruned
/// it and said why on stderr.
#[test]
fn ps_lists_a_running_capsule_in_full() {
    let server = common::ScriptedServer::start(vec![end_turn_response("msg_1", "hello")]);
    let home = driver_home();
    let mut capsule = start_agent(&home, &server, "ps-happy");

    let process_before = match capsule.child.try_wait().expect("the child is waitable") {
        None => "still running".to_string(),
        Some(status) => format!("exited: {status}"),
    };
    let record_before = if record_for(home.path(), &capsule.session_id()).exists() {
        "present"
    } else {
        "absent"
    };
    let (stdout, stderr) = ps_output(home.path());
    // A process that has been sent SIGKILL can still read as running an instant later, before the
    // kernel has finished its exit; the second reading, after `mur ps`, is taken once it has.
    let process_after = match capsule.child.try_wait().expect("the child is waitable") {
        None => "still running".to_string(),
        Some(status) => format!("exited: {status}"),
    };
    let diagnostic = format!(
        "capsule process before ps: {process_before}\nrecord before ps: {record_before}\n\
         ps stdout: {stdout:?}\nps stderr: {stderr:?}\ncapsule process after ps: {process_after}"
    );

    let header = stdout.lines().next().unwrap_or("");
    for column in ["SESSION", "CAPSULE", "STATUS", "DETACHED", "UPTIME", "URL"] {
        assert!(
            header.contains(column),
            "header lacks {column}: {header:?}\n{diagnostic}"
        );
    }
    assert!(
        !stderr.contains("pruned:"),
        "listing a live capsule pruned a record\n{diagnostic}"
    );

    let rows = ps_rows(&stdout);
    assert_eq!(
        rows.len(),
        1,
        "expected exactly one row in:\n{stdout}\n{diagnostic}"
    );
    let row = rows[0];
    let session_id = capsule.session_id();
    assert_eq!(session_id.len(), 36, "a session id is 36 characters");
    assert!(row.contains(&session_id), "{row}");
    assert!(row.contains("ps-happy@0.1.0"), "{row}");
    assert!(row.contains("running"), "{row}");
    assert!(row.contains(&capsule.url()), "{row}");

    // `DETACHED` says yes or no and nothing else, whichever this launch turned out to be.
    let detached = row.contains(" yes ") || row.contains(" no ");
    assert!(detached, "no DETACHED column value in: {row}");

    // The uptime column parses as an elapsed clock.
    let uptime = row
        .split_whitespace()
        .find(|field| field.len() == 8 && field.matches(':').count() == 2)
        .unwrap_or_else(|| panic!("no HH:MM:SS uptime in: {row}"));
    for part in uptime.split(':') {
        assert!(part.parse::<u32>().is_ok(), "{uptime}");
    }

    assert!(
        record_for(home.path(), &session_id).exists(),
        "listing a live capsule must not disturb its record"
    );
}

// ── 2. A machine running nothing ──────────────────────────────────────────────

/// An absent record directory and an empty one are the same fact about the machine, and are
/// reported in the same words.
#[test]
fn ps_on_a_machine_running_nothing_says_so_either_way() {
    let home = tempfile::tempdir().unwrap();
    assert!(!running_dir(home.path()).exists());
    assert_eq!(ps_stdout(home.path()), "no running capsules\n");

    fs::create_dir_all(running_dir(home.path())).unwrap();
    assert_eq!(ps_stdout(home.path()), "no running capsules\n");
}

// ── 3. Pruning the dead, keeping the unreachable ──────────────────────────────

/// A quiet door is not evidence the process is gone. The record whose pid nothing holds is
/// unlinked; the one naming a live process behind a dead port is listed as `unreachable` and kept.
#[test]
fn ps_prunes_the_dead_and_keeps_the_unreachable() {
    let home = tempfile::tempdir().unwrap();
    let mut stray = Stray::sleeping();

    let dead = fabricated_id("dead");
    let quiet = fabricated_id("beef");
    // A pid nothing holds: the kernel never hands this one out.
    write_record(home.path(), &dead, "127.0.0.1:1", DEAD_PID, "1");
    write_record(
        home.path(),
        &quiet,
        "127.0.0.1:1",
        stray.pid(),
        &stray.token(),
    );

    let (stdout, stderr) = ps_output(home.path());
    let rows = ps_rows(&stdout);
    assert_eq!(rows.len(), 1, "expected one row in:\n{stdout}");
    assert!(rows[0].contains(&quiet), "{stdout}");
    assert!(rows[0].contains("unreachable"), "{stdout}");
    assert_eq!(pruned_summaries(&stderr), [pruned_summary(1)], "{stderr}");
    assert!(pruned_lines(&stderr).is_empty(), "{stderr}");
    assert!(!record_for(home.path(), &dead).exists(), "the dead record");

    write_record(home.path(), &dead, "127.0.0.1:1", DEAD_PID, "1");
    let (verbose, stderr) = ps_output_verbose(home.path());
    assert_eq!(
        without_uptime(&ps_rows(&verbose)),
        without_uptime(&rows),
        "{verbose}"
    );
    assert!(pruned_summaries(&stderr).is_empty(), "{stderr}");
    let pruned = pruned_lines(&stderr);
    assert_eq!(pruned.len(), 1, "one unlink, one line: {stderr}");
    assert!(pruned[0].contains(&dead), "{stderr}");
    assert!(pruned[0].contains("no process holds pid"), "{stderr}");
    assert!(
        !stderr.contains(&quiet),
        "a kept record is not named as pruned: {stderr}"
    );

    assert!(!record_for(home.path(), &dead).exists(), "the dead record");
    assert!(
        record_for(home.path(), &quiet).exists(),
        "unlinking an unreachable record would throw away the only handle to a slow capsule"
    );

    // A second read is the same read: nothing about the first changed the answer.
    let (again, again_stderr) = ps_output(home.path());
    assert_eq!(ps_rows(&again).len(), 1, "{again}");
    assert!(again.contains(&quiet), "{again}");
    assert!(
        again_stderr.is_empty(),
        "nothing was left to prune: {again_stderr}"
    );
    assert!(stray.is_alive(), "`mur ps` must signal nothing");
}

/// The line `mur ps` prints for a record an older `mur` wrote.
fn skipped_line(path: &Path) -> String {
    format!(
        "skipped: {} — a record an older mur wrote, which this mur cannot read; it is left in \
         place, so stop that capsule with the mur that started it, then delete this file once that \
         capsule is gone",
        path.display()
    )
}

/// A record v0.6.0 wrote has no `records_dir`. `mur ps` names it in both modes and leaves it byte
/// for byte, while a file that is no record is still pruned and counted; `mur stop @1` neither
/// reaches nor removes it. The record names a formation, which keys no `FORMATION` column.
#[test]
fn ps_names_a_record_an_older_mur_wrote_and_leaves_it() {
    let home = tempfile::tempdir().unwrap();
    let older_id = fabricated_id("060");
    let older = record_for(home.path(), &older_id);
    fs::create_dir_all(running_dir(home.path())).unwrap();
    let older_body = serde_json::to_vec_pretty(&json!({
        "session_id": older_id,
        "url": "127.0.0.1:1",
        "pid": DEAD_PID,
        "process_start": "1",
        "capsule_name": "fabricated",
        "capsule_version": "0.1.0",
        "workdir": "/tmp/fabricated",
        "outlives_launcher": true,
        "started_at": "2026-01-01T00:00:00Z",
        "formation_id": capsule_runtime::FormationId::mint().to_string(),
    }))
    .unwrap();
    fs::write(&older, &older_body).unwrap();
    let broken = running_dir(home.path()).join("ses_broken.json");
    fs::write(&broken, "{").unwrap();

    let (stdout, stderr) = ps_output(home.path());
    println!("mur ps stderr:\n{stderr}");
    assert!(stderr.contains(&skipped_line(&older)), "{stderr}");
    assert_eq!(pruned_summaries(&stderr), [pruned_summary(1)], "{stderr}");
    assert!(
        ps_rows(&stdout).iter().all(|row| !row.contains(&older_id)),
        "{stdout}"
    );
    assert!(!stdout.contains("FORMATION"), "{stdout}");
    assert_eq!(fs::read(&older).unwrap(), older_body);
    assert!(!broken.exists(), "the unreadable file");

    fs::write(&broken, "{").unwrap();
    let (_, stderr) = ps_output_verbose(home.path());
    println!("mur ps --verbose stderr:\n{stderr}");
    assert!(stderr.contains(&skipped_line(&older)), "{stderr}");
    let pruned = pruned_lines(&stderr);
    assert!(
        pruned.contains(&format!("pruned: {} — not a readable record", broken.display()).as_str()),
        "{stderr}"
    );
    assert!(
        pruned.iter().all(|line| !line.contains(&older_id)),
        "{stderr}"
    );
    assert_eq!(fs::read(&older).unwrap(), older_body);

    let output = mur(home.path())
        .args(["stop", "@1"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(stderr.contains("E-RUN-022"), "{stderr}");
    assert_eq!(fs::read(&older).unwrap(), older_body);
}

/// What a power loss or kernel crash can leave of a record that was never synced: an empty file,
/// and one cut short mid-write.
fn crash_left_bodies(session_id: &str) -> [(&'static str, Vec<u8>); 2] {
    let whole = serde_json::to_vec_pretty(&json!({
        "session_id": session_id,
        "url": "127.0.0.1:1",
        "pid": DEAD_PID,
        "process_start": "1",
        "capsule_name": "fabricated",
        "capsule_version": "0.1.0",
        "workdir": "/tmp/fabricated",
        "records_dir": "/tmp/fabricated/records",
        "outlives_launcher": true,
        "started_at": "2026-01-01T00:00:00Z",
    }))
    .unwrap();
    let cut = whole[..whole.len() / 2].to_vec();
    [("empty", Vec::new()), ("cut short", cut)]
}

/// An empty or cut-short record is no running session to every reader of the running directory:
/// `mur ps` prunes and counts it, `mur ps --json` lists nothing and leaves it, and each command
/// that resolves a session address answers that it names no session — never that the records
/// are unreadable — and removes it.
#[test]
fn an_empty_or_cut_short_record_is_no_running_session() {
    let home = tempfile::tempdir().unwrap();
    let session_id = fabricated_id("c0ffee");
    let path = record_for(home.path(), &session_id);
    fs::create_dir_all(running_dir(home.path())).unwrap();

    for (shape, body) in crash_left_bodies(&session_id) {
        fs::write(&path, &body).unwrap();
        let (stdout, stderr) = ps_output(home.path());
        assert!(
            ps_rows(&stdout)
                .iter()
                .all(|row| !row.contains(&session_id)),
            "{shape}: {stdout}"
        );
        assert_eq!(
            pruned_summaries(&stderr),
            [pruned_summary(1)],
            "{shape}: {stderr}"
        );
        assert!(!path.exists(), "{shape}: mur ps removes it");

        fs::write(&path, &body).unwrap();
        let (stdout, _) = ps_output_with(home.path(), &["--json"]);
        let listing: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(listing["capsules"], json!([]), "{shape}: {stdout}");
        assert!(path.exists(), "{shape}: mur ps --json removes nothing");

        let formation = capsule_runtime::FormationId::mint().to_string();
        let commands: [Vec<&str>; 7] = [
            vec!["stop", &session_id],
            vec!["stop", "@1"],
            vec!["token", &session_id],
            vec!["watch", &session_id],
            vec!["cancel", &session_id, "t_1"],
            vec!["control", "show", &session_id],
            vec!["stop", &formation],
        ];
        for args in commands {
            fs::write(&path, &body).unwrap();
            let output = mur(home.path())
                .args(&args)
                .timeout(Duration::from_secs(60))
                .assert()
                .failure()
                .get_output()
                .clone();
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            assert!(
                stderr.contains("E-RUN-022"),
                "{shape}: mur {args:?}: {stderr}"
            );
            assert!(
                !stderr.contains("E-RUN-028") && !stderr.contains("E-IO-"),
                "{shape}: mur {args:?}: {stderr}"
            );
            assert!(
                !stderr.contains("panicked"),
                "{shape}: mur {args:?}: {stderr}"
            );
            assert_eq!(
                output.status.code(),
                Some(1),
                "{shape}: mur {args:?}: {stderr}"
            );
            assert!(!path.exists(), "{shape}: mur {args:?} leaves the record");
        }
    }
}

/// A live pid whose start time differs from the recorded one belongs to another process now. The
/// record is unlinked and named on stderr, and the process holding the pid is left alone.
#[test]
fn ps_prunes_a_reused_pid_and_signals_nothing() {
    let home = tempfile::tempdir().unwrap();
    let mut stray = Stray::sleeping();
    let session_id = fabricated_id("f00d");
    write_record(
        home.path(),
        &session_id,
        "127.0.0.1:1",
        stray.pid(),
        "deliberately-not-this-process",
    );

    let (stdout, stderr) = ps_output(home.path());
    assert_eq!(stdout, "no running capsules\n");
    assert_eq!(pruned_summaries(&stderr), [pruned_summary(1)], "{stderr}");
    assert!(pruned_lines(&stderr).is_empty(), "{stderr}");
    assert!(!record_for(home.path(), &session_id).exists());

    write_record(
        home.path(),
        &session_id,
        "127.0.0.1:1",
        stray.pid(),
        "deliberately-not-this-process",
    );
    let (stdout, stderr) = ps_output_verbose(home.path());
    assert_eq!(stdout, "no running capsules\n");
    assert!(
        stderr.contains(&format!("pruned: {session_id}")),
        "{stderr}"
    );
    assert!(stderr.contains("started at another time"), "{stderr}");
    assert!(!record_for(home.path(), &session_id).exists());

    thread::sleep(Duration::from_millis(300));
    assert!(stray.is_alive(), "`mur ps` must signal nothing");
}

/// A record directory that cannot be read is not a machine running nothing. `mur ps` and a command
/// resolving a session address both fail with `E-RUN-028`, and the path is left as it was.
///
/// A regular file where the directory belongs fails for root too, which a `0000` directory would
/// not.
#[test]
fn ps_reports_records_it_cannot_read_instead_of_an_empty_machine() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let murmur = home.path().join(".murmur");
    fs::create_dir(&murmur).unwrap();
    fs::set_permissions(&murmur, fs::Permissions::from_mode(0o700)).unwrap();
    let running = running_dir(home.path());
    let bytes = b"not a directory\n";
    fs::write(&running, bytes).unwrap();

    let output = mur(home.path())
        .arg("ps")
        .assert()
        .failure()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(stderr.contains("E-RUN-028"), "{stderr}");
    assert!(!stdout.contains("no running capsules"), "{stdout}");
    assert!(stdout.is_empty(), "nothing is listed: {stdout}");

    let output = mur(home.path())
        .args(["watch", "@1"])
        .timeout(Duration::from_secs(30))
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(stderr.contains("E-RUN-028"), "{stderr}");
    assert!(
        !stderr.contains("no capsule is running on this machine"),
        "{stderr}"
    );

    assert_eq!(fs::read(&running).unwrap(), bytes);
}

// ── 4. Ordinal order ──────────────────────────────────────────────────────────

/// The first row is what `@1` names. A listing whose first row was not the capsule `mur stop @1`
/// ends would make the two commands disagree about which one is the recent one.
#[test]
fn the_first_row_is_what_stop_at_one_ends() {
    let server = common::ScriptedServer::start(vec![
        end_turn_response("msg_1", "one"),
        end_turn_response("msg_2", "two"),
    ]);
    let home = driver_home();
    let first = start_agent(&home, &server, "ps-older");
    let second = start_agent(&home, &server, "ps-newer");

    let stdout = ps_stdout(home.path());
    let rows = ps_rows(&stdout);
    assert_eq!(rows.len(), 2, "{stdout}");

    // Session ids are time-ordered, so the later launch sorts first.
    let (newer, older) = if second.session_id() > first.session_id() {
        (second.session_id(), first.session_id())
    } else {
        (first.session_id(), second.session_id())
    };
    assert!(
        rows[0].contains(&newer),
        "the first row must be @1: {stdout}"
    );
    assert!(rows[1].contains(&older), "{stdout}");

    let stopped = mur(home.path())
        .args(["stop", "@1"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stopped = String::from_utf8_lossy(&stopped).to_string();
    assert!(
        stopped.contains(&newer),
        "`mur stop @1` ended a session the first row did not name: {stopped}"
    );

    let after = ps_stdout(home.path());
    assert!(!after.contains(&newer), "{after}");
    assert!(
        after.contains(&older),
        "the other capsule must survive: {after}"
    );
}

// ── 5. The door is asked before the process is signalled ──────────────────────

/// The acceptance measurement for the step order: the task reaches `canceled` and the trace says
/// so, which only happens if the door was asked while the process was still there.
#[test]
fn stop_cancels_through_the_door_before_it_signals() {
    let server = common::ScriptedServer::start_with_delay(
        vec![
            tool_call_response("msg_1", "toolu_1", "no-such-tool", json!({})),
            end_turn_response("msg_2", "a turn that must never be asked for"),
        ],
        Duration::from_secs(20),
    );
    let home = driver_home();
    let capsule = start_agent(&home, &server, "stop-cancels");
    let trace_path = capsule.trace_path();

    let task_id = submit(&capsule.url(), "msg-1", "start something slow");
    wait_for_requests(&server, 1, Duration::from_secs(60));

    let output = mur(home.path())
        .args(["stop", "@1"])
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    assert!(stdout.contains(&capsule.session_id()), "{stdout}");
    assert!(
        stdout.contains(&format!("canceled: {task_id}")),
        "the stop must name the task it cancelled: {stdout}"
    );

    let events = wait_for_trace(
        &trace_path,
        Duration::from_secs(30),
        "the cancellation to reach the trace",
        |events| {
            events
                .iter()
                .any(|event| event["event_type"] == "task_canceled")
        },
    );
    assert!(
        events
            .iter()
            .any(|event| event["event_type"] == "task_canceled"
                && event["task_id"] == task_id.as_str()),
        "no task_canceled for {task_id}"
    );
    let end = wait_for_trace(
        &trace_path,
        Duration::from_secs(30),
        "the task to end",
        |events| events.iter().any(|event| event["event_type"] == "task_end"),
    );
    assert!(
        end.iter()
            .any(|event| event["event_type"] == "task_end" && event["exit_status"] == "canceled"),
        "the task did not end as canceled: {end:?}"
    );

    // Longer than the scripted delay plus a whole further turn, so a loop that kept going
    // would have reached the provider by now.
    thread::sleep(Duration::from_secs(5));
    assert_eq!(
        server.requests().len(),
        1,
        "the loop asked the provider again after the stop"
    );
    assert!(
        !record_for(home.path(), &capsule.session_id()).exists(),
        "the stop must unlink the record; nothing else will"
    );
    assert_eq!(ps_stdout(home.path()), "no running capsules\n");
}

/// The index of the first event matching `predicate`, for ordering assertions.
fn position_of(events: &[Value], predicate: impl Fn(&Value) -> bool) -> Option<usize> {
    events.iter().position(predicate)
}

/// Polls the capsule's own child handle until it has exited or `timeout` passes.
fn exited_within(capsule: &mut Capsule, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if capsule
            .child
            .try_wait()
            .expect("the child is waitable")
            .is_some()
        {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// With work between the two records, a stop that waited only for `task_canceled` signals inside
/// that work and the ending is never written. The trace is read once, with no wait: `mur stop`
/// returning is the promise that it is already there.
///
/// `--timeout 0` takes the capsule's own `SIGTERM` teardown out of the picture: with a grace
/// period it would write the ending itself, and this case would pass whatever `mur stop` waited
/// for.
#[test]
fn stop_waits_for_the_ending_not_just_the_cancel() {
    if !cfg!(debug_assertions) {
        eprintln!(
            "[SKIP] stop_waits_for_the_ending_not_just_the_cancel: the task-end delay seam exists only in debug builds"
        );
        return;
    }
    let server = common::ScriptedServer::start_with_delay(
        vec![
            tool_call_response("msg_1", "toolu_1", "no-such-tool", json!({})),
            end_turn_response("msg_2", "a turn that must never be asked for"),
        ],
        Duration::from_secs(20),
    );
    let home = driver_home();
    let capsule = start_agent_with_env(
        &home,
        &server,
        "stop-waits-ending",
        "",
        &[("MURMUR_DEBUG_TASK_END_DELAY_MS", "250")],
    );
    let trace_path = capsule.trace_path();

    let task_id = submit(&capsule.url(), "msg-1", "start something slow");
    wait_for_requests(&server, 1, Duration::from_secs(60));

    let output = mur(home.path())
        .args(["stop", "@1", "--timeout", "0"])
        .assert()
        .success()
        .get_output()
        .clone();
    let events = read_trace(&trace_path);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();

    assert!(
        events
            .iter()
            .any(|event| event["event_type"] == "task_canceled"
                && event["task_id"] == task_id.as_str()),
        "no task_canceled for {task_id} when the stop returned: {events:?}"
    );
    assert!(
        events.iter().any(|event| event["event_type"] == "task_end"
            && event["task_id"] == task_id.as_str()
            && event["exit_status"] == "canceled"),
        "no canceled task_end for {task_id} when the stop returned: {events:?}"
    );
    assert!(stdout.contains(&format!("canceled: {task_id}")), "{stdout}");
    assert!(!stdout.contains("unended:"), "{stdout}");

    thread::sleep(Duration::from_secs(5));
    assert_eq!(
        server.requests().len(),
        1,
        "the loop asked the provider again after the stop"
    );
}

/// A `SIGTERM` from anyone — not only `mur stop` — cancels the task, lets the ending be written and
/// runs the session's teardown.
#[test]
fn a_plain_sigterm_records_the_ending() {
    if !cfg!(debug_assertions) {
        eprintln!(
            "[SKIP] a_plain_sigterm_records_the_ending: the task-end delay seam exists only in debug builds"
        );
        return;
    }
    let server = common::ScriptedServer::start_with_delay(
        vec![
            tool_call_response("msg_1", "toolu_1", "no-such-tool", json!({})),
            end_turn_response("msg_2", "a turn that must never be asked for"),
        ],
        Duration::from_secs(20),
    );
    let home = driver_home();
    let mut capsule = start_agent_with_env(
        &home,
        &server,
        "plain-sigterm",
        "",
        &[("MURMUR_DEBUG_TASK_END_DELAY_MS", "2000")],
    );
    let trace_path = capsule.trace_path();
    let session_id = capsule.session_id();

    let task_id = submit(&capsule.url(), "msg-1", "start something slow");
    wait_for_requests(&server, 1, Duration::from_secs(60));

    kill(capsule.pid(), 15);
    assert!(
        exited_within(&mut capsule, Duration::from_secs(10)),
        "the capsule was still running 10 seconds after SIGTERM"
    );

    let events = read_trace(&trace_path);
    let canceled = position_of(&events, |event| {
        event["event_type"] == "task_canceled" && event["task_id"] == task_id.as_str()
    })
    .unwrap_or_else(|| panic!("no task_canceled for {task_id}: {events:?}"));
    let ended = position_of(&events, |event| {
        event["event_type"] == "task_end"
            && event["task_id"] == task_id.as_str()
            && event["exit_status"] == "canceled"
    })
    .unwrap_or_else(|| panic!("no canceled task_end for {task_id}: {events:?}"));
    let session_end = position_of(&events, |event| event["event_type"] == "session_end")
        .unwrap_or_else(|| panic!("no session_end: {events:?}"));
    assert!(
        canceled < ended && ended < session_end,
        "records out of order: {events:?}"
    );
    assert!(
        !record_for(home.path(), &session_id).exists(),
        "the teardown must remove the running record"
    );
    assert_eq!(
        server.requests().len(),
        1,
        "the loop asked the provider again after SIGTERM"
    );
}

/// With nothing running, `SIGTERM` is a clean end of session.
#[test]
fn an_idle_capsule_ends_cleanly_on_sigterm() {
    let server = common::ScriptedServer::start_with_delay(
        vec![end_turn_response("msg_1", "never asked for")],
        Duration::from_secs(20),
    );
    let home = driver_home();
    let mut capsule = start_agent(&home, &server, "idle-sigterm");
    let trace_path = capsule.trace_path();
    let session_id = capsule.session_id();

    kill(capsule.pid(), 15);
    assert!(
        exited_within(&mut capsule, Duration::from_secs(5)),
        "the idle capsule was still running 5 seconds after SIGTERM"
    );

    let events = read_trace(&trace_path);
    assert_eq!(
        events.last().map(|event| event["event_type"].clone()),
        Some(json!("session_end")),
        "{events:?}"
    );
    assert!(
        !events.iter().any(
            |event| event["event_type"] == "task_end" || event["event_type"] == "task_canceled"
        ),
        "{events:?}"
    );
    assert!(!record_for(home.path(), &session_id).exists());
    assert_eq!(ps_stdout(home.path()), "no running capsules\n");
}

/// The process a test names with `--parent-pid`: `sh` blocked reading a stdin only the test holds,
/// which exits 0 once that stdin closes.
struct Launcher {
    child: Child,
}

impl Launcher {
    fn start() -> Self {
        let child = std::process::Command::new("sh")
            .args(["-c", "read x; exit 0"])
            .stdin(Stdio::piped())
            .spawn()
            .expect("sh should start");
        Self { child }
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// How a case ends the launcher.
#[derive(Debug, Clone, Copy)]
enum LauncherEnd {
    /// `SIGKILL`, while a task is in flight.
    KilledMidTask,
    /// A normal exit (status 0), while the capsule is idle.
    ExitsWhileIdle,
}

/// `mur run --parent-pid` ends with the process it names, however that process ends: every live
/// task is cancelled and recorded, the session is ended, its record removed and its door closed.
#[test]
fn a_capsule_ends_when_its_launcher_dies() {
    for end in [LauncherEnd::KilledMidTask, LauncherEnd::ExitsWhileIdle] {
        let server = common::ScriptedServer::start_with_delay(
            vec![
                tool_call_response("msg_1", "toolu_1", "no-such-tool", json!({})),
                end_turn_response("msg_2", "a turn that must never be asked for"),
            ],
            Duration::from_secs(20),
        );
        let home = driver_home();
        let mut launcher = Launcher::start();
        let project = Arc::new(agent_project(&server.endpoint, "launcher-ends", ""));
        let pid = launcher.pid().to_string();
        let mut capsule = start_in_project_with(&home, project, &[], &["--parent-pid", &pid]);
        let trace_path = capsule.trace_path();
        let session_id = capsule.session_id();
        let door = capsule.url();

        let task_id = match end {
            LauncherEnd::KilledMidTask => {
                let task_id = submit(&door, "msg-1", "start something slow");
                wait_for_requests(&server, 1, Duration::from_secs(60));
                launcher.child.kill().unwrap();
                launcher.child.wait().unwrap();
                Some(task_id)
            }
            LauncherEnd::ExitsWhileIdle => {
                drop(launcher.child.stdin.take());
                assert!(launcher.child.wait().unwrap().success(), "{end:?}");
                None
            }
        };

        assert!(
            exited_within(&mut capsule, Duration::from_secs(10)),
            "{end:?}: the capsule was still running 10 seconds after its launcher ended"
        );
        let expected_exit = if task_id.is_some() { 1 } else { 0 };
        assert_eq!(
            capsule.child.wait().unwrap().code(),
            Some(expected_exit),
            "{end:?}"
        );

        let events = read_trace(&trace_path);
        let session_end = position_of(&events, |event| event["event_type"] == "session_end")
            .unwrap_or_else(|| panic!("{end:?}: no session_end: {events:?}"));
        assert_eq!(session_end, events.len() - 1, "{end:?}: {events:?}");
        match &task_id {
            Some(task_id) => {
                let canceled = position_of(&events, |event| {
                    event["event_type"] == "task_canceled" && event["task_id"] == task_id.as_str()
                })
                .unwrap_or_else(|| panic!("no task_canceled for {task_id}: {events:?}"));
                let ended = position_of(&events, |event| {
                    event["event_type"] == "task_end"
                        && event["task_id"] == task_id.as_str()
                        && event["exit_status"] == "canceled"
                })
                .unwrap_or_else(|| panic!("no canceled task_end for {task_id}: {events:?}"));
                assert!(
                    canceled < ended && ended < session_end,
                    "records out of order: {events:?}"
                );
            }
            None => assert!(
                !events.iter().any(|event| event["event_type"] == "task_end"),
                "{events:?}"
            ),
        }
        assert!(
            !record_for(home.path(), &session_id).exists(),
            "{end:?}: the teardown must remove the running record"
        );
        assert!(
            TcpStream::connect(&door).is_err(),
            "{end:?}: the door at {door} still accepts connections"
        );
        assert_eq!(
            server.requests().len(),
            usize::from(task_id.is_some()),
            "{end:?}: the loop asked the provider again after the launcher ended"
        );
        if task_id.is_none() {
            assert_eq!(ps_stdout(home.path()), "no running capsules\n");
        }
    }
}

/// A launcher that ends while `mur run` is still launching ends it there, however long the launch
/// would have taken. The manifest is a FIFO nothing is written to, so the launch cannot finish.
#[test]
fn a_launcher_that_dies_during_the_launch_ends_it() {
    let project = tempfile::tempdir().unwrap();
    let manifest = project.path().join("murmur.yaml");
    let made = std::process::Command::new("mkfifo")
        .arg(&manifest)
        .status()
        .unwrap();
    assert!(made.success());
    let home = tempfile::tempdir().unwrap();
    let mut launcher = Launcher::start();
    let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("mur"))
        .args(["run", "--manifest"])
        .arg(&manifest)
        .args(["--parent-pid", &launcher.pid().to_string(), "--json"])
        .current_dir(project.path())
        .env("HOME", home.path())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // Opening for writing returns once `mur run` has opened the manifest, which is after it has
    // pinned the launcher.
    let (opened, on_opened) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = opened.send(fs::OpenOptions::new().write(true).open(manifest));
    });
    let held = on_opened.recv_timeout(Duration::from_secs(60));
    launcher.child.kill().unwrap();
    launcher.child.wait().unwrap();

    exited_within_secs(&mut child, 10);
    let _ = child.kill();
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(held.is_ok(), "mur run never opened the manifest: {stderr}");
    assert_eq!(output.status.code(), Some(143), "{stderr}");
}

/// A `--parent-pid` no running process holds is refused before anything is staged.
#[test]
fn a_launch_whose_launcher_is_already_gone_is_refused() {
    let mut gone = std::process::Command::new("true").spawn().unwrap();
    gone.wait().unwrap();
    let pid = gone.id().to_string();

    let server = common::ScriptedServer::start(vec![]);
    let home = driver_home();
    let project = agent_project(&server.endpoint, "launcher-gone", "");
    let output = mur(home.path())
        .current_dir(project.path())
        .args(["run", "--manifest"])
        .arg(project.path().join("murmur.yaml"))
        .args(["--parent-pid", &pid, "--json"])
        .timeout(Duration::from_secs(60))
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("E-RUN-073"), "{stderr}");
    assert!(
        stderr
            .split(|c: char| !c.is_ascii_digit())
            .any(|number| number == pid),
        "the refusal does not name pid {pid}: {stderr}"
    );
    let workdir = project.path().join("workdir");
    assert!(
        fs::read_dir(&workdir).map_or(true, |mut entries| entries.next().is_none()),
        "a session folder was made under {}",
        workdir.display()
    );
    assert!(
        common::find_file(&common::records_root(home.path()), "trace.jsonl").is_none(),
        "a records directory was written"
    );
    assert!(
        fs::read_dir(running_dir(home.path())).map_or(true, |mut entries| entries.next().is_none()),
        "a running record was written"
    );
    assert!(server.requests().is_empty());
}

/// A capsule too slow to record its ending inside the wait, killed with no grace, is reported as
/// having lost it.
#[test]
fn a_stop_that_outruns_the_ending_says_so() {
    if !cfg!(debug_assertions) {
        eprintln!(
            "[SKIP] a_stop_that_outruns_the_ending_says_so: the task-end delay seam exists only in debug builds"
        );
        return;
    }
    let server = common::ScriptedServer::start_with_delay(
        vec![
            tool_call_response("msg_1", "toolu_1", "no-such-tool", json!({})),
            end_turn_response("msg_2", "a turn that must never be asked for"),
        ],
        Duration::from_secs(20),
    );
    let home = driver_home();
    let capsule = start_agent_with_env(
        &home,
        &server,
        "stop-outruns",
        "",
        &[("MURMUR_DEBUG_TASK_END_DELAY_MS", "8000")],
    );
    let trace_path = capsule.trace_path();

    let task_id = submit(&capsule.url(), "msg-1", "start something slow");
    wait_for_requests(&server, 1, Duration::from_secs(60));

    let output = mur(home.path())
        .args(["stop", "@1", "--timeout", "0"])
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();

    assert!(stdout.contains(&format!("canceled: {task_id}")), "{stdout}");
    assert!(stdout.contains("signal:  SIGKILL"), "{stdout}");
    let unended = format!("unended: {task_id}  the trace does not record how this task ended");
    assert_eq!(
        stdout.lines().filter(|line| *line == unended).count(),
        1,
        "{stdout}"
    );
    assert_eq!(
        stdout
            .lines()
            .filter(|line| line.starts_with("unended:"))
            .count(),
        1,
        "{stdout}"
    );

    let events = read_trace(&trace_path);
    assert!(
        events
            .iter()
            .any(|event| event["event_type"] == "task_canceled"
                && event["task_id"] == task_id.as_str()),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| event["event_type"] == "task_end" && event["task_id"] == task_id.as_str()),
        "{events:?}"
    );
}

/// The teardown is bounded by the operator too: a second `SIGTERM` does not wait for it.
#[test]
fn a_second_sigterm_ends_the_process_at_once() {
    if !cfg!(debug_assertions) {
        eprintln!(
            "[SKIP] a_second_sigterm_ends_the_process_at_once: the task-end delay seam exists only in debug builds"
        );
        return;
    }
    let server = common::ScriptedServer::start_with_delay(
        vec![
            tool_call_response("msg_1", "toolu_1", "no-such-tool", json!({})),
            end_turn_response("msg_2", "a turn that must never be asked for"),
        ],
        Duration::from_secs(20),
    );
    let home = driver_home();
    let mut capsule = start_agent_with_env(
        &home,
        &server,
        "second-sigterm",
        "",
        &[("MURMUR_DEBUG_TASK_END_DELAY_MS", "30000")],
    );

    submit(&capsule.url(), "msg-1", "start something slow");
    wait_for_requests(&server, 1, Duration::from_secs(60));

    kill(capsule.pid(), 15);
    thread::sleep(Duration::from_millis(500));
    kill(capsule.pid(), 15);
    assert!(
        exited_within(&mut capsule, Duration::from_secs(2)),
        "the capsule was still running 2 seconds after the second SIGTERM"
    );
}

/// A task cancelled before it started writes no `task_end`, so its queued `task_canceled` is what
/// the stop waits for — not the whole deadline.
#[test]
fn a_queued_cancel_does_not_wait_out_the_deadline() {
    let server = common::ScriptedServer::start_with_delay(
        vec![
            tool_call_response("msg_1", "toolu_1", "no-such-tool", json!({})),
            end_turn_response("msg_2", "a turn that must never be asked for"),
        ],
        Duration::from_secs(20),
    );
    let home = driver_home();
    let capsule = start_agent(&home, &server, "queued-cancel");
    let trace_path = capsule.trace_path();

    let first = submit(&capsule.url(), "msg-1", "start something slow");
    let second = submit(&capsule.url(), "msg-2", "wait behind it");
    wait_for_requests(&server, 1, Duration::from_secs(60));

    let started = Instant::now();
    let output = mur(home.path())
        .args(["stop", "@1"])
        .assert()
        .success()
        .get_output()
        .clone();
    let elapsed = started.elapsed();
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();

    assert!(stdout.contains(&format!("canceled: {first}")), "{stdout}");
    assert!(stdout.contains(&format!("canceled: {second}")), "{stdout}");
    assert!(!stdout.contains("unended:"), "{stdout}");
    assert!(
        elapsed < Duration::from_secs(5),
        "the stop waited out the deadline for a task that never started ({elapsed:?})"
    );

    let events = read_trace(&trace_path);
    assert!(
        events.iter().any(|event| event["event_type"] == "task_end"
            && event["task_id"] == first.as_str()
            && event["exit_status"] == "canceled"),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| event["event_type"] == "task_canceled"
                && event["task_id"] == second.as_str()
                && event["phase"] == "queued"),
        "{events:?}"
    );
}

// ── 6. What the capsule left running ──────────────────────────────────────────

/// A detached shell command is named before the session's end kills it. The line is the one
/// `mur cancel` prints for the same item, because both go through one printer.
#[test]
fn stop_names_the_detached_command_its_session_end_kills() {
    if common::skip_without_host_support("stop_names_the_detached_command_its_session_end_kills") {
        return;
    }
    // A duration no other test runs, so the `ps` check below cannot mistake another test's
    // sleeper for this one. The first turn is answered at once; the second, asked once the
    // command is demoted, is held, so the session is mid-task when it is stopped.
    let mut responses = vec![
        tool_call_response("msg_1", "toolu_1", "bash", json!({"command": "sleep 173"})),
        end_turn_response("msg_2", "never delivered"),
    ]
    .into_iter();
    let mut asked = 0;
    let server = common::ScriptedServer::start_answering(2, move |_| {
        asked += 1;
        if asked == 2 {
            thread::sleep(Duration::from_secs(30));
        }
        responses.next().expect("one response per request")
    });
    let home = driver_home();
    let capsule = start_agent_with(&home, &server, "stop-residue", shell_extra());
    let trace_path = capsule.trace_path();

    submit(&capsule.url(), "msg-1", "start the long build");
    wait_for_trace(
        &trace_path,
        Duration::from_secs(120),
        "the command to be demoted",
        |events| {
            events
                .iter()
                .any(|event| event["event_type"] == "shell_detached")
        },
    );

    let output = mur(home.path())
        .args(["stop", "@1"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8_lossy(&output).to_string();
    let residue_line = stdout
        .lines()
        .find(|line| line.starts_with("running:"))
        .unwrap_or_else(|| panic!("no residue line in:\n{stdout}"));
    assert!(residue_line.contains("wrk_"), "{residue_line}");
    assert!(residue_line.contains("detached shell"), "{residue_line}");
    assert!(residue_line.contains("sleep 173"), "{residue_line}");

    // The stop ended the session, and the session's end killed what it started.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let still_running = loop {
        let running = std::process::Command::new("ps")
            .args(["-eo", "args"])
            .output()
            .map(|out| {
                String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .any(|line| line.trim() == "sleep 173")
            })
            .unwrap_or(false);
        if !running || std::time::Instant::now() >= deadline {
            break running;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(
        !still_running,
        "the detached command outlived the session `mur stop` ended"
    );
}

// ── 7. Three residue outcomes, not two ────────────────────────────────────────

/// A capsule that answered with nothing running says so, in words an unanswered door could not
/// produce.
#[test]
fn a_capsule_with_no_residue_says_it_left_nothing() {
    let server = common::ScriptedServer::start_with_delay(
        vec![end_turn_response("msg_1", "never delivered")],
        Duration::from_secs(20),
    );
    let home = driver_home();
    let capsule = start_agent(&home, &server, "stop-empty");
    submit(&capsule.url(), "msg-1", "nothing else running");
    wait_for_requests(&server, 1, Duration::from_secs(60));

    let output = mur(home.path())
        .args(["stop", "@1"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8_lossy(&output).to_string();
    assert!(
        stdout.contains("residue: nothing else was left running"),
        "{stdout}"
    );
    assert!(
        !stdout.contains("could not be asked"),
        "an answered door must not read as an unanswered one: {stdout}"
    );
    assert!(!stdout.contains("running:"), "{stdout}");
}

// ── 8. A quiet door does not stop the stop ────────────────────────────────────

/// The signalling steps run whether or not the door answered, and the missing account is reported
/// as missing rather than as nothing.
#[test]
fn a_quiet_door_does_not_stop_the_stop() {
    let home = tempfile::tempdir().unwrap();
    let mut stray = Stray::sleeping();
    let session_id = fabricated_id("beef");
    write_record(
        home.path(),
        &session_id,
        "127.0.0.1:1",
        stray.pid(),
        &stray.token(),
    );

    let output = mur(home.path())
        .args(["stop", "@1"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8_lossy(&output).to_string();
    assert!(stdout.contains(&session_id), "{stdout}");
    assert!(stdout.contains("signal:  SIGTERM"), "{stdout}");
    assert!(
        stdout.contains("residue: unknown — the capsule could not be asked:"),
        "{stdout}"
    );
    assert!(
        !stdout.contains("nothing else was left running"),
        "an unanswered door must not read as an answered one: {stdout}"
    );

    thread::sleep(Duration::from_millis(300));
    assert!(
        !stray.is_alive(),
        "SIGTERM was not sent despite the silence"
    );
    assert!(
        !record_for(home.path(), &session_id).exists(),
        "the stop unlinks the record; the signalled process never gets to"
    );
}

// ── 9. Escalation to SIGKILL ──────────────────────────────────────────────────

/// A process that ignores `SIGTERM` is escalated to, and the report says which signal ended it.
#[test]
fn a_process_deaf_to_sigterm_is_killed_after_the_grace_period() {
    let home = tempfile::tempdir().unwrap();
    let mut stray = Stray::deaf_to_term();
    let session_id = fabricated_id("f00d");
    write_record(
        home.path(),
        &session_id,
        "127.0.0.1:1",
        stray.pid(),
        &stray.token(),
    );

    let started = Instant::now();
    let output = mur(home.path())
        .args(["stop", "@1", "--timeout", "2"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let elapsed = started.elapsed();
    let stdout = String::from_utf8_lossy(&output).to_string();

    assert!(stdout.contains("signal:  SIGKILL"), "{stdout}");
    assert!(
        elapsed < Duration::from_secs(8),
        "--timeout 2 waited out the 10-second default ({elapsed:?})"
    );
    thread::sleep(Duration::from_millis(300));
    assert!(!stray.is_alive(), "SIGKILL did not end it");
}

/// `--timeout 0` escalates with no grace period at all.
#[test]
fn a_zero_timeout_escalates_immediately() {
    let home = tempfile::tempdir().unwrap();
    let mut stray = Stray::deaf_to_term();
    let session_id = fabricated_id("aaaa");
    write_record(
        home.path(),
        &session_id,
        "127.0.0.1:1",
        stray.pid(),
        &stray.token(),
    );

    let started = Instant::now();
    let output = mur(home.path())
        .args(["stop", "@1", "--timeout", "0"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let elapsed = started.elapsed();
    assert!(
        String::from_utf8_lossy(&output).contains("signal:  SIGKILL"),
        "{}",
        String::from_utf8_lossy(&output)
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "{elapsed:?} is a grace period"
    );
    thread::sleep(Duration::from_millis(300));
    assert!(!stray.is_alive());
}

// ── 10. The load-bearing invariant ────────────────────────────────────────────

/// A record is a hint. A live pid whose recorded start time no longer matches names a process that
/// inherited the number, and signalling it would end something the operator never launched.
#[test]
fn stop_refuses_to_signal_a_pid_it_cannot_confirm() {
    let home = tempfile::tempdir().unwrap();
    let mut stray = Stray::sleeping();
    let session_id = fabricated_id("cafe");
    write_record(
        home.path(),
        &session_id,
        "127.0.0.1:1",
        stray.pid(),
        "deliberately-not-this-process",
    );

    let output = mur(home.path())
        .args(["stop", "@1"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(stderr.contains("E-RUN-022"), "{stderr}");
    assert!(stderr.contains("is not running"), "{stderr}");
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("stopped:"),
        "nothing was stopped"
    );

    assert!(
        !record_for(home.path(), &session_id).exists(),
        "the record names no running session and is unlinked"
    );
    thread::sleep(Duration::from_millis(300));
    assert!(
        stray.is_alive(),
        "an unrelated process was signalled; a record is a hint, never a licence"
    );
}

// ── 11. An address that names no running session ──────────────────────────────

/// Both spellings of an address nothing answers to fail the same way, and neither reports a
/// session as stopped.
#[test]
fn an_address_naming_nothing_running_is_refused() {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir_all(running_dir(home.path())).unwrap();

    for address in ["@1", "ses_00000000000000000000000000000000"] {
        let output = mur(home.path())
            .args(["stop", address])
            .assert()
            .failure()
            .get_output()
            .clone();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        assert!(stderr.contains("E-RUN-022"), "{address}: {stderr}");
        assert!(!stdout.contains("stopped:"), "{address}: {stdout}");
        assert!(!stdout.contains("running:"), "{address}: {stdout}");
    }
}

// ── 12. `mur stop` and `mur cancel` mean different things ─────────────────────

/// A task ended; the session did not. Then the session ended.
#[test]
fn cancel_ends_a_task_and_stop_ends_the_session() {
    let server = common::ScriptedServer::start_with_delay(
        vec![
            tool_call_response("msg_1", "toolu_1", "no-such-tool", json!({})),
            end_turn_response("msg_2", "never delivered"),
        ],
        Duration::from_secs(20),
    );
    let home = driver_home();
    let capsule = start_agent(&home, &server, "stop-vs-cancel");
    let session_id = capsule.session_id();

    let task_id = submit(&capsule.url(), "msg-1", "start something slow");
    wait_for_requests(&server, 1, Duration::from_secs(60));

    mur(home.path())
        .args(["cancel", "@1", &task_id])
        .assert()
        .success();
    let after_cancel = ps_stdout(home.path());
    assert!(
        after_cancel.contains(&session_id),
        "a cancel ends a task, not a session: {after_cancel}"
    );

    mur(home.path()).args(["stop", "@1"]).assert().success();
    assert_eq!(ps_stdout(home.path()), "no running capsules\n");
}

/// A capsule that sleeps after its task ends each task `task completed`, and its
/// `murmur.WatchSession` connection outlives both: only `mur stop`, which ends the process, closes
/// it.
#[test]
fn each_completed_task_says_so_and_only_stop_ends_the_session() {
    let server = common::ScriptedServer::start(vec![
        end_turn_response("msg_1", "FIRST-ANSWER"),
        end_turn_response("msg_2", "SECOND-ANSWER"),
    ]);
    let home = driver_home();
    let capsule = start_agent(&home, &server, "completed-twice");
    let door = capsule.url();

    let mut watch = common::stream::Watch::open(&door, 0);

    let mut task_ids = Vec::new();
    for (message_id, answer) in [("m-1", "FIRST-ANSWER"), ("m-2", "SECOND-ANSWER")] {
        let (_, events) = common::stream::stream_message(
            &door,
            None,
            json!({"message": {
                "messageId": message_id,
                "role": "ROLE_USER",
                "parts": [{"text": "answer once", "mediaType": "text/plain"}]
            }}),
            false,
        );
        let last = events.last().expect("the task stream wrote events");
        assert_eq!(last.kind(), "status-update", "{events:#?}");
        assert_eq!(last.state(), Some("TASK_STATE_COMPLETED"), "{events:#?}");
        assert_eq!(last.status_text(), Some("task completed"), "{events:#?}");
        assert!(
            events
                .iter()
                .any(|event| event.artifact_text() == Some(answer)),
            "{events:#?}"
        );
        task_ids.push(last.task_id().unwrap().to_string());
    }

    for task_id in &task_ids {
        let task = tasks_get(&door, task_id);
        assert_eq!(
            task["result"]["status"]["state"], "TASK_STATE_COMPLETED",
            "{task}"
        );
        assert_eq!(
            task["result"]["status"]["message"]["parts"][0]["text"], "task completed",
            "{task}"
        );
    }

    let terminal = |watch: &common::stream::Watch| {
        watch
            .events
            .iter()
            .filter(|event| event.is_terminal_status())
            .count()
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    while terminal(&watch) < 2 && !watch.closed && Instant::now() < deadline {
        watch.read_until(Duration::from_secs(1), |event| event.is_terminal_status());
    }
    assert_eq!(terminal(&watch), 2, "{:#?}", watch.events);
    // Anything still in flight after the second ending would arrive here.
    watch.read_until(Duration::from_secs(2), |_| false);
    assert!(
        !watch.closed,
        "a completed task ends its own stream, not the session's"
    );

    mur(home.path()).args(["stop", "@1"]).assert().success();
    watch.read_until(Duration::from_secs(60), |_| false);
    assert!(
        watch.closed,
        "the watch connection outlived the capsule process"
    );
    for event in watch
        .events
        .iter()
        .filter(|event| event.is_terminal_status())
    {
        assert_eq!(event.state(), Some("TASK_STATE_COMPLETED"), "{event:?}");
        assert_eq!(event.status_text(), Some("task completed"), "{event:?}");
    }
    // No status on the session's stream, working or terminal, says anything ended while the
    // capsule was still running.
    let texts: Vec<&str> = watch
        .events
        .iter()
        .filter_map(|event| event.status_text())
        .collect();
    assert!(
        texts.iter().all(|text| !text.contains("ended")),
        "{texts:#?}"
    );
}

/// Both commands are listed and their one-line descriptions distinguish task from session.
#[test]
fn help_distinguishes_the_task_command_from_the_session_command() {
    let home = tempfile::tempdir().unwrap();
    let output = mur(home.path())
        .arg("--help")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let help = String::from_utf8_lossy(&output).to_string();

    let cancel_line = help
        .lines()
        .find(|line| line.trim_start().starts_with("cancel "))
        .unwrap_or_else(|| panic!("`mur cancel` is not listed:\n{help}"));
    let stop_line = help
        .lines()
        .find(|line| line.trim_start().starts_with("stop "))
        .unwrap_or_else(|| panic!("`mur stop` is not listed:\n{help}"));
    assert!(
        help.lines()
            .any(|line| line.trim_start().starts_with("ps ")),
        "{help}"
    );

    assert!(cancel_line.contains("task"), "{cancel_line}");
    assert!(
        stop_line.contains("capsule") || stop_line.contains("session"),
        "{stop_line}"
    );
    assert!(
        !stop_line.contains("one running task"),
        "the two descriptions must not read alike: {stop_line}"
    );
}

// ── 13. `mur stop` takes no URL ───────────────────────────────────────────────

/// Two of the three steps are `kill(2)` against a local pid, so a URL-addressed stop could only
/// ever do the first one. The spelling is refused rather than silently doing a third of the job.
#[test]
fn stop_refuses_a_url() {
    let home = tempfile::tempdir().unwrap();
    let output = mur(home.path())
        .args(["stop", "--url", "localhost:41235"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(stderr.contains("--url"), "{stderr}");
    assert!(stderr.contains("unexpected argument"), "{stderr}");

    let help = mur(home.path())
        .args(["stop", "--help"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let help = String::from_utf8_lossy(&help).to_string();
    assert!(help.contains("SESSION"), "{help}");
    assert!(help.contains("--timeout"), "{help}");
    assert!(help.contains("[default: 10]"), "{help}");
    assert!(!help.contains("--url"), "{help}");
}

// ── 14. `mur watch` says which tool the operator is looking at ────────────────

/// Ctrl-C means opposite things in the two places a capsule is watched from, so the watch says
/// which one this is — on stderr, so piping stdout is unaffected.
#[test]
fn watch_names_the_session_and_what_ctrl_c_does() {
    let server = common::ScriptedServer::start(vec![end_turn_response("msg_1", "an answer")]);
    let home = driver_home();
    let capsule = start_agent(&home, &server, "watch-banner");
    submit(&capsule.url(), "msg-1", "answer once");

    // A watch ends only on Ctrl-C. The banner is its first stderr line, written before it reads
    // the stream; once it is there the watch runs a second longer, so a banner written to stdout
    // as well would land, and is then killed (after 20 s at most).
    let mut watcher = std::process::Command::new(assert_cmd::cargo::cargo_bin("mur"))
        .env("HOME", home.path())
        .args(["watch", "@1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("mur watch should run");
    let (banner, first_line) = mpsc::channel();
    let watch_stderr = watcher.stderr.take().unwrap();
    let err_reader = thread::spawn(move || {
        let mut printed = String::new();
        for line in BufReader::new(watch_stderr).lines().map_while(Result::ok) {
            printed.push_str(&line);
            printed.push('\n');
            let _ = banner.send(());
        }
        printed
    });
    let watch_stdout = watcher.stdout.take().unwrap();
    let out_reader = thread::spawn(move || {
        let mut printed = String::new();
        for line in BufReader::new(watch_stdout).lines().map_while(Result::ok) {
            printed.push_str(&line);
            printed.push('\n');
        }
        printed
    });
    if first_line.recv_timeout(Duration::from_secs(20)).is_ok() {
        thread::sleep(Duration::from_secs(1));
    }
    let _ = watcher.kill();
    let _ = watcher.wait();
    let stderr = err_reader.join().unwrap();
    let stdout = out_reader.join().unwrap();

    let first = stderr.lines().next().unwrap_or("");
    assert!(first.contains(&capsule.session_id()), "{stderr}");
    assert!(first.contains("Ctrl-C"), "{stderr}");
    assert!(first.contains("not the capsule"), "{stderr}");
    assert!(first.contains("mur stop"), "{stderr}");

    assert!(
        !stdout.contains("Ctrl-C"),
        "the banner must not reach stdout: {stdout}"
    );
    assert!(
        ps_stdout(home.path()).contains(&capsule.session_id()),
        "watching a capsule must not end it"
    );
}

// ── 15. `murmur.StopSession` on the wire ───────────────────────────────────────

/// The method cancels and reports; it does not shut the door down. A second call is not a failure.
#[test]
fn stop_session_answers_and_leaves_the_door_up() {
    let server = common::ScriptedServer::start_with_delay(
        vec![
            tool_call_response("msg_1", "toolu_1", "no-such-tool", json!({})),
            end_turn_response("msg_2", "never delivered"),
        ],
        Duration::from_secs(20),
    );
    let home = driver_home();
    let capsule = start_agent(&home, &server, "session-stop-wire");
    let door = capsule.url();

    let task_id = submit(&door, "msg-1", "start something slow");
    wait_for_requests(&server, 1, Duration::from_secs(60));

    let response = stop_session(&door);
    let result = &response["result"];
    assert_eq!(
        result["session_id"],
        capsule.session_id().as_str(),
        "{response}"
    );
    assert_eq!(result["canceled"], json!([task_id]), "{response}");
    assert!(
        result["residue"].is_array(),
        "the residue key is always present: {response}"
    );

    // The process is still running and still answers.
    assert_eq!(
        tasks_get(&door, &task_id)["result"]["status"]["state"],
        "TASK_STATE_CANCELED"
    );
    assert!(
        record_for(home.path(), &capsule.session_id()).exists(),
        "murmur.StopSession ends no process, so the record stands"
    );

    // Issued again: nothing left to cancel, and that is an answer rather than an error.
    let again = stop_session(&door);
    assert!(again.get("error").is_none(), "{again}");
    assert_eq!(
        again["result"]["canceled"].as_array().map(Vec::len),
        Some(0),
        "{again}"
    );
    assert!(again["result"]["residue"].is_array(), "{again}");
}

/// A capsule with nothing running still emits `residue`, as an empty array — the one place this
/// differs from `CancelTask`, which omits the key. A session stop has to be able to say
/// "nothing" as a positive fact.
#[test]
fn stop_session_always_emits_the_residue_key() {
    let server = common::ScriptedServer::start(vec![end_turn_response("msg_1", "an answer")]);
    let home = driver_home();
    let capsule = start_agent(&home, &server, "session-stop-empty");

    let response = stop_session(&capsule.url());
    assert_eq!(
        response["result"]["residue"],
        json!([]),
        "nothing running must still be said: {response}"
    );
}

/// `exit: true` from the operator ends a busy capsule through its door alone: the call cancels
/// the task, answers `exiting`, and the process then tears down as a first `SIGTERM` would, with
/// no signal sent. Without the option it keeps running, and a token without the method's scope
/// is refused before anything is cancelled.
#[test]
fn stop_session_with_exit_ends_the_capsule_through_the_door() {
    use common::door_capsule::{
        agent_project, driver_home, end_turn, message, returning_immediately, rpc, MurRun,
        AUTHENTICATION_YAML, QUEUE_SLEEP_YAML,
    };
    let server = common::ScriptedServer::start_with_delay(
        vec![end_turn(1, "never delivered")],
        Duration::from_secs(20),
    );
    let home = driver_home();
    let project = agent_project(
        &server.endpoint,
        "session-stop-exit",
        "",
        &format!("{QUEUE_SLEEP_YAML}{AUTHENTICATION_YAML}"),
    );
    let mut run = MurRun::start(
        home.path(),
        &project.path().join("murmur.yaml"),
        true,
        &[],
        &[],
    );
    let door = run.url();
    let session_id = run.session_id();
    let trace_path =
        PathBuf::from(run.startup["records_dir"].as_str().unwrap()).join("trace.jsonl");
    let (operator, watcher) = (run.token("operator"), run.token("watcher"));
    let operator = Some(operator.as_str());

    // Without the option: today's three keys, and the process keeps answering.
    for params in [json!({}), json!({"exit": false})] {
        let stopped = rpc(&door, operator, "murmur.StopSession", params.clone());
        assert_eq!(stopped.status, 200, "{params}: {stopped:?}");
        let result = stopped.json()["result"].clone();
        let mut keys: Vec<&str> = result
            .as_object()
            .unwrap_or_else(|| panic!("{params}: {stopped:?}"))
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["canceled", "residue", "session_id"],
            "{params}: {result}"
        );
        assert_eq!(result["canceled"], json!([]), "{params}: {result}");
    }
    let listed = rpc(&door, operator, "ListTasks", json!({}));
    assert_eq!(listed.status, 200, "{listed:?}");
    assert!(listed.json()["result"].is_object(), "{listed:?}");

    let sent = rpc(
        &door,
        operator,
        "SendMessage",
        returning_immediately(message("m-held", "hold")),
    );
    assert_eq!(sent.status, 200, "{sent:?}");
    let task_id = sent.json()["result"]["task"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{sent:?}"))
        .to_string();
    wait_for_requests(&server, 1, Duration::from_secs(60));

    // The option rides on the method's scope: a token without it is refused and nothing changes.
    let unscoped = rpc(
        &door,
        Some(&watcher),
        "murmur.StopSession",
        json!({"exit": true}),
    );
    assert_eq!(unscoped.status, 403, "{unscoped:?}");
    assert!(
        unscoped
            .header("www-authenticate")
            .is_some_and(|challenge| challenge.contains("insufficient_scope")),
        "{unscoped:?}"
    );
    let task = rpc(&door, operator, "GetTask", json!({"id": task_id}));
    assert_ne!(
        task.json()["result"]["status"]["state"],
        "TASK_STATE_CANCELED",
        "{task:?}"
    );

    let exiting = rpc(&door, operator, "murmur.StopSession", json!({"exit": true}));
    assert_eq!(exiting.status, 200, "{exiting:?}");
    assert_eq!(
        exiting.header("a2a-extensions"),
        Some(common::DOOR_EXTENSION_URI)
    );
    let result = exiting.json()["result"].clone();
    assert_eq!(result["session_id"], session_id.as_str(), "{result}");
    assert_eq!(result["canceled"], json!([task_id]), "{result}");
    assert_eq!(result["exiting"], true, "{result}");

    // No signal is sent: the door's answer alone ends the process.
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = run.child.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "the capsule was still running 30 seconds after murmur.StopSession with exit"
        );
        thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(status.code(), Some(1), "a cancelled run ends canceled");

    let events = read_trace(&trace_path);
    assert!(
        events.iter().any(|event| event["event_type"] == "task_end"
            && event["task_id"] == task_id.as_str()
            && event["exit_status"] == "canceled"),
        "{events:?}"
    );
    assert_eq!(
        events.last().map(|event| event["event_type"].clone()),
        Some(json!("session_end")),
        "{events:?}"
    );
    assert!(!record_for(home.path(), &session_id).exists());
    assert_eq!(ps_stdout(home.path()), "no running capsules\n");
    assert!(TcpStream::connect(&door).is_err(), "the door is still open");
    assert_eq!(server.requests().len(), 1);
}

// ── 16. A session that cannot be ended ────────────────────────────────────────

/// A pid this user may not signal is reported, and its record is kept: the capsule it names is
/// still running, and removing the only handle to it would be the opposite of what was asked for.
#[test]
fn a_session_that_cannot_be_signalled_is_reported_and_its_record_kept() {
    if running_as_root() {
        eprintln!("[SKIP-HOST] ps_stop: running as root, every pid is signallable");
        return;
    }
    let Some(token) = capsule_runtime::running::process_start_token(1) else {
        eprintln!("[SKIP-HOST] ps_stop: pid 1's start time is unreadable here");
        return;
    };
    let home = tempfile::tempdir().unwrap();
    let session_id = fabricated_id("bbbb");
    write_record(home.path(), &session_id, "127.0.0.1:1", 1, &token);

    let output = mur(home.path())
        .args(["stop", "@1"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(stderr.contains("E-RUN-024"), "{stderr}");
    assert!(stderr.contains("could not be ended"), "{stderr}");
    assert!(
        record_for(home.path(), &session_id).exists(),
        "the session is still running; its record must be kept"
    );
}

/// `mur eval run` launches one session after another in its own process, so a `SIGTERM` is not
/// one session's to absorb: the process ends at once, under the default disposition, and no
/// further case reaches the provider.
#[cfg(unix)]
#[test]
fn a_sigterm_ends_mur_eval_at_once() {
    use std::os::unix::process::ExitStatusExt;

    let server = common::ScriptedServer::start_with_delay(
        vec![
            end_turn_response("msg_1", "case one"),
            end_turn_response("msg_2", "case two"),
            end_turn_response("msg_3", "case three"),
        ],
        Duration::from_secs(20),
    );
    let home = driver_home();
    let project = tempfile::tempdir().unwrap();
    let endpoint = &server.endpoint;
    fs::write(
        project.path().join("murmur.yaml"),
        format!(
            "name: eval-sigterm\nversion: 0.1.0\n\
             artifacts:\n  - name: {DRIVER_NAME}\n    version: {DRIVER_VERSION}\n    runtime: driver\n    gateway:\n      endpoint: {endpoint}\n      api_key: test-key\n\
             capabilities:\n  network:\n    allow:\n      - {endpoint}\n\
             lifecycle:\n  task_acceptance: single\n  after_task: exit\n\
             inference:\n  transport: http\n  model: test-model\n  driver:\n    artifact: {DRIVER_NAME}\n"
        ),
    )
    .unwrap();
    let dataset = project.path().join("dataset.jsonl");
    let mut lines = String::new();
    for case in 1..=3 {
        let task = project.path().join(format!("task{case}.md"));
        fs::write(&task, format!("case {case}\n")).unwrap();
        lines.push_str(&format!(
            "{}\n",
            json!({"case_id": format!("c{case}"), "task_path": task.to_str().unwrap()})
        ));
    }
    fs::write(&dataset, lines).unwrap();

    let mut eval = std::process::Command::new(assert_cmd::cargo::cargo_bin("mur"))
        .args(["eval", "run"])
        .arg(project.path())
        .arg("--dataset")
        .arg(&dataset)
        .current_dir(project.path())
        .env("HOME", home.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("mur eval run should start");

    // Longer than the capsule tests' wait: eval stages and compiles each case's session before it
    // reaches the provider, which under load can take more than a minute.
    wait_for_requests(&server, 1, Duration::from_secs(240));
    kill(eval.id(), 15);

    let deadline = Instant::now() + Duration::from_secs(2);
    let status = loop {
        if let Some(status) = eval.try_wait().expect("the child is waitable") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = eval.kill();
            let _ = eval.wait();
            panic!("mur eval run was still running 2 s after SIGTERM");
        }
        thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(
        status.signal(),
        Some(15),
        "SIGTERM should end mur eval run under the default disposition, got {status:?}"
    );

    thread::sleep(Duration::from_secs(3));
    assert_eq!(
        server.requests().len(),
        1,
        "no case after the first may reach the provider"
    );
}

// ── 17. The announcement follows the door ─────────────────────────────────────

/// What `mur run` printing a URL guarantees, read the instant it is printed: the session frame is
/// in the trace and the door answers for the session. A probe that reaches a bound listener
/// nothing is serving yet waits in the backlog, and `mur ps` reports that live capsule as
/// `unreachable`.
#[test]
fn the_door_answers_by_the_time_its_address_is_announced() {
    let server = common::ScriptedServer::start(vec![end_turn_response("msg_1", "hello")]);
    let home = driver_home();
    let capsule = start_agent(&home, &server, "announced");

    let events = read_trace(&capsule.trace_path());
    assert!(
        events
            .iter()
            .any(|event| event["event_type"] == "session_start"),
        "the URL was announced before `session_start` was in the trace: {events:?}"
    );

    let url = capsule.url();
    let port = url.rsplit(':').next().unwrap();
    let mut stream = TcpStream::connect(("127.0.0.1", port.parse::<u16>().unwrap()))
        .expect("the announced door accepts a connection");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    write!(
        stream,
        "GET /.well-known/agent-card.json HTTP/1.1\r\nHost: {url}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    std::io::Read::read_to_string(&mut stream, &mut response)
        .expect("the announced door answers the agent-card request");
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body)
        .unwrap_or_else(|| panic!("no HTTP body in: {response:?}"));
    let card: Value = serde_json::from_str(body.trim())
        .unwrap_or_else(|err| panic!("the agent card is not JSON ({err}): {body:?}"));
    assert_eq!(
        common::card_capsule_params(&card)["sessionId"],
        capsule.session_id(),
        "{card}"
    );
}

// ── 18. A door that accepts and never answers ─────────────────────────────────

/// A connection the backlog accepts and nothing reads is a slow door, not a dead process. The
/// probe times out, the row says `unreachable`, and neither `mur ps` nor `mur watch` unlinks the
/// record: only layers 1 and 2 prune.
#[test]
fn a_door_that_accepts_and_never_answers_is_unreachable_and_kept() {
    let home = tempfile::tempdir().unwrap();
    // Held for the whole case and never accepted from.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let listener_addr = listener.local_addr().unwrap().to_string();
    let mut stray = Stray::sleeping();
    let session_id = fabricated_id("5104");
    write_record(
        home.path(),
        &session_id,
        &listener_addr,
        stray.pid(),
        &stray.token(),
    );

    let stdout = ps_stdout(home.path());
    let rows = ps_rows(&stdout);
    assert_eq!(rows.len(), 1, "expected one row in:\n{stdout}");
    assert!(rows[0].contains(&session_id), "{stdout}");
    assert!(rows[0].contains("unreachable"), "{stdout}");
    assert!(
        record_for(home.path(), &session_id).exists(),
        "a door that timed out must not unlink its record"
    );
    assert!(stray.is_alive(), "`mur ps` must signal nothing");

    let output = mur(home.path())
        .args(["watch", &session_id])
        .timeout(Duration::from_secs(30))
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(stderr.contains("E-RUN-023"), "{stderr}");
    assert!(
        record_for(home.path(), &session_id).exists(),
        "a door that timed out must not unlink its record"
    );
    drop(listener);
}

// ── An authenticated door ─────────────────────────────────────────────────────

/// `mur ps` and `mur stop` read the operator token from the running record, so a capsule
/// declaring `network.authentication` is listed as running and stopped with a full account.
#[test]
fn door_auth_ps_lists_and_stop_ends_an_authenticated_capsule() {
    use common::door_capsule::{authenticated_capsule_with_a_task_in_flight, driver_home, mur};
    let home = driver_home();
    let (mut run, _server, _project, task_id) =
        authenticated_capsule_with_a_task_in_flight(&home, "ps-auth");
    let session_id = run.startup["session_id"].as_str().unwrap().to_string();

    let ps = mur(home.path(), &[])
        .arg("ps")
        .assert()
        .success()
        .get_output()
        .clone();
    let ps = String::from_utf8_lossy(&ps.stdout).to_string();
    let rows = ps_rows(&ps);
    assert_eq!(rows.len(), 1, "{ps}");
    assert!(rows[0].contains(&session_id), "{ps}");
    assert!(rows[0].contains("running"), "{ps}");
    assert!(!ps.contains("mdt1."), "mur ps printed a token: {ps}");

    let stopped = mur(home.path(), &[])
        .args(["stop", "@1"])
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&stopped.stdout).to_string();
    assert!(stdout.contains(&format!("canceled: {task_id}")), "{stdout}");
    assert!(
        stdout.contains("residue: nothing else was left running"),
        "{stdout}"
    );
    assert!(!stdout.contains("residue: unknown"), "{stdout}");
    assert!(!stdout.contains("mdt1."), "{stdout}");

    let deadline = Instant::now() + Duration::from_secs(30);
    while run.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the capsule outlived mur stop");
        thread::sleep(Duration::from_millis(100));
    }
}

// ── Formations ────────────────────────────────────────────────────────────────

/// A formation's member, launched the way a launcher starts one: `MURMUR_FORMATION_ID` set.
fn start_member(home: &Arc<TempDir>, project: &Arc<TempDir>, formation: &str) -> Capsule {
    start_in_project(
        home,
        Arc::clone(project),
        &[("MURMUR_FORMATION_ID", formation)],
    )
}

/// The workdir root a capsule's work folder sits in: the root whose records group holds its
/// records directory.
fn session_root(capsule: &Capsule) -> PathBuf {
    PathBuf::from(capsule.startup["workdir"].as_str().unwrap())
        .parent()
        .unwrap()
        .to_path_buf()
}

fn read_record(home: &Path, session_id: &str) -> Value {
    serde_json::from_slice(&fs::read(record_for(home, session_id)).unwrap()).unwrap()
}

/// The first line of a trace, parsed.
fn first_trace_line(trace_path: &Path) -> Value {
    let content = fs::read_to_string(trace_path).unwrap();
    serde_json::from_str(content.lines().next().unwrap()).unwrap()
}

/// The table rows of a `mur ps` listing: neither the header, a blank line, nor a summary line.
fn table_rows(stdout: &str) -> Vec<&str> {
    ps_rows(stdout)
        .into_iter()
        .filter(|line| !line.starts_with("formation "))
        .collect()
}

fn summary_lines(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .filter(|line| line.starts_with("formation "))
        .collect()
}

/// The value in the `FORMATION` column of a row.
fn formation_cell(row: &str) -> &str {
    // The cell before the URL: an uptime past a day is two fields, so counting from the left
    // would not find it.
    row.split_whitespace().rev().nth(1).unwrap()
}

/// A record the runtime would write for a member, naming a work folder under `root` and a records
/// directory in `root`'s records group.
fn write_member_record(
    home: &Path,
    session_id: &str,
    pid: u32,
    process_start: &str,
    formation: Option<&str>,
    root: &Path,
) {
    let dir = running_dir(home);
    fs::create_dir_all(&dir).unwrap();
    let mut record = json!({
        "session_id": session_id,
        "url": "127.0.0.1:1",
        "pid": pid,
        "process_start": process_start,
        "capsule_name": "fabricated",
        "capsule_version": "0.1.0",
        "workdir": root.join(session_id),
        "records_dir": common::session_records_dir(home, root, session_id),
        "outlives_launcher": true,
        "started_at": "2026-01-01T00:00:00Z",
    });
    if let Some(formation) = formation {
        record["formation_id"] = formation.into();
    }
    fs::write(
        dir.join(format!("{session_id}.json")),
        serde_json::to_vec_pretty(&record).unwrap(),
    )
    .unwrap();
}

/// Two members of one formation launched from one project, and a standalone capsule launched
/// between them. The records and the members' first trace lines carry the id, the standalone
/// session's carry no key, and `mur ps` keeps the members together without moving `@1`.
#[test]
fn ps_groups_a_formations_members_and_leaves_row_one_the_newest() {
    let server = common::ScriptedServer::start(Vec::new());
    let home = driver_home();
    let formation = capsule_runtime::FormationId::mint();
    let project = Arc::new(agent_project(&server.endpoint, "member", ""));
    let older_member = start_member(&home, &project, formation.as_str());
    let standalone = start_agent(&home, &server, "standalone");
    let newer_member = start_member(&home, &project, formation.as_str());
    assert!(older_member.session_id() < standalone.session_id());
    assert!(standalone.session_id() < newer_member.session_id());

    for member in [&older_member, &newer_member] {
        let record = read_record(home.path(), &member.session_id());
        assert_eq!(record["formation_id"], formation.as_str(), "{record}");
        let first = first_trace_line(&member.trace_path());
        assert_eq!(first["event_type"], "session_start");
        assert_eq!(first["formation_id"], formation.as_str());
    }
    let record = read_record(home.path(), &standalone.session_id());
    assert!(record.get("formation_id").is_none(), "{record}");
    let first = first_trace_line(&standalone.trace_path());
    assert_eq!(first["event_type"], "session_start");
    assert!(first.get("formation_id").is_none(), "{first}");

    let (stdout, stderr) = ps_output(home.path());
    assert!(pruned_lines(&stderr).is_empty(), "{stderr}");
    let header = stdout.lines().next().unwrap();
    assert!(header.contains("  UPTIME     FORMATION"), "{header}");
    assert!(
        header.ends_with("FORMATION                             URL"),
        "{header}"
    );

    let rows = table_rows(&stdout);
    assert_eq!(rows.len(), 3, "{stdout}");
    // Newest first, then its formation's other member, then the standalone session that sorts
    // between them by id.
    assert!(rows[0].contains(&newer_member.session_id()), "{stdout}");
    assert!(rows[1].contains(&older_member.session_id()), "{stdout}");
    assert!(rows[2].contains(&standalone.session_id()), "{stdout}");
    assert_eq!(formation_cell(rows[0]), formation.as_str());
    assert_eq!(formation_cell(rows[1]), formation.as_str());
    assert_eq!(formation_cell(rows[2]), "-");

    assert_eq!(
        summary_lines(&stdout),
        [format!(
            "formation {formation}: 2 listed (2 running); no other member found in 1 session root"
        )]
    );
    assert!(
        stdout.contains(&format!("{}\n\nformation ", rows[2])),
        "{stdout}"
    );
    assert_eq!(session_root(&older_member), session_root(&newer_member));
}

/// A machine with no member lists no `FORMATION` column and prints no summary.
#[test]
fn ps_without_a_formation_prints_what_it_always_printed() {
    let server = common::ScriptedServer::start(Vec::new());
    let home = driver_home();
    let capsule = start_agent(&home, &server, "standalone");

    let stdout = ps_stdout(home.path());
    assert!(!stdout.contains("FORMATION"), "{stdout}");
    assert!(summary_lines(&stdout).is_empty(), "{stdout}");
    assert!(!stdout.contains("\n\n"), "{stdout}");
    let rows = ps_rows(&stdout);
    assert_eq!(rows.len(), 1, "{stdout}");
    assert!(
        rows[0].ends_with(&format!("  {}", capsule.url())),
        "{stdout}"
    );
}

/// A member whose process is gone is pruned and named with its formation; a member whose door is
/// quiet stays listed in its formation's group, ahead of an unrelated quiet session.
#[test]
fn ps_counts_a_formations_pruned_and_unreachable_members() {
    let server = common::ScriptedServer::start(Vec::new());
    let home = driver_home();
    let formation = capsule_runtime::FormationId::mint();
    let project = Arc::new(agent_project(&server.endpoint, "member", ""));
    let live = start_member(&home, &project, formation.as_str());
    let root = session_root(&live);

    let quiet_member = Stray::sleeping();
    let quiet_other = Stray::sleeping();
    let dead = fabricated_id("dead");
    let unreachable = fabricated_id("ee");
    let unrelated = fabricated_id("ff");
    write_member_record(
        home.path(),
        &dead,
        DEAD_PID,
        "1",
        Some(formation.as_str()),
        &root,
    );
    write_member_record(
        home.path(),
        &unreachable,
        quiet_member.pid(),
        &quiet_member.token(),
        Some(formation.as_str()),
        &root,
    );
    write_member_record(
        home.path(),
        &unrelated,
        quiet_other.pid(),
        &quiet_other.token(),
        None,
        &root,
    );

    let (stdout, stderr) = ps_output(home.path());
    assert_eq!(pruned_summaries(&stderr), [pruned_summary(1)], "{stderr}");
    assert!(pruned_lines(&stderr).is_empty(), "{stderr}");
    let summary = format!(
        "formation {formation}: 2 listed (1 running, 1 unreachable), 1 pruned now; no other member found in 1 session root"
    );
    assert_eq!(summary_lines(&stdout), [summary.as_str()], "{stdout}");

    write_member_record(
        home.path(),
        &dead,
        DEAD_PID,
        "1",
        Some(formation.as_str()),
        &root,
    );
    let (stdout, stderr) = ps_output_verbose(home.path());
    let pruned = pruned_lines(&stderr);
    assert_eq!(pruned.len(), 1, "{stderr}");
    assert!(
        pruned[0].starts_with(&format!("pruned: {dead} — ")),
        "{stderr}"
    );
    assert!(
        pruned[0].ends_with(&format!(" (formation {formation})")),
        "{stderr}"
    );

    let rows = table_rows(&stdout);
    assert_eq!(rows.len(), 3, "{stdout}");
    assert!(rows[0].contains(&live.session_id()), "{stdout}");
    assert!(rows[1].contains(&unreachable), "{stdout}");
    assert!(rows[1].contains(STATUS_UNREACHABLE_CELL), "{stdout}");
    assert_eq!(formation_cell(rows[1]), formation.as_str());
    assert!(rows[2].contains(&unrelated), "{stdout}");
    assert_eq!(formation_cell(rows[2]), "-");

    assert_eq!(summary_lines(&stdout), [summary]);

    // The dead record went with the first read: a second neither lists nor prunes it.
    let (stdout, stderr) = ps_output(home.path());
    assert!(stderr.is_empty(), "{stderr}");
    assert!(!stdout.contains(&dead), "{stdout}");
    assert_eq!(
        summary_lines(&stdout),
        [format!(
            "formation {formation}: 2 listed (1 running, 1 unreachable); no other member found in 1 session root"
        )]
    );
}

const STATUS_UNREACHABLE_CELL: &str = " unreachable ";

/// One member killed outright, one stopped, one running: `mur ps` lists the running one and the
/// traces account for the other two. Once all three are gone, `mur trace show` rebuilds the
/// formation from the session root, and the killed member's own trace points at it.
#[test]
fn a_formation_is_accounted_for_after_its_members_end() {
    let server = common::ScriptedServer::start(Vec::new());
    let home = driver_home();
    let formation = capsule_runtime::FormationId::mint();
    let project = Arc::new(agent_project(&server.endpoint, "member", ""));
    let mut killed = start_member(&home, &project, formation.as_str());
    let stopped = start_member(&home, &project, formation.as_str());
    let survivor = start_member(&home, &project, formation.as_str());
    let root = session_root(&survivor);

    kill(killed.pid(), 9);
    killed.child.wait().unwrap();
    let killed_record = record_for(home.path(), &killed.session_id());
    let killed_bytes = fs::read(&killed_record).unwrap();
    let (_, stderr) = ps_output(home.path());
    assert_eq!(pruned_summaries(&stderr), [pruned_summary(1)], "{stderr}");
    assert!(pruned_lines(&stderr).is_empty(), "{stderr}");
    assert!(!killed_record.exists());

    fs::write(&killed_record, &killed_bytes).unwrap();
    let (_, stderr) = ps_output_verbose(home.path());
    let pruned = pruned_lines(&stderr);
    assert_eq!(pruned.len(), 1, "{stderr}");
    assert!(pruned[0].contains(&killed.session_id()), "{stderr}");
    assert!(
        pruned[0].ends_with(&format!(" (formation {formation})")),
        "{stderr}"
    );

    mur(home.path())
        .args(["stop", &stopped.session_id()])
        .assert()
        .success();

    // Both records are gone by now, so `--json` counts both members from their traces alone,
    // and neither names a roster member: these members were started with no roster.
    let (listing, _) = ps_json(home.path());
    assert_eq!(
        listing["formations"],
        json!([{
            "formation_id": formation.as_str(),
            "entry_member": null,
            "listed": 1,
            "ended": 1,
            "gone_without_ending": 1,
            "not_listed": not_listed_by_session([
                json!({"session_id": stopped.session_id(), "formation_member": null,
                       "reason": "ended", "record_kept": false}),
                json!({"session_id": killed.session_id(), "formation_member": null,
                       "reason": "gone_without_ending", "record_kept": false}),
            ]),
            "searched_roots": 1,
            "unreadable_roots": 0,
        }]),
        "{listing:#}"
    );

    let stdout = ps_stdout(home.path());
    let rows = table_rows(&stdout);
    assert_eq!(rows.len(), 1, "{stdout}");
    assert!(rows[0].contains(&survivor.session_id()), "{stdout}");
    assert_eq!(
        summary_lines(&stdout),
        [format!(
            "formation {formation}: 1 listed (1 running); not listed: 1 ended, 1 with no record"
        )]
    );

    mur(home.path())
        .args(["stop", &survivor.session_id()])
        .assert()
        .success();

    let shown = mur(home.path())
        .args(["trace", "show", formation.as_str(), "--workdir"])
        .arg(&root)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let shown = String::from_utf8_lossy(&shown).to_string();
    assert!(shown.starts_with("── Formation "), "{shown}");
    assert!(
        shown.contains(&format!("formation:  {formation}\n")),
        "{shown}"
    );
    assert!(
        shown.contains(&format!(
            "searched:   {}\n",
            common::records_group(home.path(), &root).display()
        )),
        "{shown}"
    );
    let member_rows: Vec<&str> = shown.lines().filter(|l| l.starts_with("ses_")).collect();
    assert_eq!(member_rows.len(), 3, "{shown}");
    for (row, capsule) in member_rows.iter().zip([&killed, &stopped, &survivor]) {
        assert!(row.starts_with(&capsule.session_id()), "{shown}");
        assert!(row.contains("member@0.1.0"), "{shown}");
    }
    assert!(member_rows[0].ends_with("  no session_end"), "{shown}");
    // `mur stop` ends a member cleanly, and its row carries that `session_end.exit_status`.
    assert!(member_rows[1].ends_with("  ok"), "{shown}");
    assert!(member_rows[2].ends_with("  ok"), "{shown}");
    // These members made no `call-member` call, so there is no call list.
    assert!(!shown.lines().any(|l| l.starts_with("calls:")), "{shown}");

    let shown = mur(home.path())
        .args(["trace", "show", &survivor.session_id(), "--workdir"])
        .arg(&root)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let shown = String::from_utf8_lossy(&shown).to_string();
    assert!(
        shown.contains(&format!(
            "session:    {}\nformation:  {formation}\n",
            survivor.session_id()
        )),
        "{shown}"
    );
    assert!(shown.contains("\n\n── Formation "), "{shown}");
    assert_eq!(
        shown.lines().filter(|l| l.starts_with("ses_")).count(),
        3,
        "{shown}"
    );

    // The member killed outright left no `session_end`; its trace still opens, says so, and
    // names the formation it was part of.
    let shown = mur(home.path())
        .args(["trace", "show", &killed.session_id(), "--workdir"])
        .arg(&root)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let shown = String::from_utf8_lossy(&shown).to_string();
    assert!(
        shown.contains(&format!(
            "session:    {}\nformation:  {formation}\n",
            killed.session_id()
        )),
        "{shown}"
    );
    assert!(
        shown.contains("status:     ended without a session_end (last event: "),
        "{shown}"
    );
    assert!(shown.contains("\n\n── Formation "), "{shown}");
}

/// A formation address that names no recorded session, or is not a formation id at all.
#[test]
fn trace_show_refuses_a_formation_it_cannot_find() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let unused = capsule_runtime::FormationId::mint();

    let output = mur(home.path())
        .args(["trace", "show", unused.as_str(), "--workdir"])
        .arg(root.path())
        .assert()
        .failure()
        .get_output()
        .clone();
    assert!(
        output.stdout.is_empty(),
        "a refusal prints no Formation section"
    );
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(stderr.contains("E-TRC-002"), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "no session under {} belongs to formation {unused}",
            common::records_group(home.path(), root.path()).display()
        )),
        "{stderr}"
    );

    let output = mur(home.path())
        .args(["trace", "show", "frm_ABC", "--workdir"])
        .arg(root.path())
        .assert()
        .failure()
        .get_output()
        .clone();
    assert!(
        output.stdout.is_empty(),
        "a refusal prints no Formation section"
    );
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(stderr.contains("E-TRC-002"), "{stderr}");
    assert!(
        stderr.contains("'frm_ABC' is not a formation id"),
        "{stderr}"
    );

    let output = mur(home.path())
        .args(["trace", "show", unused.as_str(), "--body", "system"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(stderr.contains("E-TRC-001"), "{stderr}");
}

// ── Stopping a formation: refusals ────────────────────────────────────────────

/// A formation id that is not one, and one no running member names, are both `E-RUN-022`, and
/// neither reads a record into anything it could signal.
#[test]
fn a_formation_id_that_is_malformed_or_names_nothing_running_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let stderr_of = |id: &str| {
        let output = mur(home.path())
            .args(["stop", id])
            .assert()
            .code(1)
            .get_output()
            .clone();
        assert!(output.stdout.is_empty(), "{output:?}");
        String::from_utf8_lossy(&output.stderr).to_string()
    };

    let malformed = stderr_of("frm_xyz");
    assert!(malformed.contains("E-RUN-022"), "{malformed}");
    assert!(
        malformed.contains("'frm_xyz' is not a formation id:"),
        "{malformed}"
    );
    assert!(
        malformed.contains("FORMATION column of mur ps"),
        "{malformed}"
    );

    let unused = capsule_runtime::FormationId::mint();
    let nothing = stderr_of(unused.as_str());
    assert!(nothing.contains("E-RUN-022"), "{nothing}");
    assert!(
        nothing.contains(&format!("no member of formation {unused}")),
        "{nothing}"
    );
}

/// Members recording two launchers name no one launcher to end: nothing is signalled.
#[test]
fn members_naming_two_launchers_are_refused_and_nothing_is_signalled() {
    let home = tempfile::tempdir().unwrap();
    let formation = capsule_runtime::FormationId::mint();
    let mut sleeps = [
        Stray::sleeping(),
        Stray::sleeping(),
        Stray::sleeping(),
        Stray::sleeping(),
    ];
    let tokens: Vec<String> = sleeps.iter().map(Stray::token).collect();
    for (index, suffix) in ["aaa1", "aaa2"].into_iter().enumerate() {
        write_launched_member_record(
            home.path(),
            &fabricated_id(suffix),
            (sleeps[index].pid(), &tokens[index]),
            formation.as_str(),
            (sleeps[index + 2].pid(), &tokens[index + 2]),
        );
    }

    let output = mur(home.path())
        .args(["stop", formation.as_str()])
        .assert()
        .code(1)
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(stderr.contains("E-RUN-024"), "{stderr}");
    assert!(stderr.contains("2 different launchers"), "{stderr}");
    assert!(stderr.contains("nothing was signalled"), "{stderr}");
    assert!(output.stdout.is_empty(), "{output:?}");
    thread::sleep(Duration::from_millis(300));
    for sleep in &mut sleeps {
        assert!(sleep.is_alive(), "pid {} was signalled", sleep.pid());
    }
    for suffix in ["aaa1", "aaa2"] {
        assert!(record_for(home.path(), &fabricated_id(suffix)).exists());
    }
}

/// A launcher this user may not signal is `E-RUN-024`, and no member is signalled in its place.
#[test]
fn a_launcher_that_cannot_be_signalled_is_refused_and_no_member_is_signalled() {
    let home = tempfile::tempdir().unwrap();
    let formation = capsule_runtime::FormationId::mint();
    let mut member = Stray::sleeping();
    let token = member.token();
    let Some(init_token) = capsule_runtime::running::process_start_token(1) else {
        eprintln!("[SKIP-HOST] ps_stop: pid 1's start time is unreadable here");
        return;
    };
    let session_id = fabricated_id("ccc1");
    write_launched_member_record(
        home.path(),
        &session_id,
        (member.pid(), &token),
        formation.as_str(),
        (1, &init_token),
    );
    // Root may signal pid 1, so the refusal this case is about cannot happen, and nothing here may
    // risk sending pid 1 a signal.
    if running_as_root() {
        eprintln!("[SKIP-HOST] ps_stop: running as root, pid 1 is signallable");
        return;
    }

    let output = mur(home.path())
        .args(["stop", formation.as_str()])
        .assert()
        .code(1)
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(stderr.contains("E-RUN-024"), "{stderr}");
    assert!(
        stderr.contains("SIGTERM to its launcher, pid 1, was refused"),
        "{stderr}"
    );
    assert!(stderr.contains("every member is still running"), "{stderr}");
    thread::sleep(Duration::from_millis(300));
    assert!(member.is_alive(), "the member was signalled");
    assert!(record_for(home.path(), &session_id).exists());
}

// ── Pruning summarised ────────────────────────────────────────────────────────

/// Formations of dead members, in the order a verbose `mur ps` summarises them, each with its
/// member count.
struct StaleRecords {
    formations: Vec<(capsule_runtime::FormationId, usize)>,
    unreadable: Vec<PathBuf>,
}

/// 300 records naming a pid no process holds — 200 of them members of 60 formations, 100
/// standalone — and 2 `.json` files that do not parse, beside whatever `home` already holds.
fn write_stale_records(home: &Path, root: &Path) -> StaleRecords {
    let mut formations = Vec::new();
    let mut next = 1u32;
    for index in 0..60 {
        let formation = capsule_runtime::FormationId::mint();
        let members = if index < 20 { 4 } else { 3 };
        for _ in 0..members {
            let session = fabricated_id(&format!("{next:x}"));
            write_member_record(
                home,
                &session,
                DEAD_PID,
                "1",
                Some(formation.as_str()),
                root,
            );
            next += 1;
        }
        formations.push((formation, members));
    }
    for _ in 0..100 {
        let session = fabricated_id(&format!("{next:x}"));
        write_member_record(home, &session, DEAD_PID, "1", None, root);
        next += 1;
    }
    // Session ids grow with `next`, and a formation is summarised by its newest member.
    formations.reverse();
    let unreadable: Vec<PathBuf> = ["garbage-a", "garbage-b"]
        .iter()
        .map(|name| running_dir(home).join(format!("{name}.json")))
        .collect();
    for path in &unreadable {
        fs::write(path, "not a record").unwrap();
    }
    StaleRecords {
        formations,
        unreadable,
    }
}

/// The `.json` files left in `home`'s record directory.
fn record_files(home: &Path) -> Vec<PathBuf> {
    fs::read_dir(running_dir(home))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect()
}

/// Hundreds of stale records are one line on stderr, and none of their formations reaches the
/// listing; every one of them is gone afterwards.
#[test]
fn pruning_summary_counts_hundreds_of_stale_records_in_one_line() {
    let server = common::ScriptedServer::start(Vec::new());
    let home = driver_home();
    let live = start_agent(&home, &server, "standalone");
    let roots = tempfile::tempdir().unwrap();
    write_stale_records(home.path(), roots.path());
    assert_eq!(record_files(home.path()).len(), 303);

    let (stdout, stderr) = ps_output(home.path());
    assert_eq!(stderr, format!("{}\n", pruned_summary(302)));
    assert!(!stdout.contains("FORMATION"), "{stdout}");
    assert!(summary_lines(&stdout).is_empty(), "{stdout}");
    let rows = ps_rows(&stdout);
    assert_eq!(rows.len(), 1, "{stdout}");
    assert!(rows[0].contains(&live.session_id()), "{stdout}");
    assert_eq!(
        record_files(home.path()),
        [record_for(home.path(), &live.session_id())]
    );

    let (again, stderr) = ps_output(home.path());
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(without_uptime(&ps_rows(&again)), without_uptime(&rows));
}

/// `--verbose` names every removal and summarises every formation a removed record names, in the
/// words a default `mur ps` counts instead.
#[test]
fn pruning_summary_verbose_names_every_stale_record() {
    let server = common::ScriptedServer::start(Vec::new());
    let home = driver_home();
    let live = start_agent(&home, &server, "standalone");
    let roots = tempfile::tempdir().unwrap();
    let stale = write_stale_records(home.path(), roots.path());

    let (stdout, stderr) = ps_output_verbose(home.path());
    assert!(pruned_summaries(&stderr).is_empty(), "{stderr}");
    let pruned = pruned_lines(&stderr);
    assert_eq!(pruned.len(), 302, "{stderr}");
    let dead: Vec<&&str> = pruned
        .iter()
        .filter(|line| line.contains(&format!("no process holds pid {DEAD_PID}")))
        .collect();
    assert_eq!(dead.len(), 300, "{stderr}");
    assert_eq!(
        dead.iter()
            .filter(|line| line.contains(" (formation frm_"))
            .count(),
        200,
        "{stderr}"
    );
    for path in &stale.unreadable {
        let line = format!("pruned: {} — not a readable record", path.display());
        assert!(pruned.contains(&line.as_str()), "{line}\n{stderr}");
    }

    let header = stdout.lines().next().unwrap();
    assert!(header.contains("FORMATION"), "{header}");
    let rows = table_rows(&stdout);
    assert_eq!(rows.len(), 1, "{stdout}");
    assert!(rows[0].contains(&live.session_id()), "{stdout}");
    assert_eq!(formation_cell(rows[0]), "-");
    let summaries = summary_lines(&stdout);
    assert_eq!(summaries.len(), 60, "{stdout}");
    for (line, (formation, members)) in summaries.iter().zip(&stale.formations) {
        assert!(
            line.starts_with(&format!(
                "formation {formation}: 0 listed, {members} pruned now; "
            )),
            "{line}"
        );
    }
    assert_eq!(record_files(home.path()).len(), 1);
}

/// A formation with a listed member keeps its summary line and its pruned count by default; one
/// known only from pruned records gets none.
#[test]
fn pruning_summary_keeps_a_listed_formations_line() {
    let server = common::ScriptedServer::start(Vec::new());
    let home = driver_home();
    let listed = capsule_runtime::FormationId::mint();
    let gone = capsule_runtime::FormationId::mint();
    let project = Arc::new(agent_project(&server.endpoint, "member", ""));
    let live = start_member(&home, &project, listed.as_str());
    let root = session_root(&live);
    let dead_member = fabricated_id("dead");
    let dead_elsewhere = fabricated_id("beef");
    write_member_record(
        home.path(),
        &dead_member,
        DEAD_PID,
        "1",
        Some(listed.as_str()),
        &root,
    );
    write_member_record(
        home.path(),
        &dead_elsewhere,
        DEAD_PID,
        "1",
        Some(gone.as_str()),
        &root,
    );

    let (stdout, stderr) = ps_output(home.path());
    assert_eq!(stderr, format!("{}\n", pruned_summary(2)));
    let header = stdout.lines().next().unwrap();
    assert!(header.contains("FORMATION"), "{header}");
    let rows = table_rows(&stdout);
    assert_eq!(rows.len(), 1, "{stdout}");
    assert_eq!(formation_cell(rows[0]), listed.as_str());
    let summaries = summary_lines(&stdout);
    assert_eq!(summaries.len(), 1, "{stdout}");
    assert!(
        summaries[0].starts_with(&format!(
            "formation {listed}: 1 listed (1 running), 1 pruned now; "
        )),
        "{stdout}"
    );
    assert!(!stdout.contains(gone.as_str()), "{stdout}");
}

/// With nothing stale, neither mode says anything about pruning; `--help` says listing prunes;
/// an unreadable record directory is `E-RUN-028` in both modes.
#[test]
fn pruning_summary_is_silent_with_nothing_stale() {
    let server = common::ScriptedServer::start(Vec::new());
    let home = driver_home();
    let _live = start_agent(&home, &server, "standalone");
    let (_, stderr) = ps_output(home.path());
    assert!(stderr.is_empty(), "{stderr}");
    let (_, stderr) = ps_output_verbose(home.path());
    assert!(stderr.is_empty(), "{stderr}");

    let help = mur(home.path())
        .args(["ps", "--help"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let help = String::from_utf8_lossy(&help).to_string();
    assert!(
        help.contains("Listing also removes the record of every capsule whose process is gone"),
        "{help}"
    );
    assert!(help.contains("--verbose"), "{help}");

    for args in [&["ps"][..], &["ps", "--verbose"][..]] {
        let unreadable = tempfile::tempdir().unwrap();
        let murmur = unreadable.path().join(".murmur");
        fs::create_dir(&murmur).unwrap();
        fs::write(running_dir(unreadable.path()), "not a directory\n").unwrap();
        let output = mur(unreadable.path())
            .args(args)
            .assert()
            .failure()
            .get_output()
            .clone();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        assert!(stderr.contains("E-RUN-028"), "{args:?}: {stderr}");
        assert!(output.stdout.is_empty(), "{args:?}");
    }
}

// ── mur ps --json ─────────────────────────────────────────────────────────────

/// Every key `mur ps --json` documents for one capsule.
const PS_JSON_KEYS: [&str; 13] = [
    "session_id",
    "status",
    "url",
    "pid",
    "process_start",
    "capsule_name",
    "capsule_version",
    "workdir",
    "records_dir",
    "outlives_launcher",
    "started_at",
    "formation_id",
    "formation_member",
];

/// Record keys that never leave the record through `mur ps --json`.
const PS_JSON_WITHHELD: [&str; 5] = [
    "door_token",
    "credentials",
    "formation_lifeline",
    "formation_launcher",
    "spawned_by",
];

/// A successful `mur ps --json`'s parsed stdout and its stderr.
fn ps_json(home: &Path) -> (Value, String) {
    let (stdout, stderr) = ps_output_with(home, &["--json"]);
    let listing = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("mur ps --json printed no JSON object ({e}):\n{stdout}"));
    (listing, stderr)
}

/// The capsules array of a `mur ps --json` listing, each entry holding exactly the documented
/// keys and none of the withheld ones.
fn listed_capsules(listing: &Value) -> Vec<Value> {
    let capsules = listing["capsules"]
        .as_array()
        .expect("capsules is an array");
    for capsule in capsules {
        let entry = capsule.as_object().expect("each capsule is an object");
        for key in PS_JSON_KEYS {
            assert!(entry.contains_key(key), "{key} is missing from {capsule}");
        }
        for key in PS_JSON_WITHHELD {
            assert!(!entry.contains_key(key), "{key} leaked into {capsule}");
        }
    }
    capsules.clone()
}

/// `members` in the order `not_listed` lists them: by session id descending.
fn not_listed_by_session<const N: usize>(mut members: [Value; N]) -> Vec<Value> {
    members.sort_by(|a, b| {
        b["session_id"]
            .as_str()
            .unwrap()
            .cmp(a["session_id"].as_str().unwrap())
    });
    members.to_vec()
}

/// A directory set to mode `000` for the life of the value, and back to `0755` when it drops, so
/// its temporary directory can be removed even after a failed assertion.
struct Sealed(PathBuf);

impl Sealed {
    fn new(dir: PathBuf) -> Self {
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
        Self(dir)
    }
}

impl Drop for Sealed {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

/// A member whose records group cannot be listed: both members stay listed, the root is counted
/// as unreadable on both streams, and nothing fails.
#[test]
fn ps_json_counts_a_session_root_it_cannot_read() {
    if running_as_root() {
        println!("skipped: root lists a mode-000 directory, so no session root is unreadable");
        return;
    }
    let server = common::ScriptedServer::start(Vec::new());
    let home = driver_home();
    let formation = capsule_runtime::FormationId::mint();
    let project = Arc::new(agent_project(&server.endpoint, "member", ""));
    let live = start_member(&home, &project, formation.as_str());

    let elsewhere = tempfile::tempdir().unwrap();
    let stray = Stray::sleeping();
    let quiet = fabricated_id("ab");
    write_member_record(
        home.path(),
        &quiet,
        stray.pid(),
        &stray.token(),
        Some(formation.as_str()),
        elsewhere.path(),
    );
    let _sealed = Sealed::new(common::records_group(home.path(), elsewhere.path()));

    let (listing, stderr) = ps_json(home.path());
    assert!(stderr.is_empty(), "{stderr}");
    let ids: Vec<&str> = listing["capsules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|capsule| capsule["session_id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&live.session_id().as_str()), "{listing:#}");
    assert!(ids.contains(&quiet.as_str()), "{listing:#}");
    assert_eq!(
        listing["formations"],
        json!([{
            "formation_id": formation.as_str(),
            "entry_member": null,
            "listed": 2,
            "ended": 0,
            "gone_without_ending": 0,
            "not_listed": [],
            "searched_roots": 1,
            "unreadable_roots": 1,
        }]),
        "{listing:#}"
    );

    let stdout = ps_stdout(home.path());
    let summary = summary_lines(&stdout);
    assert_eq!(summary.len(), 1, "{stdout}");
    assert!(
        summary[0].ends_with("; 1 session root could not be read"),
        "{stdout}"
    );
}

/// `mur ps --json` on one real running capsule: the startup line's values, the manifest's name and
/// version, `running`, no formation, no secret, and the record left byte for byte.
#[test]
fn ps_json_lists_a_running_capsule_as_its_startup_line_names_it() {
    let server = common::ScriptedServer::start(vec![end_turn_response("msg_1", "hello")]);
    let home = driver_home();
    let capsule = start_agent(&home, &server, "ps-json");
    let record = record_for(home.path(), &capsule.session_id());
    let record_before = fs::read(&record).unwrap();

    let (listing, stderr) = ps_json(home.path());
    println!("mur ps --json:\n{listing:#}");
    assert!(stderr.is_empty(), "{stderr}");
    let capsules = listed_capsules(&listing);
    assert_eq!(capsules.len(), 1, "{listing:#}");
    let entry = &capsules[0];
    for key in ["session_id", "url", "pid", "workdir", "records_dir"] {
        assert_eq!(entry[key], capsule.startup[key], "{key}");
    }
    assert_eq!(entry["capsule_name"], "ps-json");
    assert_eq!(entry["capsule_version"], "0.1.0");
    assert_eq!(entry["status"], "running");
    assert!(entry["formation_id"].is_null(), "{entry}");
    assert!(entry["formation_member"].is_null(), "{entry}");
    assert!(entry["outlives_launcher"].is_boolean(), "{entry}");
    assert!(entry["process_start"].is_string(), "{entry}");
    assert!(entry["started_at"].is_string(), "{entry}");
    assert_eq!(listing["formations"], json!([]), "{listing:#}");
    assert_eq!(fs::read(&record).unwrap(), record_before);
}

/// `mur ps --json` lists what `mur ps` would and removes nothing: the dead record, the unreadable
/// file and the older-mur record all stay byte for byte, and only the older-mur one is named on
/// stderr. A plain `mur ps` afterwards still prunes what it always pruned.
#[test]
fn ps_json_prunes_nothing_and_lists_only_what_ps_would() {
    let home = tempfile::tempdir().unwrap();
    let stray = Stray::sleeping();

    let dead = fabricated_id("dead");
    let quiet = fabricated_id("beef");
    write_record(home.path(), &dead, "127.0.0.1:1", DEAD_PID, "1");
    write_record(
        home.path(),
        &quiet,
        "127.0.0.1:1",
        stray.pid(),
        &stray.token(),
    );
    let junk = running_dir(home.path()).join("junk.json");
    fs::write(&junk, "{").unwrap();
    let older_id = fabricated_id("060");
    let older = record_for(home.path(), &older_id);
    fs::write(
        &older,
        serde_json::to_vec_pretty(&json!({
            "session_id": older_id,
            "url": "127.0.0.1:1",
            "pid": DEAD_PID,
            "process_start": "1",
            "capsule_name": "fabricated",
            "capsule_version": "0.1.0",
            "workdir": "/tmp/fabricated",
            "outlives_launcher": true,
            "started_at": "2026-01-01T00:00:00Z",
        }))
        .unwrap(),
    )
    .unwrap();
    let files = [
        record_for(home.path(), &dead),
        record_for(home.path(), &quiet),
        junk.clone(),
        older.clone(),
    ];
    let before: Vec<Vec<u8>> = files.iter().map(|path| fs::read(path).unwrap()).collect();

    let (listing, stderr) = ps_json(home.path());
    let capsules = listed_capsules(&listing);
    assert_eq!(capsules.len(), 1, "{listing:#}");
    assert_eq!(capsules[0]["session_id"], quiet.as_str());
    assert_eq!(capsules[0]["status"], "unreachable");
    assert_eq!(capsules[0]["pid"], stray.pid());
    assert_eq!(stderr, format!("{}\n", skipped_line(&older)));
    for (path, bytes) in files.iter().zip(&before) {
        assert_eq!(&fs::read(path).unwrap(), bytes, "{}", path.display());
    }

    ps_output(home.path());
    assert!(
        !record_for(home.path(), &dead).exists(),
        "plain ps prunes the dead record"
    );
    assert!(!junk.exists(), "plain ps prunes the unreadable file");
    assert!(older.exists());
}

/// A formation member's record: its formation id and roster name are listed, and its door token
/// and formation bookkeeping are not, on either stream.
#[test]
fn ps_json_carries_the_formation_and_never_the_token() {
    let home = tempfile::tempdir().unwrap();
    let stray = Stray::sleeping();
    let session_id = fabricated_id("f0f0");
    let formation = capsule_runtime::FormationId::mint().to_string();
    let token = "mdt1.ps-json-never-prints-this";
    write_launched_member_record(
        home.path(),
        &session_id,
        (stray.pid(), &stray.token()),
        &formation,
        (DEAD_PID, "1"),
    );
    let path = record_for(home.path(), &session_id);
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["formation_member"] = json!("worker");
    record["door_token"] = json!(token);
    record["spawned_by"] = json!(fabricated_id("0001"));
    fs::write(&path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();

    let (stdout, stderr) = ps_output_with(home.path(), &["--json"]);
    assert!(!stdout.contains(token), "{stdout}");
    assert!(!stderr.contains(token), "{stderr}");
    let listing: Value = serde_json::from_str(&stdout).unwrap();
    let capsules = listed_capsules(&listing);
    assert_eq!(capsules.len(), 1, "{listing:#}");
    assert_eq!(capsules[0]["formation_id"], formation.as_str());
    assert_eq!(capsules[0]["formation_member"], "worker");
}

/// No running directory and an empty one both list nothing, and the missing one is not created;
/// a running directory that cannot be listed is `E-RUN-028` with nothing on stdout; and `--json`
/// beside `--verbose` is a usage error.
#[test]
fn ps_json_on_an_empty_machine_an_unreadable_one_and_with_verbose() {
    let home = tempfile::tempdir().unwrap();
    let (stdout, stderr) = ps_output_with(home.path(), &["--json"]);
    assert_eq!(
        serde_json::from_str::<Value>(&stdout).unwrap(),
        json!({"capsules": [], "formations": []})
    );
    assert!(stderr.is_empty(), "{stderr}");
    assert!(
        !running_dir(home.path()).exists(),
        "--json created the directory"
    );
    assert!(
        !home.path().join(".murmur").exists(),
        "--json created ~/.murmur"
    );

    fs::create_dir_all(running_dir(home.path())).unwrap();
    let (empty, _) = ps_output_with(home.path(), &["--json"]);
    assert_eq!(empty, stdout);

    let unreadable = tempfile::tempdir().unwrap();
    fs::create_dir(unreadable.path().join(".murmur")).unwrap();
    fs::write(running_dir(unreadable.path()), "not a directory\n").unwrap();
    let output = mur(unreadable.path())
        .args(["ps", "--json"])
        .assert()
        .code(1)
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(stderr.contains("error[E-RUN-028]"), "{stderr}");
    assert!(output.stdout.is_empty());

    mur(home.path())
        .args(["ps", "--json", "--verbose"])
        .assert()
        .code(2)
        .stdout("");
}

// ── A script capsule ──────────────────────────────────────────────────────────

/// A `capsule-sleep-long` script capsule, `mur run` in the background under `home`: a capsule with
/// no door, which sleeps 8 s and returns.
fn start_sleeping_script(home: &Path, project: &Path) -> Child {
    start_sleeping_script_with(home, project, &[])
}

/// [`start_sleeping_script`], with `args` added to the `mur run` command line.
fn start_sleeping_script_with(home: &Path, project: &Path, args: &[&str]) -> Child {
    fs::write(
        project.join("murmur.yaml"),
        "name: capsule\nversion: 0.0.1\nartifacts: []\n",
    )
    .unwrap();
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/run/components/capsule-sleep-long.wasm"),
        project.join("capsule.wasm"),
    )
    .unwrap();
    std::process::Command::new(assert_cmd::cargo::cargo_bin("mur"))
        .env("HOME", home)
        .args(["run", "--manifest"])
        .arg(project.join("murmur.yaml"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

/// `mur ps --json`'s `capsules`, polled every 200 ms until it lists one. The record is written once
/// staging has compiled the component and the session has started, which a loaded host can take
/// well over the 8 s the capsule then runs for, so the wait is a minute.
fn wait_for_listed_capsule(home: &Path) -> Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let (stdout, _) = ps_output_with(home, &["--json"]);
        let listing: Value = serde_json::from_str(&stdout).unwrap();
        if let Some(capsule) = listing["capsules"].as_array().and_then(|c| c.first()) {
            return capsule.clone();
        }
        assert!(
            Instant::now() < deadline,
            "no capsule listed within 60 s: {stdout}"
        );
        thread::sleep(Duration::from_millis(200));
    }
}

/// A script capsule holds a record with no address while it runs, which `mur ps` lists without
/// asking a door, and removes it when its session ends.
#[test]
fn ps_lists_a_running_script_capsule_with_no_url() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let mut child = start_sleeping_script(home.path(), project.path());

    let listed = wait_for_listed_capsule(home.path());
    let session_id = listed["session_id"].as_str().unwrap().to_string();
    assert!(listed["url"].is_null(), "{listed}");
    assert_eq!(listed["status"], "running", "{listed}");
    assert_eq!(listed["pid"], child.id(), "{listed}");
    let records_dir = PathBuf::from(listed["records_dir"].as_str().unwrap());
    let record_text = fs::read_to_string(record_for(home.path(), &session_id)).unwrap();
    let record: Value = serde_json::from_str(&record_text).unwrap();
    assert!(record["url"].is_null(), "{record_text}");
    assert!(record_text.contains("\"url\": null"), "{record_text}");

    let stdout = ps_stdout(home.path());
    let rows = ps_rows(&stdout);
    assert_eq!(rows.len(), 1, "{stdout}");
    assert!(rows[0].starts_with(&session_id), "{stdout}");
    assert_eq!(rows[0].split_whitespace().last(), Some("-"), "{stdout}");

    let status = child.wait().unwrap();
    assert!(status.success(), "{status}");
    let (stdout, _) = ps_output_with(home.path(), &["--json"]);
    let listing: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(listing["capsules"], json!([]), "{stdout}");
    assert!(!record_for(home.path(), &session_id).exists());
    let trace = read_trace(&records_dir.join("trace.jsonl"));
    assert_eq!(trace[0]["event_type"], "session_start");
    assert_eq!(trace.last().unwrap()["exit_status"], "ok");
}

/// A script capsule ends with the process `--parent-pid` names, as a `SIGTERM` ends it: status 143.
#[test]
fn a_script_capsule_ends_when_its_launcher_dies() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let mut launcher = Launcher::start();
    let pid = launcher.pid().to_string();
    let mut child =
        start_sleeping_script_with(home.path(), project.path(), &["--parent-pid", &pid]);
    let listed = wait_for_listed_capsule(home.path());
    assert_eq!(listed["outlives_launcher"], false, "{listed}");

    launcher.child.kill().unwrap();
    launcher.child.wait().unwrap();

    assert!(
        exited_within_secs(&mut child, 5),
        "the script capsule is still running"
    );
    assert_eq!(child.wait().unwrap().code(), Some(143));
    assert_eq!(ps_stdout(home.path()), "no running capsules\n");
}

/// `mur watch` and `mur cancel` have no door to connect to on a script capsule, and say so;
/// `mur stop` asks no door and ends the process.
#[test]
fn watch_and_cancel_refuse_a_script_capsule_and_stop_ends_it() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let mut child = start_sleeping_script(home.path(), project.path());
    let session_id = wait_for_listed_capsule(home.path())["session_id"]
        .as_str()
        .unwrap()
        .to_string();

    for args in [
        vec!["watch", session_id.as_str()],
        vec!["cancel", session_id.as_str(), "tsk_none"],
    ] {
        let output = mur(home.path())
            .args(&args)
            .assert()
            .failure()
            .get_output()
            .clone();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("error[E-RUN-056]"), "{args:?}: {stderr}");
        assert!(stderr.contains("is a script capsule"), "{args:?}: {stderr}");
    }

    let output = mur(home.path())
        .args(["stop", session_id.as_str()])
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(&format!("stopped: {session_id}")),
        "{stdout}"
    );
    assert!(!stdout.contains("residue:"), "{stdout}");
    assert!(!stdout.contains("could not be asked"), "{stdout}");

    assert!(
        exited_within_secs(&mut child, 5),
        "the script capsule is still running"
    );
    assert!(!record_for(home.path(), &session_id).exists());
}

/// Whether `child` has exited within `secs` seconds.
fn exited_within_secs(child: &mut Child, secs: u64) -> bool {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        if child.try_wait().unwrap().is_some() {
            return true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    false
}
