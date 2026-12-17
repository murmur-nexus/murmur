//! Retention end to end: what a `retain:` block deletes, what the absence of one deletes, and
//! what `mur conversation` shows an operator about the store that is left.
//!
//! Every case drives the real `mur` binary against a real Wasmtime driver and a real filesystem,
//! because the properties under test are all about what is on disk after a launch: which session
//! directories survive, which lines a record still holds, and whether the trace says why. The
//! session fixtures are hand-built `ses_<32 hex>` directories, which is what makes "the decision
//! came from the id, not from a `stat`" observable at all.

use crate::common;

use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use assert_cmd::{assert::Assert, Command};
use serde_json::{json, Value};
use tempfile::TempDir;

const DRIVER_NAME: &str = "local/murmur-driver-anthropic";
const DRIVER_VERSION: &str = "0.1.4";
const CAPSULE_NAME: &str = "retention-capsule";
const TASK_TEXT: &str = "Say something short.";
const CONTEXT_ID: &str = "ctx_fixed";

// ── Fixture ──────────────────────────────────────────────────────────────────

/// One Anthropic response that ends the turn.
fn end_turn(text: &str) -> String {
    json!({
        "id": "msg_1",
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": [{"type": "text", "text": text}],
        "stop_reason": "end_turn",
        "stop_sequence": Value::Null,
        "usage": {"input_tokens": 10, "output_tokens": 5}
    })
    .to_string()
}

fn responses(n: usize) -> Vec<String> {
    (0..n).map(|i| end_turn(&format!("reply {i}"))).collect()
}

struct Fixture {
    home: TempDir,
    project: TempDir,
    _artifacts: TempDir,
    _server: common::ScriptedServer,
    manifest: PathBuf,
    /// `--workdir` for every run: the work folder every run shares, whose sessions' records are in
    /// its records group.
    workdir: TempDir,
}

impl Fixture {
    fn new(responses: Vec<String>, blocks: &str) -> Self {
        Self::with_delay(responses, blocks, Duration::ZERO)
    }

    fn with_delay(responses: Vec<String>, blocks: &str, delay: Duration) -> Self {
        let server = common::ScriptedServer::start_with_delay(responses, delay);
        let home = tempfile::tempdir().unwrap();
        let artifacts = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let workdir = tempfile::tempdir().unwrap();

        let driver = common::create_driver_artifact(
            artifacts.path(),
            DRIVER_NAME,
            DRIVER_VERSION,
            &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
        );
        common::publish_local(&home, &driver).success();

        let manifest = write_manifest(project.path(), CAPSULE_NAME, &server.endpoint, blocks);
        Self {
            home,
            project,
            _artifacts: artifacts,
            _server: server,
            manifest,
            workdir,
        }
    }

    /// The records group holding every `ses_*` records directory of this fixture's runs.
    fn sessions_root(&self) -> PathBuf {
        common::records_group(self.home.path(), self.workdir.path())
    }

    /// The entries of the shared work folder, which no run of this fixture writes into.
    fn work_folder_entries(&self) -> Vec<String> {
        fs::read_dir(self.workdir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }

    /// The records directory of a session whose uuid-v7 timestamp is `ms`.
    fn plant(&self, ms: u64, tail: u64) -> String {
        plant_session(&self.sessions_root(), ms, tail)
    }

    fn run(&self, extra: &[&str]) -> Assert {
        run_manifest(&self.home, &self.manifest, self.workdir.path(), extra)
    }

    fn record_path(&self, context_id: &str) -> PathBuf {
        record_path_in(&self.home, CAPSULE_NAME, context_id)
    }
}

fn write_manifest(dir: &Path, name: &str, endpoint: &str, blocks: &str) -> PathBuf {
    let manifest = format!(
        "name: {name}\nversion: 0.1.0\n{blocks}artifacts:\n  - name: {DRIVER_NAME}\n    \
         version: {DRIVER_VERSION}\n    runtime: driver\n    gateway:\n      \
         endpoint: {endpoint}\n      api_key: test-key\ncapabilities:\n  network:\n    \
         allow:\n      - {endpoint}\ninference:\n  transport: http\n  model: test-model\n  \
         driver:\n    artifact: {DRIVER_NAME}\n",
    );
    let path = dir.join(format!("{name}.yaml"));
    fs::write(&path, manifest).unwrap();
    path
}

fn run_manifest(home: &TempDir, manifest: &Path, workdir: &Path, extra: &[&str]) -> Assert {
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.env("HOME", home.path());
    cmd.args([
        "run",
        "--manifest",
        manifest.to_str().unwrap(),
        "--task",
        TASK_TEXT,
        "--workdir",
        workdir.to_str().unwrap(),
    ]);
    cmd.args(extra);
    cmd.assert()
}

fn conversation(home: &TempDir, args: &[&str]) -> Assert {
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.env("HOME", home.path());
    cmd.arg("conversation").args(args).assert()
}

fn record_path_in(home: &TempDir, record: &str, context_id: &str) -> PathBuf {
    home.path()
        .join(".murmur/conversations")
        .join(record)
        .join(context_id)
        .join("conversation.jsonl")
}

/// Every `ses_*` directory under a sessions root, sorted — which for uuid-v7 names is oldest
/// first.
fn sessions(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with("ses_"))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// A `ses_` directory whose uuid-v7 timestamp is `ms`, created now — so its own mtime is fresh
/// however old its id claims to be.
fn plant_session(root: &Path, ms: u64, tail: u64) -> String {
    let name = format!("ses_{ms:012x}{tail:020x}");
    let dir = root.join(&name);
    fs::create_dir_all(dir.join("blobs")).unwrap();
    fs::write(dir.join("trace.jsonl"), "{}\n").unwrap();
    fs::write(dir.join("blobs").join("deadbeef"), b"body").unwrap();
    name
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// Every line of one record, non-empty lines only.
fn record_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("reading {}: {err}", path.display()))
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect()
}

/// The message ids one record holds, in file order. A line with no string `role` is not a
/// message and is skipped, exactly as every runtime reader skips it.
fn record_message_ids(path: &Path) -> Vec<String> {
    record_lines(path)
        .iter()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|value| value.get("role").and_then(Value::as_str).is_some())
        .map(|value| value["id"].as_str().unwrap().to_string())
        .collect()
}

/// Every `retention` event in one session's trace.
fn retention_events(session_dir: &Path) -> Vec<Value> {
    fs::read_to_string(session_dir.join("trace.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event.get("event_type").and_then(Value::as_str) == Some("retention"))
        .collect()
}

fn stdout_of(assert: Assert) -> String {
    String::from_utf8(assert.get_output().stdout.clone()).unwrap()
}

// ── Absent means unlimited ─────────────────────────────────────────────────

/// The invariant the whole slice is judged against: a capsule with a `trace:` block carrying only
/// `capture` and a `context:` block carrying only `record` deletes nothing, writes no header line
/// and writes no `retention` event, however many times it runs. Upgrading changes no existing
/// capsule's behaviour.
#[test]
fn no_retain_block_anywhere_deletes_nothing() {
    let f = Fixture::new(
        responses(4),
        "trace:\n  capture: content\ncontext:\n  record: on\n",
    );

    let mut expected_lines = 0;
    for _ in 0..4 {
        f.run(&["--context", CONTEXT_ID]).success();
        expected_lines += 2; // the task's user message and the assistant reply
        assert_eq!(
            record_lines(&f.record_path(CONTEXT_ID)).len(),
            expected_lines,
            "no line is ever removed and none is ever added beside the messages"
        );
    }

    let names = sessions(&f.sessions_root());
    assert_eq!(
        names.len(),
        4,
        "every session directory is still there: {names:?}"
    );

    for line in record_lines(&f.record_path(CONTEXT_ID)) {
        let value: Value = serde_json::from_str(&line).unwrap();
        assert!(
            value.get("role").and_then(Value::as_str).is_some(),
            "no header line is written for a capsule with no retention policy: {line}"
        );
    }

    for name in &names {
        assert!(
            retention_events(&f.sessions_root().join(name)).is_empty(),
            "{name} recorded a retention event with no policy declared"
        );
    }
    drop(f.project);
}

// ── Max_sessions ───────────────────────────────────────────────────────────

/// Six runs with `max_sessions: 3` leave the three lexically greatest `ses_` ids, the sixth run's
/// own among them, and each removed directory goes whole — no orphaned `trace.jsonl`, no orphaned
/// `blobs/`. The deletion is recorded in the trace of the run that performed it.
#[test]
fn max_sessions_leaves_exactly_the_newest_three_and_says_so_in_the_trace() {
    let f = Fixture::new(
        responses(6),
        "trace:\n  capture: meta\n  retain:\n    max_sessions: 3\n",
    );

    let mut seen: Vec<String> = Vec::new();
    for _ in 0..6 {
        f.run(&[]).success();
        let names = sessions(&f.sessions_root());
        for name in &names {
            if !seen.contains(name) {
                seen.push(name.clone());
            }
        }
        assert!(names.len() <= 3, "never more than three survive: {names:?}");
    }
    assert_eq!(seen.len(), 6, "six distinct sessions ran: {seen:?}");

    let survivors = sessions(&f.sessions_root());
    let mut newest_three = seen.clone();
    newest_three.sort();
    assert_eq!(survivors, newest_three[3..].to_vec());

    for gone in &newest_three[..3] {
        let dir = f.sessions_root().join(gone);
        assert!(!dir.exists(), "{gone} must go whole");
        assert!(!dir.join("trace.jsonl").exists());
        assert!(!dir.join("blobs").exists());
    }
    assert_eq!(
        f.work_folder_entries(),
        Vec::<String>::new(),
        "six runs under --workdir leave nothing in the work folder"
    );

    // the newest session's own trace names what it removed and why.
    let events = retention_events(&f.sessions_root().join(survivors.last().unwrap()));
    assert_eq!(
        events.len(),
        1,
        "one event for the one (store, reason) pair: {events:?}"
    );
    let event = &events[0];
    assert_eq!(event["store"], "sessions");
    assert_eq!(event["reason"], "max_sessions");
    assert_eq!(event["removed"], 1);
    assert_eq!(event["targets"], json!([newest_three[2]]));
    assert!(
        event["messages_dropped"].is_null(),
        "messages_dropped is written for max_messages only: {event}"
    );
    assert!(event["parent_id"]
        .as_str()
        .is_some_and(|id| id.starts_with("evt_")));

    // …and `mur trace show` renders it where the operator already looks.
    let mut cmd = Command::cargo_bin("mur").unwrap();
    let shown = stdout_of(
        cmd.env("HOME", f.home.path())
            .args([
                "trace",
                "show",
                survivors.last().unwrap(),
                "--workdir",
                f.workdir.path().to_str().unwrap(),
            ])
            .assert()
            .success(),
    );
    assert!(shown.contains("Retention"), "{shown}");
    assert!(
        shown.contains("sessions  max_sessions  removed 1"),
        "{shown}"
    );
    assert!(shown.contains(&newest_three[2]), "{shown}");
    drop(f.project);
}

// ── Max_age reads the id ───────────────────────────────────────────────────

/// The two directories deleted here have the *freshest* mtimes in the fixture — they are created
/// last, moments before the run — and their ids encode two hours ago. Deleting them anyway is
/// proof the decision came from the id and not from the filesystem.
#[test]
fn max_age_prunes_by_the_session_id_and_never_by_the_mtime() {
    let f = Fixture::new(
        responses(1),
        "trace:\n  capture: meta\n  retain:\n    max_age: 15m\n",
    );
    fs::create_dir_all(f.sessions_root()).unwrap();
    let now = now_ms();
    let recent = f.plant(now - 60_000, 3);
    let old_a = f.plant(now - 7_200_000, 1);
    let old_b = f.plant(now - 7_100_000, 2);

    f.run(&[]).success();

    let survivors = sessions(&f.sessions_root());
    assert!(!survivors.contains(&old_a), "{survivors:?}");
    assert!(!survivors.contains(&old_b), "{survivors:?}");
    assert!(survivors.contains(&recent), "{survivors:?}");
    assert_eq!(
        survivors.len(),
        2,
        "the recent fixture and this run: {survivors:?}"
    );

    let this_run = survivors.iter().find(|name| *name != &recent).unwrap();
    let events = retention_events(&f.sessions_root().join(this_run));
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["reason"], "max_age");
    assert_eq!(events[0]["removed"], 2);
    drop(f.project);
}

// ── Both keys ANDed ────────────────────────────────────────────────────────

/// A survivor has to be inside both limits: an old-id directory never survives on rank, and a
/// recent-id directory outside the count does not survive on age.
#[test]
fn both_trace_keys_keep_only_sessions_inside_both() {
    let f = Fixture::new(
        responses(1),
        "trace:\n  capture: meta\n  retain:\n    max_sessions: 2\n    max_age: 15m\n",
    );
    fs::create_dir_all(f.sessions_root()).unwrap();
    let now = now_ms();
    let old = [f.plant(now - 7_200_000, 1), f.plant(now - 7_100_000, 2)];
    let recent = [
        f.plant(now - 300_000, 3),
        f.plant(now - 200_000, 4),
        f.plant(now - 100_000, 5),
    ];

    f.run(&[]).success();

    let survivors = sessions(&f.sessions_root());
    assert_eq!(survivors.len(), 2, "{survivors:?}");
    assert!(
        survivors.contains(&recent[2]),
        "the newest fixture is inside both limits: {survivors:?}"
    );
    for name in old.iter().chain(&recent[..2]) {
        assert!(!survivors.contains(name), "{name} survived: {survivors:?}");
    }

    let this_run = survivors.iter().find(|name| *name != &recent[2]).unwrap();
    let events = retention_events(&f.sessions_root().join(this_run));
    let mut by_reason: Vec<(String, u64)> = events
        .iter()
        .map(|event| {
            (
                event["reason"].as_str().unwrap().to_string(),
                event["removed"].as_u64().unwrap(),
            )
        })
        .collect();
    by_reason.sort();
    assert_eq!(
        by_reason,
        vec![("max_age".to_string(), 2), ("max_sessions".to_string(), 2)],
        "one event per (store, reason) pair that removed anything: {events:?}"
    );
    drop(f.project);
}

// ── The current session is never a candidate ───────────────────────────────

/// `max_sessions: 1` and `max_age: 1s` against a run that takes longer than a second. The
/// running session's own directory and `trace.jsonl` are still there when it exits — the hard
/// floor refuses to consider any id at or after the current session's own.
#[test]
fn the_running_session_survives_a_policy_that_would_otherwise_delete_it() {
    let f = Fixture::with_delay(
        responses(1),
        "trace:\n  capture: meta\n  retain:\n    max_sessions: 1\n    max_age: 1s\n",
        Duration::from_millis(1500),
    );
    fs::create_dir_all(f.sessions_root()).unwrap();
    let older = f.plant(now_ms() - 5_000, 1);

    let started = std::time::Instant::now();
    f.run(&[]).success();
    assert!(
        started.elapsed() > Duration::from_secs(1),
        "the run has to outlast the age window for this to prove anything"
    );

    let survivors = sessions(&f.sessions_root());
    assert_eq!(survivors.len(), 1, "{survivors:?}");
    assert_ne!(survivors[0], older);
    assert!(f
        .sessions_root()
        .join(&survivors[0])
        .join("trace.jsonl")
        .exists());
    drop(f.project);
}

// ── Max_messages ───────────────────────────────────────────────────────────

/// `max_messages` truncates the record this launch opens. The first run adopts the record with a
/// header; from the second run on, the policy applies — leaving the newest N messages with the
/// ids they have always carried, and recording the drop in both the header and the trace.
#[test]
fn max_messages_truncates_the_front_and_keeps_every_surviving_id() {
    let f = Fixture::new(
        responses(4),
        "context:\n  record: on\n  retain:\n    max_messages: 3\n",
    );
    let path = f.record_path(CONTEXT_ID);

    for _ in 0..3 {
        f.run(&["--context", CONTEXT_ID]).success();
    }
    let before = record_message_ids(&path);
    f.run(&["--context", CONTEXT_ID]).success();
    let after = record_message_ids(&path);

    assert_eq!(
        after.len(),
        3 + 2,
        "three kept at the launch's truncation, plus this run's two messages: {after:?}"
    );
    assert_eq!(
        &after[..3],
        &before[before.len() - 3..],
        "the newest three survived with the exact ids they carried"
    );

    let dropped_now = (before.len() - 3) as u64;
    let lines = record_lines(&path);
    let header: Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(header["type"], "murmur.record");
    assert_eq!(header["capsule"], CAPSULE_NAME);
    // Cumulative over the record's life: run three dropped one message and run four dropped two.
    assert_eq!(header["truncated"]["dropped"], 3);
    assert_eq!(
        header["truncated"]["oldest_surviving_id"],
        before[dropped_now as usize]
    );
    assert_eq!(
        header["truncated"]["last_dropped_id"],
        before[dropped_now as usize - 1]
    );
    for line in &lines[1..] {
        let value: Value = serde_json::from_str(line).unwrap();
        assert!(
            value.get("role").and_then(Value::as_str).is_some(),
            "{line}"
        );
    }

    let newest = sessions(&f.sessions_root()).pop().unwrap();
    let events = retention_events(&f.sessions_root().join(&newest));
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["store"], "records");
    assert_eq!(events[0]["reason"], "max_messages");
    assert_eq!(events[0]["removed"], 1);
    assert_eq!(events[0]["targets"], json!([CONTEXT_ID]));
    assert_eq!(
        events[0]["messages_dropped"], dropped_now,
        "the event reports what this launch dropped, not the record's lifetime total"
    );

    // a dropped id reads as truncated, not as missing.
    let dropped = &before[0];
    let out = stdout_of(conversation(&f.home, &["ls", "--message", dropped]).success());
    assert!(out.starts_with("truncated:"), "{out}");
    assert!(out.contains(dropped), "{out}");
    assert!(
        out.contains(&before[dropped_now as usize]),
        "the oldest surviving id: {out}"
    );

    // …and a surviving id reads as present.
    let survivor = &after[0];
    let out = stdout_of(conversation(&f.home, &["ls", "--message", survivor]).success());
    assert!(out.starts_with("present:"), "{out}");

    // …and an id nothing ever minted reads as unknown.
    let out = stdout_of(
        conversation(
            &f.home,
            &["ls", "--message", "msg_ffffffffffffffffffffffffffffffff"],
        )
        .success(),
    );
    assert!(out.starts_with("unknown:"), "{out}");
    drop(f.project);
}

