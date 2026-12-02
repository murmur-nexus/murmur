//! `mur run --resume`: continuing a named conversation.
//!
//! Every case drives the real `mur` binary against a real Wasmtime driver and a scripted
//! provider, because the property under test spans two launches: the second one has to find the
//! first one's context on disk, load the record that context wrote, and put it in front of the
//! model. `common::ScriptedServer::requests()` returns every driver request body, so "the first
//! inference request carried that run's messages" is asserted directly rather than inferred.
//!
//! The compaction hook is hand-authored WAT compiled in-test, so nothing here depends on a
//! `default-artifacts` checkout and no case is `#[ignore]`d.

#[path = "common/mod.rs"]
mod common;

use std::{
    fs,
    path::{Path, PathBuf},
};

use assert_cmd::{assert::Assert, Command};
use serde_json::{json, Value};
use tempfile::TempDir;

use common::hook_wat::{compaction_hook_wasm, create_hook_zip};

const DRIVER_NAME: &str = "local/murmur-driver-anthropic";
const DRIVER_VERSION: &str = "0.1.4";
const CAPSULE_NAME: &str = "resume-capsule";
const SUMMARY: &str = "COMPACTED-SUMMARY-OF-EARLIER-TALK";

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

/// A capsule manifest declaring the driver, `blocks` of extra top-level YAML, and the hooks.
fn create_manifest(
    project_dir: &Path,
    endpoint: &str,
    blocks: &str,
    hook_names: &[&str],
) -> PathBuf {
    let hooks: String = hook_names
        .iter()
        .map(|name| format!("  - name: local/{name}\n    version: 0.1.0\n    runtime: hook\n"))
        .collect();
    let manifest = format!(
        "name: {CAPSULE_NAME}\nversion: 0.1.0\n{blocks}artifacts:\n  - name: {DRIVER_NAME}\n    \
         version: {DRIVER_VERSION}\n    runtime: driver\n    gateway:\n      \
         endpoint: {endpoint}\n      api_key: test-key\n{hooks}capabilities:\n  network:\n    \
         allow:\n      - {endpoint}\ninference:\n  transport: http\n  model: test-model\n  \
         driver:\n    artifact: {DRIVER_NAME}\n",
    );
    fs::write(project_dir.join("murmur.yaml"), manifest).unwrap();
    project_dir.join("murmur.yaml")
}

/// Publish the driver, and each hook, into `home`'s artifact store.
fn publish_artifacts(home: &TempDir, artifact_dir: &Path, hooks: &[(&str, &str, &str, Vec<u8>)]) {
    let driver = common::create_driver_artifact(
        artifact_dir,
        DRIVER_NAME,
        DRIVER_VERSION,
        &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
    );
    common::publish_local(home, &driver).success();
    for (name, binding, commit_policy, wasm) in hooks {
        let artifact = create_hook_zip(artifact_dir, name, binding, commit_policy, wasm);
        common::publish_local(home, &artifact).success();
    }
}

/// One project, its temp home and its scripted provider, wired together.
struct Fixture {
    home: TempDir,
    project: TempDir,
    _artifacts: TempDir,
    server: common::ScriptedServer,
    manifest: PathBuf,
}

fn fixture(responses: Vec<String>, blocks: &str, hooks: &[(&str, &str, &str, Vec<u8>)]) -> Fixture {
    let server = common::ScriptedServer::start(responses);
    let home = tempfile::tempdir().unwrap();
    let artifacts = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    publish_artifacts(&home, artifacts.path(), hooks);
    let names: Vec<&str> = hooks.iter().map(|(name, _, _, _)| *name).collect();
    let manifest = create_manifest(project.path(), &server.endpoint, blocks, &names);
    Fixture {
        home,
        project,
        _artifacts: artifacts,
        server,
        manifest,
    }
}

