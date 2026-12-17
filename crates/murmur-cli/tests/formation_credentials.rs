//! The door of a formation member, end to end: what a formation token reaches at the door it was
//! issued for, what it is refused at every other door, and what a token that does not verify gets.
//!
//! Each member is an in-process authenticated session staged with the `FormationMember` one
//! `FormationAuthority` built for it over one roster — `planner` may call `coder`, and `coder`
//! may call `reviewer` — exactly as `mur run` builds it from the bundle on its channel.

use crate::common;

use std::{sync::Arc, time::Duration};

use base64::Engine as _;
use capsule_runtime::mac_token::B64;
use capsule_runtime::{FormationAuthority, FormationId, FormationMember};
use common::door_capsule::{
    agent_project, bearer, driver_home, end_turn, launch_door, message, request,
    returning_immediately, rpc, stage_door, trace_events, Response, A2A_VERSION, QUEUE_SLEEP_YAML,
};
use serde_json::{json, Value};
use tempfile::TempDir;

const AUTHENTICATED: &str = "network:\n  authentication:\n    scheme: bearer\n";
const CONSENTS: &str =
    "exports:\n  peer_tasks:\n    accept: true\n  files:\n    root: out\n    mode: read-only\n";

/// One running member: its door, its session directory, its records directory and its operator
/// token.
struct Door {
    addr: String,
    workdir: std::path::PathBuf,
    records_dir: std::path::PathBuf,
    operator: String,
    _project: TempDir,
}

/// A queue+sleep authenticated member named `name` — consenting to peer tasks when `consents` —
/// staged as `member`, and launched.
fn door(
    home: &TempDir,
    endpoint: &str,
    name: &str,
    consents: bool,
    member: Option<Arc<FormationMember>>,
) -> Door {
    let exports = if consents { CONSENTS } else { "" };
    let project = agent_project(
        endpoint,
        name,
        "",
        &format!("{QUEUE_SLEEP_YAML}{exports}{AUTHENTICATED}"),
    );
    let staged = stage_door(home, &project.path().join("murmur.yaml"), member);
    let workdir = staged.accessible_workdir.clone();
    let records_dir = staged.records_dir.clone();
    let operator = staged.door_tokens()[0].1.expose().to_string();
    Door {
        addr: launch_door(staged),
        workdir,
        records_dir,
        operator,
        _project: project,
    }
}

fn member(authority: &FormationAuthority, name: &str, callees: &[&str]) -> Arc<FormationMember> {
    Arc::new(FormationMember::from_bundle(
        authority.member_bundle(name, callees),
    ))
}

fn send_with(addr: &str, authorization: &str, headers: &[(&str, &str)]) -> Response {
    let mut all = vec![("Authorization", authorization)];
    all.extend_from_slice(headers);
    request(
        addr,
        "POST",
        "/",
        &all,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "SendMessage", "params": message("m", "hello")})
            .to_string(),
    )
}

