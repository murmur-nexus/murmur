//! `mur deploy run` of a capsule that declares `capabilities.spawn.allow`: the deployment runs its
//! own `mur-roost` as a service beside the capsule's, the capsule and everything it may spawn are
//! put in the target's store, and a delegating task completes on the target. A crashed `mur-roost`
//! comes back with its capsule, and `mur destroy` takes both services down. A missing piece is
//! refused before anything is sent.
//!
//! Every deploy goes to a [`LoopbackTarget`]; the target's `mur-roost` is the one `cargo build -p
//! mur-roost` puts beside the `mur` under test.
#![cfg(feature = "beta-mur-deploy")]

use crate::common;

use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use common::{
    deployer::{mur_against, real_mur, Deployer, DRIVER, KEY, VERSION},
    github_release::MockGitHub,
    loopback_target::{skip_without_user_manager, LoopbackTarget},
    recording_upstream::{RecordingUpstream, Reply},
};
use murmur_artifact::{ArtifactName, LocalRegistry};
use tempfile::TempDir;

const PARENT: &str = "local/deployed-capsule";
const WORKER: &str = "local/worker";
const WORKER_ANSWER: &str = "WORKER-ANSWER-DEPLOYED-7Q3Z";
const KEY_VAR: &str = "GATEWAY_TEST_KEY";

/// The `mur-roost` beside the `mur` under test.
fn roost_beside_mur() -> PathBuf {
    let roost = real_mur().with_file_name("mur-roost");
    assert!(
        roost.is_file(),
        "{} is missing: build it with `cargo build -p mur-roost`, in the profile of the mur \
         under test",
        roost.display()
    );
    roost
}

fn end_turn(text: &str) -> String {
    serde_json::json!({
        "id": "msg_end",
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": [{"type": "text", "text": text}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 1, "output_tokens": 1}
    })
    .to_string()
}

/// The parent's manifest after its `name:` and `version:` lines: a driver reaching `endpoint`,
/// the key and the loopback network its child needs, and `spawn.allow: [local/worker]`.
fn parent_body(endpoint: &str) -> String {
    format!(
        "artifacts:\n  - name: {DRIVER}\n    version: {VERSION}\n    runtime: driver\n    \
         gateway:\n      endpoint: {endpoint}\n      api_key: ${{{KEY_VAR}}}\n\
         capabilities:\n  network:\n    allow: [127.0.0.1]\n  env:\n    allow: [{KEY_VAR}]\n  \
         spawn:\n    allow: [{WORKER}]\n\
         lifecycle:\n  task_acceptance: queue\n  after_task: sleep\n\
         inference:\n  transport: http\n  model: test-model\n  driver:\n    artifact: {DRIVER}\n"
    )
}

/// A worker that takes one task, answers it through `endpoint` and exits.
fn worker_body(endpoint: &str) -> String {
    format!(
        "artifacts:\n  - name: {DRIVER}\n    version: {VERSION}\n    runtime: driver\n    \
         gateway:\n      endpoint: {endpoint}\n      api_key: ${{{KEY_VAR}}}\n\
         capabilities:\n  network:\n    allow: [{authority}]\n  env:\n    allow: [{KEY_VAR}]\n\
         lifecycle:\n  task_acceptance: single\n  after_task: exit\n\
         inference:\n  transport: http\n  model: test-model\n  driver:\n    artifact: {DRIVER}\n",
        authority = endpoint.trim_start_matches("http://"),
    )
}

/// A deploying machine whose manifest is the parent's, with the parent and its worker installed
/// in its global store as asked.
struct Spawning {
    deployer: Deployer,
    parent: RecordingUpstream,
    worker: RecordingUpstream,
}

impl Spawning {
    fn new(parent_installed: bool, worker_installed: bool, extra: &str) -> Self {
        let deployer = Deployer::new();
        // The parent's model delegates once, then ends each later turn: the one after the
        // delegation started, and the one that carries its outcome.
        let parent = RecordingUpstream::with_handler(|index, _| {
            if index == 0 {
                Reply::json(common::tool_use_response(
                    "toolu_delegate",
                    "delegate-task",
                    serde_json::json!({
                        "capsule": "worker",
                        "version": VERSION,
                        "task": "Answer with your answer."
                    }),
                ))
            } else {
                Reply::json(end_turn("delegated"))
            }
        });
        let worker = RecordingUpstream::with_handler(|_, _| Reply::json(end_turn(WORKER_ANSWER)));
        let body = parent_body(&parent.endpoint);
        fs::write(
            &deployer.manifest,
            format!("name: deployed-capsule\nversion: 0.1.0\n{body}{extra}"),
        )
        .unwrap();
        let store = deployer.home.path().join(".murmur/artifacts");
        if parent_installed {
            common::publish_to_store(&store, PARENT, VERSION, "capsule", &body, None);
        }
        if worker_installed {
            common::publish_to_store(
                &store,
                WORKER,
                VERSION,
                "capsule",
                &worker_body(&worker.endpoint),
                None,
            );
        }
        Self {
            deployer,
            parent,
            worker,
        }
    }
}