impl Fixture {
    /// `mur run` with `task` inline, plus whatever flags the case needs.
    fn run(&self, task: &str, extra: &[&str]) -> Assert {
        let mut cmd = Command::cargo_bin("mur").unwrap();
        cmd.env("HOME", self.home.path());
        cmd.args([
            "run",
            "--manifest",
            self.manifest.to_str().unwrap(),
            "--task",
            task,
            "--verbose",
        ]);
        cmd.args(extra);
        cmd.assert()
    }

    /// Where this fixture's sessions land with no `--workdir`: `<manifest_dir>/workdir`.
    fn session_root(&self) -> PathBuf {
        self.project.path().join("workdir")
    }

    /// The records group of [`Fixture::session_root`], where each session's `trace.jsonl` lands
    /// and where `--resume` resolves the session it names.
    fn records_group(&self) -> PathBuf {
        common::records_group(self.home.path(), &self.session_root())
    }
}

/// A launched run's records directory, read off the line `mur run --verbose` prints.
fn records_of(assert: Assert) -> PathBuf {
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    common::parse_records_from_stdout(&stdout)
}

/// The session id a launched run reported, taken off its records directory.
fn session_id_of(assert: Assert) -> String {
    records_of(assert)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

/// Every message one driver request carried, as one searchable string.
fn request_text(request: &Value) -> String {
    request["messages"].to_string()
}

/// The `session_start` line of the trace in a session's records directory.
fn session_start(records_dir: &Path) -> Value {
    let content = fs::read_to_string(records_dir.join("trace.jsonl")).unwrap();
    content
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|event| event["event_type"] == "session_start")
        .expect("every launch writes one session_start")
}

/// Every line of the record one context wrote.
fn record_lines(home: &TempDir, context_id: &str) -> Vec<String> {
    let path = home
        .path()
        .join(".murmur/conversations")
        .join(CAPSULE_NAME)
        .join(context_id)
        .join("conversation.jsonl");
    fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("reading {}: {err}", path.display()))
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// A hand-written session records directory under the records group `group`, holding a trace of
/// exactly `lines`, for the cases that need a trace no real launch produces.
fn write_session(group: &Path, session_id: &str, lines: &[Value]) {
    let dir = group.join(session_id);
    fs::create_dir_all(&dir).unwrap();
    let body: String = lines
        .iter()
        .map(|line| format!("{line}\n"))
        .collect::<Vec<_>>()
        .concat();
    fs::write(dir.join("trace.jsonl"), body).unwrap();
}

/// The minimum `session_start` `mur`'s own reader accepts.
fn session_start_line(session_id: &str) -> Value {
    json!({
        "event_type": "session_start",
        "session_id": session_id,
        "capsule_name": CAPSULE_NAME,
        "capsule_version": "0.1.0",
        "model": "test-model",
        "max_turns": 8
    })
}

fn task_start_line(session_id: &str, context_id: &str) -> Value {
    json!({
        "event_type": "task_start",
        "session_id": session_id,
        "task_id": "tsk_1",
        "context_id": context_id
    })
}

// ── Scenarios ────────────────────────────────────────────────────────────────

/// The whole point: a second launch that names the first one continues its conversation. Neither
/// run passes `--context`, so the only way run 1's messages can reach run 2 is the session
/// address resolving to the context run 1 minted for itself.
#[test]
fn resume_at_1_continues_the_previous_runs_conversation() {
    let f = fixture(
        vec![end_turn("first reply"), end_turn("second reply")],
        "",
        &[],
    );

    f.run("first task", &[]).success();
    f.run("second task", &["--resume", "@1"]).success();

    let requests = f.server.requests();
    assert_eq!(requests.len(), 2, "one inference per run");
    let second = request_text(&requests[1]);
    let first_task = second
        .find("first task")
        .expect("run 1's user text must be in front of the model");
    let first_reply = second
        .find("first reply")
        .expect("run 1's assistant text too");
    let second_task = second
        .find("second task")
        .expect("and this run's own task after them");
    assert!(
        first_task < first_reply && first_reply < second_task,
        "in conversation order: {second}"
    );
    drop(f.project);
}