/// The 401 / 403 matrix of formation tokens at formation members' doors.
#[test]
fn a_formation_token_reaches_its_audience_and_nothing_else() {
    if common::skip_without_host_support("a_formation_token_reaches_its_audience_and_nothing_else")
    {
        return;
    }
    // Every answer takes a moment, so a task this test cancels or subscribes to is still live.
    let server = common::ScriptedServer::start_with_delay(
        (1..=8)
            .map(|n| end_turn(n, "done"))
            .collect::<Vec<String>>(),
        Duration::from_millis(1500),
    );
    let home = driver_home();
    let authority = FormationAuthority::generate(&FormationId::mint()).unwrap();
    let coder = door(
        &home,
        &server.endpoint,
        "coder",
        true,
        Some(member(&authority, "coder", &["reviewer"])),
    );
    let reviewer = door(
        &home,
        &server.endpoint,
        "reviewer",
        true,
        Some(member(&authority, "reviewer", &[])),
    );
    let planner_bundle = authority.member_bundle("planner", &["coder"]);
    let token = planner_bundle.calls[0].1.expose().to_string();
    let garbage = send_with(&coder.addr, "Bearer garbage", &[]);
    assert_eq!(garbage.status, 401, "{garbage:?}");
    assert_eq!(garbage.json()["error"], "invalid_token");

    // (a) At its audience: a task, and its state.
    let sent = rpc(
        &coder.addr,
        Some(&token),
        "SendMessage",
        returning_immediately(message("m-a", "hi")),
    );
    assert_eq!(sent.status, 200, "{sent:?}");
    let task_id = sent.json()["result"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let got = rpc(&coder.addr, Some(&token), "GetTask", json!({"id": task_id}));
    assert_eq!(got.status, 200, "{got:?}");
    assert!(got.json()["result"]["id"].is_string(), "{got:?}");
    // Every other method is the ordinary scope refusal, naming the member credential.
    for (method, path, scope) in [
        ("murmur.StopSession", "/", "murmur.StopSession"),
        ("murmur.MarkDelivered", "/", "murmur.MarkDelivered"),
        ("murmur.WatchSession", "/", "murmur.WatchSession"),
        ("", "/resources/files/x", "resources/files"),
    ] {
        let refused = if method.is_empty() {
            request(
                &coder.addr,
                "GET",
                path,
                &[("Authorization", &bearer(&token))],
                "",
            )
        } else {
            rpc(&coder.addr, Some(&token), method, json!({"id": task_id}))
        };
        assert_eq!(refused.status, 403, "{scope}: {refused:?}");
        let body = refused.json();
        assert_eq!(body["error"], "insufficient_scope", "{refused:?}");
        let text = body["message"].as_str().unwrap();
        assert!(
            text.contains("member:planner") && text.contains(scope),
            "{text}"
        );
    }
    // `SendMessage` and `SubscribeToTask` reach everything `SendStreamingMessage` would, so a
    // formation token is refused it before any task starts or any event stream opens.
    let streamed = rpc(
        &coder.addr,
        Some(&token),
        "SendStreamingMessage",
        message("m-s", "hi"),
    );
    assert_eq!(streamed.status, 403, "{streamed:?}");
    let body = streamed.json();
    assert_eq!(body["error"], "insufficient_scope", "{streamed:?}");
    let text = body["message"].as_str().unwrap();
    assert!(
        text.contains("member:planner") && text.contains("SendStreamingMessage"),
        "{text}"
    );
    assert_eq!(
        streamed.header("www-authenticate"),
        Some(
            "Bearer realm=\"coder\", error=\"insufficient_scope\", scope=\"SendStreamingMessage\""
        )
    );
    assert_eq!(streamed.header("content-type"), Some("application/json"));

    // (b) The same token at a door it was not issued for: 403 not_permitted, naming only the
    // member that presented it.
    let elsewhere = send_with(&reviewer.addr, &bearer(&token), &[]);
    assert_eq!(elsewhere.status, 403, "{elsewhere:?}");
    assert_eq!(
        elsewhere.header("www-authenticate"),
        Some("Bearer realm=\"reviewer\", error=\"insufficient_scope\"")
    );
    let body = elsewhere.json();
    assert_eq!(body["error"], "not_permitted");
    assert!(elsewhere.body.contains("planner"), "{}", elsewhere.body);
    assert!(
        !elsewhere.body.contains("reviewer") && !elsewhere.body.contains("coder"),
        "{}",
        elsewhere.body
    );

    // (c) Every token that does not verify is the garbage token's 401, byte for byte.
    let other = FormationAuthority::generate(&FormationId::mint()).unwrap();
    let foreign = other.member_bundle("planner", &["coder"]).calls[0]
        .1
        .expose()
        .to_string();
    let segments: Vec<&str> = token.split('.').collect();
    let readdressed = format!(
        "mft1.{}.{}",
        B64.encode(format!(
            r#"{{"formation":"{}","from":"planner","to":"reviewer"}}"#,
            authority.formation_id()
        )),
        segments[2]
    );
    let mut signature = B64.decode(segments[2]).unwrap();
    signature[0] ^= 0x01;
    let flipped = format!("mft1.{}.{}", segments[1], B64.encode(&signature));
    for forged in [&foreign, &readdressed, &flipped] {
        let refused = send_with(&coder.addr, &bearer(forged), &[]);
        assert_eq!(refused.status, 401, "{refused:?}");
        assert_eq!(refused.body, garbage.body);
        assert_eq!(
            refused.header("www-authenticate"),
            garbage.header("www-authenticate")
        );
    }
    let readdressed_at_reviewer = send_with(&reviewer.addr, &bearer(&readdressed), &[]);
    assert_eq!(readdressed_at_reviewer.status, 401);

    // (d) A session that is no member refuses every formation token.
    let outsider = door(&home, &server.endpoint, "coder", true, None);
    let refused = send_with(&outsider.addr, &bearer(&token), &[]);
    assert_eq!(refused.status, 401, "{refused:?}");
    assert_eq!(refused.json()["error"], "invalid_token");

    // (e) The operator's door token is unchanged.
    let operator = rpc(
        &coder.addr,
        Some(&coder.operator),
        "SendMessage",
        returning_immediately(message("m-op", "hi")),
    );
    assert_eq!(operator.status, 200, "{operator:?}");

    // (f) `CancelTask` reaches the tasks the member submitted itself, and no other: the
    // operator's task is `-32001`, as an id the door never held would be.
    let operator_task = operator.json()["result"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let not_its_own = rpc(
        &coder.addr,
        Some(&token),
        "CancelTask",
        json!({"id": operator_task}),
    );
    assert_eq!(not_its_own.status, 200, "{not_its_own:?}");
    assert_eq!(
        not_its_own.json()["error"]["code"],
        -32001,
        "{not_its_own:?}"
    );
    let canceled = rpc(
        &coder.addr,
        Some(&token),
        "CancelTask",
        json!({"id": task_id}),
    );
    assert_eq!(canceled.status, 200, "{canceled:?}");
    assert!(
        canceled.json()["error"].is_null() && canceled.json()["result"]["id"] == task_id.as_str(),
        "{canceled:?}"
    );

    // (f') `ListTasks` lists only the tasks the member started, and `SubscribeToTask` streams one
    // of them while refusing the operator's as an id the door never held.
    let listed = rpc(&coder.addr, Some(&token), "ListTasks", json!({}));
    assert_eq!(listed.status, 200, "{listed:?}");
    let listed = listed.json()["result"].clone();
    assert_eq!(listed["totalSize"], 1, "{listed}");
    assert_eq!(listed["tasks"][0]["id"], task_id.as_str(), "{listed}");
    let all = rpc(&coder.addr, Some(&coder.operator), "ListTasks", json!({}));
    assert_eq!(all.json()["result"]["totalSize"], 2, "{all:?}");
    let hidden = rpc(
        &coder.addr,
        Some(&token),
        "SubscribeToTask",
        json!({"id": operator_task}),
    );
    assert_eq!(hidden.header("content-type"), Some("application/json"));
    assert_eq!(hidden.json()["error"]["code"], -32001, "{hidden:?}");
    let watched = rpc(
        &coder.addr,
        Some(&token),
        "SendMessage",
        returning_immediately(message("m-watched", "hi")),
    );
    let watched_id = watched.json()["result"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (subscribed, events) =
        common::stream::subscribe(&coder.addr, Some(&token), &watched_id, false, None);
    assert_eq!(subscribed.status, 200, "{subscribed:?}");
    assert_eq!(events[0].kind(), "task", "{subscribed:?}");
    assert!(
        events
            .iter()
            .all(|event| event.task_id() == Some(&watched_id)),
        "{subscribed:?}"
    );
    assert_eq!(
        events.last().unwrap().state(),
        Some("TASK_STATE_COMPLETED"),
        "{subscribed:?}"
    );

    // (g) A member that does not consent refuses a peer task on a valid formation token.
    let auditor = door(
        &home,
        &server.endpoint,
        "auditor",
        false,
        Some(member(&authority, "auditor", &[])),
    );
    let to_auditor = authority.member_bundle("planner", &["auditor"]).calls[0]
        .1
        .expose()
        .to_string();
    let refused = send_with(
        &auditor.addr,
        &bearer(&to_auditor),
        &[
            ("x-murmur-task-origin", "peer"),
            ("x-murmur-task-trust", "trusted"),
        ],
    );
    assert_eq!(refused.status, 403, "{refused:?}");
    assert_eq!(refused.json()["error"], "peer_not_accepted");

    // The tasks the formation token started are recorded as `planner`'s; the operator's is the
    // operator's, and no member's.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let received = loop {
        let received: Vec<Value> = trace_events(&coder.records_dir)
            .into_iter()
            .filter(|event| event["event_type"] == "a2a_task_received")
            .collect();
        if received.len() >= 3 || std::time::Instant::now() >= deadline {
            break received;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let callers: Vec<(Option<&str>, Option<&str>, Option<&str>)> = received
        .iter()
        .map(|event| {
            (
                event["caller"].as_str(),
                event["caller_member"].as_str(),
                event["caller_credential"].as_str(),
            )
        })
        .collect();
    assert_eq!(
        callers,
        [
            (Some("member"), Some("planner"), None),
            (Some("operator"), None, None),
            (Some("member"), Some("planner"), None),
        ],
        "{received:?}"
    );
    let start = &trace_events(&coder.records_dir)[0];
    assert_eq!(start["formation_member"], "coder");
    assert_eq!(start["formation_callees"], json!(["reviewer"]));
    for door in [&coder, &reviewer, &auditor] {
        for dir in [&door.workdir, &door.records_dir] {
            assert!(
                common::door_capsule::files_containing(dir, "mft1.").is_empty(),
                "{}",
                dir.display()
            );
        }
    }
}

/// Polls `GetTask` under `token` until `task_id` reaches a terminal state, and returns it.
fn wait_terminal(addr: &str, token: &str, task_id: &str) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let task = rpc(addr, Some(token), "GetTask", json!({"id": task_id})).json();
        let state = task["result"]["status"]["state"]
            .as_str()
            .unwrap_or_default();
        if matches!(
            state,
            "TASK_STATE_COMPLETED"
                | "TASK_STATE_FAILED"
                | "TASK_STATE_CANCELED"
                | "TASK_STATE_REJECTED"
        ) {
            return task;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the task never ended: {task}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A finished task answers `GetTask` with how it ended — a completed one with its `response`
/// artifact, a failed one with its `status.message` — and a formation member reads only the tasks
/// it submitted itself. Another member's task is the same `-32001` an unknown id is; the
/// operator reads every task.
#[test]
fn a_task_answers_with_its_outcome_to_its_own_caller_only() {
    if common::skip_without_host_support("a_task_answers_with_its_outcome_to_its_own_caller_only") {
        return;
    }
    // The first task completes; the second gets a reply the driver cannot read, and fails.
    let server = common::ScriptedServer::start(vec![
        end_turn(1, "PLANNER-ANSWER"),
        "not a provider reply".to_string(),
    ]);
    let home = driver_home();
    let authority = FormationAuthority::generate(&FormationId::mint()).unwrap();
    let coder = door(
        &home,
        &server.endpoint,
        "coder",
        true,
        Some(member(&authority, "coder", &[])),
    );
    let planner = authority.member_bundle("planner", &["coder"]).calls[0]
        .1
        .expose()
        .to_string();
    let reviewer = authority.member_bundle("reviewer", &["coder"]).calls[0]
        .1
        .expose()
        .to_string();

    let sent = rpc(
        &coder.addr,
        Some(&planner),
        "SendMessage",
        returning_immediately(message("m-1", "answer")),
    );
    let completed_id = sent.json()["result"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let completed = wait_terminal(&coder.addr, &planner, &completed_id);
    assert_eq!(
        completed["result"]["status"]["state"], "TASK_STATE_COMPLETED",
        "{completed}"
    );
    assert_eq!(
        completed["result"]["artifacts"],
        json!([{
            "artifactId": "response",
            "name": "response",
            "parts": [{"text": "PLANNER-ANSWER", "mediaType": "text/plain"}]
        }]),
        "{completed}"
    );
    let message_of = |task: &Value| task["result"]["status"]["message"].clone();
    assert_eq!(message_of(&completed)["role"], "ROLE_AGENT", "{completed}");

    let sent = rpc(
        &coder.addr,
        Some(&planner),
        "SendMessage",
        returning_immediately(message("m-2", "fail")),
    );
    let failed_id = sent.json()["result"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let failed = wait_terminal(&coder.addr, &planner, &failed_id);
    assert_eq!(
        failed["result"]["status"]["state"], "TASK_STATE_FAILED",
        "{failed}"
    );
    assert!(failed["result"].get("artifacts").is_none(), "{failed}");
    // The final status a task whose driver response could not be read ends with: the
    // `task_failed` cause, and the driver's `error` text as the trace records it.
    assert_eq!(
        message_of(&failed)["parts"][0]["text"],
        "task failed (driver_error): driver: Anthropic stream ended with no stop_reason",
        "{failed}"
    );

    // Another member reads neither task, and is told what an unknown id is told.
    let unknown = rpc(
        &coder.addr,
        Some(&reviewer),
        "GetTask",
        json!({"id": "tsk_none"}),
    );
    assert_eq!(unknown.json()["error"]["code"], -32001, "{unknown:?}");
    for task_id in [&completed_id, &failed_id] {
        let refused = rpc(
            &coder.addr,
            Some(&reviewer),
            "GetTask",
            json!({"id": task_id}),
        );
        assert_eq!(refused.status, 200, "{refused:?}");
        // The error an unknown id gets, naming the id asked for.
        let mut expected = unknown.json()["error"].clone();
        expected["data"][0]["metadata"]["taskId"] = json!(task_id);
        assert_eq!(refused.json()["error"], expected, "{refused:?}");
        assert!(refused.json().get("result").is_none(), "{refused:?}");
    }

    // The operator reads both, exactly as their submitter does.
    for (task_id, as_submitter) in [(&completed_id, &completed), (&failed_id, &failed)] {
        let read = rpc(
            &coder.addr,
            Some(&coder.operator),
            "GetTask",
            json!({"id": task_id}),
        );
        assert_eq!(read.json()["result"], as_submitter["result"], "{read:?}");
    }
}

/// A callee's door keeps a member request id only on a request a formation token let in, and only
/// in the shape the runtime mints: `a2a_task_received.member_request_id` carries it then, and every
/// other task's line has no such key.
#[test]
fn the_door_keeps_a_member_request_id_only_beside_a_formation_token() {
    if common::skip_without_host_support(
        "the_door_keeps_a_member_request_id_only_beside_a_formation_token",
    ) {
        return;
    }
    let server = common::ScriptedServer::start(
        (1..=4)
            .map(|n| end_turn(n, "done"))
            .collect::<Vec<String>>(),
    );
    let home = driver_home();
    let authority = FormationAuthority::generate(&FormationId::mint()).unwrap();
    let coder = door(
        &home,
        &server.endpoint,
        "coder",
        true,
        Some(member(&authority, "coder", &["reviewer"])),
    );
    let planner = bearer(
        authority.member_bundle("planner", &["coder"]).calls[0]
            .1
            .expose(),
    );
    let operator = bearer(&coder.operator);
    let well_formed = "mrq_0193f4a6b2c87d1e9f0a1b2c3d4e5f60";
    let header = "x-murmur-member-request-id";
    let cases: [(&str, &str, Option<&str>); 4] = [
        ("m-a", &planner, Some(well_formed)),
        (
            "m-b",
            &planner,
            Some("mrq_0193F4A6B2C87D1E9F0A1B2C3D4E5F60"),
        ),
        ("m-c", &operator, Some(well_formed)),
        ("m-d", &planner, None),
    ];
    for (message_id, authorization, id) in cases {
        let mut headers = vec![("Authorization", authorization), A2A_VERSION];
        headers.extend(id.map(|id| (header, id)));
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "SendMessage",
            "params": returning_immediately(message(message_id, "hi"))})
        .to_string();
        let sent = request(&coder.addr, "POST", "/", &headers, &body);
        assert_eq!(sent.status, 200, "{message_id}: {sent:?}");
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let received = loop {
        let received: Vec<Value> = trace_events(&coder.records_dir)
            .into_iter()
            .filter(|event| event["event_type"] == "a2a_task_received")
            .collect();
        if received.len() >= 4 || std::time::Instant::now() >= deadline {
            break received;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(received.len(), 4, "{received:?}");
    let by_message = |id: &str| {
        received
            .iter()
            .find(|event| event["message_id"] == id)
            .unwrap_or_else(|| panic!("{id}: {received:?}"))
    };
    assert_eq!(by_message("m-a")["member_request_id"], well_formed);
    let keys = |event: &Value| -> Vec<String> {
        let mut keys: Vec<String> = event.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    };
    let mut with_id = keys(by_message("m-a"));
    with_id.retain(|key| key != "member_request_id");
    for id in ["m-b", "m-c", "m-d"] {
        let event = by_message(id);
        assert!(event.get("member_request_id").is_none(), "{id}: {event}");
    }
    assert_eq!(
        keys(by_message("m-b")),
        with_id,
        "a member's task, otherwise as before"
    );
    assert_eq!(keys(by_message("m-d")), with_id);
    assert_eq!(by_message("m-c")["caller"], "operator");
}