/// One JSON-RPC call to the door at `address`, its `result` or `error` object.
fn rpc(address: &str, method: &str, params: serde_json::Value) -> serde_json::Value {
    let body = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
        .to_string();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    write!(
        stream,
        "POST / HTTP/1.0\r\nHost: {address}\r\nContent-Type: application/json\r\n\
         A2A-Version: 1.0\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    let (_, json) = answer.split_once("\r\n\r\n").unwrap();
    serde_json::from_str(json).unwrap()
}

/// Waits up to `bound` for `check` to hold, failing the test with `what` otherwise.
fn wait_for(bound: Duration, what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + bound;
    while !check() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The value after `flag ` in `text`.
fn after<'a>(text: &'a str, flag: &str) -> &'a str {
    let at = text
        .find(flag)
        .unwrap_or_else(|| panic!("no {flag} in {text}"))
        + flag.len();
    text[at..]
        .split(|c: char| c.is_whitespace() || c == '\'')
        .next()
        .unwrap()
}

fn last_six(deployment_id: &str) -> &str {
    &deployment_id[deployment_id.len() - 6..]
}

#[test]
fn a_capsule_that_spawns_deploys_beside_its_own_mur_roost_and_destroy_removes_both() {
    const NAME: &str =
        "a_capsule_that_spawns_deploys_beside_its_own_mur_roost_and_destroy_removes_both";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    roost_beside_mur();
    let machine = Spawning::new(true, true, "");
    let deployer = &machine.deployer;
    let target = LoopbackTarget::new();
    // `--mur-binary` alone: the deploy takes the `mur-roost` beside it.
    let deployed = deployer.deploy(&target, &real_mur(), &[], None);

    let records = deployer.records();
    assert_eq!(records.len(), 1);
    // A capsule zip holds no component: one sent to the target's compile reports `failed`.
    assert!(
        deployed.warnings("W-DEPLOY-001").is_empty(),
        "{}",
        deployed.stderr
    );
    let id = records[0]["deployment_id"].as_str().unwrap().to_string();
    let unit = format!("mur-{id}.service");
    let roost_unit = format!("mur-{id}-roost.service");

    // The daemon's unit first, admitting the deployed capsule alone; then the capsule's, bound to
    // it and told its address.
    assert_eq!(target.units(), [roost_unit.clone(), unit.clone()]);
    let roost_file = fs::read_to_string(target.unit_file(&roost_unit)).unwrap();
    assert_eq!(after(&roost_file, "--spawn-allow "), PARENT, "{roost_file}");
    let port = after(&roost_file, "--port ").to_string();
    let capsule_file = fs::read_to_string(target.unit_file(&unit)).unwrap();
    assert!(
        capsule_file.contains(&format!("BindsTo={roost_unit}\n"))
            && capsule_file.contains(&format!("After={roost_unit}\n")),
        "{capsule_file}"
    );
    assert!(
        capsule_file.contains(&format!("MURMUR_ROOST_URL=http://127.0.0.1:{port} exec ")),
        "{capsule_file}"
    );
    assert!(target.unit_active(&roost_unit) && target.unit_active(&unit));
    assert_eq!(target.unit_enabled_state(&roost_unit), "enabled-runtime");

    let placed = target
        .root()
        .join(format!("mur-{}-state/mur-roost", last_six(&id)));
    assert_eq!(
        fs::metadata(&placed).unwrap().permissions().mode() & 0o777,
        0o755,
        "{}",
        placed.display()
    );
    let store = LocalRegistry::new(target.root().join(".murmur/artifacts"));
    for name in [PARENT, WORKER, DRIVER] {
        let name = ArtifactName::parse(name).unwrap();
        assert!(
            store.artifact_path_for(&name, VERSION).exists(),
            "{name}@{VERSION} is not in the target's store"
        );
    }

    // A task that makes the parent delegate completes on the target, with the worker's answer.
    let door = deployed.url.trim_start_matches("http://").to_string();
    let sent = rpc(
        &door,
        "SendMessage",
        serde_json::json!({"configuration": {"returnImmediately": true}, "message": {
            "messageId": "msg-1",
            "role": "ROLE_USER",
            "parts": [{"text": "Delegate this.", "mediaType": "text/plain"}]
        }}),
    );
    let task_id = sent["result"]["task"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("no task in {sent}"))
        .to_string();
    let capsule_logs = || {
        let dir = target.root().join(format!("mur-{}", last_six(&id)));
        format!(
            "capsule stderr:\n{}\nroost stderr:\n{}",
            fs::read_to_string(dir.join("capsule.stderr")).unwrap_or_default(),
            fs::read_to_string(dir.join("roost.stderr")).unwrap_or_default()
        )
    };
    wait_for(
        Duration::from_secs(300),
        "the parent's task never completed",
        || {
            let task = rpc(&door, "GetTask", serde_json::json!({"id": task_id}));
            let state = task["result"]["status"]["state"].clone();
            assert!(
                !matches!(
                    state.as_str(),
                    Some("TASK_STATE_FAILED" | "TASK_STATE_CANCELED")
                ),
                "{task}\n{}",
                capsule_logs()
            );
            state == "TASK_STATE_COMPLETED"
        },
    );
    let worker_requests = machine.worker.requests();
    assert!(
        !worker_requests.is_empty(),
        "the worker's model saw no request"
    );
    assert_eq!(worker_requests[0].header_values("x-api-key"), [KEY]);
    let outcome = machine
        .parent
        .requests()
        .iter()
        .map(|request| request.body_text())
        .find(|body| body.contains("[delegate-task] delegation "))
        .unwrap_or_else(|| panic!("no outcome reached the parent's model\n{}", capsule_logs()));
    assert!(
        outcome.contains(&format!(" to worker@{VERSION} ended ok:")),
        "{outcome}"
    );
    assert!(outcome.contains(WORKER_ANSWER), "{outcome}");

    // A crashed daemon takes the capsule down with it; systemd's restart of the daemon brings the
    // capsule back.
    let first_pid = target.main_pid(&unit);
    let killed = target.ssh(&format!("systemctl kill -s KILL {roost_unit}"));
    assert!(killed.status.success(), "{killed:?}");
    wait_for(
        Duration::from_secs(60),
        "the capsule did not come back after its mur-roost crashed",
        || target.unit_active(&unit) && ![0, first_pid].contains(&target.main_pid(&unit)),
    );
    assert!(target.unit_active(&roost_unit));

    // Destroy takes both services down and the deployment's directories with them.
    let destroyed = mur_against(deployer.home.path(), &target, &["destroy", &id]);
    let stdout = String::from_utf8_lossy(&destroyed.stdout);
    assert!(
        destroyed.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&destroyed.stderr)
    );
    assert!(
        stdout.contains(&format!("stopped {roost_unit} on ")),
        "{stdout}"
    );
    assert!(stdout.contains(&format!("stopped {unit} on ")), "{stdout}");
    assert!(!target.unit_active(&unit) && !target.unit_active(&roost_unit));
    assert!(!target.unit_file(&roost_unit).exists());
    assert!(!target
        .root()
        .join(format!("mur-{}", last_six(&id)))
        .exists());
    assert!(!placed.exists());
    assert!(deployer.records().is_empty());
}