/// `--resume` overrides `lifecycle.conversation`, and changes nothing without it: the capsule's
/// own behaviour is what it always was, and the operator overrides it once at the command line.
/// A declared `stateless` keeps a record to resume only with `context.record: on`.
#[test]
fn a_stateless_capsule_resumes_and_is_unchanged_without_resume() {
    let f = fixture(
        vec![
            end_turn("r1"),
            end_turn("r2"),
            end_turn("r3"),
            end_turn("r4"),
        ],
        "lifecycle:\n  conversation: stateless\ncontext:\n  record: on\n",
        &[],
    );

    f.run("remembered task", &[]).success();
    f.run("resumed task", &["--resume", "@1"]).success();

    // The control: two runs sharing one context id, neither resuming.
    f.run("control one", &["--context", "ctx_control"])
        .success();
    f.run("control two", &["--context", "ctx_control"])
        .success();

    let requests = f.server.requests();
    assert!(
        request_text(&requests[1]).contains("remembered task"),
        "--resume loads the record under stateless: {}",
        request_text(&requests[1])
    );
    let control = request_text(&requests[3]);
    assert!(
        !control.contains("control one"),
        "a stateless capsule without --resume starts from its own message alone: {control}"
    );
    assert!(control.contains("control two"));
    drop(f.project);
}

/// How many session records directories the fixture's records group holds.
fn session_count(f: &Fixture) -> usize {
    fs::read_dir(f.records_group())
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| entry.file_name().to_string_lossy().starts_with("ses_"))
                .count()
        })
        .unwrap_or(0)
}

/// A declared `stateless` capsule without `context.record: on` keeps nothing to continue, so
/// `--resume` refuses at staging with a reason naming both keys, creates no session directory,
/// and leaves `~/.murmur/conversations/` uncreated.
#[test]
fn a_declared_stateless_session_that_kept_nothing_refuses_resume() {
    let f = fixture(
        vec![end_turn("only reply")],
        "lifecycle:\n  conversation: stateless\n",
        &[],
    );

    f.run("first task", &[]).success();
    let sessions = session_count(&f);
    assert_eq!(sessions, 1);

    let assert = f.run("second task", &["--resume", "@1"]).failure();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("error[E-RUN-017]"), "{stderr}");
    assert!(
        stderr.contains("lifecycle.conversation: stateless"),
        "the reason names the declaration: {stderr}"
    );
    assert!(
        stderr.contains("context.record: on"),
        "and the key that keeps a record: {stderr}"
    );
    assert_eq!(session_count(&f), sessions, "no new session directory");
    assert!(!f.home.path().join(".murmur/conversations").exists());
    assert_eq!(
        f.server.requests().len(),
        1,
        "nothing more reached the driver"
    );
    drop(f.project);
}

/// A record written while the capsule did not declare `stateless` is still there to resume after
/// it does, and the resumed launch appends its own turn to it.
#[test]
fn a_resume_launch_that_finds_a_record_writes_to_it() {
    let f = fixture(
        vec![end_turn("first reply"), end_turn("resumed reply")],
        "",
        &[],
    );

    f.run("first task", &[]).success();
    // The run minted its own context id, which only the record directory names.
    let store = f
        .home
        .path()
        .join(".murmur/conversations")
        .join(CAPSULE_NAME);
    let contexts: Vec<String> = fs::read_dir(&store)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(contexts.len(), 1, "{contexts:?}");
    let context_id = contexts[0].clone();
    assert_eq!(record_lines(&f.home, &context_id).len(), 2);

    let manifest = fs::read_to_string(&f.manifest).unwrap();
    let declared = manifest.replacen(
        "version: 0.1.0\n",
        "version: 0.1.0\nlifecycle:\n  conversation: stateless\n",
        1,
    );
    assert_ne!(manifest, declared);
    fs::write(&f.manifest, declared).unwrap();

    f.run("resumed task", &["--resume", "@1"]).success();

    let requests = f.server.requests();
    assert!(
        request_text(&requests[1]).contains("first task"),
        "the resumed request carries the first task: {}",
        request_text(&requests[1])
    );
    let lines = record_lines(&f.home, &context_id);
    assert_eq!(lines.len(), 4, "the resumed turn is appended: {lines:#?}");
    assert!(lines[2].contains("resumed task"), "{}", lines[2]);
    assert!(lines[3].contains("resumed reply"), "{}", lines[3]);
    drop(f.project);
}