// ── Context.retain.max_age ─────────────────────────────────────────────────

/// Age for a record is its last write. A context this capsule owns and has not written to inside
/// the window is removed whole; the context the launch is using is never removed.
#[test]
fn context_retain_max_age_drops_a_record_untouched_for_the_window() {
    let f = Fixture::new(
        responses(2),
        "context:\n  record: on\n  retain:\n    max_age: 1s\n",
    );

    f.run(&["--context", "ctx_abandoned"]).success();
    assert!(f.record_path("ctx_abandoned").exists());
    std::thread::sleep(Duration::from_millis(1500));

    f.run(&["--context", "ctx_live"]).success();

    assert!(
        !f.record_path("ctx_abandoned").exists(),
        "an over-age context directory is removed whole"
    );
    assert!(
        f.record_path("ctx_live").exists(),
        "the context this launch is using is never removed"
    );

    let newest = sessions(&f.sessions_root()).pop().unwrap();
    let events = retention_events(&f.sessions_root().join(&newest));
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["store"], "records");
    assert_eq!(events[0]["reason"], "max_age");
    assert_eq!(events[0]["targets"], json!(["ctx_abandoned"]));
    drop(f.project);
}

// ── Ownership ──────────────────────────────────────────────────────────────

/// Two capsules pointed at one `record_store`, one with a policy. The one without a policy never
/// has its history pruned by the other, because automatic pruning only touches a record whose
/// header names the capsule doing the pruning — and a capsule with no policy writes no header at
/// all, which leaves its record unowned and out of reach.
#[test]
fn two_capsules_sharing_a_record_store_prune_only_their_own() {
    let f = Fixture::new(responses(3), "");
    let store = "shared-store";
    let policed = write_manifest(
        f.project.path(),
        "policed",
        &f._server.endpoint,
        &format!("context:\n  record_store: {store}\n  retain:\n    max_age: 1s\n"),
    );
    let quiet = write_manifest(
        f.project.path(),
        "quiet",
        &f._server.endpoint,
        &format!("context:\n  record_store: {store}\n"),
    );

    run_manifest(
        &f.home,
        &quiet,
        f.workdir.path(),
        &["--context", "ctx_quiet"],
    )
    .success();
    run_manifest(
        &f.home,
        &policed,
        f.workdir.path(),
        &["--context", "ctx_policed"],
    )
    .success();
    std::thread::sleep(Duration::from_millis(1500));
    run_manifest(
        &f.home,
        &policed,
        f.workdir.path(),
        &["--context", "ctx_live"],
    )
    .success();

    assert!(
        record_path_in(&f.home, store, "ctx_quiet").exists(),
        "a record the pruning capsule does not own is never touched"
    );
    assert!(
        !record_path_in(&f.home, store, "ctx_policed").exists(),
        "its own over-age record goes"
    );
    drop(f.project);
}

/// A record carrying no header is unowned, so automatic pruning skips it however old it is. The
/// capsule that owns it adopts it on the launch that opens it — every pre-existing line surviving
/// byte for byte — and `max_messages` applies to it from that same launch.
#[test]
fn an_unowned_record_is_skipped_until_it_is_adopted() {
    let f = Fixture::new(
        responses(2),
        "context:\n  record: on\n  retain:\n    max_age: 1s\n    max_messages: 2\n",
    );

    // A record with no header: message lines only.
    let abandoned = f.record_path("ctx_unowned");
    fs::create_dir_all(abandoned.parent().unwrap()).unwrap();
    let planted: Vec<String> = (1..=3)
        .map(|n| {
            json!({"role": "user", "content": [{"type": "text", "text": format!("old {n}")}],
                   "id": format!("msg_{n:032}")})
            .to_string()
        })
        .collect();
    let headerless = format!("{}\n", planted.join("\n"));
    fs::write(&abandoned, &headerless).unwrap();
    std::thread::sleep(Duration::from_millis(1500));

    f.run(&["--context", CONTEXT_ID]).success();

    assert!(
        abandoned.exists(),
        "an unowned record is never pruned automatically, however old"
    );
    assert_eq!(
        fs::read_to_string(&abandoned).unwrap(),
        headerless,
        "a record no launch opened is untouched, and still headerless"
    );

    // The record this launch wrote is the one it adopted.
    let mine = f.record_path(CONTEXT_ID);
    let header: Value = serde_json::from_str(&record_lines(&mine)[0]).unwrap();
    assert_eq!(header["capsule"], CAPSULE_NAME);

    // Opened by the capsule that owns it: adopted, and truncated to `max_messages` in the same
    // rewrite, with this launch's own two messages appended after.
    f.run(&["--context", "ctx_unowned"]).success();

    let lines = record_lines(&abandoned);
    let header: Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(header["capsule"], CAPSULE_NAME);
    assert_eq!(header["truncated"]["dropped"], 1);
    let ids = record_message_ids(&abandoned);
    assert_eq!(ids.len(), 4, "two kept plus this launch's two: {ids:?}");
    assert_eq!(
        &ids[..2],
        &[format!("msg_{:032}", 2), format!("msg_{:032}", 3)],
        "the newest two planted messages survived with their own ids"
    );

    // `mur conversation rm` is what reaches a record whose capsule has been retired.
    conversation(&f.home, &["rm", "ctx_unowned"]).success();
    assert!(!abandoned.exists());
    drop(f.project);
}

// ── The commands ───────────────────────────────────────────────────────────

/// `ls` lists every record and context with its counts, and `--json` prints the same values.
#[test]
fn conversation_ls_reports_counts_size_and_last_touched() {
    let f = Fixture::new(responses(2), "");
    f.run(&["--context", "ctx_one"]).success();
    f.run(&["--context", "ctx_two"]).success();

    let out = stdout_of(conversation(&f.home, &["ls"]).success());
    assert!(out.contains("RECORD"), "{out}");
    assert!(out.contains(CAPSULE_NAME), "{out}");
    assert!(out.contains("ctx_one") && out.contains("ctx_two"), "{out}");

    let rows: Value = serde_json::from_str(&stdout_of(
        conversation(&f.home, &["ls", "--json"]).success(),
    ))
    .unwrap();
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    for row in rows {
        assert_eq!(row["record"], CAPSULE_NAME);
        assert_eq!(row["messages"], 2);
        assert!(row["bytes"].as_u64().unwrap() > 0);
        assert!(row["last_touched_ms"].as_u64().unwrap() > 0);
        assert!(
            row["truncated"].is_null(),
            "nothing has been dropped: {row}"
        );
        // No policy is declared, so nothing claimed this record.
        assert!(row["capsule"].is_null(), "{row}");
    }

    // `--record` narrows to one store.
    let rows: Value = serde_json::from_str(&stdout_of(
        conversation(&f.home, &["ls", "--record", "nothing-here", "--json"]).success(),
    ))
    .unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 0);
    drop(f.project);
}

