//! The A2A door of a capsule that declares `network.authentication`, end to end: the gate's order
//! and refusals, the public and extended cards, the tokens `mur token` prints, and what never sees a
//! token. And the door of a capsule that declares nothing, which is unchanged.

use crate::common;

use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

use common::door_capsule::{
    agent_project, bearer, driver_home, end_turn, launch_door, message, request,
    returning_immediately, rpc, stage_door, trace_events, wait_completed, MurRun,
    AUTHENTICATION_YAML, CREDENTIALS_YAML, QUEUE_SLEEP_YAML,
};
use serde_json::{json, Value};

const CAPSULE_NAME: &str = "door-agent";

const EXPORTS_YAML: &str = "exports:\n  files:\n    root: out\n    mode: read-only\n";

// ── In-process launch ─────────────────────────────────────────────────────────

fn event_count(records_dir: &Path, event: &str) -> usize {
    trace_events(records_dir)
        .iter()
        .filter(|e| e["event_type"] == event)
        .count()
}

/// The `a2a_task_received` line of `task_id`, waiting for the trace to carry it.
fn received_line(records_dir: &Path, task_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(line) = trace_events(records_dir)
            .into_iter()
            .find(|e| e["event_type"] == "a2a_task_received" && e["task_id"] == task_id)
        {
            return line;
        }
        assert!(
            Instant::now() < deadline,
            "no a2a_task_received for {task_id}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `received` says the door let its task in as `caller`, names the credential when it is one,
/// names no member, and carries the hash of `text` with no blob behind it under the default
/// `capture: meta`.
fn assert_received_from(
    records_dir: &Path,
    received: &Value,
    caller: &str,
    credential: Option<&str>,
    text: &str,
) {
    println!("a2a_task_received: {received}");
    assert_eq!(received["caller"], caller, "{received}");
    assert!(received.get("caller_member").is_none(), "{received}");
    match credential {
        Some(name) => assert_eq!(received["caller_credential"], name, "{received}"),
        None => assert!(received.get("caller_credential").is_none(), "{received}"),
    }
    let sha = murmur_artifact::sha256_hex(text.as_bytes());
    assert_eq!(received["message_sha256"], sha.as_str(), "{received}");
    assert!(
        !records_dir.join("blobs").join(&sha).exists(),
        "capture: meta stores no message"
    );
}

/// No line of the session's trace carries a door token.
fn assert_trace_has_no_token(records_dir: &Path) {
    let trace = fs::read_to_string(records_dir.join("trace.jsonl")).unwrap();
    assert!(!trace.contains("mdt1."), "a trace line carries a token");
}

fn assert_refused(
    response: &common::door_capsule::Response,
    status: u16,
    code: &str,
    challenge: &str,
) {
    assert_eq!(response.status, status, "{response:?}");
    assert_eq!(
        response.header("www-authenticate"),
        Some(challenge),
        "{response:?}"
    );
    assert_eq!(
        response.header("content-type"),
        Some("application/json"),
        "{response:?}"
    );
    let body = response.json();
    assert_eq!(body["error"], code, "{response:?}");
    assert!(body["message"].is_string(), "{response:?}");
    assert!(
        !response.body.contains("mdt1."),
        "a refusal never carries a token: {response:?}"
    );
}

#[test]
fn authenticated_door_gates_every_request_but_the_public_card() {
    if common::skip_without_host_support(
        "authenticated_door_gates_every_request_but_the_public_card",
    ) {
        return;
    }
    let server = common::ScriptedServer::start(vec![end_turn(1, "authenticated reply")]);
    let home = driver_home();
    let project = agent_project(
        &server.endpoint,
        CAPSULE_NAME,
        "",
        &format!("{QUEUE_SLEEP_YAML}{EXPORTS_YAML}{AUTHENTICATION_YAML}"),
    );
    let manifest = project.path().join("murmur.yaml");
    let staged = stage_door(&home, &manifest, None);
    let session_id = staged.session_id.clone();
    let workdir = staged.accessible_workdir.clone();
    let records_dir = staged.records_dir.clone();
    fs::create_dir_all(workdir.join("out")).unwrap();
    fs::write(workdir.join("out").join("report.txt"), "exported").unwrap();

    let tokens: Vec<(String, String)> = staged
        .door_tokens()
        .into_iter()
        .map(|(name, token)| (name, token.expose().to_string()))
        .collect();
    let names: Vec<&str> = tokens.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["operator", "reader", "watcher"]);
    let token = |name: &str| {
        tokens
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, t)| t.clone())
            .unwrap()
    };
    let (operator, watcher, reader) = (token("operator"), token("watcher"), token("reader"));

    // A second session's operator token: minted under another key.
    let other_project = agent_project(&server.endpoint, CAPSULE_NAME, "", AUTHENTICATION_YAML);
    let other = stage_door(&home, &other_project.path().join("murmur.yaml"), None);
    let foreign = other.door_tokens()[0].1.expose().to_string();
    drop(other);

    let addr = launch_door(staged);
    let realm = format!("Bearer realm=\"{CAPSULE_NAME}\"");
    let invalid = format!("Bearer realm=\"{CAPSULE_NAME}\", error=\"invalid_token\"");

    // The public card: ungated, and without the capsule extension.
    let card = request(&addr, "GET", "/.well-known/agent-card.json", &[], "");
    assert_eq!(card.status, 200, "{card:?}");
    let card = card.json();
    assert_eq!(
        common::a2a_conformance::check_agent_card(&card),
        Ok(()),
        "{card:#}"
    );
    let extensions = card["capabilities"]["extensions"].as_array().unwrap();
    assert_eq!(extensions.len(), 2, "{card:#}");
    assert_eq!(extensions[0]["uri"], common::DOOR_EXTENSION_URI);
    assert_eq!(extensions[1]["uri"], common::STREAM_EXTENSION_URI);
    assert!(!common::card_stream_frames(&card).is_empty(), "{card:#}");
    assert!(common::card_door_methods(&card).contains(&"GetExtendedAgentCard"));
    assert_eq!(card["capabilities"]["extendedAgentCard"], true);
    assert_eq!(
        card["securitySchemes"]["bearer"]["httpAuthSecurityScheme"]["scheme"],
        "Bearer"
    );
    for key in ["sessionId", "tools", "shell", "network", "planes"] {
        assert!(!card.to_string().contains(key), "{key}: {card:#}");
    }

    // No header: 401 before anything is looked at, and nothing reaches the task loop.
    let refused = rpc(&addr, None, "SendMessage", message("m-none", "hello"));
    assert_refused(&refused, 401, "unauthenticated", &realm);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(event_count(&records_dir, "task_start"), 0);

    // A token this session did not mint, garbage, and two headers: 401 invalid_token.
    for presented in [
        "Bearer garbage".to_string(),
        bearer(&foreign),
        format!("Basic {operator}"),
    ] {
        let refused = request(
            &addr,
            "POST",
            "/",
            &[("Authorization", presented.as_str())],
            &json!({"jsonrpc": "2.0", "id": 1, "method": "SendMessage", "params": message("m-bad", "hello")}).to_string(),
        );
        assert_refused(&refused, 401, "invalid_token", &invalid);
    }
    let twice = request(
        &addr,
        "POST",
        "/",
        &[
            ("Authorization", &bearer(&operator)),
            ("Authorization", &bearer(&operator)),
        ],
        &json!({"jsonrpc": "2.0", "id": 1, "method": "GetTask", "params": {"id": "x"}}).to_string(),
    );
    assert_refused(&twice, 401, "invalid_token", &invalid);
    // The scheme name is matched without regard to case.
    let lower = request(
        &addr,
        "POST",
        "/",
        &[("authorization", &format!("bearer {watcher}"))],
        &json!({"jsonrpc": "2.0", "id": 1, "method": "GetTask", "params": {"id": "x"}}).to_string(),
    );
    assert_eq!(lower.status, 200, "{lower:?}");

    // The watcher may not start a task, and is told which credential and which scope.
    let forbidden = rpc(
        &addr,
        Some(&watcher),
        "SendMessage",
        message("m-w", "hello"),
    );
    assert_refused(
        &forbidden,
        403,
        "insufficient_scope",
        &format!(
            "Bearer realm=\"{CAPSULE_NAME}\", error=\"insufficient_scope\", scope=\"SendMessage\""
        ),
    );
    let text = forbidden.json()["message"].as_str().unwrap().to_string();
    assert!(
        text.contains("watcher") && text.contains("SendMessage"),
        "{text}"
    );
    assert_eq!(event_count(&records_dir, "task_start"), 0);

    // In scope, every real error is unchanged.
    let missing = rpc(&addr, Some(&watcher), "GetTask", json!({"id": "tsk_nope"}));
    assert_eq!(missing.status, 200, "{missing:?}");
    assert_eq!(missing.json()["error"]["code"], -32001, "{missing:?}");
    let unknown = rpc(&addr, Some(&watcher), "tasks/list", json!({}));
    assert_eq!(unknown.status, 200, "{unknown:?}");
    assert_eq!(unknown.json()["error"]["code"], -32601, "{unknown:?}");

    // The operator runs a task exactly as a public door would. A declared credential reaches only
    // the tasks it started, so the watcher reads the operator's task as one the session never held.
    let sent = rpc(
        &addr,
        Some(&operator),
        "SendMessage",
        returning_immediately(message("m-op", "hello")),
    );
    assert_eq!(sent.status, 200, "{sent:?}");
    let task_id = sent.json()["result"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    wait_completed(&addr, Some(&operator), &task_id);
    let seen = rpc(&addr, Some(&watcher), "GetTask", json!({"id": task_id}));
    assert_eq!(seen.json()["error"]["code"], -32001, "{seen:?}");
    assert_eq!(
        seen.json()["error"]["data"][0]["metadata"],
        json!({"taskId": task_id}),
        "{seen:?}"
    );
    let read = rpc(&addr, Some(&operator), "GetTask", json!({"id": task_id}));
    assert_eq!(
        read.json()["result"]["status"]["state"],
        "TASK_STATE_COMPLETED",
        "{read:?}"
    );
    let received = received_line(&records_dir, &task_id);
    assert_received_from(&records_dir, &received, "operator", None, "hello");

    // The extended card: any valid token, the v1.0 card with the capsule extension.
    let refused = rpc(&addr, None, "GetExtendedAgentCard", json!({}));
    assert_refused(&refused, 401, "unauthenticated", &realm);
    let extended = rpc(&addr, Some(&watcher), "GetExtendedAgentCard", json!({}));
    assert_eq!(extended.status, 200, "{extended:?}");
    let extended = extended.json()["result"].clone();
    assert_eq!(
        common::a2a_conformance::check_agent_card(&extended),
        Ok(()),
        "{extended:#}"
    );
    assert_eq!(extended["supportedInterfaces"][0]["protocolVersion"], "1.0");
    assert_eq!(
        extended["supportedInterfaces"][0]["url"],
        format!("http://{addr}")
    );
    assert_eq!(extended["capabilities"]["extendedAgentCard"], true);
    assert_eq!(
        common::card_capsule_params(&extended)["sessionId"],
        session_id.as_str()
    );
    assert_eq!(
        common::card_capsule_params(&extended)["planes"],
        json!(["files"])
    );
    let extended_uris: Vec<&Value> = extended["capabilities"]["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|extension| &extension["uri"])
        .collect();
    assert_eq!(
        extended_uris,
        [
            common::DOOR_EXTENSION_URI,
            common::CAPSULE_EXTENSION_URI,
            common::STREAM_EXTENSION_URI
        ]
    );
    assert_eq!(
        common::card_stream_frames(&extended),
        common::card_stream_frames(&card)
    );

    // The streaming methods are refused before any stream opens.
    for method in ["SendStreamingMessage", "murmur.WatchSession"] {
        let refused = rpc(&addr, None, method, message("m-s", "hello"));
        assert_refused(&refused, 401, "unauthenticated", &realm);
        assert_ne!(refused.header("content-type"), Some("text/event-stream"));
    }

    // The operator resource plane needs `resources/files`.
    let refused = request(&addr, "GET", "/resources/files", &[], "");
    assert_refused(&refused, 401, "unauthenticated", &realm);
    let refused = request(
        &addr,
        "GET",
        "/resources/files",
        &[("Authorization", &bearer(&watcher))],
        "",
    );
    assert_refused(
        &refused,
        403,
        "insufficient_scope",
        &format!(
            "Bearer realm=\"{CAPSULE_NAME}\", error=\"insufficient_scope\", scope=\"resources/files\""
        ),
    );
    let listed = request(
        &addr,
        "GET",
        "/resources/files",
        &[("Authorization", &bearer(&reader))],
        "",
    );
    assert_eq!(listed.status, 200, "{listed:?}");
    assert!(listed.body.contains("report.txt"), "{listed:?}");

    // An unknown path says nothing to a stranger and 404 to a caller who is let in.
    let refused = request(&addr, "GET", "/no-such-path", &[], "");
    assert_refused(&refused, 401, "unauthenticated", &realm);
    let absent = request(
        &addr,
        "GET",
        "/no-such-path",
        &[("Authorization", &bearer(&operator))],
        "",
    );
    assert_eq!(absent.status, 404, "{absent:?}");

    // The peer plane keeps its own authoriser: a handle is a peer's credential, not a door token.
    let peer = request(&addr, "GET", "/resources/peer/x", &[], "");
    assert_ne!(peer.status, 401, "{peer:?}");
    assert!(peer.header("www-authenticate").is_none(), "{peer:?}");
    assert_ne!(peer.json()["error"], "unauthenticated", "{peer:?}");

    // Refusals at the gate write nothing: the one task_start is the operator's task.
    assert_eq!(event_count(&records_dir, "task_start"), 1);
    assert_trace_has_no_token(&records_dir);
}

#[test]
fn public_door_ignores_authorization_and_has_no_extended_card() {
    if common::skip_without_host_support(
        "public_door_ignores_authorization_and_has_no_extended_card",
    ) {
        return;
    }
    let server = common::ScriptedServer::start(vec![end_turn(1, "one"), end_turn(2, "two")]);
    let home = driver_home();
    let project = agent_project(&server.endpoint, CAPSULE_NAME, "", QUEUE_SLEEP_YAML);
    let staged = stage_door(&home, &project.path().join("murmur.yaml"), None);
    assert!(staged.door_tokens().is_empty());
    let records_dir = staged.records_dir.clone();
    let addr = launch_door(staged);

    let card = request(&addr, "GET", "/.well-known/agent-card.json", &[], "").json();
    assert_eq!(card["securitySchemes"], json!({}));
    assert_eq!(card["securityRequirements"], json!([]));
    assert_eq!(card["capabilities"]["extendedAgentCard"], false);
    assert!(!common::card_capsule_params(&card)["sessionId"]
        .as_str()
        .unwrap()
        .is_empty());
    assert!(!common::card_door_methods(&card).contains(&"GetExtendedAgentCard"));

    for token in [None, Some("garbage")] {
        let sent = rpc(
            &addr,
            token,
            "SendMessage",
            returning_immediately(message("m-public", "hello")),
        );
        assert_eq!(sent.status, 200, "{sent:?}");
        let task_id = sent.json()["result"]["task"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        wait_completed(&addr, None, &task_id);
        let received = received_line(&records_dir, &task_id);
        assert_received_from(&records_dir, &received, "public", None, "hello");
    }

    for token in [None, Some("garbage")] {
        let answer = rpc(&addr, token, "GetExtendedAgentCard", json!({}));
        assert_eq!(answer.status, 200, "{answer:?}");
        let error = &answer.json()["error"];
        assert_eq!(error["code"], -32004, "{answer:?}");
        assert_eq!(
            error["data"][0]["reason"], "UNSUPPORTED_OPERATION",
            "{answer:?}"
        );
    }
    let absent = request(&addr, "GET", "/no-such-path", &[], "");
    assert_eq!(absent.status, 404);
}

/// A task a declared credential's token started is recorded as that credential's, by name, and
/// the operator's as the operator's; neither names a member, and no line carries a token.
#[test]
fn a_received_task_names_the_credential_that_let_it_in() {
    if common::skip_without_host_support("a_received_task_names_the_credential_that_let_it_in") {
        return;
    }
    let server = common::ScriptedServer::start(vec![end_turn(1, "one"), end_turn(2, "two")]);
    let home = driver_home();
    let project = agent_project(
        &server.endpoint,
        CAPSULE_NAME,
        "",
        &format!("{QUEUE_SLEEP_YAML}{CREDENTIALS_YAML}"),
    );
    let staged = stage_door(&home, &project.path().join("murmur.yaml"), None);
    let records_dir = staged.records_dir.clone();
    let tokens: Vec<(String, String)> = staged
        .door_tokens()
        .into_iter()
        .map(|(name, token)| (name, token.expose().to_string()))
        .collect();
    let token = |name: &str| {
        tokens
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, t)| t.clone())
            .unwrap()
    };
    let addr = launch_door(staged);

    for (who, caller, credential, text) in [
        ("alice", "credential", Some("alice"), "from alice"),
        ("operator", "operator", None, "from the operator"),
    ] {
        let sent = rpc(
            &addr,
            Some(&token(who)),
            "SendMessage",
            returning_immediately(message(&format!("m-{who}"), text)),
        );
        assert_eq!(sent.status, 200, "{sent:?}");
        let task_id = sent.json()["result"]["task"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        wait_completed(&addr, Some(&token(who)), &task_id);
        let received = received_line(&records_dir, &task_id);
        assert_received_from(&records_dir, &received, caller, credential, text);
    }
    assert_trace_has_no_token(&records_dir);
}

/// The `W-SEC-032` lines in `text`.
fn public_door_lines(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| line.contains("warning[W-SEC-032]"))
        .map(str::to_string)
        .collect()
}