/// A file named `mur` in a directory of its own, which holds no `mur-roost`.
fn lone_mur(dir: &Path) -> PathBuf {
    let mur = dir.join("mur");
    fs::write(&mur, "#!/bin/sh\n").unwrap();
    mur
}

#[test]
fn a_spawning_deploy_missing_a_piece_is_refused_before_anything_is_sent() {
    let scratch = TempDir::new().unwrap();
    let alone = scratch.path().join("alone");
    fs::create_dir_all(&alone).unwrap();
    let lone = lone_mur(&alone);
    let missing = scratch.path().join("no-such-mur-roost");
    let github = MockGitHub::start();
    github.repository("murmur-nexus/murmur", 1).release(
        "murmur-nexus/murmur",
        "v9.9.9",
        vec![(
            "mur-9.9.9-linux-x86_64".to_string(),
            b"#!/bin/sh\n".to_vec(),
        )],
    );

    struct Row<'a> {
        label: &'a str,
        parent: bool,
        worker: bool,
        extra: &'a str,
        /// `None` deploys without `--mur-binary`.
        mur: Option<&'a Path>,
        args: Vec<&'a str>,
        code: &'a str,
        names: Vec<&'a str>,
    }
    let rows = [
        Row {
            label: "no mur-roost beside --mur-binary",
            parent: true,
            worker: true,
            extra: "",
            mur: Some(&lone),
            args: vec![],
            code: "E-DEPLOY-006",
            names: vec!["--roost-binary"],
        },
        Row {
            label: "--roost-binary names no file",
            parent: true,
            worker: true,
            extra: "",
            mur: Some(&lone),
            args: vec!["--roost-binary", missing.to_str().unwrap()],
            code: "E-IO-001",
            names: vec![missing.to_str().unwrap()],
        },
        Row {
            label: "the deployed capsule is not installed",
            parent: false,
            worker: true,
            extra: "",
            mur: Some(&lone),
            args: vec![],
            code: "E-REG-001",
            names: vec!["local/deployed-capsule@0.1.0"],
        },
        Row {
            label: "a capsule it may spawn is not installed",
            parent: true,
            worker: false,
            extra: "",
            mur: Some(&lone),
            args: vec![],
            code: "E-REG-001",
            names: vec![WORKER, "local/deployed-capsule@0.1.0"],
        },
        Row {
            label: "the release has no mur-roost",
            parent: true,
            worker: true,
            extra: "deploy:\n  mur_version: 9.9.9\n",
            mur: None,
            args: vec![],
            code: "E-DEPLOY-006",
            names: vec!["mur-roost-9.9.9-linux-x86_64", "--roost-binary"],
        },
    ];
    for row in rows {
        let label = row.label;
        let machine = Spawning::new(row.parent, row.worker, row.extra);
        let deployer = &machine.deployer;
        let target = LoopbackTarget::new();
        let mut command =
            deployer.deploy_process(&target.path_env(), row.mur.unwrap_or(&lone), &row.args);
        if row.mur.is_none() {
            // The same deploy, its `--mur-binary` dropped.
            let args: Vec<_> = command.get_args().map(|arg| arg.to_owned()).collect();
            let at = args.iter().position(|arg| arg == "--mur-binary").unwrap();
            let mut without = std::process::Command::new(command.get_program());
            without
                .args(args[..at].iter().chain(&args[at + 2..]))
                .env("HOME", deployer.home.path())
                .env("PATH", target.path_env())
                .env("MUR_GITHUB_API_BASE", &github.api_base)
                .env_remove("GITHUB_TOKEN")
                .env_remove("GH_TOKEN")
                .env_remove(common::deployer::CEILING_ENV)
                .current_dir(deployer.project.path());
            command = without;
        }
        let output = command.output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{label}: {stderr}");
        assert!(stderr.contains(row.code), "{label}: {stderr}");
        for name in row.names {
            assert!(stderr.contains(name), "{label}: no {name} in {stderr}");
        }
        assert!(
            target.commands().is_empty(),
            "{label}: {:?}",
            target.commands()
        );
        assert!(deployer.records().is_empty(), "{label}");
    }
}