/// Every address form `mur trace diff` accepts, under the layout sessions land in with no
/// `--workdir`: `<manifest_dir>/workdir/<ses_id>`, which is not `$CWD/workdir` — the test
/// process's own directory is the crate root, deliberately not the manifest's.
#[test]
fn every_address_form_resolves_without_workdir() {
    let f = fixture(
        (1..=6).map(|n| end_turn(&format!("reply {n}"))).collect(),
        "",
        &[],
    );
    assert_ne!(
        std::env::current_dir().unwrap(),
        f.project.path(),
        "the manifest directory must not be the CWD, or the layout under test is not exercised"
    );

    let first = session_id_of(f.run("alpha task", &[]));
    let second = session_id_of(f.run("beta task", &[]));
    f.run("gamma task", &[]).success();

    f.run("by full id", &["--resume", &first]).success();
    f.run("by ordinal", &["--resume", "@2"]).success();
    let suffix = &second[second.len() - 6..];
    f.run("by suffix", &["--resume", suffix]).success();

    let requests = f.server.requests();
    assert!(request_text(&requests[3]).contains("alpha task"));
    // Read before this launch's own session directory exists, so @1 is the `by full id` run and
    // @2 is the `gamma task` run.
    assert!(request_text(&requests[4]).contains("gamma task"));
    assert!(request_text(&requests[5]).contains("beta task"));
    drop(f.project);
}

/// The same three address forms under the other layout: `--workdir <dir>` puts nothing in
/// `<dir>` and the sessions' records in `<dir>`'s records group, and `--resume` has to look in
/// that group instead.
#[test]
fn every_address_form_resolves_with_workdir() {
    let f = fixture(
        (1..=6).map(|n| end_turn(&format!("reply {n}"))).collect(),
        "",
        &[],
    );
    let mount = tempfile::tempdir().unwrap();
    let mount_arg = mount.path().to_str().unwrap();

    let first = session_id_of(f.run("alpha task", &["--workdir", mount_arg]));
    let second = session_id_of(f.run("beta task", &["--workdir", mount_arg]));
    f.run("gamma task", &["--workdir", mount_arg]).success();
    assert_eq!(
        fs::read_dir(mount.path()).unwrap().count(),
        0,
        "--workdir puts nothing in <dir>"
    );

    f.run("by full id", &["--workdir", mount_arg, "--resume", &first])
        .success();
    f.run("by ordinal", &["--workdir", mount_arg, "--resume", "@2"])
        .success();
    let suffix = second[second.len() - 6..].to_string();
    f.run("by suffix", &["--workdir", mount_arg, "--resume", &suffix])
        .success();

    let requests = f.server.requests();
    assert!(request_text(&requests[3]).contains("alpha task"));
    assert!(request_text(&requests[4]).contains("gamma task"));
    assert!(request_text(&requests[5]).contains("beta task"));
    drop(f.project);
}

/// `--resume` and `--context` name the same thing two ways, and there is no sensible precedence.
#[test]
fn resume_with_context_is_an_error() {
    let f = fixture(vec![end_turn("first")], "", &[]);

    f.run("first task", &[]).success();
    let before = fs::read_dir(f.session_root()).unwrap().count();

    let assert = f
        .run("second task", &["--resume", "@1", "--context", "ctx_x"])
        .failure();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("E-RUN-015"), "{stderr}");
    assert!(
        stderr.contains("--resume") && stderr.contains("--context"),
        "{stderr}"
    );

    assert_eq!(
        fs::read_dir(f.session_root()).unwrap().count(),
        before,
        "a refused resume must create no session directory"
    );
    drop(f.project);
}