/// `mur run`'s stderr once its door is up and anything staging printed has arrived.
fn stderr_after_launch(home: &Path, manifest: &Path, args: &[&str]) -> String {
    let run = MurRun::start(home, manifest, true, args, &[]);
    // Staging prints before the door is announced; its stderr is read on another thread.
    std::thread::sleep(Duration::from_millis(500));
    run.stderr()
}

#[test]
fn public_door_warning_names_what_a_stranger_reaches() {
    let server = common::ScriptedServer::start(vec![]);
    let home = driver_home();
    let project = agent_project(
        &server.endpoint,
        CAPSULE_NAME,
        "",
        &format!("{QUEUE_SLEEP_YAML}{EXPORTS_YAML}"),
    );
    let manifest = project.path().join("murmur.yaml");

    let exposed = stderr_after_launch(home.path(), &manifest, &["--bind", "0.0.0.0"]);
    let lines = public_door_lines(&exposed);
    assert_eq!(lines.len(), 1, "{exposed}");
    let line = &lines[0];
    assert!(
        line.starts_with(
            "warning[W-SEC-032]: the door is bound to 0.0.0.0 and network.authentication is not declared"
        ),
        "{line}"
    );
    for named in [
        "SendMessage, SendStreamingMessage, murmur.WatchSession, GetTask, ListTasks, CancelTask, \
         SubscribeToTask, murmur.StopSession, murmur.MarkDelivered",
        "the session id",
        "tools []",
        "shell: false",
        "network: true",
        "planes [files]",
        "#w-sec-032",
    ] {
        assert!(line.contains(named), "{named} missing from {line}");
    }

    let loopback = stderr_after_launch(home.path(), &manifest, &[]);
    assert!(public_door_lines(&loopback).is_empty(), "{loopback}");
}