/// `truncate --keep N` leaves exactly N messages plus a header recording the drop, and reports
/// what it dropped. `rm` removes the context directory whole and reports what it held.
#[test]
fn conversation_truncate_and_rm_do_what_they_say() {
    let f = Fixture::new(responses(2), "");
    f.run(&["--context", CONTEXT_ID]).success();
    f.run(&["--context", CONTEXT_ID]).success();
    let path = f.record_path(CONTEXT_ID);
    let before = record_message_ids(&path);
    assert_eq!(before.len(), 4);

    let out = stdout_of(conversation(&f.home, &["truncate", CONTEXT_ID, "--keep", "2"]).success());
    assert!(out.contains("dropped 2 messages"), "{out}");

    let lines = record_lines(&path);
    assert_eq!(lines.len(), 3, "a header plus two messages: {lines:?}");
    let header: Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(header["type"], "murmur.record");
    assert_eq!(header["truncated"]["dropped"], 2);
    assert_eq!(record_message_ids(&path), before[2..].to_vec());

    let out = stdout_of(conversation(&f.home, &["rm", CONTEXT_ID]).success());
    assert!(out.contains("2 messages"), "{out}");
    assert!(!path.parent().unwrap().exists());
    drop(f.project);
}

/// The refusals: a context id under two stores names both, an absent one names what was looked
/// for and where, and `--keep 0` says that truncating to nothing is `rm`.
#[test]
fn the_commands_refuse_ambiguity_and_absence_by_name() {
    let f = Fixture::new(responses(2), "");
    let a = write_manifest(
        f.project.path(),
        "store-a",
        &f._server.endpoint,
        "context:\n  record_store: store-a\n",
    );
    let b = write_manifest(
        f.project.path(),
        "store-b",
        &f._server.endpoint,
        "context:\n  record_store: store-b\n",
    );
    run_manifest(&f.home, &a, f.workdir.path(), &["--context", CONTEXT_ID]).success();
    run_manifest(&f.home, &b, f.workdir.path(), &["--context", CONTEXT_ID]).success();

    let err = conversation(&f.home, &["rm", CONTEXT_ID]).failure();
    let stderr = String::from_utf8(err.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("E-CNV-002"), "{stderr}");
    assert!(
        stderr.contains("store-a") && stderr.contains("store-b"),
        "{stderr}"
    );
    assert!(stderr.contains("--record"), "{stderr}");

    // With `--record` it acts on exactly that store.
    conversation(&f.home, &["rm", CONTEXT_ID, "--record", "store-a"]).success();
    assert!(!record_path_in(&f.home, "store-a", CONTEXT_ID).exists());
    assert!(record_path_in(&f.home, "store-b", CONTEXT_ID).exists());

    let err = conversation(&f.home, &["rm", "ctx_nowhere"]).failure();
    let stderr = String::from_utf8(err.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("E-CNV-001"), "{stderr}");
    assert!(stderr.contains("ctx_nowhere"), "{stderr}");
    assert!(stderr.contains("conversations"), "{stderr}");

    let err = conversation(
        &f.home,
        &["truncate", CONTEXT_ID, "--keep", "0", "--record", "store-b"],
    )
    .failure();
    let stderr = String::from_utf8(err.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("E-CNV-003"), "{stderr}");
    assert!(stderr.contains("conversation rm"), "{stderr}");
    drop(f.project);
}

// ── The commands in a capsule folder ───────────────────────────────────────

/// Three capsule folders over two fabricated record stores, and a folder that is no capsule's.
///
/// `A` is `cap-a`, `B` is `cap-b`, and `C` is `cap-c` writing to `cap-a`'s store. Store `cap-a`
/// holds `ctx_a1` (header naming `cap-a`), `ctx_a2` (no header), `ctx_p` (a harness session
/// only), `ctx_c1` (header naming `cap-c`) and `ctx_same` (no header); store `cap-b` holds
/// `ctx_b1` and `ctx_same`. Every message carries a marker no output may repeat.
struct CapsuleFolders {
    home: TempDir,
    folders: TempDir,
}

const MARKER: &str = "marker-do-not-print";

impl CapsuleFolders {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let folders = tempfile::tempdir().unwrap();
        for (folder, name, context) in [
            ("A", "cap-a", ""),
            ("B", "cap-b", ""),
            ("C", "cap-c", "context:\n  record_store: cap-a\n"),
        ] {
            let dir = folders.path().join(folder);
            fs::create_dir(&dir).unwrap();
            fs::write(
                dir.join("murmur.yaml"),
                format!("name: {name}\nversion: 0.1.0\nartifacts: []\n{context}"),
            )
            .unwrap();
        }
        fs::create_dir(folders.path().join("elsewhere")).unwrap();

        let stores = Self { home, folders };
        for (store, context_id, header) in [
            ("cap-a", "ctx_a1", Some("cap-a")),
            ("cap-a", "ctx_a2", None),
            ("cap-a", "ctx_c1", Some("cap-c")),
            ("cap-a", "ctx_same", None),
            ("cap-b", "ctx_b1", None),
            ("cap-b", "ctx_same", None),
        ] {
            let mut lines = header
                .map(|capsule| {
                    format!(
                        "{}\n",
                        json!({"type": "murmur.record", "capsule": capsule, "created_ms": 1})
                    )
                })
                .unwrap_or_default();
            for (i, role) in ["user", "assistant", "user"].iter().enumerate() {
                let line = json!({
                    "role": role,
                    "content": format!("{MARKER} {store} {context_id} {i}"),
                    "id": format!("msg_{context_id}_{i}"),
                });
                lines.push_str(&format!("{line}\n"));
            }
            let dir = stores.dir(store, context_id);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("conversation.jsonl"), lines).unwrap();
        }
        let harness_only = stores.dir("cap-a", "ctx_p");
        fs::create_dir_all(&harness_only).unwrap();
        fs::write(
            harness_only.join("harness-session.json"),
            json!({"type": "murmur.harness_session", "session_id": MARKER, "harness": "h",
                   "driver": "d", "created_ms": 1, "updated_ms": 2})
            .to_string(),
        )
        .unwrap();
        stores
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.folders.path().join(name)
    }

    fn dir(&self, store: &str, context_id: &str) -> PathBuf {
        self.home
            .path()
            .join(".murmur/conversations")
            .join(store)
            .join(context_id)
    }

    /// `mur conversation <args>` run in `folder`, with `stdin` as its input.
    fn run(&self, folder: &str, args: &[&str], stdin: &str) -> Assert {
        let mut cmd = Command::cargo_bin("mur").unwrap();
        cmd.env("HOME", self.home.path())
            .current_dir(self.folder(folder))
            .arg("conversation")
            .args(args)
            .write_stdin(stdin);
        cmd.assert()
    }

    /// Every file under one record store, by path relative to it, with its bytes.
    fn files(&self, store: &str) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(root: &Path, dir: &Path, into: &mut BTreeMap<PathBuf, Vec<u8>>) {
            let Ok(entries) = fs::read_dir(dir) else {
                return;
            };
            for entry in entries.map(Result::unwrap) {
                let path = entry.path();
                if path.is_dir() {
                    walk(root, &path, into);
                } else {
                    let relative = path.strip_prefix(root).unwrap().to_path_buf();
                    into.insert(relative, fs::read(&path).unwrap());
                }
            }
        }
        let root = self.home.path().join(".murmur/conversations").join(store);
        let mut files = BTreeMap::new();
        walk(&root, &root, &mut files);
        files
    }
}

fn output_text(assert: &Assert) -> (String, String) {
    let output = assert.get_output();
    (
        String::from_utf8(output.stdout.clone()).unwrap(),
        String::from_utf8(output.stderr.clone()).unwrap(),
    )
}

/// `rm --all` removes, from the one store the folder's capsule names, every context that capsule
/// owns: a header naming it, no header, or a harness session alone. A context whose header names
/// another capsule is kept byte for byte, the store directory that still holds it stays, and no
/// other store is touched. Output is counts and names, never a message.
#[test]
fn rm_all_removes_one_capsules_conversations_from_its_one_store() {
    for (folder, removed, kept) in [
        ("A", ["ctx_a1", "ctx_a2", "ctx_p", "ctx_same"], "ctx_c1"),
        ("C", ["ctx_c1", "ctx_a2", "ctx_p", "ctx_same"], "ctx_a1"),
    ] {
        let stores = CapsuleFolders::new();
        let kept_before = fs::read(stores.dir("cap-a", kept).join("conversation.jsonl")).unwrap();
        let cap_b_before = stores.files("cap-b");

        let assert = stores.run(folder, &["rm", "--all", "--yes"], "").success();
        let (stdout, stderr) = output_text(&assert);
        println!("{folder}: mur conversation rm --all --yes\n{stdout}{stderr}");

        for context_id in removed {
            assert!(
                !stores.dir("cap-a", context_id).exists(),
                "{folder}: {context_id} is the capsule's own and goes"
            );
        }
        assert_eq!(
            fs::read(stores.dir("cap-a", kept).join("conversation.jsonl")).unwrap(),
            kept_before,
            "{folder}: another capsule's record is kept as it was"
        );
        assert_eq!(
            stores.files("cap-a").len(),
            1,
            "{folder}: only {kept} is left"
        );
        assert_eq!(
            stores.files("cap-b"),
            cap_b_before,
            "{folder}: another store is untouched"
        );
        assert!(
            stdout.contains("removed 4 conversations"),
            "{folder}: {stdout}"
        );
        assert!(
            stdout.contains("kept 1 conversations"),
            "{folder}: {stdout}"
        );
        assert!(
            !stdout.contains(MARKER) && !stderr.contains(MARKER),
            "{folder}: no message content is printed"
        );
    }
}