/// A session that never ran a task has no conversation to continue, and the refusal names it.
#[test]
fn a_session_with_no_task_start_is_an_error() {
    let f = fixture(vec![end_turn("unused")], "", &[]);
    let session = "ses_00000000000000000000000000000001";
    write_session(&f.records_group(), session, &[session_start_line(session)]);

    let assert = f.run("second task", &["--resume", session]).failure();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("E-RUN-016"), "{stderr}");
    assert!(stderr.contains(session), "{stderr}");
    assert!(f.server.requests().is_empty(), "nothing reached the driver");
    drop(f.project);
}

/// A context that resolved but kept no record is a refusal, never a silent fresh start.
#[test]
fn a_resolved_context_with_no_record_is_an_error() {
    let f = fixture(vec![end_turn("unused")], "", &[]);
    let session = "ses_00000000000000000000000000000002";
    write_session(
        &f.records_group(),
        session,
        &[
            session_start_line(session),
            task_start_line(session, "ctx_absent"),
        ],
    );

    let assert = f.run("second task", &["--resume", session]).failure();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("E-RUN-017"), "{stderr}");
    assert!(stderr.contains("ctx_absent"), "{stderr}");
    assert!(stderr.contains(session), "{stderr}");
    assert!(
        stderr.contains("no conversation record"),
        "the refusal must say what is missing: {stderr}"
    );
    assert!(f.server.requests().is_empty(), "nothing reached the driver");
    drop(f.project);
}

/// `--resume-mode compact` runs the bound hook over the loaded record and continues from its
/// summary, and the summary joins the record beside the lines it stands for.
#[test]
fn resume_mode_compact_summarises_the_loaded_record() {
    let f = fixture(
        vec![end_turn("verbatim assistant text"), end_turn("second")],
        "",
        &[(
            "compactor",
            "on-compaction",
            "replace-context",
            compaction_hook_wasm(SUMMARY),
        )],
    );

    f.run("first task", &["--context", "ctx_compact"]).success();
    let before = record_lines(&f.home, "ctx_compact");
    assert_eq!(before.len(), 2, "{before:?}");

    let records = records_of(
        f.run(
            "second task",
            &["--resume", "@1", "--resume-mode", "compact"],
        )
        .success(),
    );

    let requests = f.server.requests();
    let second = request_text(&requests[1]);
    assert!(second.contains(SUMMARY), "{second}");
    assert!(
        !second.contains("verbatim assistant text"),
        "compaction replaced the context it stood for: {second}"
    );

    // No provider has counted a context loaded off the record, so the resume measures it with
    // the estimate.
    let trace = fs::read_to_string(records.join("trace.jsonl")).unwrap();
    let compactions: Vec<Value> = trace
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|event| event["event_type"] == "compaction")
        .collect();
    assert_eq!(compactions.len(), 1, "{trace}");
    assert_eq!(
        compactions[0]["tokens_before_source"], "estimate",
        "{trace}"
    );

    let after = record_lines(&f.home, "ctx_compact");
    assert_eq!(
        &after[..2],
        &before[..],
        "the lines the summary stands for survive byte for byte"
    );
    assert!(
        after[2..].iter().any(|line| line.contains(SUMMARY)),
        "the summary joins the record: {after:?}"
    );
    drop(f.project);
}

/// `compact` with nothing bound to `on-compaction` has nothing to produce the summary. Refused,
/// never quietly served as `full`.
#[test]
fn resume_mode_compact_without_a_hook_is_an_error() {
    let f = fixture(vec![end_turn("first")], "", &[]);

    f.run("first task", &[]).success();
    let before = f.server.requests().len();

    let assert = f
        .run(
            "second task",
            &["--resume", "@1", "--resume-mode", "compact"],
        )
        .failure();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("E-RUN-018"), "{stderr}");
    assert!(stderr.contains("on-compaction"), "{stderr}");
    assert_eq!(
        f.server.requests().len(),
        before,
        "a refused launch reaches no driver"
    );
    drop(f.project);
}