#[test]
fn public_door_warning_is_silent_for_an_authenticated_door() {
    let server = common::ScriptedServer::start(vec![]);
    let home = driver_home();
    let project = agent_project(
        &server.endpoint,
        CAPSULE_NAME,
        "",
        &format!("{QUEUE_SLEEP_YAML}{AUTHENTICATION_YAML}"),
    );
    let stderr = stderr_after_launch(
        home.path(),
        &project.path().join("murmur.yaml"),
        &["--bind", "0.0.0.0"],
    );
    assert!(public_door_lines(&stderr).is_empty(), "{stderr}");
}

#[test]
fn tokens_stay_out_of_the_session() {
    if common::skip_without_host_support("tokens_stay_out_of_the_session") {
        return;
    }
    let server = common::ScriptedServer::start(vec![
        json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "model": "test-model",
            "content": [{
                "type": "tool_use",
                "id": "toolu_env",
                "name": "bash",
                "input": {"command": "export -p"}
            }],
            "stop_reason": "tool_use",
            "stop_sequence": Value::Null,
            "usage": {"input_tokens": 1, "output_tokens": 1}
        })
        .to_string(),
        end_turn(2, "environment read"),
    ]);
    let home = driver_home();
    let project = agent_project(
        &server.endpoint,
        CAPSULE_NAME,
        "  shell:\n    allow:\n      - bash\n",
        &format!("{QUEUE_SLEEP_YAML}{AUTHENTICATION_YAML}"),
    );
    let manifest = project.path().join("murmur.yaml");
    let run = MurRun::start(home.path(), &manifest, true, &[], &[]);
    let addr = run.url();
    let workdir = std::path::PathBuf::from(run.startup["workdir"].as_str().unwrap());
    let records_dir = std::path::PathBuf::from(run.startup["records_dir"].as_str().unwrap());
    let tokens: Vec<String> = ["operator", "watcher", "reader"]
        .into_iter()
        .map(|name| run.token(name))
        .collect();

    let sent = rpc(
        &addr,
        Some(&tokens[0]),
        "SendMessage",
        returning_immediately(message("m-env", "read env")),
    );
    assert_eq!(sent.status, 200, "{sent:?}");
    let task_id = sent.json()["result"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    wait_completed(&addr, Some(&tokens[0]), &task_id);

    // A refusal on the way: its body carries no token either.
    let refused = rpc(
        &addr,
        Some(&tokens[1]),
        "SendMessage",
        message("m-no", "no"),
    );
    assert_eq!(refused.status, 403);

    // End the capsule through its own teardown, so every file it writes is final.
    let stopped = assert_cmd::Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .args(["stop", "@1"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stopped = String::from_utf8_lossy(&stopped).to_string();
    assert!(!stopped.contains("mdt1."), "{stopped}");
    let mut run = run;
    let deadline = Instant::now() + Duration::from_secs(30);
    while run.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the capsule did not exit");
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(300));

    // The guest's environment names the session and carries no token.
    let tool_result = common::find_tool_result(&server.requests(), "toolu_env")
        .expect("the provider saw the tool result");
    let environment = common::extract_result_text(&tool_result);
    assert!(environment.contains("MURMUR_SESSION_ID"), "{environment}");
    assert!(!environment.contains("mdt1."), "{environment}");
    for request in server.requests() {
        assert!(
            !request.to_string().contains("mdt1."),
            "the provider saw a token"
        );
    }

    assert!(records_dir.join("trace.jsonl").exists());
    let stderr = run.stderr();
    for token in &tokens {
        assert_eq!(
            common::door_capsule::files_containing(&workdir, token),
            Vec::<std::path::PathBuf>::new(),
            "a session file carries a token"
        );
        assert_eq!(
            common::door_capsule::files_containing(&records_dir, token),
            Vec::<std::path::PathBuf>::new(),
            "a session record carries a token"
        );
        assert_eq!(
            common::door_capsule::files_containing(project.path(), token),
            Vec::<std::path::PathBuf>::new(),
            "a project file carries a token"
        );
        assert!(!stderr.contains(token.as_str()), "stderr carries a token");
    }
    assert!(!stderr.contains("mdt1."), "stderr carries a token");
}

// ── Retired scopes ────────────────────────────────────────────────────────────

/// A credential scope that is an A2A 0.3 method name is refused at load by `mur run` and
/// `mur doctor` alike, with a hint naming what replaces it. Never launched: every case refuses at
/// manifest parse, before an artifact is looked for.
#[test]
fn a_retired_scope_is_refused_naming_its_replacement() {
    let home = tempfile::tempdir().unwrap();
    for (retired, hint) in [
        ("tasks/get", "write 'GetTask' in place of 'tasks/get'"),
        (
            "message/send",
            "write 'SendMessage' in place of 'message/send'",
        ),
        (
            "message/stream",
            "write 'SendStreamingMessage' in place of 'message/stream'",
        ),
        (
            "tasks/cancel",
            "write 'CancelTask' in place of 'tasks/cancel'",
        ),
        (
            "agent/getAuthenticatedExtendedCard",
            "every authenticated caller may call GetExtendedAgentCard, so a credential lists no \
             scope for it",
        ),
        (
            "stream/watch",
            "write 'murmur.WatchSession' in place of 'stream/watch'",
        ),
        (
            "session/stop",
            "write 'murmur.StopSession' in place of 'session/stop'",
        ),
    ] {
        let project = agent_project(
            "http://127.0.0.1:1",
            CAPSULE_NAME,
            "",
            &format!(
                "network:\n  authentication:\n    scheme: bearer\n    credentials:\n      \
                 watcher:\n        scopes: [GetTask, {retired}]\n"
            ),
        );
        for args in [
            &["run", "--manifest", "murmur.yaml", "--explain-scope"][..],
            &["doctor"][..],
        ] {
            let output = common::door_capsule::mur(home.path(), &[])
                .current_dir(project.path())
                .args(args)
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(!output.status.success(), "{retired} {args:?}: {stderr}");
            assert!(
                stderr.contains("error[E-MAN-003]"),
                "{retired} {args:?}: {stderr}"
            );
            assert!(
                stderr.contains(&format!(
                    "'{retired}' is a retired name of a door method, and the door answers only \
                     the names its card lists"
                )),
                "{retired} {args:?}: {stderr}"
            );
            let hint_line = stderr
                .lines()
                .find(|line| line.trim_start().starts_with("hint:"))
                .unwrap_or_else(|| panic!("no hint line for {retired} {args:?}: {stderr}"));
            assert!(
                hint_line.contains(&format!("hint: {hint}"))
                    || hint_line.contains(&format!("hint: remove '{retired}': {hint}")),
                "{retired} {args:?}: {hint_line}"
            );
        }
    }
}