/// Each refusal of `rm --all` leaves every file as it was: no capsule named (`E-CNV-005`), the
/// capsule or one named like its store running (`E-CNV-006`), and an answer other than yes
/// (`E-CNV-007`). Once the cause is gone, the same store is emptied.
#[test]
fn rm_all_refuses_without_a_capsule_while_it_runs_and_unconfirmed() {
    enum Then {
        /// The same folder, these arguments and stdin, empty `cap-b` whole.
        EmptiesCapB(&'static [&'static str]),
        /// The same folder, these arguments and stdin, remove `cap-a`'s own contexts.
        EmptiesCapA(&'static [&'static str], &'static str),
        Nothing,
    }
    /// Folder, arguments, stdin, the capsule a live session runs as, the refusal, what follows.
    type Row = (
        &'static str,
        &'static [&'static str],
        &'static str,
        Option<&'static str>,
        &'static str,
        Then,
    );
    let rows: [Row; 6] = [
        (
            "elsewhere",
            &["rm", "--all", "--yes"],
            "",
            None,
            "E-CNV-005",
            Then::EmptiesCapB(&["rm", "--all", "--yes", "--record", "cap-b"]),
        ),
        (
            "A",
            &["rm", "--all"],
            "n\n",
            None,
            "E-CNV-007",
            Then::EmptiesCapA(&["rm", "--all"], "y\n"),
        ),
        ("A", &["rm", "--all"], "", None, "E-CNV-007", Then::Nothing),
        (
            "A",
            &["rm", "--all"],
            "yess\n",
            None,
            "E-CNV-007",
            Then::EmptiesCapA(&["rm", "--all"], "YES\n"),
        ),
        (
            "A",
            &["rm", "--all", "--yes"],
            "",
            Some("cap-a"),
            "E-CNV-006",
            Then::EmptiesCapA(&["rm", "--all", "--yes"], ""),
        ),
        (
            "C",
            &["rm", "--all", "--yes"],
            "",
            Some("cap-a"),
            "E-CNV-006",
            Then::Nothing,
        ),
    ];
    for (folder, args, stdin, running, code, then) in rows {
        let stores = CapsuleFolders::new();
        let before = (stores.files("cap-a"), stores.files("cap-b"));
        let mut live = running.map(|capsule| {
            let child = std::process::Command::new("sleep")
                .arg("300")
                .spawn()
                .expect("sleep should start");
            let token = wait_for_start_token(child.id());
            write_running_record(stores.home.path(), "ses_live", child.id(), &token, capsule);
            child
        });

        let assert = stores.run(folder, args, stdin).failure();
        let (stdout, stderr) = output_text(&assert);
        println!("{folder} {args:?} <<{stdin:?}\n{stdout}{stderr}");
        assert!(
            stderr.contains(&format!("error[{code}]")),
            "{folder} {args:?}: {stderr}"
        );
        assert_eq!(
            (stores.files("cap-a"), stores.files("cap-b")),
            before,
            "{folder} {args:?}: a refusal removes nothing"
        );
        if code == "E-CNV-007" {
            assert!(
                stderr.contains("[y/N]"),
                "the question is on stderr: {stderr}"
            );
            assert!(!stdout.contains("removed"), "{stdout}");
        } else {
            assert_eq!(
                stdout, "",
                "{folder} {args:?}: a refusal prints nothing on stdout"
            );
        }
        if code == "E-CNV-006" {
            assert!(stderr.contains("ses_live"), "{stderr}");
        }

        if let Some(mut child) = live.take() {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        match then {
            Then::EmptiesCapB(args) => {
                stores.run(folder, args, "").success();
                assert!(!stores.dir("cap-b", "ctx_b1").parent().unwrap().exists());
                assert_eq!(stores.files("cap-a"), before.0);
            }
            Then::EmptiesCapA(args, stdin) => {
                stores.run(folder, args, stdin).success();
                assert!(!stores.dir("cap-a", "ctx_a1").exists());
                assert!(!stores.dir("cap-a", "ctx_p").exists());
                assert!(stores.dir("cap-a", "ctx_c1").exists());
                assert_eq!(stores.files("cap-b"), before.1);
            }
            Then::Nothing => {}
        }
    }

    // A session that starts while the question is open is refused after the answer.
    let stores = CapsuleFolders::new();
    let before = stores.files("cap-a");
    let mut mur = std::process::Command::new(assert_cmd::cargo::cargo_bin("mur"))
        .args(["conversation", "rm", "--all"])
        .env("HOME", stores.home.path())
        .current_dir(stores.folder("A"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = mur.stderr.take().unwrap();
    let mut seen = Vec::new();
    while !seen.ends_with(b"[y/N] ") {
        let mut byte = [0];
        stderr.read_exact(&mut byte).unwrap();
        seen.push(byte[0]);
    }
    let mut child = std::process::Command::new("sleep")
        .arg("300")
        .spawn()
        .expect("sleep should start");
    let token = wait_for_start_token(child.id());
    write_running_record(stores.home.path(), "ses_late", child.id(), &token, "cap-a");
    mur.stdin.take().unwrap().write_all(b"y\n").unwrap();
    let mut rest = String::new();
    stderr.read_to_string(&mut rest).unwrap();
    let status = mur.wait().unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(
        !status.success() && rest.contains("error[E-CNV-006]"),
        "{rest}"
    );
    assert_eq!(stores.files("cap-a"), before);
}

/// Inside a capsule folder, `rm <id>` and `truncate <id>` look in that capsule's store only, so an
/// id another store also holds is not ambiguous and one only another store holds is absent;
/// `truncate` adopts a headerless record under the capsule's name, not the store's. `--record`
/// and `--manifest` name another store or capsule.
#[test]
fn rm_and_truncate_in_a_capsule_folder_act_on_its_store() {
    let stores = CapsuleFolders::new();

    stores.run("A", &["rm", "ctx_same"], "").success();
    assert!(!stores.dir("cap-a", "ctx_same").exists());
    assert!(stores.dir("cap-b", "ctx_same").exists());

    for (folder, store, context_id, owner) in [
        ("B", "cap-b", "ctx_same", "cap-b"),
        ("C", "cap-a", "ctx_a2", "cap-c"),
    ] {
        stores
            .run(folder, &["truncate", context_id, "--keep", "1"], "")
            .success();
        let lines = record_lines(&stores.dir(store, context_id).join("conversation.jsonl"));
        assert_eq!(lines.len(), 2, "a header and one message: {lines:?}");
        let header: Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(header["capsule"], owner, "{folder}: {header}");
    }

    let refused = stores.run("A", &["rm", "ctx_b1"], "").failure();
    let (_, stderr) = output_text(&refused);
    assert!(stderr.contains("error[E-CNV-001]"), "{stderr}");
    assert!(stores.dir("cap-b", "ctx_b1").exists());
    stores
        .run("A", &["rm", "ctx_b1", "--record", "cap-b"], "")
        .success();
    assert!(!stores.dir("cap-b", "ctx_b1").exists());

    let before = stores.files("cap-a");
    stores
        .run("A", &["rm", "ctx_a1", "--yes"], "")
        .failure()
        .code(2);
    assert_eq!(stores.files("cap-a"), before, "--yes is for --all alone");

    let manifest = stores.folder("A");
    stores
        .run(
            "elsewhere",
            &["rm", "ctx_a1", "--manifest", manifest.to_str().unwrap()],
            "",
        )
        .success();
    assert!(!stores.dir("cap-a", "ctx_a1").exists());

    // A ./murmur.yaml that cannot be read or parsed is refused, never passed over for a search
    // of every store.
    let broken = stores.folder("elsewhere").join("murmur.yaml");
    let before = stores.files("cap-a");
    for (code, write) in [("E-MAN-002", true), ("E-IO-001", false)] {
        if write {
            fs::write(&broken, "name: [unclosed\n").unwrap();
        } else {
            fs::remove_file(&broken).unwrap();
            std::os::unix::fs::symlink("nowhere", &broken).unwrap();
        }
        let refused = stores.run("elsewhere", &["rm", "ctx_a2"], "").failure();
        let (_, stderr) = output_text(&refused);
        assert!(stderr.contains(&format!("error[{code}]")), "{stderr}");
        assert_eq!(stores.files("cap-a"), before);
    }
}

/// The start-time token of `pid`, waited for until the kernel publishes it.
fn wait_for_start_token(pid: u32) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(token) = capsule_runtime::running::process_start_token(pid) {
            return token;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "pid {pid} published no start time"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A running record for `pid` naming `capsule`, as a live session writes one.
fn write_running_record(
    home: &Path,
    session_id: &str,
    pid: u32,
    process_start: &str,
    capsule: &str,
) {
    let dir = home.join(".murmur/running");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join(format!("{session_id}.json")),
        serde_json::to_vec_pretty(&json!({
            "session_id": session_id,
            "url": "127.0.0.1:1",
            "pid": pid,
            "process_start": process_start,
            "capsule_name": capsule,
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

// ── A pruned session does not cost the conversation ────────────────────────

/// A session directory is a debugging artefact; the record is the agent's memory. After
/// `max_sessions: 1` has removed the first of two runs, resuming that session is refused with a
/// diagnostic naming it — not a panic, not a silent fresh start — and the record still holds both
/// runs' messages.
#[test]
fn pruning_a_session_does_not_cost_the_conversation_it_ran() {
    let f = Fixture::new(
        responses(2),
        "trace:\n  capture: meta\n  retain:\n    max_sessions: 1\n",
    );

    f.run(&["--context", CONTEXT_ID]).success();
    let first = sessions(&f.sessions_root()).pop().unwrap();
    f.run(&["--context", CONTEXT_ID]).success();

    let survivors = sessions(&f.sessions_root());
    assert_eq!(survivors.len(), 1);
    assert_ne!(survivors[0], first);

    let assert = f.run(&["--resume", &first]).failure();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(
        stderr.contains(&first) || stderr.contains("session"),
        "the refusal has to name what is gone: {stderr}"
    );
    assert!(!stderr.contains("panicked"), "{stderr}");

    assert_eq!(
        record_message_ids(&f.record_path(CONTEXT_ID)).len(),
        4,
        "both runs' messages are still in the record"
    );
    drop(f.project);
}

// ── trace.records ──────────────────────────────────────────────────────────

/// The one session a fixture ran, by its records directory.
fn only_session(f: &Fixture) -> PathBuf {
    let names = sessions(&f.sessions_root());
    assert_eq!(names.len(), 1, "{names:?}");
    f.sessions_root().join(&names[0])
}

/// Every event of one session's trace, in file order.
fn trace_events(records: &Path) -> Vec<Value> {
    fs::read_to_string(records.join("trace.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The first event of `event_type` in a session's trace.
fn event_of<'a>(events: &'a [Value], event_type: &str) -> &'a Value {
    events
        .iter()
        .find(|event| event["event_type"] == event_type)
        .unwrap_or_else(|| panic!("no {event_type} event"))
}

/// The keys of one event object, sorted.
fn keys_of(event: &Value) -> Vec<String> {
    let mut keys: Vec<String> = event.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    keys
}

fn trace_show(f: &Fixture, records: &Path) -> String {
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.env("HOME", f.home.path());
    stdout_of(
        cmd.args([
            "trace",
            "show",
            records.join("trace.jsonl").to_str().unwrap(),
        ])
        .assert()
        .success(),
    )
}

/// The record is chained line by line, sealed, and `mur trace verify --json` reports it verified.
fn assert_sealed_and_verified(f: &Fixture, records: &Path) {
    let trace = fs::read_to_string(records.join("trace.jsonl")).unwrap();
    let mut prev = "genesis".to_string();
    for line in trace.lines() {
        assert!(
            line.ends_with(&format!(",\"prev_hash\":\"{prev}\"}}")),
            "the line does not end with prev_hash {prev}: {line}"
        );
        prev = capsule_runtime::record_seal::line_hash(line.as_bytes());
    }
    assert!(records.join("trace.jsonl.seal").is_file());
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.env("HOME", f.home.path());
    let report: Value = serde_json::from_str(&stdout_of(
        cmd.args(["trace", "verify", records.to_str().unwrap(), "--json"])
            .assert()
            .success(),
    ))
    .unwrap();
    assert_eq!(report["verdict"], "verified", "{report}");
}

/// The raw text of `session_start.effective_grants`'s value in a full record: the bytes from the
/// key to the key that follows it, which a full line always writes next.
fn effective_grants_text(records: &Path) -> String {
    let trace = fs::read_to_string(records.join("trace.jsonl")).unwrap();
    let line = trace.lines().next().unwrap();
    let key = "\"effective_grants\":";
    let start = line.find(key).expect("a full record has effective_grants") + key.len();
    let end = start
        + line[start..]
            .find(",\"system_prompt_source\":")
            .expect("system_prompt_source follows effective_grants");
    let text = &line[start..end];
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap(),
        serde_json::from_str::<Value>(line).unwrap()["effective_grants"]
    );
    text.to_string()
}

/// An unknown `trace.records` value is refused at parse time naming the field; a typo of the key
/// is an unknown key like any other.
#[test]
fn trace_records_refuses_an_unknown_value_and_warns_on_a_typo() {
    let f = Fixture::new(responses(1), "trace:\n  records: heavy\n");
    let assert = f.run(&[]).failure();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("E-MAN-003"), "{stderr}");
    assert!(stderr.contains("trace.records"), "{stderr}");
    assert!(stderr.contains("heavy"), "{stderr}");
    assert!(sessions(&f.sessions_root()).is_empty());

    let f = Fixture::new(responses(1), "trace: {recrods: light}\n");
    let assert = f.run(&[]).success();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("W-SEC-019"), "{stderr}");
}

/// No `trace.records` and `trace.records: full` write the same record: the whole grant set, no
/// light keys, `home/` and `tmp/` kept, and no `records:` line in `mur trace show`.
#[test]
fn trace_records_default_and_full_write_what_main_writes() {
    let mut key_sets = Vec::new();
    for blocks in ["", "trace:\n  records: full\n"] {
        let f = Fixture::new(responses(1), blocks);
        f.run(&[]).success();
        let records = only_session(&f);
        let events = trace_events(&records);
        let start = event_of(&events, "session_start");
        assert!(start["effective_grants"].is_object(), "{blocks:?}: {start}");
        for absent in ["effective_grants_sha256", "trace_records", "unconfined"] {
            assert!(
                start.get(absent).is_none(),
                "{blocks:?}: {absent} in {start}"
            );
        }
        key_sets.push(keys_of(start));
        assert!(records.join("home").is_dir(), "{blocks:?}");
        assert!(records.join("tmp").is_dir(), "{blocks:?}");
        let shown = trace_show(&f, &records);
        assert!(
            !shown.lines().any(|line| line.starts_with("records:")),
            "{blocks:?}: {shown}"
        );
        assert_sealed_and_verified(&f, &records);
        drop(f.project);
    }
    assert_eq!(key_sets[0], key_sets[1]);
}

/// `trace.records: light` keeps the grant set as its digest, says so in the chained and sealed
/// `session_start`, removes the empty `home/` and `tmp/`, and leaves every other event as a full
/// session of the same capsule writes it.
#[test]
fn trace_records_light_keeps_a_digest_and_says_so() {
    let full = Fixture::new(responses(1), "trace:\n  records: full\n");
    full.run(&[]).success();
    let full_records = only_session(&full);
    let full_events = trace_events(&full_records);

    let light = Fixture::new(responses(1), "trace:\n  records: light\n");
    light.run(&[]).success();
    let records = only_session(&light);
    let events = trace_events(&records);
    let start = event_of(&events, "session_start");

    assert_eq!(start["trace_records"], "light", "{start}");
    assert!(start.get("effective_grants").is_none(), "{start}");
    let digest = start["effective_grants_sha256"].as_str().unwrap();
    assert_eq!(digest.len(), 64, "{digest}");
    assert!(
        digest
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
        "{digest}"
    );
    let full_start = event_of(&full_events, "session_start");
    for mirror in [
        "containment_declared",
        "containment_achieved",
        "workdir_exec",
        "userns_grant",
    ] {
        assert!(start.get(mirror).is_some(), "{mirror}: {start}");
        assert_eq!(start[mirror], full_start[mirror], "{mirror}");
    }
    for event_type in ["task_start", "inference", "task_end", "session_end"] {
        assert_eq!(
            keys_of(event_of(&events, event_type)),
            keys_of(event_of(&full_events, event_type)),
            "{event_type}"
        );
    }
    assert!(records.join("out/result.txt").is_file());
    assert!(!records.join("home").exists());
    assert!(!records.join("tmp").exists());

    let shown = trace_show(&light, &records);
    let line = shown
        .lines()
        .find(|line| line.starts_with("records:"))
        .unwrap_or_else(|| panic!("no records: line: {shown}"));
    assert!(line.contains("light"), "{line}");
    assert!(line.contains(&digest[..12]), "{line}");

    assert_sealed_and_verified(&light, &records);
    assert_sealed_and_verified(&full, &full_records);
    drop(full.project);
    drop(light.project);
}

/// Apparent and allocated bytes and entry counts beneath one records directory.
#[derive(Debug, Default)]
struct RecordsSize {
    apparent: u64,
    allocated: u64,
    files: u64,
    dirs: u64,
    /// Every entry's path relative to the records directory, directories with a trailing `/`.
    entries: Vec<String>,
}

fn records_size(dir: &Path) -> RecordsSize {
    use std::os::unix::fs::MetadataExt;
    let mut size = RecordsSize::default();
    let root = dir;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let meta = fs::symlink_metadata(entry.path()).unwrap();
            size.allocated += meta.blocks() * 512;
            let rel = entry
                .path()
                .strip_prefix(root)
                .unwrap()
                .display()
                .to_string();
            if meta.is_dir() {
                size.entries.push(format!("{rel}/"));
                size.dirs += 1;
                stack.push(entry.path());
            } else {
                size.entries.push(rel);
                size.files += 1;
                if meta.is_file() {
                    size.apparent += meta.len();
                }
            }
        }
    }
    size.entries.sort();
    size
}

/// `du`'s own account of a records directory, for the evidence; `du` absent prints that instead.
fn du_line(dir: &Path) -> String {
    ["-sb", "-sB1"]
        .iter()
        .map(|flag| {
            std::process::Command::new("du")
                .arg(flag)
                .arg(dir)
                .output()
                .map(|out| format!("du {flag}: {}", String::from_utf8_lossy(&out.stdout).trim()))
                .unwrap_or_else(|error| format!("du {flag}: unavailable ({error})"))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// On a one-turn capsule, a light record is smaller than the default one by about the grant
/// set's text, has two fewer directories (`home/`, `tmp/`) and the same files.
///
/// The light line adds `effective_grants_sha256` and `trace_records` (117 bytes with their
/// commas) where the full one has `"effective_grants":` and its value, and the two runs'
/// durations may differ in digit count, so the margin is 200 bytes.
#[test]
fn trace_records_light_is_smaller_on_a_one_turn_capsule() {
    let default = Fixture::new(responses(1), "");
    default.run(&[]).success();
    let default_records = only_session(&default);
    let grants_len = effective_grants_text(&default_records).len() as u64;

    let light = Fixture::new(responses(1), "trace:\n  records: light\n");
    light.run(&[]).success();
    let light_records = only_session(&light);

    let full = records_size(&default_records);
    let small = records_size(&light_records);
    eprintln!(
        "records-size default: apparent={} allocated={} files={} dirs={} ({})",
        full.apparent,
        full.allocated,
        full.files,
        full.dirs,
        du_line(&default_records)
    );
    eprintln!(
        "records-size light:   apparent={} allocated={} files={} dirs={} ({})",
        small.apparent,
        small.allocated,
        small.files,
        small.dirs,
        du_line(&light_records)
    );
    eprintln!("records-size default entries: {}", full.entries.join(" "));
    eprintln!("records-size light entries:   {}", small.entries.join(" "));
    eprintln!("records-size effective_grants value: {grants_len} bytes");
    assert!(
        small.apparent + grants_len.saturating_sub(200) <= full.apparent,
        "light {small:?} vs default {full:?}, grant text {grants_len}"
    );
    assert_eq!(
        small.dirs + 2,
        full.dirs,
        "light {small:?} vs default {full:?}"
    );
    assert_eq!(
        small.files, full.files,
        "light {small:?} vs default {full:?}"
    );
    drop(default.project);
    drop(light.project);
}

// ── trace.records: on_failure ──────────────────────────────────────────────

const ON_FAILURE: &str = "trace:\n  records: on_failure\n";

/// A body the fixture Anthropic driver reads as a provider error that is not transient, so the
/// turn fails at once with no retry, even though the scripted server answers HTTP 200.
const FAILING_BODY: &str =
    r#"{"type":"error","error":{"type":"invalid_request_error","message":"scripted failure"}}"#;

fn stderr_of(assert: &Assert) -> String {
    String::from_utf8(assert.get_output().stderr.clone()).unwrap()
}

/// The `session: <id>` line of a plain `mur run`'s stdout.
fn session_id_of(stdout: &str) -> String {
    stdout
        .lines()
        .find_map(|line| line.strip_prefix("session: "))
        .unwrap_or_else(|| panic!("no session: line in {stdout}"))
        .trim()
        .to_string()
}

/// `ses_*` entries under `~/.murmur/sessions/`, where a session's runtime directory is.
fn runtime_sessions(f: &Fixture) -> Vec<String> {
    sessions(&f.home.path().join(".murmur/sessions"))
}

/// A manifest beside `f`'s, of the same capsule against the same server, under `blocks`: run with
/// `f`'s home and `--workdir`, its session lands in the same records group, so its record differs
/// from one of `f`'s own manifest by what `blocks` changes and nothing else.
fn sibling_manifest(f: &Fixture, dir: &str, blocks: &str) -> PathBuf {
    let dir = f.project.path().join(dir);
    fs::create_dir_all(&dir).unwrap();
    write_manifest(&dir, CAPSULE_NAME, &f._server.endpoint, blocks)
}

/// A manifest that asks for a record read after the session ends is refused at parse, before
/// anything is staged, naming `on_failure` and the setting that conflicts with it.
#[test]
fn trace_records_on_failure_refuses_observability_eval() {
    let f = Fixture::new(
        responses(1),
        "trace:\n  records: on_failure\nobservability:\n  eval:\n    scorers:\n      \
         - type: exit_ok\n        name: ok\n",
    );
    let assert = f.run(&[]).failure();
    let stderr = stderr_of(&assert);
    for expected in [
        "E-MAN-003",
        "trace.records",
        "on_failure",
        "observability.eval",
    ] {
        assert!(stderr.contains(expected), "{expected}: {stderr}");
    }
    assert!(sessions(&f.sessions_root()).is_empty());
    assert!(runtime_sessions(&f).is_empty());
    drop(f.project);
}

/// The records root, `$HOME/.murmur/records`, of a test's scratch home.
fn records_root(home: &Path) -> PathBuf {
    home.join(".murmur/records")
}

/// Files and directories strictly beneath `home`'s records root, counted without following a
/// link. The root itself must exist.
fn below_records_root(home: &Path) -> (u64, u64) {
    let root = records_root(home);
    assert!(root.is_dir(), "{} stays", root.display());
    let size = records_size(&root);
    (size.files, size.dirs)
}

/// Every directory from `records`, a session's records directory, up to and including the
/// records root, is a directory and not a link.
fn assert_chain_kept(home: &Path, records: &Path) {
    let root = records_root(home);
    assert!(records.starts_with(&root), "{}", records.display());
    let mut level = records.to_path_buf();
    loop {
        let meta =
            fs::symlink_metadata(&level).unwrap_or_else(|err| panic!("{}: {err}", level.display()));
        assert!(meta.is_dir(), "{} is a directory", level.display());
        if level == root {
            break;
        }
        level.pop();
    }
}

/// A run that succeeds under `on_failure` leaves its `--output` file and nothing else: nothing
/// beneath the records root, the `--workdir` folder untouched, and without `--workdir` no created
/// work folder (the folder holding it stays).
#[test]
fn trace_records_on_failure_success_leaves_only_the_output_file() {
    // With --workdir.
    let f = Fixture::new(responses(1), ON_FAILURE);
    fs::write(f.workdir.path().join("operator.txt"), "mine").unwrap();
    let answer = f.project.path().join("answer.txt");
    let assert = f.run(&["--output", answer.to_str().unwrap()]).success();
    let stdout = stdout_of(assert);
    assert!(stdout.contains("status:  ok"), "{stdout}");
    assert_eq!(fs::read_to_string(&answer).unwrap().trim_end(), "reply 0");
    assert!(sessions(&f.sessions_root()).is_empty());
    assert_eq!(
        below_records_root(f.home.path()),
        (0, 0),
        "nothing below the records root"
    );
    assert_eq!(f.work_folder_entries(), ["operator.txt"]);
    assert_eq!(
        fs::read_to_string(f.workdir.path().join("operator.txt")).unwrap(),
        "mine"
    );
    assert!(runtime_sessions(&f).is_empty());
    drop(f.project);

    // `--json` takes its own branch through `mur run`; it removes the record the same way.
    let f = Fixture::new(responses(1), ON_FAILURE);
    let answer = f.project.path().join("answer.txt");
    let assert = f
        .run(&["--json", "--output", answer.to_str().unwrap()])
        .success();
    let ready: Value = serde_json::from_str(stdout_of(assert).lines().next().unwrap()).unwrap();
    assert_eq!(fs::read_to_string(&answer).unwrap().trim_end(), "reply 0");
    assert!(
        !Path::new(ready["records_dir"].as_str().unwrap()).exists(),
        "{ready}"
    );
    assert!(sessions(&f.sessions_root()).is_empty());
    assert_eq!(below_records_root(f.home.path()), (0, 0));
    drop(f.project);

    // Without --workdir: the runtime creates `<manifest-dir>/workdir/<id>` and the run removes it.
    let f = Fixture::new(responses(1), ON_FAILURE);
    let answer = f.project.path().join("answer.txt");
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.env("HOME", f.home.path());
    let assert = cmd
        .args([
            "run",
            "--manifest",
            f.manifest.to_str().unwrap(),
            "--task",
            TASK_TEXT,
            "--output",
            answer.to_str().unwrap(),
        ])
        .assert()
        .success();
    let stdout = stdout_of(assert);
    assert!(stdout.contains("status:  ok"), "{stdout}");
    let id = session_id_of(&stdout);
    let workdirs = f.project.path().join("workdir");
    assert_eq!(fs::read_to_string(&answer).unwrap().trim_end(), "reply 0");
    assert!(
        !workdirs.join(&id).exists(),
        "the created work folder is removed"
    );
    assert!(
        workdirs.is_dir(),
        "the folder holding created work folders stays"
    );
    let group = common::records_group(f.home.path(), &workdirs);
    assert!(sessions(&group).is_empty(), "{:?}", sessions(&group));
    assert!(!group.exists(), "the emptied records group goes");
    assert_eq!(below_records_root(f.home.path()), (0, 0));
    assert!(runtime_sessions(&f).is_empty());
    drop(f.project);
}

/// Five successful `on_failure` launches in one `$HOME` — two sharing a `--workdir`, two with a
/// `--workdir` each, one with none — leave no file and no directory beneath the records root
/// after each launch, while every `--output` holds its answer.
#[test]
fn trace_records_on_failure_success_leaves_nothing_in_the_records_tree() {
    let f = Fixture::new(responses(5), ON_FAILURE);
    let second = tempfile::tempdir().unwrap();
    let third = tempfile::tempdir().unwrap();
    let workdirs: [Option<&Path>; 5] = [
        Some(f.workdir.path()),
        Some(f.workdir.path()),
        Some(second.path()),
        Some(third.path()),
        None,
    ];
    for (launch, workdir) in workdirs.into_iter().enumerate() {
        let answer = f.project.path().join(format!("answer-{launch}.txt"));
        let assert = match workdir {
            Some(workdir) => run_manifest(
                &f.home,
                &f.manifest,
                workdir,
                &["--output", answer.to_str().unwrap()],
            ),
            None => {
                let mut cmd = Command::cargo_bin("mur").unwrap();
                cmd.env("HOME", f.home.path());
                cmd.args([
                    "run",
                    "--manifest",
                    f.manifest.to_str().unwrap(),
                    "--task",
                    TASK_TEXT,
                    "--output",
                    answer.to_str().unwrap(),
                ])
                .assert()
            }
        };
        let stdout = stdout_of(assert.success());
        assert!(stdout.contains("status:  ok"), "launch {launch}: {stdout}");
        assert_eq!(
            fs::read_to_string(&answer).unwrap().trim_end(),
            format!("reply {launch}"),
            "launch {launch}"
        );
        assert_eq!(
            below_records_root(f.home.path()),
            (0, 0),
            "launch {launch}: {:?}",
            records_size(&records_root(f.home.path())).entries
        );
    }
    let created = f.project.path().join("workdir");
    assert!(created.is_dir(), "<manifest-dir>/workdir stays");
    assert!(sessions(&created).is_empty(), "{:?}", sessions(&created));
    drop(f.project);
}

/// Entries of a records directory, with content-addressed blob names folded to one shape: two
/// sessions' request bodies differ by their ids.
fn record_entries(records: &Path) -> Vec<String> {
    let mut entries: Vec<String> = records_size(records)
        .entries
        .into_iter()
        .map(|entry| match entry.strip_prefix("blobs/") {
            Some(name) if !name.is_empty() => "blobs/<sha256>".to_string(),
            _ => entry,
        })
        .collect();
    entries.sort();
    entries
}

/// One failing run of `f`'s home and `--workdir` under `manifest`, returning its records
/// directory and stderr.
fn failing_run(f: &Fixture, manifest: &Path, extra: &[&str]) -> (PathBuf, String) {
    let before = sessions(&f.sessions_root());
    let assert = run_manifest(&f.home, manifest, f.workdir.path(), extra).failure();
    let stderr = stderr_of(&assert);
    let after = sessions(&f.sessions_root());
    let new: Vec<_> = after.iter().filter(|s| !before.contains(s)).collect();
    assert_eq!(new.len(), 1, "{after:?}: {stderr}");
    (f.sessions_root().join(new[0]), stderr)
}

/// One `mur run` of `manifest` with `f`'s home and `--workdir`, in the background, its stdout and
/// stderr going to `<name>.stdout` and `<name>.stderr` in `f`'s project directory.
fn spawn_run(f: &Fixture, manifest: &Path, extra: &[&str], name: &str) -> std::process::Child {
    let file =
        |ext: &str| fs::File::create(f.project.path().join(format!("{name}.{ext}"))).unwrap();
    std::process::Command::new(assert_cmd::cargo::cargo_bin("mur"))
        .env("HOME", f.home.path())
        .args([
            "run",
            "--manifest",
            manifest.to_str().unwrap(),
            "--task",
            TASK_TEXT,
            "--workdir",
            f.workdir.path().to_str().unwrap(),
        ])
        .args(extra)
        .stdout(file("stdout"))
        .stderr(file("stderr"))
        .spawn()
        .unwrap()
}

/// Waits until `f`'s provider has received more than `before` requests: the session has logged
/// its installed tools, which it does before every first model call.
fn await_provider_request(f: &Fixture, before: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    while f._server.requests().len() <= before {
        assert!(
            std::time::Instant::now() < deadline,
            "no provider request within 120 s"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Waits up to 120 s for `child` to exit.
fn await_exit(child: &mut std::process::Child) -> std::process::ExitStatus {
    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "mur run did not exit within 120 s"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// One run of `f`'s home and `--workdir` under `manifest`, sent one `SIGTERM` once its model call
/// is in flight, returning its records directory and stderr. The run exits with an error.
fn sigterm_run(f: &Fixture, manifest: &Path, extra: &[&str], name: &str) -> (PathBuf, String) {
    let before = sessions(&f.sessions_root());
    let requests = f._server.requests().len();
    let mut child = spawn_run(f, manifest, extra, name);
    await_provider_request(f, requests);
    common::signal(child.id(), libc::SIGTERM);
    let status = await_exit(&mut child);
    let stderr = fs::read_to_string(f.project.path().join(format!("{name}.stderr"))).unwrap();
    assert!(!status.success(), "{status}: {stderr}");
    let after = sessions(&f.sessions_root());
    let new: Vec<_> = after.iter().filter(|s| !before.contains(s)).collect();
    assert_eq!(new.len(), 1, "{after:?}: {stderr}");
    (f.sessions_root().join(new[0]), stderr)
}

/// A records directory's `logs/bootstrap.log`, with the session's id read as `<session>`: two
/// sessions' logs differ by their ids.
fn bootstrap_log_of(records: &Path) -> String {
    let session_id = records.file_name().unwrap().to_str().unwrap();
    fs::read_to_string(records.join("logs/bootstrap.log"))
        .unwrap_or_else(|error| panic!("{}: {error}", records.display()))
        .replace(session_id, "<session>")
}

/// How a failure case's runs end.
enum Failure {
    /// Each run fails on its own, with these extra `mur run` arguments.
    OnItsOwn(Vec<&'static str>),
    /// Each run is sent one `SIGTERM` while its model call is in flight.
    Sigterm,
}

/// A run that fails under `on_failure` keeps the record a `full` run of the same failure keeps,
/// plus `session_start.trace_records: "on_failure"`: the same entries, the same events, the same
/// grant set and ending, the same `logs/bootstrap.log`, sealed and verified. No `--output` file
/// is written.
#[test]
fn trace_records_on_failure_failure_keeps_the_full_record() {
    for (case, f, failure, error) in [
        (
            "failing provider body",
            Fixture::new(vec![FAILING_BODY.to_string(); 2], ON_FAILURE),
            Failure::OnItsOwn(vec![]),
            "scripted failure",
        ),
        (
            "deadline",
            Fixture::with_delay(responses(3), ON_FAILURE, Duration::from_secs(5)),
            Failure::OnItsOwn(vec!["--deadline", "1"]),
            "E-RUN-053",
        ),
        (
            "sigterm",
            Fixture::with_delay(responses(3), ON_FAILURE, Duration::from_secs(5)),
            Failure::Sigterm,
            "SIGTERM received",
        ),
    ] {
        let full_manifest = sibling_manifest(&f, "full", "trace:\n  records: full\n");
        if !matches!(&failure, Failure::OnItsOwn(extra) if extra.is_empty()) {
            // A run that succeeds first compiles the driver, so neither deadline run spends its
            // one second compiling and both reach the task before the deadline cancels it, and
            // neither signalled run is still compiling when its signal arrives. It succeeds
            // under on_failure, so it leaves no record behind.
            f.run(&[]).success();
            assert!(sessions(&f.sessions_root()).is_empty(), "{case}");
        }
        let answer = f.project.path().join("answer.txt");
        let mut args: Vec<&str> = vec!["--output", answer.to_str().unwrap()];

        let ((full, full_stderr), (kept, stderr)) = match &failure {
            Failure::OnItsOwn(extra) => {
                args.extend(extra.iter().copied());
                (
                    failing_run(&f, &full_manifest, &args),
                    failing_run(&f, &f.manifest, &args),
                )
            }
            Failure::Sigterm => (
                sigterm_run(&f, &full_manifest, &args, "full"),
                sigterm_run(&f, &f.manifest, &args, "on_failure"),
            ),
        };
        assert!(stderr.contains(error), "{case}: {stderr}");
        assert!(full_stderr.contains(error), "{case}: {full_stderr}");
        assert!(!answer.exists(), "{case}: no --output file on a failure");

        assert_eq!(record_entries(&kept), record_entries(&full), "{case}");
        let events = trace_events(&kept);
        let full_events = trace_events(&full);
        let types = |events: &[Value]| -> Vec<String> {
            events
                .iter()
                .map(|e| e["event_type"].as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(types(&events), types(&full_events), "{case}");
        let start = event_of(&events, "session_start");
        let full_start = event_of(&full_events, "session_start");
        let mut expected = keys_of(full_start);
        expected.push("trace_records".to_string());
        expected.sort();
        assert_eq!(keys_of(start), expected, "{case}");
        assert_eq!(start["trace_records"], "on_failure", "{case}");
        assert!(full_start.get("trace_records").is_none(), "{case}");
        assert_eq!(
            start["effective_grants"], full_start["effective_grants"],
            "{case}"
        );
        assert_eq!(
            event_of(&events, "session_end")["exit_status"],
            event_of(&full_events, "session_end")["exit_status"],
            "{case}"
        );
        assert_ne!(
            event_of(&events, "session_end")["exit_status"],
            "ok",
            "{case}"
        );
        println!(
            "{case}: exit_status {}; entries {:?}; events {:?}",
            event_of(&events, "session_end")["exit_status"],
            record_entries(&kept),
            types(&events)
        );
        let bootstrap = bootstrap_log_of(&kept);
        let full_bootstrap = bootstrap_log_of(&full);
        assert!(
            bootstrap.contains("Installed tools (JSON):"),
            "{case}: {bootstrap}"
        );
        assert_eq!(
            bootstrap.lines().collect::<Vec<_>>(),
            full_bootstrap.lines().collect::<Vec<_>>(),
            "{case}"
        );
        assert_sealed_and_verified(&f, &kept);
        assert_sealed_and_verified(&f, &full);
        assert_chain_kept(f.home.path(), &kept);

        let shown = trace_show(&f, &kept);
        let line = shown
            .lines()
            .find(|line| line.starts_with("records:"))
            .unwrap_or_else(|| panic!("{case}: no records: line: {shown}"));
        assert!(line.ends_with("on_failure"), "{case}: {line}");
        let full_shown = trace_show(&f, &full);
        assert!(
            !full_shown.lines().any(|line| line.starts_with("records:")),
            "{case}: {full_shown}"
        );
        drop(f.project);
    }
}

/// A run killed mid-session never reaches the removal: its record is on disk as written so far,
/// saying `on_failure`, with the whole grant set and no `session_end`. The bootstrap lines it held
/// in memory are lost with it: there is no `logs/bootstrap.log`.
#[test]
fn trace_records_on_failure_killed_keeps_the_record_so_far() {
    let f = Fixture::with_delay(responses(1), ON_FAILURE, Duration::from_secs(30));
    let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("mur"))
        .env("HOME", f.home.path())
        .args([
            "run",
            "--manifest",
            f.manifest.to_str().unwrap(),
            "--task",
            TASK_TEXT,
            "--workdir",
            f.workdir.path().to_str().unwrap(),
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let records = loop {
        let started = sessions(&f.sessions_root()).into_iter().find_map(|name| {
            let dir = f.sessions_root().join(name);
            fs::read_to_string(dir.join("trace.jsonl"))
                .ok()
                .filter(|trace| trace.contains("\"event_type\":\"session_start\""))
                .map(|_| dir)
        });
        if let Some(dir) = started {
            break dir;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no session_start within 60 s"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    // Killed once the model call is in flight, after the session has logged its installed tools.
    await_provider_request(&f, 0);
    common::signal(child.id(), libc::SIGKILL);
    child.wait().unwrap();

    assert!(records.is_dir(), "the killed session keeps its record");
    assert!(
        !records.join("logs/bootstrap.log").exists(),
        "a killed run loses the bootstrap lines it held"
    );
    assert_chain_kept(f.home.path(), &records);
    let events: Vec<Value> = fs::read_to_string(records.join("trace.jsonl"))
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let start = event_of(&events, "session_start");
    assert_eq!(start["trace_records"], "on_failure", "{start}");
    assert!(start["effective_grants"].is_object(), "{start}");
    assert!(
        !events.iter().any(|e| e["event_type"] == "session_end"),
        "{events:?}"
    );
    drop(f.project);
}

/// Under `on_failure` a run that succeeds never has a `logs/bootstrap.log`, at any moment from
/// the creation of its records directory to its exit; under `full` the same run has one, holding
/// the installed tools, while it is still live.
#[test]
fn trace_records_on_failure_success_never_writes_the_bootstrap_log() {
    let f = Fixture::with_delay(responses(2), ON_FAILURE, Duration::from_secs(3));
    let full_manifest = sibling_manifest(&f, "full", "trace:\n  records: full\n");
    for (level, manifest) in [("full", &full_manifest), ("on_failure", &f.manifest)] {
        let root = f.sessions_root();
        let before = sessions(&root);
        let mut child = spawn_run(&f, manifest, &[], level);
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        let mut started = false;
        let mut seen_live: Option<String> = None;
        let status = loop {
            let running = child.try_wait().unwrap();
            for name in sessions(&root).iter().filter(|s| !before.contains(s)) {
                let dir = root.join(name);
                started |= fs::read_to_string(dir.join("trace.jsonl"))
                    .is_ok_and(|trace| trace.contains("\"event_type\":\"session_start\""));
                if running.is_none() {
                    if let Ok(log) = fs::read_to_string(dir.join("logs/bootstrap.log")) {
                        seen_live = Some(log);
                    }
                }
            }
            if let Some(status) = running {
                break status;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{level}: no exit within 120 s"
            );
            std::thread::sleep(Duration::from_millis(25));
        };
        let stderr = fs::read_to_string(f.project.path().join(format!("{level}.stderr"))).unwrap();
        assert!(status.success(), "{level}: {status}: {stderr}");
        assert!(
            started,
            "{level}: session_start was seen while the run was live"
        );
        if level == "full" {
            let log = seen_live.unwrap_or_else(|| panic!("full: no bootstrap.log while live"));
            assert!(log.contains("Installed tools (JSON):"), "full: {log}");
        } else {
            assert_eq!(seen_live, None, "on_failure: bootstrap.log while live");
            assert_eq!(sessions(&root), before, "on_failure: no ses_* remains");
        }
    }
}

/// `full`, `light` and no `trace.records` write `logs/bootstrap.log` in a run that succeeds, with
/// the installed tools in it.
#[test]
fn trace_records_full_and_light_write_the_bootstrap_log() {
    for blocks in [
        "",
        "trace:\n  records: full\n",
        "trace:\n  records: light\n",
    ] {
        let f = Fixture::new(responses(1), blocks);
        f.run(&[]).success();
        let records = only_session(&f);
        let log = bootstrap_log_of(&records);
        assert!(log.contains("Installed tools (JSON):"), "{blocks:?}: {log}");
        drop(f.project);
    }
}

/// A run that completes under `on_failure` but cannot deliver its `--output`, because the folder
/// the file goes in was removed during the run, fails and keeps its record, `logs/bootstrap.log`
/// included, in the plain and the `--json` branch of `mur run` alike.
#[test]
fn trace_records_on_failure_failed_delivery_writes_the_bootstrap_log() {
    for extra in [&[][..], &["--json"][..]] {
        let f = Fixture::with_delay(responses(1), ON_FAILURE, Duration::from_secs(2));
        let out_dir = f.project.path().join("out");
        fs::create_dir(&out_dir).unwrap();
        let answer = out_dir.join("answer.txt");
        let mut args = vec!["--output", answer.to_str().unwrap()];
        args.extend(extra.iter().copied());
        let mut child = spawn_run(&f, &f.manifest, &args, "delivery");
        await_provider_request(&f, 0);
        fs::remove_dir(&out_dir).unwrap();
        let status = await_exit(&mut child);
        let stderr = fs::read_to_string(f.project.path().join("delivery.stderr")).unwrap();
        assert!(!status.success(), "{extra:?}: {status}: {stderr}");
        assert!(stderr.contains("E-IO-003"), "{extra:?}: {stderr}");
        let records = only_session(&f);
        let events = trace_events(&records);
        assert_eq!(event_of(&events, "session_end")["exit_status"], "ok");
        let log = bootstrap_log_of(&records);
        assert!(log.contains("Installed tools (JSON):"), "{extra:?}: {log}");
        drop(f.project);
    }
}

/// Every entry beneath `dir`, relative to it, directories with a trailing `/`; nothing when
/// `dir` is absent.
fn tree_entries(dir: &Path) -> Vec<String> {
    if dir.is_dir() {
        records_size(dir).entries
    } else {
        Vec::new()
    }
}

/// What a second launch of the same capsule with the same `--workdir` adds on disk under each
/// level: the growth of `$HOME/.murmur/records`, and every `$HOME` entry the launch added or
/// removed. `on_failure` adds nothing to the records tree.
#[test]
fn trace_records_bytes_per_launch() {
    let mut growth = Vec::new();
    for level in ["full", "light", "on_failure"] {
        let f = Fixture::new(responses(2), &format!("trace:\n  records: {level}\n"));
        let records_root = f.home.path().join(".murmur/records");
        f.run(&[]).success();
        let before = records_size(&records_root);
        let home_before = tree_entries(f.home.path());
        f.run(&[]).success();
        let after = records_size(&records_root);
        let home_after = tree_entries(f.home.path());

        let apparent = after.apparent as i64 - before.apparent as i64;
        let allocated = after.allocated as i64 - before.allocated as i64;
        let files = after.files as i64 - before.files as i64;
        let dirs = after.dirs as i64 - before.dirs as i64;
        eprintln!(
            "bytes-per-launch {level}: apparent={apparent} allocated={allocated} files={files} \
             dirs={dirs}"
        );
        let added: Vec<_> = home_after
            .iter()
            .filter(|e| !home_before.contains(e))
            .collect();
        let removed: Vec<_> = home_before
            .iter()
            .filter(|e| !home_after.contains(e))
            .collect();
        eprintln!(
            "bytes-per-launch {level} $HOME: added {} entries {added:?}; removed {} entries \
             {removed:?}",
            added.len(),
            removed.len()
        );
        if level == "on_failure" {
            assert_eq!(
                (after.files, after.dirs),
                (0, 0),
                "on_failure leaves nothing beneath the records root: {:?}",
                after.entries
            );
        }
        growth.push((level, apparent, files, dirs));
        drop(f.project);
    }
    let [(_, full, _, _), (_, light, _, _), (_, on_failure, on_failure_files, on_failure_dirs)] =
        growth[..]
    else {
        unreachable!()
    };
    assert!(full > light, "full {full} vs light {light}");
    assert!(
        light > on_failure,
        "light {light} vs on_failure {on_failure}"
    );
    assert_eq!(
        (on_failure, on_failure_files, on_failure_dirs),
        (0, 0, 0),
        "on_failure adds nothing to the records tree"
    );
}

/// A scratch `$HOME` with the fixture driver published, and an `on_failure` capsule manifest per
/// server in a project directory of its own.
struct SharedHome {
    home: TempDir,
    _artifacts: TempDir,
    projects: TempDir,
    workdir: TempDir,
}

impl SharedHome {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let artifacts = tempfile::tempdir().unwrap();
        let driver = common::create_driver_artifact(
            artifacts.path(),
            DRIVER_NAME,
            DRIVER_VERSION,
            &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
        );
        common::publish_local(&home, &driver).success();
        Self {
            home,
            _artifacts: artifacts,
            projects: tempfile::tempdir().unwrap(),
            workdir: tempfile::tempdir().unwrap(),
        }
    }

    /// An `on_failure` manifest against `server` in the project directory `name`.
    fn manifest(&self, name: &str, server: &common::ScriptedServer) -> PathBuf {
        let dir = self.projects.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        write_manifest(&dir, CAPSULE_NAME, &server.endpoint, ON_FAILURE)
    }

    /// `mur run` of `manifest` with the shared `--workdir`, spawned.
    fn spawn(&self, manifest: &Path) -> std::process::Child {
        std::process::Command::new(assert_cmd::cargo::cargo_bin("mur"))
            .env("HOME", self.home.path())
            .args([
                "run",
                "--manifest",
                manifest.to_str().unwrap(),
                "--task",
                TASK_TEXT,
                "--workdir",
                self.workdir.path().to_str().unwrap(),
            ])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn group(&self) -> PathBuf {
        common::records_group(self.home.path(), self.workdir.path())
    }

    /// One succeeding launch of its own manifest and server, so the driver's compiled form is
    /// cached before the launches under test; it leaves nothing beneath the records root.
    fn warm_up(&self) {
        let server = common::ScriptedServer::start(responses(1));
        let manifest = self.manifest("warm-up", &server);
        let out = self.spawn(&manifest).wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(below_records_root(self.home.path()), (0, 0));
    }

    /// The records group holds exactly one entry, the failed session's records directory, whose
    /// trace says `on_failure` and `failed` and verifies; beneath the records root there is that
    /// directory, its contents and the chain above it, and nothing else.
    fn assert_only_the_failed_record(&self, ordering: &str) {
        let group = self.group();
        let entries: Vec<String> = fs::read_dir(&group)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries.len(), 1, "{ordering}: {entries:?}");
        assert!(entries[0].starts_with("ses_"), "{ordering}: {entries:?}");
        let records = group.join(&entries[0]);
        let events = trace_events(&records);
        assert_eq!(
            event_of(&events, "session_start")["trace_records"],
            "on_failure",
            "{ordering}"
        );
        assert_eq!(
            event_of(&events, "session_end")["exit_status"],
            "failed",
            "{ordering}"
        );
        let mut cmd = Command::cargo_bin("mur").unwrap();
        cmd.env("HOME", self.home.path());
        let report: Value = serde_json::from_str(&stdout_of(
            cmd.args(["trace", "verify", records.to_str().unwrap(), "--json"])
                .assert()
                .success(),
        ))
        .unwrap();
        assert_eq!(report["verdict"], "verified", "{ordering}: {report}");

        let root = records_root(self.home.path());
        let session_rel = records.strip_prefix(&root).unwrap();
        for entry in records_size(&root).entries {
            let rel = Path::new(entry.trim_end_matches('/'));
            assert!(
                session_rel.starts_with(rel) || rel.starts_with(session_rel),
                "{ordering}: {entry} is neither the failed record nor above it"
            );
        }
        assert_chain_kept(self.home.path(), &records);
    }
}

/// Two `on_failure` launches of one `--workdir` in one `$HOME`, one failing and one succeeding,
/// leave exactly the failed session's record, whichever ends first: the success's discard and
/// climb stop at the group the failed session holds.
#[test]
fn trace_records_on_failure_concurrent_launches_keep_exactly_the_failed_record() {
    use std::sync::mpsc;

    // (a) The failing session is held at its provider request while the other launch runs to
    // `status: ok`, then released to fail.
    {
        let shared = SharedHome::new();
        shared.warm_up();
        let (arrived_tx, arrived_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = std::sync::Mutex::new(release_rx);
        let failing = common::ScriptedServer::start_answering(2, move |_| {
            let _ = arrived_tx.send(());
            let _ = release_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(120));
            FAILING_BODY.to_string()
        });
        let succeeding = common::ScriptedServer::start(responses(1));
        let failing_manifest = shared.manifest("failing", &failing);
        let succeeding_manifest = shared.manifest("succeeding", &succeeding);

        let child = shared.spawn(&failing_manifest);
        arrived_rx
            .recv_timeout(Duration::from_secs(120))
            .expect("the failing launch reaches its provider");
        let traced = sessions(&shared.group())
            .iter()
            .any(|name| shared.group().join(name).join("trace.jsonl").is_file());
        assert!(traced, "the held session's trace.jsonl exists");

        let out = shared
            .spawn(&succeeding_manifest)
            .wait_with_output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(stdout.contains("status:  ok"), "{stdout}");

        release_tx.send(()).unwrap();
        let _ = release_tx.send(());
        let out = child.wait_with_output().unwrap();
        assert!(!out.status.success(), "the held launch fails");
        shared.assert_only_the_failed_record("held failure");
    }

    // (b) Both launches in flight: neither provider answers until both requests have arrived.
    {
        let shared = SharedHome::new();
        shared.warm_up();
        let gate = common::RequestGate::new(2);
        let failing =
            common::ScriptedServer::start_gated(vec![FAILING_BODY.to_string(); 2], gate.clone());
        let succeeding = common::ScriptedServer::start_gated(responses(1), gate.clone());
        let failing_child = shared.spawn(&shared.manifest("failing", &failing));
        let succeeding_child = shared.spawn(&shared.manifest("succeeding", &succeeding));

        let out = succeeding_child.wait_with_output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(stdout.contains("status:  ok"), "{stdout}");
        let out = failing_child.wait_with_output().unwrap();
        assert!(!out.status.success(), "the failing launch fails");
        assert!(gate.arrived() >= 2, "both launches were in flight together");
        shared.assert_only_the_failed_record("both in flight");
    }
}

// ── trace.timeline ───────────────────────────────────────────────────────────

const TIMELINE: &str = "trace:\n  records: on_failure\n  timeline: true\n";

/// The keys of a timeline line, in wire order.
const TIMELINE_KEYS: [&str; 7] = [
    "session_id",
    "capsule_name",
    "capsule_version",
    "started_ms",
    "task_started_ms",
    "ended_ms",
    "exit_status",
];

/// `$HOME/.murmur/records/timeline.jsonl` of a test's scratch home.
fn timeline_path(home: &Path) -> PathBuf {
    records_root(home).join("timeline.jsonl")
}

/// Every line of the timeline, each checked to be a whole line holding exactly the seven keys in
/// wire order.
fn timeline_lines(home: &Path) -> Vec<Value> {
    let text = fs::read_to_string(timeline_path(home)).unwrap();
    assert!(text.ends_with('\n'), "{text:?}");
    let mut sorted_keys: Vec<String> = TIMELINE_KEYS.iter().map(|k| k.to_string()).collect();
    sorted_keys.sort();
    text.lines()
        .map(|line| {
            let mut last = 0;
            for key in TIMELINE_KEYS {
                let needle = format!("\"{key}\":");
                let at = line[last..]
                    .find(&needle)
                    .unwrap_or_else(|| panic!("{key} missing or out of order in {line}"))
                    + last;
                last = at + needle.len();
            }
            let value: Value = serde_json::from_str(line).unwrap();
            assert_eq!(keys_of(&value), sorted_keys, "{line}");
            value
        })
        .collect()
}

fn ms(line: &Value, key: &str) -> u64 {
    line[key]
        .as_u64()
        .unwrap_or_else(|| panic!("{key} is not a number in {line}"))
}

/// The last event of `event_type` in a session's trace.
fn last_event_of<'a>(events: &'a [Value], event_type: &str) -> Option<&'a Value> {
    events
        .iter()
        .rev()
        .find(|event| event["event_type"] == event_type)
}

/// One failing run of `f`'s home and `--workdir` under `manifest`: its records directory, stdout
/// and stderr.
fn failing_run_with_stdout(f: &Fixture, manifest: &Path) -> (PathBuf, String, String) {
    let before = sessions(&f.sessions_root());
    let assert = run_manifest(&f.home, manifest, f.workdir.path(), &[]).failure();
    let stderr = stderr_of(&assert);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let after = sessions(&f.sessions_root());
    let new: Vec<_> = after.iter().filter(|s| !before.contains(s)).collect();
    assert_eq!(new.len(), 1, "{after:?}: {stderr}");
    (f.sessions_root().join(new[0]), stdout, stderr)
}

/// A successful `on_failure` run under `trace.timeline: true` leaves exactly one file beneath the
/// records root, `timeline.jsonl`, holding one line for it; a second run adds one more line and
/// still no directory.
#[test]
fn trace_timeline_success_leaves_one_line_and_no_session_directory() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new(responses(2), TIMELINE);
    let mut ids = Vec::new();
    for launch in 0..2 {
        let answer = f.project.path().join(format!("answer-{launch}.txt"));
        let assert = f.run(&["--output", answer.to_str().unwrap()]).success();
        let stderr = stderr_of(&assert);
        let stdout = stdout_of(assert);
        assert!(stdout.contains("status:  ok"), "{stdout}");
        assert!(!stderr.contains("W-RUN-021"), "{stderr}");
        assert_eq!(
            fs::read_to_string(&answer).unwrap().trim_end(),
            format!("reply {launch}")
        );
        ids.push(session_id_of(&stdout));

        assert_eq!(
            below_records_root(f.home.path()),
            (1, 0),
            "launch {launch}: {:?}",
            records_size(&records_root(f.home.path())).entries
        );
        assert_eq!(
            records_size(&records_root(f.home.path())).entries,
            ["timeline.jsonl"]
        );
        let lines = timeline_lines(f.home.path());
        assert_eq!(lines.len(), launch + 1, "{lines:?}");
        let line = &lines[launch];
        assert_eq!(line["session_id"], ids[launch], "{line}");
        assert_eq!(line["capsule_name"], CAPSULE_NAME, "{line}");
        assert_eq!(line["capsule_version"], "0.1.0", "{line}");
        assert_eq!(line["exit_status"], "ok", "{line}");
        let (started, task_started, ended) = (
            ms(line, "started_ms"),
            ms(line, "task_started_ms"),
            ms(line, "ended_ms"),
        );
        assert!(started <= task_started && task_started <= ended, "{line}");
        println!(
            "timeline line: {}",
            fs::read_to_string(timeline_path(f.home.path()))
                .unwrap()
                .lines()
                .last()
                .unwrap()
        );
    }
    assert_ne!(ids[0], ids[1]);
    assert!(sessions(&f.sessions_root()).is_empty());
    let mode = fs::metadata(timeline_path(f.home.path()))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    drop(f.project);
}

/// A failed run keeps the record it keeps without `trace.timeline` — the same entries, events and
/// `session_start` keys, sealed and verified — and writes one line carrying its failure status
/// and the trace's own timestamps.
#[test]
fn trace_timeline_failure_keeps_the_record_and_writes_its_status() {
    let f = Fixture::new(vec![FAILING_BODY.to_string(); 4], TIMELINE);
    let plain_manifest = sibling_manifest(&f, "plain", ON_FAILURE);
    let (plain, _, plain_stderr) = failing_run_with_stdout(&f, &plain_manifest);
    assert!(
        !timeline_path(f.home.path()).exists(),
        "a run without trace.timeline writes no line"
    );
    let (kept, stdout, stderr) = failing_run_with_stdout(&f, &f.manifest);
    assert!(stderr.contains("scripted failure"), "{stderr}");
    assert!(plain_stderr.contains("scripted failure"), "{plain_stderr}");
    assert!(stdout.contains("status:  failed"), "{stdout}");
    assert!(!stderr.contains("W-RUN-021"), "{stderr}");

    assert_eq!(record_entries(&kept), record_entries(&plain));
    let events = trace_events(&kept);
    let plain_events = trace_events(&plain);
    let types = |events: &[Value]| -> Vec<String> {
        events
            .iter()
            .map(|e| e["event_type"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(types(&events), types(&plain_events));
    let start = event_of(&events, "session_start");
    assert_eq!(
        keys_of(start),
        keys_of(event_of(&plain_events, "session_start"))
    );
    assert_eq!(start["trace_records"], "on_failure");
    assert_sealed_and_verified(&f, &kept);
    assert_sealed_and_verified(&f, &plain);

    let lines = timeline_lines(f.home.path());
    assert_eq!(lines.len(), 1, "{lines:?}");
    let line = &lines[0];
    let id = kept.file_name().unwrap().to_str().unwrap();
    let session_end = event_of(&events, "session_end");
    assert_eq!(line["session_id"], id, "{line}");
    assert_eq!(line["session_id"], start["session_id"], "{line}");
    assert_eq!(line["capsule_name"], start["capsule_name"], "{line}");
    assert_eq!(line["capsule_version"], start["capsule_version"], "{line}");
    assert_eq!(line["exit_status"], "failed", "{line}");
    assert_eq!(line["exit_status"], session_end["exit_status"], "{line}");
    assert_eq!(line["started_ms"], start["timestamp"], "{line}");
    let task_started = last_event_of(&events, "task_start")
        .map(|_| event_of(&events, "task_start")["timestamp"].clone())
        .unwrap_or(Value::Null);
    assert_eq!(line["task_started_ms"], task_started, "{line}");
    let ended = last_event_of(&events, "task_end").unwrap_or(session_end)["timestamp"].clone();
    assert_eq!(line["ended_ms"], ended, "{line}");
    println!(
        "timeline line: {}",
        fs::read_to_string(timeline_path(f.home.path()))
            .unwrap()
            .lines()
            .last()
            .unwrap()
    );
    drop(f.project);
}

/// With `trace.timeline: false` or the key absent, `on_failure` writes nothing at the records
/// root: a success leaves nothing beneath it, a failure leaves its record and no timeline.
#[test]
fn trace_timeline_off_writes_no_file() {
    for blocks in [
        "trace:\n  records: on_failure\n  timeline: false\n",
        ON_FAILURE,
    ] {
        let f = Fixture::new(responses(1), blocks);
        let stdout = stdout_of(f.run(&[]).success());
        assert!(stdout.contains("status:  ok"), "{blocks:?}: {stdout}");
        assert_eq!(below_records_root(f.home.path()), (0, 0), "{blocks:?}");
        drop(f.project);

        let f = Fixture::new(vec![FAILING_BODY.to_string(); 2], blocks);
        let (kept, _) = failing_run(&f, &f.manifest, &[]);
        assert!(kept.join("trace.jsonl").is_file(), "{blocks:?}");
        assert!(!timeline_path(f.home.path()).exists(), "{blocks:?}");
        let root = records_root(f.home.path());
        let at_root: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            at_root.iter().all(|name| root.join(name).is_dir()),
            "{blocks:?}: {at_root:?}"
        );
        drop(f.project);
    }
}

/// The line holds the seven keys and nothing else: neither the task text nor the model's reply
/// nor any path of the launch reaches the file, for a success and a failure alike.
#[test]
fn trace_timeline_line_holds_no_task_text_or_model_output() {
    const TASK_MARKER: &str = "TASK-MARKER-7f3c2a91";
    const REPLY_MARKER: &str = "REPLY-MARKER-b81e4d07";
    let f = Fixture::new(
        vec![end_turn(REPLY_MARKER), FAILING_BODY.to_string()],
        TIMELINE,
    );
    let answer = f.project.path().join("answer.txt");
    let run = |extra: &[&str]| {
        let mut cmd = Command::cargo_bin("mur").unwrap();
        cmd.env("HOME", f.home.path());
        cmd.args([
            "run",
            "--manifest",
            f.manifest.to_str().unwrap(),
            "--task",
            &format!("{TASK_MARKER}: say something short."),
            "--workdir",
            f.workdir.path().to_str().unwrap(),
        ]);
        cmd.args(extra);
        cmd.assert()
    };
    run(&["--output", answer.to_str().unwrap()]).success();
    assert_eq!(
        fs::read_to_string(&answer).unwrap().trim_end(),
        REPLY_MARKER
    );
    run(&[]).failure();

    let bytes = fs::read_to_string(timeline_path(f.home.path())).unwrap();
    for absent in [
        TASK_MARKER.to_string(),
        REPLY_MARKER.to_string(),
        "scripted failure".to_string(),
        f.workdir.path().display().to_string(),
        f.manifest.display().to_string(),
        f.project.path().display().to_string(),
        f.home.path().display().to_string(),
    ] {
        assert!(!bytes.contains(&absent), "{absent:?} in {bytes}");
    }
    let lines = timeline_lines(f.home.path());
    assert_eq!(lines.len(), 2, "{bytes}");
    assert_eq!(lines[0]["exit_status"], "ok");
    assert_eq!(lines[1]["exit_status"], "failed");
    drop(f.project);
}

/// Eight `on_failure` + `trace.timeline: true` launches started together in one `$HOME`, one of
/// them failing, write one intact line each, with the ids each launch printed; the failed launch
/// keeps its record and the successful ones keep none.
#[test]
fn trace_timeline_concurrent_launches_write_one_intact_line_each() {
    const LAUNCHES: usize = 8;
    let shared = SharedHome::new();
    shared.warm_up();
    let servers: Vec<common::ScriptedServer> = (0..LAUNCHES)
        .map(|launch| {
            if launch == 0 {
                common::ScriptedServer::start(vec![FAILING_BODY.to_string(); 2])
            } else {
                common::ScriptedServer::start(responses(1))
            }
        })
        .collect();
    let manifests: Vec<PathBuf> = servers
        .iter()
        .enumerate()
        .map(|(launch, server)| {
            let dir = shared.projects.path().join(format!("launch-{launch}"));
            fs::create_dir_all(&dir).unwrap();
            write_manifest(&dir, CAPSULE_NAME, &server.endpoint, TIMELINE)
        })
        .collect();
    let children: Vec<std::process::Child> = manifests
        .iter()
        .map(|manifest| shared.spawn(manifest))
        .collect();
    let outputs: Vec<std::process::Output> = children
        .into_iter()
        .map(|child| child.wait_with_output().unwrap())
        .collect();

    let mut ok_ids = Vec::new();
    for (launch, out) in outputs.iter().enumerate() {
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.contains("W-RUN-021"), "launch {launch}: {stderr}");
        if launch == 0 {
            assert!(!out.status.success(), "the failing launch fails: {stdout}");
        } else {
            assert!(out.status.success(), "launch {launch}: {stderr}");
            assert!(stdout.contains("status:  ok"), "launch {launch}: {stdout}");
            ok_ids.push(session_id_of(&stdout));
        }
    }

    let group = shared.group();
    let kept = sessions(&group);
    assert_eq!(kept.len(), 1, "only the failed record is kept: {kept:?}");
    let failed_id = kept[0].clone();
    let events = trace_events(&group.join(&failed_id));
    assert_eq!(event_of(&events, "session_end")["exit_status"], "failed");

    let lines = timeline_lines(shared.home.path());
    assert_eq!(lines.len(), LAUNCHES, "{lines:?}");
    let mut line_ids: Vec<String> = lines
        .iter()
        .map(|line| line["session_id"].as_str().unwrap().to_string())
        .collect();
    line_ids.sort();
    let mut expected: Vec<String> = ok_ids.clone();
    expected.push(failed_id.clone());
    expected.sort();
    assert_eq!(
        line_ids, expected,
        "one line per launch, with its printed id"
    );
    for line in &lines {
        let expected_status = if line["session_id"] == failed_id.as_str() {
            "failed"
        } else {
            "ok"
        };
        assert_eq!(line["exit_status"], expected_status, "{line}");
        assert_eq!(line["capsule_name"], CAPSULE_NAME, "{line}");
    }

    // Beneath the records root: the timeline, the failed record and the chain above it.
    let root = records_root(shared.home.path());
    let failed_rel = group.join(&failed_id);
    let failed_rel = failed_rel.strip_prefix(&root).unwrap();
    for entry in records_size(&root).entries {
        if entry == "timeline.jsonl" {
            continue;
        }
        let rel = Path::new(entry.trim_end_matches('/'));
        assert!(
            failed_rel.starts_with(rel) || rel.starts_with(failed_rel),
            "{entry} is neither the timeline, the failed record nor above it"
        );
    }
    drop(servers);
}

/// `trace.timeline: true` beside a level other than `on_failure` is refused at parse, before
/// anything is staged.
#[test]
fn trace_timeline_refuses_without_on_failure() {
    let f = Fixture::new(responses(1), "trace:\n  records: light\n  timeline: true\n");
    let assert = f.run(&[]).failure();
    let stderr = stderr_of(&assert);
    for expected in [
        "E-MAN-003",
        "invalid trace config for 'trace.timeline'",
        "on_failure",
        "light",
    ] {
        assert!(stderr.contains(expected), "{expected}: {stderr}");
    }
    let root = records_root(f.home.path());
    assert!(
        !root.exists() || below_records_root(f.home.path()) == (0, 0),
        "{:?}",
        records_size(&root).entries
    );
    assert!(runtime_sessions(&f).is_empty());
    drop(f.project);
}