/// The chain a reader follows: which session this one continued, and which context it ran under.
#[test]
fn session_start_carries_resumed_from_and_context_id() {
    let f = fixture(vec![end_turn("first"), end_turn("second")], "", &[]);

    let first_dir = records_of(f.run("first task", &[]));
    let first_id = first_dir
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let second_dir = records_of(f.run("second task", &["--resume", "@1"]));

    let plain = session_start(&first_dir);
    assert_eq!(plain["resumed_from"], Value::Null);
    assert_eq!(
        plain["context_id"],
        Value::Null,
        "a launch that mints a context id per task names none at the session level"
    );

    let resumed = session_start(&second_dir);
    assert_eq!(resumed["resumed_from"], json!(first_id));
    let context_id = resumed["context_id"]
        .as_str()
        .expect("a resumed launch names the context it resolved");
    assert!(context_id.starts_with("ctx_"), "{context_id}");
    assert_eq!(
        record_lines(&f.home, context_id).len(),
        4,
        "both runs' messages are in the one record the resume named"
    );

    // Apart from the two new keys, `session_start` is what it always was.
    let mut keys: Vec<&str> = plain
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "build_cache",
            "capabilities",
            "capsule_block",
            "capsule_name",
            "capsule_version",
            "containment_achieved",
            "containment_declared",
            "context_id",
            "credential_source",
            "deadline",
            "effective_grants",
            "event_id",
            "event_type",
            "gateways",
            "host_facts",
            "instruction_files",
            "machine_tokens_per_day",
            "max_session_tokens",
            "max_turns",
            "model",
            "model_limits",
            "parent_id",
            "prev_hash",
            "resumed_from",
            "runtime_artifacts",
            "session_id",
            "system_prompt_sha256",
            "system_prompt_source",
            "timestamp",
            "tool_refresh",
            "tools_declared",
            "userns_grant",
            "workdir_exec",
        ]
    );
    drop(f.project);
}