#[test]
fn a_mur_roost_that_does_not_come_up_fails_the_deploy_and_starts_no_capsule() {
    const NAME: &str = "a_mur_roost_that_does_not_come_up_fails_the_deploy_and_starts_no_capsule";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let scripts = TempDir::new().unwrap();
    let refusing = scripts.path().join("refusing-roost");
    fs::write(
        &refusing,
        "#!/bin/sh\necho 'roost refuses to start' >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&refusing, fs::Permissions::from_mode(0o755)).unwrap();
    let machine = Spawning::new(true, true, "");
    let deployer = &machine.deployer;
    let target = LoopbackTarget::new();
    let output = deployer
        .deploy_command(
            &target.path_env(),
            &real_mur(),
            &["--roost-binary", refusing.to_str().unwrap()],
        )
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("E-DEPLOY-007"), "{stderr}");
    assert!(stderr.contains("mur-roost"), "{stderr}");
    assert!(stderr.contains("roost refuses to start"), "{stderr}");
    assert!(deployer.records().is_empty());

    // Only the daemon's unit was started, and nothing of it is left.
    let units = target.units();
    assert_eq!(units.len(), 1, "{units:?}");
    assert!(units[0].ends_with("-roost.service"), "{units:?}");
    assert!(!target.unit_active(&units[0]));
    assert!(!target.unit_file(&units[0]).exists());
    assert!(
        target.leftover_secrets().is_empty(),
        "{:?}",
        target.leftover_secrets()
    );
}
