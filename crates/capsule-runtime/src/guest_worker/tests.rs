use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::wire::{
    encode, read_frame, write_frame, FrameError, FromWorker, HostReply, HostRequest, HttpError,
    HttpRequestHead, HttpResponseHead, Reply, StreamEvent, ToWorker, MAX_FRAME_BYTES,
};
use super::*;
use crate::bindings::hook::exports::murmur::hook::lifecycle::{
    HookOutput, StageEvent, TaskEndEvent,
};
use crate::bindings::hook::murmur::task_io::read::IoError;
use crate::bindings::host::murmur::tool::run::{Status, ToolInput, ToolResult};
use crate::limits::{CallDeadline, CallDeadlines, ComponentRole, ExecutionLimits};
use crate::runtime::{ToolCallSpec, WasiPlan};
use crate::session_process::{ProcessCall, ProcessReply};

type Peers = Arc<Mutex<HashMap<WorkerKind, UnixStream>>>;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

/// Starts a `kind` worker whose end the test holds, and speaks its handshake.
fn peer_worker(workers: &Arc<GuestWorkers>, peers: &Peers, kind: WorkerKind) -> UnixStream {
    workers.start(kind);
    let mut stream = loop {
        if let Some(stream) = peers.lock().unwrap().remove(&kind) {
            break stream;
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    write_frame(
        &mut stream,
        &FromWorker::Hello {
            protocol: PROTOCOL_VERSION,
            version: "test".to_string(),
            pid: std::process::id(),
        },
    )
    .unwrap();
    match read_frame::<ToWorker>(&mut stream).unwrap() {
        ToWorker::Init { kind: told } => assert_eq!(told, kind),
        other => panic!("expected Init, got {other:?}"),
    }
    stream
}

fn spec(name: &str, env: Vec<(String, String)>) -> ToolCallSpec {
    ToolCallSpec {
        name: name.to_string(),
        role: ComponentRole::Tool,
        limits: ExecutionLimits::default(),
        wasi: WasiPlan {
            env,
            preopens: vec![crate::guest_roots::PlannedPreopen {
                host_path: "/tmp".into(),
                guest_path: ".".to_string(),
                read_only: false,
            }],
        },
        bus: false,
    }
}

fn hook_spec() -> crate::hooks::HookSpec {
    crate::hooks::HookSpec {
        name: "compact".into(),
        entry: "local/compact".into(),
        version: "0.1.0".into(),
        limits: ExecutionLimits::default(),
        wasi: WasiPlan {
            env: Vec::new(),
            preopens: Vec::new(),
        },
    }
}

fn round_trip<T: serde::Serialize + for<'de> serde::Deserialize<'de> + std::fmt::Debug>(
    message: &T,
) -> T {
    let frame = encode(message).unwrap();
    let len = u32::from_le_bytes(frame[..4].try_into().unwrap()) as usize;
    assert_eq!(len, frame.len() - 4, "the prefix is the body's length");
    read_frame(&mut frame.as_slice()).unwrap()
}

#[test]
fn every_frame_kind_round_trips() {
    let to_worker = vec![
        ToWorker::Init {
            kind: WorkerKind::Tools,
        },
        ToWorker::Load {
            req: 1,
            guest: 2,
            name: "tool-read".to_string(),
            form: vec![0, 1, 2, 255],
        },
        ToWorker::RunTool {
            req: 3,
            guest: 2,
            spec: Box::new(spec("tool-read", vec![("A".into(), "b".into())])),
            input: ToolInput {
                data: Some("{}".to_string()),
                log_path: None,
            },
        },
        ToWorker::Cancel { req: 3 },
        ToWorker::HostReply {
            host: 4,
            reply: HostReply::Http(Ok(HttpResponseHead {
                status: 200,
                headers: vec![("content-type".into(), b"text/plain".to_vec())],
            })),
        },
        ToWorker::HostReply {
            host: 5,
            reply: HostReply::Http(Err(HttpError::HttpRequestDenied)),
        },
        ToWorker::HostReply {
            host: 6,
            reply: HostReply::Input(Ok("yes".into())),
        },
        ToWorker::HostReply {
            host: 7,
            reply: HostReply::Process(ProcessReply::Found(Some("prc_1".into()))),
        },
        ToWorker::HostReply {
            host: 8,
            reply: HostReply::Refused("no".into()),
        },
        ToWorker::BodyChunk {
            stream: 4,
            bytes: b"data: x\n\n".to_vec(),
        },
        ToWorker::BodyEnd {
            stream: 4,
            error: Some(HttpError::DnsError {
                rcode: Some("address not available".into()),
                info_code: None,
            }),
        },
        ToWorker::HookOpen {
            req: 9,
            guest: 10,
            instance: 11,
            spec: Box::new(hook_spec()),
        },
        ToWorker::HookCall {
            req: 12,
            instance: 11,
            fn_name: "on-task-end".into(),
            arg: Box::new(crate::hooks::HookArg::TaskEnd(TaskEndEvent {
                task_id: "tsk_1".into(),
                exit_status: "ok".into(),
            })),
            purpose: crate::inference_import::HookInferencePurpose::Compaction,
        },
        ToWorker::HookStage {
            req: 13,
            guest: 10,
            spec: Box::new(hook_spec()),
            event: StageEvent {
                shell_allow: vec!["git".into()],
            },
        },
        ToWorker::HookClose { instance: 11 },
        ToWorker::DriverOpen {
            req: 14,
            guest: 15,
            instance: 16,
            name: "claude-code".into(),
            version: "0.5.0".into(),
        },
        ToWorker::DriverCall {
            req: 17,
            instance: 16,
            call: Box::new(crate::process_driver::DriverCall::Parse(vec![
                "end ok".into()
            ])),
        },
        ToWorker::DriverClose { instance: 16 },
        ToWorker::RunCapsule {
            req: 18,
            guest: 19,
            spec: Box::new(crate::runtime::CapsuleSpec {
                name: "script".into(),
                limits: ExecutionLimits::default(),
                wasi: WasiPlan {
                    env: vec![("MURMUR_SESSION_ID".into(), "s".into())],
                    preopens: Vec::new(),
                },
            }),
        },
        ToWorker::HostReply {
            host: 20,
            reply: HostReply::TaskIo(super::wire::TaskIoReply::Len(Err(IoError::NotGranted))),
        },
        ToWorker::HostReply {
            host: 21,
            reply: HostReply::Conversation(Err("not-granted".into())),
        },
        ToWorker::HostReply {
            host: 22,
            reply: HostReply::Capsule(Box::new(crate::runtime::CapsuleReply::Remove(Ok(true)))),
        },
        ToWorker::Shutdown,
    ];
    for message in &to_worker {
        let back = round_trip(message);
        assert_eq!(format!("{back:?}"), format!("{message:?}"));
    }
    let from_worker = vec![
        FromWorker::Hello {
            protocol: PROTOCOL_VERSION,
            version: "0.11.0-dev".into(),
            pid: 42,
        },
        FromWorker::Reply {
            req: 1,
            reply: Reply::Loaded(Ok(())),
        },
        FromWorker::Reply {
            req: 3,
            reply: Reply::Tool {
                result: Ok(ToolResult {
                    status: Status::Passed,
                    summary: None,
                    data: Some("ok".into()),
                    data_path: None,
                    truncated: false,
                    metadata: vec![("k".into(), "v".into())],
                    attachments: Vec::new(),
                }),
                deadlines: vec![CallDeadline {
                    component: "tool-read".into(),
                    role: ComponentRole::Tool,
                    call: "run".into(),
                    deadline_seconds: 1,
                    elapsed_ms: 1000,
                }],
            },
        },
        FromWorker::HostCall {
            host: 1,
            call: 3,
            request: HostRequest::Http(HttpRequestHead {
                method: "POST".into(),
                uri: "http://127.0.0.1:9/v1/messages".into(),
                headers: vec![("x".into(), vec![1, 2])],
                connect_timeout: Some(Duration::from_secs(1)),
                first_byte_timeout: None,
                between_bytes_timeout: None,
                has_options: true,
                body: b"{}".to_vec(),
            }),
        },
        FromWorker::HostCall {
            host: 2,
            call: 3,
            request: HostRequest::RequestInput {
                prompt: "why?".into(),
            },
        },
        FromWorker::HostCall {
            host: 3,
            call: 3,
            request: HostRequest::Process(ProcessCall::Read("prc_1".into(), 64)),
        },
        FromWorker::Event {
            call: 3,
            event: StreamEvent::ToolCallInputBytes {
                id: "c1".into(),
                bytes: 9,
            },
        },
        FromWorker::RunStarted {
            call: 3,
            deadline: Duration::from_secs(30),
        },
        FromWorker::Reply {
            req: 9,
            reply: Reply::HookOpened {
                result: Ok(vec!["on-session-start".into()]),
                deadlines: Vec::new(),
            },
        },
        FromWorker::Reply {
            req: 12,
            reply: Reply::Hook {
                result: Ok(Some(HookOutput::ReopenTask("again".into()))),
                deadlines: Vec::new(),
            },
        },
        FromWorker::Reply {
            req: 14,
            reply: Reply::Driver {
                result: Err(crate::process_driver::DriverError::CallFailed {
                    call: "parse".into(),
                    message: "trapped".into(),
                }),
                deadlines: Vec::new(),
            },
        },
        FromWorker::Reply {
            req: 18,
            reply: Reply::Capsule {
                result: Err(crate::runtime::CapsuleRunError::DeadlineExceeded { seconds: 3 }),
                deadlines: Vec::new(),
            },
        },
        FromWorker::HostCall {
            host: 4,
            call: 12,
            request: HostRequest::TaskIo(super::wire::TaskIoCall::ReadOutput(0, 64)),
        },
        FromWorker::HostCall {
            host: 5,
            call: 12,
            request: HostRequest::Conversation {
                cursor: None,
                limit: 10,
            },
        },
        FromWorker::HostCall {
            host: 6,
            call: 18,
            request: HostRequest::Capsule(Box::new(crate::runtime::CapsuleCall::Pull(
                "local/x".into(),
                "1.0.0".into(),
            ))),
        },
    ];
    for message in &from_worker {
        let back = round_trip(message);
        assert_eq!(format!("{back:?}"), format!("{message:?}"));
    }
}

/// An oversize length prefix is refused from the prefix alone: no body follows it, and none is
/// read or allocated.
#[test]
fn an_oversize_frame_is_refused_before_allocation() {
    let prefix = (MAX_FRAME_BYTES + 1).to_le_bytes();
    let result = read_frame::<ToWorker>(&mut prefix.as_slice());
    assert!(
        matches!(result, Err(FrameError::Oversize(len)) if len == MAX_FRAME_BYTES + 1),
        "{result:?}"
    );
    let max = u32::MAX.to_le_bytes();
    assert!(matches!(
        read_frame::<ToWorker>(&mut max.as_slice()),
        Err(FrameError::Oversize(_))
    ));
}

/// Every `wasi:http` error a guest can be shown crosses the connection as itself.
#[test]
fn http_errors_cross_as_the_code_the_guest_sees() {
    use wasmtime_wasi_http::Error as E;
    let cases = vec![
        E::HttpRequestDenied,
        E::ConnectionRefused,
        E::ConnectionTimeout,
        E::HttpResponseTimeout,
        E::DnsError {
            rcode: Some("x".into()),
            info_code: Some(3),
        },
        E::InternalError(Some("boom".into())),
        E::HttpRequestUriInvalid,
    ];
    for error in cases {
        let wire = http::to_wire(&error);
        let back = http::from_wire(round_trip(&wire));
        assert_eq!(back.to_string(), error.to_string());
    }
    let connect = E::Connect(std::io::Error::from(std::io::ErrorKind::ConnectionRefused));
    assert_eq!(http::to_wire(&connect), HttpError::ConnectionRefused);
    let tls = E::Tls(std::io::Error::other("bad cert"));
    assert_eq!(http::to_wire(&tls), HttpError::TlsProtocolError);
}

/// A host call naming a call id not in flight on its connection — never issued, or issued on
/// another worker's connection — is refused and runs nothing; the call in flight on its own
/// connection is answered.
#[test]
fn a_host_call_outside_its_own_call_is_refused() {
    let peers: Peers = Arc::default();
    let workers = GuestWorkers::new(Launcher::Peer(Arc::clone(&peers)));
    let mut tools = peer_worker(&workers, &peers, WorkerKind::Tools);
    let mut driver = peer_worker(&workers, &peers, WorkerKind::Driver);
    workers.ready().unwrap();
    let (call, _) = workers.register_test_call(WorkerKind::Tools);

    // The tools worker's call, named on the driver worker's connection.
    write_frame(
        &mut driver,
        &FromWorker::HostCall {
            host: 1,
            call,
            request: HostRequest::RequestInput { prompt: "p".into() },
        },
    )
    .unwrap();
    match read_frame::<ToWorker>(&mut driver).unwrap() {
        ToWorker::HostReply {
            host: 1,
            reply: HostReply::Refused(reason),
        } => assert!(reason.contains("not in flight"), "{reason}"),
        other => panic!("expected a refusal, got {other:?}"),
    }

    // A call id never issued, on the tools worker's own connection.
    write_frame(
        &mut tools,
        &FromWorker::HostCall {
            host: 2,
            call: u64::MAX,
            request: HostRequest::Process(ProcessCall::Find("x".into())),
        },
    )
    .unwrap();
    assert!(matches!(
        read_frame::<ToWorker>(&mut tools).unwrap(),
        ToWorker::HostReply {
            host: 2,
            reply: HostReply::Refused(_)
        }
    ));

    // The call in flight, on its own connection: answered by the call's own objects.
    write_frame(
        &mut tools,
        &FromWorker::HostCall {
            host: 3,
            call,
            request: HostRequest::RequestInput { prompt: "p".into() },
        },
    )
    .unwrap();
    match read_frame::<ToWorker>(&mut tools).unwrap() {
        ToWorker::HostReply {
            host: 3,
            reply: HostReply::Input(Err(error)),
        } => assert!(error.contains("outside an A2A task context"), "{error}"),
        other => panic!("expected the call's own answer, got {other:?}"),
    }
}

/// An event sent before a reply is applied before the reply resolves.
#[test]
fn events_before_a_reply_are_applied_before_it_resolves() {
    let peers: Peers = Arc::default();
    let workers = GuestWorkers::new(Launcher::Peer(Arc::clone(&peers)));
    let mut tools = peer_worker(&workers, &peers, WorkerKind::Tools);
    workers.ready().unwrap();
    let (call, events) = workers.register_test_call(WorkerKind::Tools);
    let rt = runtime();
    let req = 9_000_001;
    let pending = {
        let workers = Arc::clone(&workers);
        rt.spawn(async move {
            workers
                .request_for_test(
                    WorkerKind::Tools,
                    req,
                    ToWorker::Load {
                        req,
                        guest: 1,
                        name: "x".into(),
                        form: Vec::new(),
                    },
                )
                .await
        })
    };
    assert!(matches!(
        read_frame::<ToWorker>(&mut tools).unwrap(),
        ToWorker::Load { .. }
    ));
    write_frame(
        &mut tools,
        &FromWorker::Event {
            call,
            event: StreamEvent::Chunk("hello".into()),
        },
    )
    .unwrap();
    write_frame(
        &mut tools,
        &FromWorker::Reply {
            req,
            reply: Reply::Loaded(Ok(())),
        },
    )
    .unwrap();
    let reply = rt.block_on(pending).unwrap().unwrap();
    assert!(matches!(reply, Reply::Loaded(Ok(()))));
    assert!(
        events
            .chunks_emitted
            .load(std::sync::atomic::Ordering::SeqCst),
        "the chunk sent before the reply was applied by the time it resolved"
    );
}

/// Closing the worker side fails every pending request with the lost-worker error, within 1 s.
#[test]
fn a_closed_worker_fails_every_pending_request_within_a_second() {
    let peers: Peers = Arc::default();
    let workers = GuestWorkers::new(Launcher::Peer(Arc::clone(&peers)));
    let mut tools = peer_worker(&workers, &peers, WorkerKind::Tools);
    workers.ready().unwrap();
    let rt = runtime();
    let pending: Vec<_> = (0..3u64)
        .map(|n| {
            let workers = Arc::clone(&workers);
            let req = 9_100_000 + n;
            rt.spawn(async move {
                workers
                    .request_for_test(
                        WorkerKind::Tools,
                        req,
                        ToWorker::Load {
                            req,
                            guest: n,
                            name: "x".into(),
                            form: Vec::new(),
                        },
                    )
                    .await
            })
        })
        .collect();
    for _ in 0..3 {
        read_frame::<ToWorker>(&mut tools).unwrap();
    }
    let closed = std::time::Instant::now();
    drop(tools);
    for handle in pending {
        let result = rt
            .block_on(async { tokio::time::timeout(Duration::from_secs(1), handle).await })
            .expect("resolved within 1 s")
            .unwrap();
        let error = result.expect_err("a lost worker fails the request");
        assert!(
            error.contains("the tools guest worker") && error.contains("was lost"),
            "{error}"
        );
    }
    assert!(closed.elapsed() < Duration::from_secs(1));
    assert!(workers.lost().is_some(), "the session's loss latch is set");
}

/// Dropping a guest call's future tells its worker to drop the call.
#[test]
fn dropping_a_call_sends_cancel() {
    let peers: Peers = Arc::default();
    let workers = GuestWorkers::new(Launcher::Peer(Arc::clone(&peers)));
    let mut tools = peer_worker(&workers, &peers, WorkerKind::Tools);
    workers.ready().unwrap();
    let engine = crate::runtime::build_engine().unwrap();
    let component = crate::inference_import::test_support::driver_double(&engine, 0, "{}");
    let rt = runtime();
    let handle = {
        let workers = Arc::clone(&workers);
        rt.spawn(async move {
            let host = test_host();
            let deadlines = CallDeadlines::default();
            workers
                .run_tool(
                    WorkerKind::Tools,
                    &component,
                    spec("probe", Vec::new()),
                    host,
                    ToolInput {
                        data: None,
                        log_path: None,
                    },
                    &deadlines,
                )
                .await
        })
    };
    let load = read_frame::<ToWorker>(&mut tools).unwrap();
    let ToWorker::Load { req, .. } = load else {
        panic!("expected Load, got {load:?}");
    };
    write_frame(
        &mut tools,
        &FromWorker::Reply {
            req,
            reply: Reply::Loaded(Ok(())),
        },
    )
    .unwrap();
    let run = read_frame::<ToWorker>(&mut tools).unwrap();
    let ToWorker::RunTool { req: run_req, .. } = run else {
        panic!("expected RunTool, got {run:?}");
    };
    handle.abort();
    match read_frame::<ToWorker>(&mut tools).unwrap() {
        ToWorker::Cancel { req } => assert_eq!(req, run_req),
        other => panic!("expected Cancel, got {other:?}"),
    }
}

/// A worker that stops answering is killed once its call's bound has passed, and the loss names
/// the call it stopped answering in and says the supervisor killed it.
#[test]
fn an_unresponsive_worker_is_killed_and_named() {
    let peers: Peers = Arc::default();
    let workers = GuestWorkers::new(Launcher::Peer(Arc::clone(&peers)));
    let mut tools = peer_worker(&workers, &peers, WorkerKind::Tools);
    workers.ready().unwrap();
    let engine = crate::runtime::build_engine().unwrap();
    let component = crate::inference_import::test_support::driver_double(&engine, 0, "{}");
    let rt = runtime();
    let handle = {
        let workers = Arc::clone(&workers);
        rt.spawn(async move {
            let mut spec = spec("probe", Vec::new());
            // The shortest bound: twice the two-second wall grace, plus the unresponsive grace.
            spec.limits.deadline_seconds = 0;
            let deadlines = CallDeadlines::default();
            workers
                .run_tool(
                    WorkerKind::Tools,
                    &component,
                    spec,
                    test_host(),
                    ToolInput {
                        data: None,
                        log_path: None,
                    },
                    &deadlines,
                )
                .await
        })
    };
    let load = read_frame::<ToWorker>(&mut tools).unwrap();
    let ToWorker::Load { req, .. } = load else {
        panic!("expected Load, got {load:?}");
    };
    write_frame(
        &mut tools,
        &FromWorker::Reply {
            req,
            reply: Reply::Loaded(Ok(())),
        },
    )
    .unwrap();
    let run = read_frame::<ToWorker>(&mut tools).unwrap();
    assert!(matches!(run, ToWorker::RunTool { .. }), "{run:?}");
    // The worker holds its end open and never answers.
    let error = rt
        .block_on(handle)
        .unwrap()
        .expect_err("an unanswered call fails");
    assert!(
        error.contains("the tools guest worker")
            && error.contains("while running tool 'probe'")
            && error.contains("it stopped answering and was killed"),
        "{error}"
    );
    assert_eq!(workers.lost().as_deref(), Some(error.as_str()));
    drop(tools);
}

fn test_host() -> crate::runtime::ToolCallHost {
    crate::runtime::ToolCallHost {
        http_hooks: crate::runtime::NetworkPolicyHooks {
            network_allow_rules: Vec::new(),
            gateway: None,
            formation: None,
            task_provenance: None,
            member_requests: None,
            network_requests: None,
            credential_refusals: None,
            gateway_call: None,
        },
        events: crate::stream_events::StreamEventsTarget {
            sse: None,
            task: None,
            chunks_emitted: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            streamed_text: None,
            tool_calls: None,
        },
        input: crate::runtime::InputWiring::unavailable(),
        process: crate::session_process::ProcessAccess::Unavailable(
            crate::session_process::unavailable::NOT_AGENT_TOOL_CALL,
        ),
        bus: crate::bus::BusLink::none(),
    }
}

/// A tool run through a real worker server (on a thread) returns what the guest returned.
#[test]
fn a_tool_runs_in_a_thread_worker() {
    let workers = GuestWorkers::new(Launcher::Thread);
    let engine = crate::runtime::build_engine().unwrap();
    let component = crate::inference_import::test_support::driver_double(
        &engine,
        0,
        r#"{"stop_reason":"end_turn"}"#,
    );
    let workdir = tempfile::TempDir::new().unwrap();
    let mut spec = spec("probe", Vec::new());
    spec.wasi.preopens[0].host_path = workdir.path().to_path_buf();
    let rt = runtime();
    let result = rt.block_on(workers.run_tool(
        WorkerKind::Tools,
        &component,
        spec,
        test_host(),
        ToolInput {
            data: Some("{}".into()),
            log_path: None,
        },
        &CallDeadlines::default(),
    ));
    let result = result.expect("the tool ran");
    assert_eq!(
        result.data.as_deref(),
        Some(r#"{"stop_reason":"end_turn"}"#)
    );
    assert_eq!(workers.started_kinds(), vec![WorkerKind::Tools]);
}

/// The value, its hex, both base64 alphabets and its sha256: every form a key could leak in.
fn leak_forms(secret: &str) -> Vec<Vec<u8>> {
    use base64::Engine as _;
    let hex: String = secret.bytes().map(|b| format!("{b:02x}")).collect();
    vec![
        secret.as_bytes().to_vec(),
        hex.into_bytes(),
        base64::engine::general_purpose::STANDARD
            .encode(secret)
            .into_bytes(),
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(secret)
            .into_bytes(),
        murmur_artifact::sha256_hex(secret.as_bytes()).into_bytes(),
    ]
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// No supervisor-to-worker frame carries the gateway key, while the driver's environment does
/// carry the gateway and inference endpoints.
#[test]
fn no_credential() {
    use crate::credential_gateway::{CredentialGateway, GatewayMetering};
    const CANARY: &str = "sk-canary-guest-worker-7f3a9c";
    let gateway = Arc::new(
        CredentialGateway::new(
            "driver-probe",
            "http://127.0.0.1:9",
            murmur_artifact::UpstreamAuth {
                header: "Authorization".to_string(),
                value: "Bearer {key}".to_string(),
            },
            Some(Arc::new(
                crate::gateway_credential::GatewayCredential::resolve(
                    "driver-probe",
                    &murmur_artifact::ApiKeyReference::Literal(CANARY.to_string()),
                    None,
                )
                .unwrap(),
            )),
            GatewayMetering::Unmetered,
        )
        .unwrap(),
    );
    let tap = Arc::new(Mutex::new(Vec::new()));
    let workers = GuestWorkers::new_tapped(Launcher::Thread, Arc::clone(&tap));
    let engine = crate::runtime::build_engine().unwrap();
    let component = crate::inference_import::test_support::driver_double(&engine, 0, "{}");
    let workdir = tempfile::TempDir::new().unwrap();
    let inference_env = vec![(
        "MURMUR_INFERENCE_ENDPOINT".to_string(),
        gateway.guest_endpoint(),
    )];
    let policy = crate::types::CapabilityPolicy::default();
    let member_requests = crate::member_request::MemberRequests::default();
    let deadlines = CallDeadlines::default();
    let (spec, host) = crate::runtime::prepare_tool_call(
        crate::runtime::ToolInvokeEnv {
            engine: &engine,
            accessible_workdir: workdir.path(),
            runtime_dir: None,
            extra_roots: &[],
            inference_env: &inference_env,
            capability_policy: &policy,
            network_allow_rules: &[],
            artifact_grant: None,
            gateway: Some(&gateway),
            formation: None,
            task_provenance: None,
            role: ComponentRole::Driver,
            call_deadlines: &deadlines,
            member_requests: &member_requests,
            network_requests: &crate::network_request::NetworkRequests::default(),
            task_id: None,
            process: crate::session_process::ProcessAccess::Unavailable(
                crate::session_process::unavailable::DRIVER,
            ),
            credential_refusals: None,
            gateway_call: None,
        },
        crate::runtime::ToolA2aWiring::silent(),
        "driver-probe",
    )
    .unwrap();
    let names: Vec<_> = spec
        .wasi
        .env
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert!(names.contains(&"MURMUR_INFERENCE_ENDPOINT"), "{names:?}");
    assert!(names.contains(&"MURMUR_GATEWAY_ENDPOINT"), "{names:?}");
    let rt = runtime();
    rt.block_on(workers.run_tool(
        WorkerKind::Driver,
        &component,
        spec,
        host,
        ToolInput {
            data: Some("{}".into()),
            log_path: None,
        },
        &deadlines,
    ))
    .expect("the driver ran in its worker");
    let frames = tap.lock().unwrap();
    assert!(frames.len() >= 2, "Load and RunTool were tapped");
    let run_frame = frames
        .iter()
        .find(|frame| contains(frame, b"MURMUR_GATEWAY_ENDPOINT"))
        .expect("the RunTool frame carries the environment");
    assert!(contains(run_frame, b"MURMUR_INFERENCE_ENDPOINT"));
    for frame in frames.iter() {
        for form in leak_forms(CANARY) {
            assert!(
                !contains(frame, &form),
                "a supervisor-to-worker frame carries a form of the gateway key"
            );
        }
    }
}

/// A launcher naming a missing program, a worker answering with the wrong protocol version, and
/// a worker refusing its environment each refuse with `E-RUN-066` naming the kind and the reason.
#[test]
fn refuses() {
    let workers = GuestWorkers::new(Launcher::Process {
        program: "/nonexistent/murmur-guest-worker".into(),
    });
    workers.start(WorkerKind::Tools);
    let error = workers.ready().expect_err("a missing program cannot start");
    assert!(
        matches!(error, RuntimeError::GuestWorkerStart(_)),
        "{error:?}"
    );
    let text = error.to_string();
    assert!(
        text.starts_with("the tools guest worker could not be started:")
            && text.contains("/nonexistent/murmur-guest-worker"),
        "{text}"
    );

    fn wrong_protocol(_kind: WorkerKind, mut stream: UnixStream) {
        let _ = write_frame(
            &mut stream,
            &FromWorker::Hello {
                protocol: PROTOCOL_VERSION + 98,
                version: "9.9.9".into(),
                pid: 1,
            },
        );
        let _ = read_frame::<ToWorker>(&mut stream);
    }
    let workers = GuestWorkers::new(Launcher::ThreadServing(wrong_protocol));
    workers.start(WorkerKind::Driver);
    let error = workers.ready().expect_err("a wrong protocol is refused");
    let text = error.to_string();
    assert!(
        text.starts_with("the driver guest worker could not be started:")
            && text.contains(&format!("protocol {}", PROTOCOL_VERSION + 98)),
        "{text}"
    );

    const REFUSAL: &str =
        "it refused to start: its environment holds variables mur did not set: FOO";
    fn refusing(_kind: WorkerKind, mut stream: UnixStream) {
        let _ = write_frame(
            &mut stream,
            &FromWorker::Refused {
                reason: REFUSAL.into(),
            },
        );
    }
    let workers = GuestWorkers::new(Launcher::ThreadServing(refusing));
    workers.start(WorkerKind::Driver);
    let error = workers
        .ready()
        .expect_err("a refusing worker does not start");
    assert!(
        matches!(error, RuntimeError::GuestWorkerStart(_)),
        "{error:?}"
    );
    // The worker's reason is the whole reason, not a report of an unexpected first frame.
    assert_eq!(
        error.to_string(),
        format!("the driver guest worker could not be started: {REFUSAL}")
    );
}

/// On macOS the names CoreFoundation sets before `main` (prefix `__CF_`) are not refused; on
/// every other platform each name is. The result is sorted and deduplicated.
#[test]
fn unexpected_variables_drop_only_the_macos_platform_prefix() {
    let names = |list: &[&str]| -> Vec<std::ffi::OsString> {
        list.iter().map(std::ffi::OsString::from).collect()
    };
    let cases: &[(&[&str], bool, &[&str])] = &[
        (&["__CF_USER_TEXT_ENCODING", "__CF_ANY_OTHER"], true, &[]),
        (
            &[
                "FOO",
                "__CFX",
                "__CF_USER_TEXT_ENCODING",
                "CF_USER_TEXT_ENCODING",
                "__CF_ANY_OTHER",
            ],
            true,
            &["CF_USER_TEXT_ENCODING", "FOO", "__CFX"],
        ),
        (
            &["__CF_USER_TEXT_ENCODING", "FOO", "__CF_ANY_OTHER"],
            false,
            &["FOO", "__CF_ANY_OTHER", "__CF_USER_TEXT_ENCODING"],
        ),
        (&["FOO", "BAZ", "FOO"], false, &["BAZ", "FOO"]),
        (&[], false, &[]),
    ];
    for (input, macos, expected) in cases {
        assert_eq!(
            unexpected_variables(names(input), *macos),
            expected
                .iter()
                .map(|name| name.to_string())
                .collect::<Vec<_>>(),
            "{input:?}, macos = {macos}"
        );
    }
}

/// Each store creation site refuses under supervisor placement and is allowed in a worker or a
/// process that registered no worker processes.
#[test]
fn guard() {
    let sites = [
        StoreSite::Tool,
        StoreSite::Driver,
        StoreSite::Hook,
        StoreSite::ProcessDriver,
        StoreSite::Capsule,
    ];
    for site in sites {
        let refused =
            store_allowed(Placement::Supervisor, site).expect_err("no store in the supervisor");
        assert!(
            refused
                .to_string()
                .contains("guests run only in guest workers"),
            "{refused}"
        );
        assert!(store_allowed(Placement::Worker, site).is_ok());
        assert!(store_allowed(Placement::Unsplit, site).is_ok());
    }
}

#[test]
fn the_entry_is_recognised_only_as_the_first_argument() {
    let args = |list: &[&str]| -> Vec<std::ffi::OsString> {
        list.iter().map(std::ffi::OsString::from).collect()
    };
    assert_eq!(
        entry_kind(args(&["mur", ENTRY, "tools"])),
        Some(WorkerEntry::Kind(WorkerKind::Tools))
    );
    assert_eq!(
        entry_kind(args(&["/usr/bin/mur", ENTRY, "hooks"])),
        Some(WorkerEntry::Kind(WorkerKind::Hooks))
    );
    assert_eq!(entry_kind(args(&["mur", ENTRY])), Some(WorkerEntry::Misuse));
    assert_eq!(
        entry_kind(args(&["mur", ENTRY, "tools", "x"])),
        Some(WorkerEntry::Misuse)
    );
    assert_eq!(
        entry_kind(args(&["mur", ENTRY, "shell"])),
        Some(WorkerEntry::Misuse)
    );
    assert_eq!(entry_kind(args(&["mur", "run", ENTRY])), None);
    assert_eq!(entry_kind(args(&["mur"])), None);
}

#[test]
fn the_lost_worker_message_names_kind_pid_call_and_exit() {
    let message = supervisor::lost_message(
        WorkerKind::Hooks,
        Some(77),
        Some("hook 'sleep-hook'"),
        "was killed by signal 9 (SIGKILL)",
        "",
    );
    assert_eq!(
        message,
        "the hooks guest worker (pid 77) was lost while running hook 'sleep-hook': it was killed \
         by signal 9 (SIGKILL); the task failed and the session ended"
    );
}

/// A lost or refused worker whose guest-worker cgroup counted an `oom_kill` or a refused fork
/// names the declared limit and its value; with neither counter, nothing is added.
#[test]
fn a_lost_guest_worker_names_the_cgroup_limit_it_reached() {
    let memory = supervisor::limit_suffix("cgroup_memory_bytes", "268435456");
    assert_eq!(
        memory,
        "; the guest-worker cgroup reached capabilities.resources.cgroup_memory_bytes \
         (268435456 bytes)"
    );
    let pids = supervisor::limit_suffix("cgroup_pids_max", "64");
    assert_eq!(
        pids,
        "; the guest-worker cgroup reached capabilities.resources.cgroup_pids_max (64)"
    );
    assert_eq!(
        supervisor::lost_message(
            WorkerKind::Driver,
            Some(9),
            Some("capsule 'balloon'"),
            "was killed by signal 9 (SIGKILL)",
            &memory,
        ),
        "the driver guest worker (pid 9) was lost while running capsule 'balloon': it was killed \
         by signal 9 (SIGKILL); the guest-worker cgroup reached \
         capabilities.resources.cgroup_memory_bytes (268435456 bytes); the task failed and the \
         session ended"
    );
    assert_eq!(
        supervisor::start_error(WorkerKind::Tools, "it did not say hello: eof", &pids).to_string(),
        crate::errors::RuntimeError::GuestWorkerStart(
            "the tools guest worker could not be started: it did not say hello: eof; the \
             guest-worker cgroup reached capabilities.resources.cgroup_pids_max (64)"
                .to_string()
        )
        .to_string()
    );
    assert_eq!(
        supervisor::start_error(WorkerKind::Tools, "it did not say hello: eof", "").to_string(),
        crate::errors::RuntimeError::GuestWorkerStart(
            "the tools guest worker could not be started: it did not say hello: eof".to_string()
        )
        .to_string()
    );
}

/// The kernel's counters pick the suffix: none on a fresh guest-worker cgroup, the pids limit once
/// `pids.max` refuses a fork in it, the memory limit once the kernel OOM-kills a task in it.
#[cfg(target_os = "linux")]
#[test]
fn a_guest_worker_cgroup_reports_the_limit_its_counters_show() {
    let test = "a_guest_worker_cgroup_reports_the_limit_its_counters_show";
    if crate::cgroup::skip_without_host_support(test) {
        return;
    }
    let policy = crate::types::CapabilityPolicy {
        shell_allow: vec!["bash".to_string()],
        resources: crate::resources::HostResourceLimits {
            cgroup_pids_max: 1,
            cgroup_memory_bytes: 64 << 20,
            ..Default::default()
        },
        ..Default::default()
    };
    let scope = crate::cgroup::prepare_worker_scope(&policy, "ses_worker_counters")
        .expect("this host delegates a cgroup scope")
        .expect("a shell grant requires the guest-worker cgroup");
    assert_eq!(scope.reached_limit(), None);

    // `sh` alone fills `pids.max` 1, so its one fork is refused (`sh` gives up at once, where
    // `bash` retries for seconds).
    let in_scope = |shell: &str, script: &str| {
        use std::os::unix::process::CommandExt;
        let joining = Arc::clone(&scope);
        let mut command = std::process::Command::new(shell);
        command
            .args(["-c", script])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        // SAFETY: `join_current_process` is one `write` to a descriptor opened before the fork.
        #[allow(unsafe_code)]
        unsafe {
            command.pre_exec(move || joining.join_current_process());
        }
        command.status().unwrap()
    };
    in_scope("sh", "/bin/true; exit 0");
    assert_eq!(
        scope.reached_limit(),
        Some(("cgroup_pids_max", "1".to_string()))
    );

    // Now with room to fork, a shell that holds 256 MiB in a variable outgrows `memory.max`.
    std::fs::write(scope.path().join("pids.max"), "16").unwrap();
    let hog = in_scope(
        "bash",
        "x=$(head -c 268435456 /dev/zero | tr '\\0' a); exit 0",
    );
    assert!(!hog.success(), "{hog:?}");
    assert_eq!(
        scope.reached_limit(),
        Some(("cgroup_memory_bytes", (64u64 << 20).to_string()))
    );
}

/// Each worker's blocking-thread bound, and the worst-case task count of all three workers, which
/// a declared `cgroup_pids_max` of 64 must leave headroom over.
#[test]
fn guest_worker_task_counts_stay_within_48() {
    assert_eq!(WorkerKind::Tools.blocking_threads(), 14);
    assert_eq!(WorkerKind::Driver.blocking_threads(), 7);
    assert_eq!(WorkerKind::Hooks.blocking_threads(), 7);
    assert_eq!(WorkerKind::Tools.worst_case_tasks(), 22);
    assert_eq!(WorkerKind::Driver.worst_case_tasks(), 13);
    assert_eq!(WorkerKind::Hooks.worst_case_tasks(), 13);
    assert_eq!(
        [WorkerKind::Driver, WorkerKind::Tools, WorkerKind::Hooks]
            .iter()
            .map(|kind| kind.worst_case_tasks())
            .sum::<usize>(),
        super::WORKERS_WORST_CASE_TASKS
    );
    assert_eq!(
        super::WORKERS_WORST_CASE_TASKS,
        48,
        "the documented worst case"
    );
}

/// Every place that creates a store refuses on a supervisor's thread before it creates one: the
/// tool and driver store, a hook instance's store and its `on-stage` store, the process driver's
/// store and a script capsule root's store.
#[test]
fn guard_refuses_at_every_store_site() {
    let engine = crate::runtime::build_engine().unwrap();
    // The empty component: magic, the component version and layer, and no sections.
    let component = wasmtime::component::Component::new(
        &engine,
        [0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00],
    )
    .unwrap();
    let workdir = tempfile::TempDir::new().unwrap();
    let refused = |error: String, site: &str| {
        assert!(
            error.contains("refused to create a store") && error.contains(site),
            "{site}: {error}"
        );
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    with_placement(Placement::Supervisor, || {
        rt.block_on(async {
            for (role, site) in [
                (ComponentRole::Tool, "a tool"),
                (ComponentRole::Driver, "an inference driver"),
            ] {
                let mut spec = spec("probe", Vec::new());
                spec.role = role;
                spec.wasi.preopens[0].host_path = workdir.path().to_path_buf();
                let error = crate::runtime::execute_tool_call(
                    &engine,
                    &spec,
                    crate::runtime::ToolHostSide::Local(Box::new(test_host())),
                    &CallDeadlines::default(),
                    &component,
                    ToolInput {
                        data: None,
                        log_path: None,
                    },
                )
                .await
                .expect_err("no tool or driver store in the supervisor");
                refused(error, site);
            }

            let (instance, stage) =
                crate::hooks::guard_probe(&engine, &component, workdir.path()).await;
            refused(instance.expect_err("no hook store"), "a hook");
            refused(stage.expect_err("no on-stage store"), "a hook");

            let error = crate::process_driver::ProcessDriver::instantiate(
                &engine,
                &component,
                "probe",
                "1.0.0",
                CallDeadlines::default(),
            )
            .await
            .err()
            .expect("no process driver store");
            refused(error.to_string(), "a process driver");

            let (link, _peer) = super::worker::detached_link();
            let error = crate::runtime::run_capsule_guest(
                &engine,
                &component,
                &crate::runtime::CapsuleSpec {
                    name: "probe".to_string(),
                    limits: ExecutionLimits::default(),
                    wasi: WasiPlan {
                        env: Vec::new(),
                        preopens: Vec::new(),
                    },
                },
                link,
                &CallDeadlines::default(),
            )
            .await
            .expect_err("no capsule store");
            refused(
                error.into_runtime().to_string(),
                "a script capsule's component",
            );
        });
    });
}

/// A worker process holds its connection and stdio and nothing else: a pipe whose write end the
/// supervisor held, inheritable, while the worker was started reaches end of file as soon as the
/// supervisor closes its own copy, while the worker still runs.
#[test]
#[allow(unsafe_code)]
fn a_worker_inherits_no_descriptor_past_its_connection() {
    use std::io::Read;
    use std::os::fd::FromRawFd;

    let dir = tempfile::TempDir::new().unwrap();
    let program = dir.path().join("worker.sh");
    std::fs::write(&program, "#!/bin/sh\nexec /bin/sleep 30\n").unwrap();
    std::fs::set_permissions(
        &program,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();

    let mut fds = [0; 2];
    // SAFETY: `pipe` writes two descriptors into the array it is given. Neither is close-on-exec,
    // so only the launcher keeps the write end out of the worker.
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    // SAFETY: both descriptors were just created and are owned here alone.
    let (mut read_end, write_end) = unsafe {
        (
            std::fs::File::from_raw_fd(fds[0]),
            std::fs::File::from_raw_fd(fds[1]),
        )
    };

    let (_ours, child) = super::launch::start_worker(
        &Launcher::Process {
            program: program.clone(),
        },
        WorkerKind::Tools,
        None,
    )
    .expect("the worker starts");
    let mut child = child.expect("a worker process");
    drop(write_end);

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 1];
        let _ = tx.send(read_end.read(&mut buf).map(|read| read == 0));
    });
    let eof = rx.recv_timeout(Duration::from_secs(5));
    let still_running = matches!(child.try_wait(), Ok(None));
    let _ = child.kill();
    let _ = child.wait();
    assert!(still_running, "the worker ran while the pipe was read");
    assert!(
        matches!(eof, Ok(Ok(true))),
        "the pipe reached end of file with the worker running: {eof:?}"
    );
}

/// A worker process's hello must name the pid it was started as: any other pid is refused, so
/// the supervisor never signals a process it did not start.
#[test]
fn a_hello_naming_another_pid_is_refused() {
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    std::thread::spawn(move || {
        let _ = write_frame(
            &mut theirs,
            &FromWorker::Hello {
                protocol: PROTOCOL_VERSION,
                version: "test".into(),
                pid: 1,
            },
        );
        let _ = read_frame::<ToWorker>(&mut theirs);
    });
    let error = super::supervisor::handshake_for_test(WorkerKind::Tools, &ours, Some(4_000_000))
        .expect_err("a foreign pid is refused");
    assert!(
        error.contains("said hello as pid 1") && error.contains("started as pid 4000000"),
        "{error}"
    );
}

/// A worker process with a sandbox is spawned through `sandbox::prepare_enforcement`, the path
/// every shell command takes: a failure of that step (forced) is the worker's start failure, and
/// no process is started.
#[test]
fn a_confined_worker_is_spawned_through_prepare_enforcement() {
    let workdir = tempfile::tempdir().unwrap();
    let sandbox = super::launch::WorkerSandbox {
        enforcement: crate::sandbox::ShellEnforcement::environment_only().with_test_session_dirs(),
        workdir: workdir.path().to_path_buf(),
    };
    crate::sandbox::FORCE_PREPARE_FAILURE.with(|flag| flag.set(true));
    let started = super::launch::start_worker(
        &Launcher::Process {
            program: std::path::PathBuf::from("/bin/true"),
        },
        WorkerKind::Tools,
        Some(&sandbox),
    );
    crate::sandbox::FORCE_PREPARE_FAILURE.with(|flag| flag.set(false));
    let error = started.expect_err("the forced enforcement failure refuses the start");
    assert!(error.contains("forced by test seam"), "{error}");
}

/// The committed `counter-tool` fixture, compiled with the session engine.
fn counter_tool(engine: &wasmtime::Engine) -> wasmtime::component::Component {
    let wasm = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../murmur-cli/tests/fixtures/counter-tool/tool/counter-tool.wasm");
    wasmtime::component::Component::from_file(engine, wasm).expect("counter-tool compiles")
}

fn counter_input(op: &str) -> ToolInput {
    ToolInput {
        data: Some(format!(r#"{{"op":"{op}"}}"#)),
        log_path: None,
    }
}

/// A code mode instance keeps its state from one call to the next, and another instance id is a
/// fresh instance.
#[test]
fn code_mode_instance_keeps_its_state_in_a_thread_worker() {
    let workers = GuestWorkers::new(Launcher::Thread);
    let engine = crate::runtime::build_engine().unwrap();
    let component = counter_tool(&engine);
    let workdir = tempfile::TempDir::new().unwrap();
    let mut spec = spec("counter-tool", Vec::new());
    spec.wasi.preopens[0].host_path = workdir.path().to_path_buf();
    let rt = runtime();
    let call = |instance: u64| {
        rt.block_on(workers.run_session_tool(
            WorkerKind::Tools,
            &component,
            spec.clone(),
            test_host(),
            counter_input("incr"),
            &CallDeadlines::default(),
            instance,
        ))
        .expect("the worker answered")
    };
    let data = |reply: crate::code_mode::SessionToolReply| {
        assert!(reply.ended.is_none(), "{reply:?}");
        reply.result.expect("the call returned").data.unwrap()
    };
    assert_eq!(data(call(7001)), "count=1");
    assert_eq!(data(call(7001)), "count=2");
    assert_eq!(data(call(7002)), "count=1");
    workers.close_session_tool(7001);
    assert_eq!(data(call(7002)), "count=2");
}

/// A computing call past its deadline on a code mode instance, whose store yields at each tick,
/// still ends as the epoch deadline's own failure, and ends the instance.
#[test]
fn code_mode_spin_past_its_deadline_is_a_deadline_end() {
    let workers = GuestWorkers::new(Launcher::Thread);
    let engine = crate::runtime::build_engine().unwrap();
    let component = counter_tool(&engine);
    let workdir = tempfile::TempDir::new().unwrap();
    let mut spec = spec("counter-tool", Vec::new());
    spec.wasi.preopens[0].host_path = workdir.path().to_path_buf();
    spec.limits.deadline_seconds = 1;
    let rt = runtime();
    let reply = rt
        .block_on(workers.run_session_tool(
            WorkerKind::Tools,
            &component,
            spec.clone(),
            test_host(),
            counter_input("spin"),
            &CallDeadlines::default(),
            7101,
        ))
        .expect("the worker answered");
    let end = reply.ended.expect("the instance ended");
    assert_eq!(end.reason, crate::code_mode::EndReason::Deadline, "{end:?}");
    let error = reply.result.unwrap_err();
    assert!(
        error.contains("exceeded its 1s execution deadline (capabilities.limits.deadline_seconds)"),
        "{error}"
    );
    // The instance is gone: the same id opens a fresh one.
    let reply = rt
        .block_on(workers.run_session_tool(
            WorkerKind::Tools,
            &component,
            spec,
            test_host(),
            counter_input("incr"),
            &CallDeadlines::default(),
            7101,
        ))
        .expect("the worker answered");
    assert_eq!(reply.result.unwrap().data.as_deref(), Some("count=1"));
}