/// The counter-intuitive part is in the help, because it is the one thing an operator choosing
/// between the two modes cannot work out from the names.
#[test]
fn run_help_states_that_full_is_often_cheaper_than_compact() {
    let assert = Command::cargo_bin("mur")
        .unwrap()
        .args(["run", "--help"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    // Rendered with the value in brackets because omitting it is the common case.
    assert!(stdout.contains("--resume [<SESSION>]"), "{stdout}");
    assert!(stdout.contains("--resume-mode <MODE>"), "{stdout}");
    assert!(
        stdout.contains("full is often the cheaper"),
        "the help must say full is often cheaper than compact: {stdout}"
    );
    assert!(stdout.contains("prompt cache"), "{stdout}");
}

/// An address that resolves to nothing is a `mur trace` addressing failure, and reads as one —
/// `--resume` adds no third vocabulary for the same mistake.
#[test]
fn an_unresolvable_address_reuses_the_existing_trace_errors() {
    let f = fixture(vec![end_turn("first")], "", &[]);
    f.run("first task", &[]).success();

    let out_of_range = f.run("second task", &["--resume", "@9"]).failure();
    let stderr = String::from_utf8(out_of_range.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("E-TRC-002"), "{stderr}");
    assert!(stderr.contains("out of range"), "{stderr}");

    // Two sessions sharing a suffix, so the ambiguity is the resolver's to report.
    let one = "ses_0000000000000000000000000000cafe";
    let two = "ses_1111111111111111111111111111cafe";
    write_session(&f.records_group(), one, &[session_start_line(one)]);
    write_session(&f.records_group(), two, &[session_start_line(two)]);

    let ambiguous = f.run("second task", &["--resume", "cafe"]).failure();
    let stderr = String::from_utf8(ambiguous.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("E-TRC-002"), "{stderr}");
    assert!(stderr.contains("ambiguous"), "{stderr}");
    assert!(stderr.contains(one) && stderr.contains(two), "{stderr}");
    drop(f.project);
}

/// Omitting `--resume`'s value means `@1`, the session that just finished — the same thing
/// `--resume @1` names, resolved through the same arm.
#[test]
fn bare_resume_means_at_1_without_workdir() {
    let f = fixture(
        vec![end_turn("first reply"), end_turn("second reply")],
        "",
        &[],
    );

    let first_dir = records_of(f.run("first task", &[]));
    let first_id = first_dir
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let second_dir = records_of(f.run("second task", &["--resume"]));

    let second = request_text(&f.server.requests()[1]);
    assert!(
        second.contains("first task") && second.contains("first reply"),
        "run 1's conversation must be in front of the model: {second}"
    );
    assert_eq!(session_start(&second_dir)["resumed_from"], json!(first_id));
    drop(f.project);
}

/// The other workdir layout: `--workdir <dir>` puts the sessions' records in `<dir>`'s records
/// group, and a valueless `--resume` has to find `@1` there.
/// `--workdir` following it also shows that clap never takes a `--`-prefixed token as the
/// optional value.
#[test]
fn bare_resume_means_at_1_with_workdir() {
    let f = fixture(
        vec![end_turn("first reply"), end_turn("second reply")],
        "",
        &[],
    );
    let mount = tempfile::tempdir().unwrap();
    let mount_arg = mount.path().to_str().unwrap();

    let first = session_id_of(f.run("first task", &["--workdir", mount_arg]));
    let second_dir = records_of(f.run("second task", &["--resume", "--workdir", mount_arg]));

    let second = request_text(&f.server.requests()[1]);
    assert!(second.contains("first task"), "{second}");
    assert_eq!(session_start(&second_dir)["resumed_from"], json!(first));
    drop(f.project);
}

/// `--resume-mode` reads `--resume`'s presence, not its value, so it still applies when the
/// value is omitted.
#[test]
fn bare_resume_takes_a_resume_mode() {
    let f = fixture(
        vec![end_turn("verbatim assistant text"), end_turn("second")],
        "",
        &[(
            "compactor",
            "on-compaction",
            "replace-context",
            compaction_hook_wasm(SUMMARY),
        )],
    );

    f.run("first task", &[]).success();
    f.run("second task", &["--resume", "--resume-mode", "compact"])
        .success();

    let second = request_text(&f.server.requests()[1]);
    assert!(second.contains(SUMMARY), "{second}");
    assert!(
        !second.contains("verbatim assistant text"),
        "compaction replaced the context it stood for: {second}"
    );
    drop(f.project);
}

/// A valueless `--resume` arrives as `@1`, so it names the same thing `--context` does and is
/// refused for the same reason.
#[test]
fn bare_resume_with_context_is_an_error() {
    let f = fixture(vec![end_turn("first")], "", &[]);

    f.run("first task", &[]).success();
    let before = fs::read_dir(f.session_root()).unwrap().count();

    let assert = f
        .run("second task", &["--resume", "--context", "ctx_x"])
        .failure();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("E-RUN-015"), "{stderr}");
    assert!(
        stderr.contains("--resume and --context name the same thing two ways"),
        "{stderr}"
    );
    assert_eq!(
        fs::read_dir(f.session_root()).unwrap().count(),
        before,
        "a refused resume must create no session directory"
    );
    drop(f.project);
}

/// A bare word after `--resume` binds as the address, and an address that names nothing reads as
/// an addressing failure rather than as clap's "unexpected argument".
#[test]
fn a_value_after_bare_resume_is_read_as_an_address() {
    let f = fixture(vec![end_turn("first")], "", &[]);
    f.run("first task", &[]).success();

    let assert = f.run("second task", &["--resume", "nonesuch"]).failure();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("E-TRC-002"), "{stderr}");
    assert!(stderr.contains("--resume"), "{stderr}");
    assert!(stderr.contains("nonesuch"), "{stderr}");
    drop(f.project);
}

/// A trace that ends mid-record is what a `SIGKILL`ed writer leaves: records are appended whole
/// under `O_APPEND`, so the only line a kill can tear is the last one. The context id the resume
/// needs sits in the first `task_start`, far behind that tail, so the resume resolves it without
/// ever reaching the torn line.
#[test]
fn a_torn_final_trace_line_still_resumes() {
    let f = fixture(
        vec![end_turn("first reply"), end_turn("second reply")],
        "",
        &[],
    );

    let first_dir = records_of(f.run("first task", &[]));
    let trace = first_dir.join("trace.jsonl");
    let mut content = fs::read_to_string(&trace).unwrap();
    content.push_str(r#"{"event_type":"task_end","session_"#);
    fs::write(&trace, &content).unwrap();
    let torn_line = content.lines().count();

    f.run("second task", &["--resume", "@1"]).success();

    let requests = f.server.requests();
    assert_eq!(requests.len(), 2, "one inference per run");
    let second = request_text(&requests[1]);
    assert!(
        second.contains("first task") && second.contains("first reply"),
        "run 1's conversation must be in front of the model: {second}"
    );

    // `mur trace show` reads the same trace, skipping the torn final line and naming it in the
    // status rather than refusing the whole file.
    let show = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", f.home.path())
        .args(["trace", "show", trace.to_str().unwrap()])
        .assert()
        .success();
    let stdout = String::from_utf8(show.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains(&format!(
            "line {torn_line}, the last, is not valid JSON and was skipped"
        )),
        "the status must name the torn line: {stdout}"
    );

    // A command that compares totals refuses it, naming the line it tore on.
    let diff = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", f.home.path())
        .args([
            "trace",
            "diff",
            trace.to_str().unwrap(),
            trace.to_str().unwrap(),
        ])
        .assert()
        .failure();
    let stderr = String::from_utf8(diff.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("E-TRC-001"), "{stderr}");
    assert!(
        stderr.contains(&format!(":{torn_line}:")),
        "the refusal must name the torn line: {stderr}"
    );
    drop(f.project);
}

/// The narrowing is positional, not blanket tolerance. A line the resolver cannot read *before*
/// it has an answer is not the shape a killed writer produces, and there is nothing yet to weigh
/// skipping it against.
#[test]
fn a_malformed_line_before_the_answer_is_an_error() {
    let f = fixture(vec![end_turn("unused")], "", &[]);
    let session = "ses_00000000000000000000000000000003";
    let dir = f.records_group().join(session);
    fs::create_dir_all(&dir).unwrap();
    let trace = dir.join("trace.jsonl");
    fs::write(
        &trace,
        format!(
            "{}\n{{\"event_type\":\"task_end\",\"session_\n{}\n",
            session_start_line(session),
            task_start_line(session, "ctx_after_the_tear")
        ),
    )
    .unwrap();

    let assert = f.run("second task", &["--resume", session]).failure();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("E-TRC-001"), "{stderr}");
    assert!(stderr.contains(trace.to_str().unwrap()), "{stderr}");
    assert!(
        stderr.contains(":2:"),
        "the refusal must name the malformed line: {stderr}"
    );
    assert!(f.server.requests().is_empty(), "nothing reached the driver");
    drop(f.project);
}

/// A trace that exists and cannot be opened yields no context id to recover, so the launch is
/// refused with the same IO diagnostic every other trace reader raises.
#[test]
fn an_unreadable_trace_is_an_io_error() {
    use std::os::unix::fs::PermissionsExt;

    let f = fixture(vec![end_turn("unused")], "", &[]);
    let session = "ses_00000000000000000000000000000004";
    write_session(
        &f.records_group(),
        session,
        &[
            session_start_line(session),
            task_start_line(session, "ctx_unreadable"),
        ],
    );
    let trace = f.records_group().join(session).join("trace.jsonl");
    fs::set_permissions(&trace, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_to_string(&trace).is_ok() {
        // uid 0, or an account holding CAP_DAC_OVERRIDE: the mode bits deny nobody and the
        // state under test cannot be constructed here.
        drop(f.project);
        return;
    }

    let assert = f.run("second task", &["--resume", session]).failure();
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("E-IO-003"), "{stderr}");
    assert!(stderr.contains(trace.to_str().unwrap()), "{stderr}");
    assert!(f.server.requests().is_empty(), "nothing reached the driver");
    fs::set_permissions(&trace, fs::Permissions::from_mode(0o644)).unwrap();
    drop(f.project);
}
