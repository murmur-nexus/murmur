//! `mur deploy ls` says whether each deployment's door answers now; `mur destroy` takes a manual
//! deployment down on its host (service, port forwarding, ufw rule, files) and says what it
//! changed, keeping the record when it could not change something; `mur deploy run` refuses a host
//! that already has a deployment unless given `--replace`, which stops that one only once the
//! uploads are done, tears it down once the new one is recorded and starts it again when the new
//! one fails, and uploads its `mur` only when the host's `/usr/local/bin/mur` is not already that
//! very file.
//!
//! Every host here is a [`LoopbackTarget`], whose `iptables` and `ufw` stand-ins keep their rules
//! in files and whose system manager is this user's systemd user manager. The one probe that
//! leaves loopback is the unroutable `192.0.2.1`.
#![cfg(feature = "beta-mur-deploy")]

use crate::common;

use std::{
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    os::unix::fs::{symlink, MetadataExt, PermissionsExt},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use common::{
    deployer::{
        control_dirs, door_command, mur_against as mur, real_mur, target_mur, tmp_dir, wait_until,
        Deployer, AUTHENTICATED, EXITS_BEFORE_STARTUP_LINE, SKILL, STAYS_UP, VERSION,
    },
    deployments::{
        deploy_keys_dir, deploy_staging_dir, deployments_json_path, enable_deploy_beta,
        read_deployments, record, seed_deployment_dirs, write_records,
    },
    free_port,
    loopback_target::{
        pinned_keys, skip_without_user_manager, LoopbackTarget, HOST_KEY_A, HOST_KEY_A_FP,
        HOST_KEY_B, HOST_KEY_B_FP, HOST_KEY_C_FP,
    },
};
use tempfile::TempDir;

/// `LIVENESS_PROBE_BOUND` in `deploy_ls.rs`.
const PROBE_BOUND: Duration = Duration::from_secs(3);

/// The `mur deploy ls` row naming `id`; fails the test when there is none.
fn row<'a>(stdout: &'a str, id: &str) -> &'a str {
    stdout
        .lines()
        .find(|line| line.contains(id))
        .unwrap_or_else(|| panic!("no row for {id} in:\n{stdout}"))
}

/// The DNAT rule line the `iptables` stand-in keeps for `port`.
fn dnat_line(port: u16) -> String {
    format!("nat PREROUTING -p tcp --dport {port} -j DNAT --to-destination 127.0.0.1:{port}")
}

/// Waits, up to 30 s, until `unit` is no longer active.
fn await_inactive(target: &LoopbackTarget, unit: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while target.unit_active(unit) {
        assert!(Instant::now() < deadline, "{unit} is still active");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A listener on loopback that records the peer of each connection it accepts, in order, answering
/// each with `answer` (`None`: accepts and never writes, holding the connection open).
struct Door {
    port: u16,
    peers: Arc<Mutex<Vec<SocketAddr>>>,
}

impl Door {
    fn start(answer: Option<&'static str>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let peers = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&peers);
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                recorded.lock().unwrap().push(stream.peer_addr().unwrap());
                match answer {
                    Some(answer) => {
                        let mut buf = [0u8; 512];
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                        let _ = stream.read(&mut buf);
                        let _ = stream.write_all(answer.as_bytes());
                    }
                    None => held.push(stream),
                }
            }
        });
        Door { port, peers }
    }

    /// Connects once from this test and waits for the door to accept it; returns how many
    /// connections it accepted before this one. Accepts are in arrival order, so every connection
    /// made before this call is counted.
    fn settle(&self) -> usize {
        let probe = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let mine = probe.local_addr().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(at) = self.peers.lock().unwrap().iter().position(|p| *p == mine) {
                return at;
            }
            assert!(Instant::now() < deadline, "the door never accepted {mine}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn deploy_ls_probes_every_door_at_once_and_no_check_probes_none() {
    let home = TempDir::new().unwrap();
    enable_deploy_beta(home.path());
    let target = LoopbackTarget::new();

    let answering = Door::start(Some(
        "HTTP/1.0 401 Unauthorized\r\nContent-Length: 0\r\n\r\n",
    ));
    let silent = Door::start(None);
    let closed = free_port();
    let ids = [
        "dep_019f00000000700080000000000000a1",
        "dep_019f00000000700080000000000000b2",
        "dep_019f00000000700080000000000000c3",
        "dep_019f00000000700080000000000000d4",
    ];
    let urls = [
        format!("http://127.0.0.1:{}", answering.port),
        format!("http://127.0.0.1:{closed}"),
        format!("http://127.0.0.1:{}", silent.port),
        "http://192.0.2.1:9".to_string(),
    ];
    let records: Vec<_> = ids
        .iter()
        .zip(&urls)
        .map(|(id, url)| record(id, url_host(url), url))
        .collect();
    write_records(home.path(), &records);
    let file_before = fs::read(deployments_json_path(home.path())).unwrap();

    let started = Instant::now();
    let out = mur(home.path(), &target, &["deploy", "ls"]);
    let took = started.elapsed();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(took < PROBE_BOUND * 2, "deploy ls took {took:?}:\n{stdout}");
    let expected = [
        "running",
        "not answering",
        "not answering",
        "unknown (unreachable)",
    ];
    for (id, status) in ids.iter().zip(expected) {
        let line = row(&stdout, id);
        assert!(line.contains(status), "{id} should be {status}: {line}");
        assert!(!line.contains("last known"), "{line}");
    }
    let rows: Vec<&str> = stdout.lines().filter(|l| l.contains("dep_")).collect();
    let in_order: Vec<usize> = ids
        .iter()
        .map(|id| rows.iter().position(|l| l.contains(id)).unwrap())
        .collect();
    assert_eq!(in_order, [0, 1, 2, 3], "rows keep record order:\n{stdout}");
    assert_eq!(
        fs::read(deployments_json_path(home.path())).unwrap(),
        file_before
    );

    let answered_before = answering.settle();
    let silent_before = silent.settle();
    let out = mur(home.path(), &target, &["deploy", "ls", "--no-check"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    for id in ids {
        assert!(
            row(&stdout, id).contains("running (last known)"),
            "{stdout}"
        );
    }
    // One settle connection each since the last count, and nothing from `--no-check` before it.
    assert_eq!(
        answering.settle(),
        answered_before + 1,
        "--no-check probed a door"
    );
    assert_eq!(
        silent.settle(),
        silent_before + 1,
        "--no-check probed a door"
    );
    assert_eq!(
        fs::read(deployments_json_path(home.path())).unwrap(),
        file_before
    );
}

/// The host of an `http://host:port` URL.
fn url_host(url: &str) -> &str {
    url.trim_start_matches("http://")
        .rsplit_once(':')
        .unwrap()
        .0
}

/// A manual deployment seeded on `target` the way deploy leaves one: its unit running from its
/// directory (which holds `.env`), the DNAT rule for its port added `dnat_copies` times, `ufw
/// allow <port>/tcp`, and a record without `ssh_user` or `ssh_key` plus key and staging
/// directories under `home`. With `unit_file` the unit comes from an enabled unit file and the
/// deployment has its state directory, as deploy leaves one; without, it is a transient unit with
/// neither, which destroy must take down too.
struct Seeded {
    id: String,
    port: u16,
    unit: String,
    dir: std::path::PathBuf,
    state: std::path::PathBuf,
}

fn seed_manual_deployment(
    target: &LoopbackTarget,
    home: &Path,
    id: &str,
    dnat_copies: usize,
    unit_file: bool,
) -> Seeded {
    let short = &id[id.len() - 6..];
    let dir = target.root().join(format!("mur-{short}"));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(".env"), "GATEWAY_TEST_KEY=sk-seeded\n").unwrap();
    let state = target.root().join(format!("mur-{short}-state"));
    let unit = format!("mur-{id}.service");
    let started = if unit_file {
        fs::create_dir_all(&state).unwrap();
        fs::write(state.join("door.key"), [7u8; 32]).unwrap();
        target.ssh(&format!(
            "printf '[Service]\\nType=exec\\nWorkingDirectory=/root/mur-{short}\\n\
             ExecStart=/bin/sh -c \"sleep 600; : /root/mur-{short}/\"\\n\\n[Install]\\n\
             WantedBy=multi-user.target\\n' > /etc/systemd/system/{unit} \
             && systemctl daemon-reload && systemctl enable {unit} && systemctl start {unit}"
        ))
    } else {
        target.ssh(&format!(
            "systemd-run --unit={unit} --collect --quiet -p Type=exec \
             --working-directory=/root/mur-{short} -- /bin/sh -c 'sleep 600; : /root/mur-{short}/'"
        ))
    };
    assert!(started.status.success(), "{started:?}");
    assert!(target.unit_active(&unit), "{unit} did not start");
    let port = free_port();
    let rule = [
        "-t",
        "nat",
        "-A",
        "PREROUTING",
        "-p",
        "tcp",
        "--dport",
        &port.to_string(),
        "-j",
        "DNAT",
        "--to-destination",
        &format!("127.0.0.1:{port}"),
    ]
    .map(str::to_string);
    let rule: Vec<&str> = rule.iter().map(String::as_str).collect();
    for _ in 0..dnat_copies {
        assert!(target.firewall("iptables", &rule).status.success());
    }
    assert!(target
        .firewall("ufw", &["allow", &format!("{port}/tcp")])
        .status
        .success());
    let mut records = fs::read_to_string(deployments_json_path(home))
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<serde_json::Value>>(&text).ok())
        .unwrap_or_default();
    records.push(record(id, "127.0.0.1", &format!("http://127.0.0.1:{port}")));
    write_records(home, &records);
    seed_deployment_dirs(home, id);
    Seeded {
        id: id.to_string(),
        port,
        unit,
        dir,
        state,
    }
}

/// What [`seed_ledger_and_records`] added for a seeded deployment, by its paths under `T`.
struct Leftovers {
    ledger_entry: std::path::PathBuf,
    group: std::path::PathBuf,
    running: std::path::PathBuf,
    control: std::path::PathBuf,
    runtime: std::path::PathBuf,
}

/// The records group the runtime files the sessions of the seeded deployment `seeded` under:
/// `T/root/.murmur/records` followed by its directory, canonical, without the leading `/`.
fn records_group(target: &LoopbackTarget, dir: &Path) -> std::path::PathBuf {
    let canonical = fs::canonicalize(dir.parent().unwrap())
        .unwrap()
        .join(dir.file_name().unwrap());
    target
        .root()
        .join(".murmur/records")
        .join(canonical.strip_prefix("/").unwrap())
}

/// Seeds what a deployment with a host ledger leaves beside [`seed_manual_deployment`]'s: its
/// ledger entry noting the `ufw` rule it added, a records group with one session (whose scratch
/// `home/` and `tmp/` hold files), that session's running record, control token and runtime
/// folder, as a killed capsule leaves them, and the host's record-seal public key.
fn seed_ledger_and_records(target: &LoopbackTarget, seeded: &Seeded) -> Leftovers {
    let ledger_entry = target.root().join(".murmur-deploy").join(&seeded.id);
    fs::create_dir_all(&ledger_entry).unwrap();
    fs::write(ledger_entry.join("ufw-port"), format!("{}\n", seeded.port)).unwrap();
    let ses = format!(
        "ses_019f0000000070008000{}",
        &seeded.id[seeded.id.len() - 10..]
    );
    let group = records_group(target, &seeded.dir);
    let session = group.join(&ses);
    for sub in ["logs", "home", "tmp", "out/home"] {
        fs::create_dir_all(session.join(sub)).unwrap();
    }
    // An output folder that happens to be named `home` is the session's result, not scratch.
    fs::write(session.join("out/home/result"), "result\n").unwrap();
    fs::write(
        session.join("trace.jsonl"),
        "{\"event\":\"session_start\"}\n",
    )
    .unwrap();
    fs::write(session.join("home/scratch"), "scratch\n").unwrap();
    fs::write(session.join("tmp/scratch"), "scratch\n").unwrap();
    let murmur = target.root().join(".murmur");
    for sub in ["running", "keys"] {
        fs::create_dir_all(murmur.join(sub)).unwrap();
    }
    fs::write(murmur.join("keys/record-seal.pub"), "seal public key\n").unwrap();
    fs::write(murmur.join("keys/record-seal.key"), "seal private key\n").unwrap();
    let running = murmur.join("running").join(format!("{ses}.json"));
    fs::write(
        &running,
        format!(
            "{{\n  \"session_id\": \"{ses}\",\n  \"records_dir\": \"{}\"\n}}",
            session.display()
        ),
    )
    .unwrap();
    let control = murmur.join("running").join(format!("{ses}.control"));
    fs::write(&control, "control token\n").unwrap();
    let runtime = murmur.join("sessions").join(&ses);
    fs::create_dir_all(&runtime).unwrap();
    Leftovers {
        ledger_entry,
        group,
        running,
        control,
        runtime,
    }
}

/// Seeds what the first deploy to a host notes it created there: `/usr/local/bin/mur`,
/// `/root/.murmur` and a `route_localnet` of 0, now set to 1.
fn seed_host_markers(target: &LoopbackTarget) {
    let host = target.root().join(".murmur-deploy/host");
    fs::create_dir_all(&host).unwrap();
    fs::write(host.join("mur"), "").unwrap();
    fs::write(host.join("murmur-home"), "").unwrap();
    fs::write(host.join("route_localnet"), "0\n").unwrap();
    fs::write(target.path().join("usr/local/bin/mur"), "#!/bin/sh\n").unwrap();
    fs::create_dir_all(target.root().join(".murmur/artifacts")).unwrap();
    let set = target.firewall("sysctl", &["-w", "net.ipv4.conf.all.route_localnet=1"]);
    assert!(set.status.success());
}

/// `~/.murmur/records/deployments/<id>` under the deploying machine's `home`.
fn local_copy(home: &Path, id: &str) -> std::path::PathBuf {
    home.join(".murmur/records/deployments").join(id)
}

/// Every path under `dir`, symbolic links not followed.
fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            if entry.file_type().unwrap().is_dir() {
                pending.push(entry.path());
            }
            found.push(entry.path());
        }
    }
    found
}

/// Checks a deployment's local copy at `dir`: at least one session with its trace, the host's
/// record-seal public key when `sealed` (the host has one once a session ended), no session's
/// scratch `home/` or `tmp/`, nothing but plain files and folders, and no file holding `secret`.
fn assert_safe_copy(dir: &Path, sealed: bool, secret: &str) {
    assert_eq!(
        dir.join("record-seal.pub").is_file(),
        sealed,
        "{}",
        dir.display()
    );
    let sessions: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("ses_"))
        .collect();
    assert!(!sessions.is_empty(), "no session in {}", dir.display());
    for session in &sessions {
        assert!(session.path().join("trace.jsonl").is_file());
    }
    for path in walk(dir) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let parent = path
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy();
        assert!(
            !(parent.starts_with("ses_") && (name == "home" || name == "tmp")),
            "{} was copied",
            path.display()
        );
        let kind = fs::symlink_metadata(&path).unwrap().file_type();
        assert!(kind.is_dir() || kind.is_file(), "{}", path.display());
        if kind.is_file() {
            let bytes = fs::read(&path).unwrap();
            assert!(
                !String::from_utf8_lossy(&bytes).contains(secret),
                "{} holds the secret",
                path.display()
            );
        }
    }
}

#[test]
fn destroy_takes_a_manual_deployment_down_on_its_host_and_names_each_change() {
    const NAME: &str = "destroy_takes_a_manual_deployment_down_on_its_host_and_names_each_change";
    if skip_without_user_manager(NAME) {
        return;
    }
    let home = TempDir::new().unwrap();
    enable_deploy_beta(home.path());
    let target = LoopbackTarget::new();
    let seeded = seed_manual_deployment(
        &target,
        home.path(),
        "dep_019f00000000700080000000001e2a3b",
        2,
        true,
    );
    assert_eq!(target.unit_enabled_state(&seeded.unit), "enabled-runtime");
    let mine = seed_ledger_and_records(&target, &seeded);
    // A second deployment on the host, with a ledger entry too, and the host's shared things.
    let second = seed_manual_deployment(
        &target,
        home.path(),
        "dep_019f11110000700080000000004d5e6f",
        1,
        true,
    );
    let theirs = seed_ledger_and_records(&target, &second);
    seed_host_markers(&target);
    // The first capsule's commands can write its `home/`: a folder there that is named like the
    // other deployment's session must not get that session's runtime folder removed.
    let decoy = mine
        .group
        .join(mine.runtime.file_name().unwrap())
        .join("home")
        .join(theirs.runtime.file_name().unwrap());
    fs::create_dir_all(decoy).unwrap();
    // Another port's rule, which destroy must leave alone.
    let other = (1..)
        .map(|step| seeded.port.wrapping_add(step))
        .find(|port| *port != 0 && *port != second.port)
        .unwrap();
    let other_rule = format!("127.0.0.1:{other}");
    let other_port = other.to_string();
    target.firewall(
        "iptables",
        &[
            "-t",
            "nat",
            "-A",
            "PREROUTING",
            "-p",
            "tcp",
            "--dport",
            &other_port,
            "-j",
            "DNAT",
            "--to-destination",
            &other_rule,
        ],
    );
    assert_eq!(target.iptables_rules().len(), 4);
    let shared = [
        target.path().join("usr/local/bin/mur"),
        target.root().join(".murmur-deploy/host"),
    ];
    let theirs_paths = [
        second.dir.join(".env"),
        second.state.join("door.key"),
        target.unit_file(&second.unit),
        theirs.ledger_entry.join("ufw-port"),
        theirs.group.clone(),
        theirs.running.clone(),
        theirs.control.clone(),
        theirs.runtime.clone(),
    ];
    let commands_before = target.commands().len();

    let out = mur(home.path(), &target, &["destroy", &seeded.id[..12]]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    // Service, copy, two forwarding rules, ufw rule, directory, leftover running records, records
    // group, the shared things kept, record: one line per change.
    assert_eq!(stdout.lines().count(), 9, "{stdout}");
    // One killed session, with its running record, control token and runtime folder.
    assert!(
        stdout.contains("removed 1 leftover running-session record on"),
        "{stdout}"
    );
    assert_eq!(
        target.commands().len(),
        commands_before + 3,
        "stop, copy and remove: three ssh commands"
    );
    let kept = stdout
        .lines()
        .find(|line| line.contains("other deployments are there"))
        .unwrap_or_else(|| panic!("no kept line in {stdout}"));
    assert!(
        kept.contains(&format!("mur-{}", &second.id[second.id.len() - 6..])),
        "{kept}"
    );
    await_inactive(&target, &seeded.unit);
    assert!(
        target.unit_active(&second.unit),
        "the other deployment's unit stopped"
    );
    assert_eq!(
        target.iptables_rules(),
        [dnat_line(second.port), dnat_line(other)]
    );
    assert_eq!(target.ufw_rules(), [format!("{}/tcp", second.port)]);
    assert!(!seeded.dir.exists(), "{} survived", seeded.dir.display());
    assert!(
        !seeded.state.exists(),
        "{} survived",
        seeded.state.display()
    );
    assert!(!target.unit_file(&seeded.unit).exists());
    let enabled = target.unit_enabled_state(&seeded.unit);
    assert!(!enabled.starts_with("enabled"), "{enabled}");
    assert_eq!(target.unit_enabled_state(&second.unit), "enabled-runtime");
    for gone in [
        &mine.ledger_entry,
        &mine.group,
        &mine.running,
        &mine.control,
        &mine.runtime,
    ] {
        assert!(!gone.exists(), "{} survived", gone.display());
    }
    for kept in theirs_paths.iter().chain(&shared) {
        assert!(kept.exists(), "{} was removed", kept.display());
    }
    assert_eq!(target.sysctl("net.ipv4.conf.all.route_localnet"), "1");
    let copy = local_copy(home.path(), &seeded.id);
    assert_safe_copy(&copy, true, "seal private key");
    let session = fs::read_dir(&copy)
        .unwrap()
        .flatten()
        .find(|entry| entry.file_name().to_string_lossy().starts_with("ses_"))
        .unwrap();
    assert!(
        session.path().join("out/home/result").is_file(),
        "the session's out/home was not copied"
    );
    assert_eq!(read_deployments(home.path()).len(), 1);
    assert!(!deploy_keys_dir(home.path(), &seeded.id).exists());
    assert!(!deploy_staging_dir(home.path(), &seeded.id).exists());

    // ── the last deployment out takes what they shared ────────────────────────
    let stray_state = target.root().join("mur-0a0b0c-state");
    fs::create_dir_all(&stray_state).unwrap();
    let out = mur(home.path(), &target, &["destroy", &second.id]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    target.await_no_processes(Duration::from_secs(30));
    assert_eq!(target.iptables_rules(), [dnat_line(other)]);
    assert!(target.ufw_rules().is_empty(), "{:?}", target.ufw_rules());
    for gone in [
        target.path().join("usr/local/bin/mur"),
        target.root().join(".murmur"),
        target.root().join(".murmur-deploy"),
        second.dir.clone(),
        second.state.clone(),
        target.unit_file(&second.unit),
    ] {
        assert!(!gone.exists(), "{} survived: {stdout}", gone.display());
    }
    // A state directory left by no deployment is not another deployment: the shared things went.
    assert!(stray_state.is_dir(), "destroy removed a folder not its own");
    assert_eq!(target.sysctl("net.ipv4.conf.all.route_localnet"), "0");
    assert_safe_copy(
        &local_copy(home.path(), &second.id),
        true,
        "seal private key",
    );
    assert!(read_deployments(home.path()).is_empty());

    let again = mur(home.path(), &target, &["destroy", &seeded.id]);
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("E-IO-003"));
    assert_eq!(target.commands().len(), commands_before + 6);
}

#[test]
fn destroy_that_cannot_change_something_keeps_the_record() {
    const NAME: &str = "destroy_that_cannot_change_something_keeps_the_record";
    if skip_without_user_manager(NAME) {
        return;
    }
    const SENTINEL: &str = "sentinel: the host refused";
    for row in [
        "iptables -D fails",
        "iptables -C fails",
        "systemctl fails",
        "ssh refused",
        "ssh refused, --forget",
        "provider",
        "tar fails",
        "ssh refused on the copy",
        "realpath fails",
        "host key changed",
    ] {
        let home = TempDir::new().unwrap();
        enable_deploy_beta(home.path());
        let target = LoopbackTarget::new();
        let seeded = seed_manual_deployment(
            &target,
            home.path(),
            "dep_019f0000000070008000000000c0ffee",
            2,
            false,
        );
        let leftovers = matches!(
            row,
            "tar fails" | "ssh refused on the copy" | "realpath fails"
        )
        .then(|| {
            seed_host_markers(&target);
            let leftovers = seed_ledger_and_records(&target, &seeded);
            // This deployment added no `ufw` rule: the one on the host is the operator's.
            fs::remove_file(leftovers.ledger_entry.join("ufw-port")).unwrap();
            leftovers
        });
        // Another deployment's records, which no teardown of this one may reach.
        let others_trace =
            records_group(&target, &target.root().join("mur-4d5e6f")).join("ses_other/trace.jsonl");
        fs::create_dir_all(others_trace.parent().unwrap()).unwrap();
        fs::write(&others_trace, "{}\n").unwrap();
        let rules_before = target.iptables_rules();
        let commands_before = target.commands().len();
        let connections_before = target.connections();
        let mut args = vec!["destroy", seeded.id.as_str()];
        match row {
            "iptables -D fails" => target.fail_verb_on_target("iptables", "-D", SENTINEL),
            "iptables -C fails" => target.fail_verb_on_target("iptables", "-C", SENTINEL),
            "systemctl fails" => target.fail_on_target("systemctl", SENTINEL),
            "ssh refused" => target.refuse_ssh(),
            "ssh refused, --forget" => {
                target.refuse_ssh();
                args.push("--forget");
            }
            "provider" => {
                let mut provisioned = record(
                    &seeded.id,
                    "127.0.0.1",
                    &format!("http://127.0.0.1:{}", seeded.port),
                );
                provisioned["provider"] = "hetzner".into();
                provisioned["provider_vm_id"] = "4711".into();
                write_records(home.path(), &[provisioned]);
            }
            "tar fails" => target.fail_on_target("tar", SENTINEL),
            "ssh refused on the copy" => target.refuse_ssh_for("exec tar -cf -"),
            "realpath fails" => target.fail_on_target("realpath", SENTINEL),
            // Key A pinned here and in the record; the host was rebuilt with key B.
            "host key changed" => {
                fs::write(
                    home.path().join(".murmur/known_hosts"),
                    format!("127.0.0.1 {HOST_KEY_A}\n"),
                )
                .unwrap();
                let mut pinned = read_deployments(home.path());
                pinned[0]["host_key_fingerprint"] = HOST_KEY_A_FP.into();
                write_records(home.path(), &pinned);
                target.set_host_key(HOST_KEY_B);
            }
            other => unreachable!("{other}"),
        }
        let local_files = || {
            [
                deployments_json_path(home.path()),
                home.path().join(".murmur/known_hosts"),
            ]
            .map(|file| fs::read(file).unwrap_or_default())
        };
        let local_before = local_files();
        let host_before = target.host_state();

        let out = mur(home.path(), &target, &args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        // One connection carried the whole destroy, and it is closed; none for a provider's VM.
        assert_eq!(
            target.connections() - connections_before,
            usize::from(row != "provider"),
            "{row}: {stderr}"
        );
        assert!(target.masters_running().is_empty(), "{row}");
        assert!(control_dirs(home.path()).is_empty(), "{row}");
        let kept = || {
            assert_eq!(
                read_deployments(home.path()).len(),
                1,
                "{row}: record removed"
            );
            assert!(deploy_keys_dir(home.path(), &seeded.id).exists(), "{row}");
            assert!(
                deploy_staging_dir(home.path(), &seeded.id).exists(),
                "{row}"
            );
        };
        match row {
            "iptables -D fails" => {
                assert!(!out.status.success(), "{row}");
                assert!(stderr.contains("E-DEPLOY-013"), "{row}: {stderr}");
                assert!(stderr.contains(SENTINEL), "{row}: {stderr}");
                await_inactive(&target, &seeded.unit);
                assert_eq!(target.iptables_rules(), rules_before, "{row}");
                kept();

                target.heal_verb_on_target("iptables", "-D");
                let retry = mur(home.path(), &target, &["destroy", &seeded.id]);
                assert!(
                    retry.status.success(),
                    "{row}: retry: {}",
                    String::from_utf8_lossy(&retry.stderr)
                );
                assert!(target.iptables_rules().is_empty(), "{row}");
                assert!(read_deployments(home.path()).is_empty(), "{row}");
            }
            // A check that errors is not a thing found absent: the rule is still there.
            "iptables -C fails" => {
                assert!(!out.status.success(), "{row}");
                assert!(stderr.contains("E-DEPLOY-013"), "{row}: {stderr}");
                assert!(stderr.contains(SENTINEL), "{row}: {stderr}");
                assert_eq!(target.iptables_rules(), rules_before, "{row}");
                kept();
            }
            // A state that cannot be read is not a stopped service: the capsule still runs.
            "systemctl fails" => {
                assert!(!out.status.success(), "{row}");
                assert!(stderr.contains("E-DEPLOY-013"), "{row}: {stderr}");
                assert!(stderr.contains(SENTINEL), "{row}: {stderr}");
                assert!(target.unit_active(&seeded.unit), "{row}");
                kept();
            }
            "ssh refused" => {
                assert!(!out.status.success(), "{row}");
                assert!(stderr.contains("E-DEPLOY-013"), "{row}: {stderr}");
                assert!(stderr.contains("unreachable"), "{row}: {stderr}");
                assert!(target.unit_active(&seeded.unit), "{row}");
                assert_eq!(target.iptables_rules(), rules_before, "{row}");
                assert_eq!(target.ufw_rules().len(), 1, "{row}");
                assert!(seeded.dir.join(".env").exists(), "{row}");
                kept();
            }
            "ssh refused, --forget" => {
                assert!(out.status.success(), "{row}: {stderr}");
                // The output still says why the host was left as it is.
                let stdout = String::from_utf8_lossy(&out.stdout);
                assert!(stdout.contains("Connection refused"), "{row}: {stdout}");
                assert!(read_deployments(home.path()).is_empty(), "{row}");
                assert!(!deploy_keys_dir(home.path(), &seeded.id).exists(), "{row}");
                assert!(target.unit_active(&seeded.unit), "{row}");
            }
            "provider" => {
                assert!(!out.status.success(), "{row}");
                assert!(stderr.contains("E-DEPLOY-013"), "{row}: {stderr}");
                assert!(
                    stderr.contains("hetzner") && stderr.contains("4711"),
                    "{stderr}"
                );
                assert_eq!(target.commands().len(), commands_before, "{row}: ssh sent");
                assert!(target.unit_active(&seeded.unit), "{row}");
                kept();
            }
            // Nothing is deleted before the copy lands: the records and what the deployments
            // share stay on the host, and nothing half-copied stays here.
            "tar fails" => {
                let leftovers = leftovers.as_ref().unwrap();
                assert!(!out.status.success(), "{row}");
                assert!(stderr.contains("E-DEPLOY-013"), "{row}: {stderr}");
                assert!(stderr.contains(SENTINEL), "{row}: {stderr}");
                assert!(stderr.contains("--discard-records"), "{row}: {stderr}");
                await_inactive(&target, &seeded.unit);
                assert!(!seeded.dir.exists(), "{row}");
                assert!(target.iptables_rules().is_empty(), "{row}");
                assert!(leftovers.group.exists(), "{row}");
                assert!(target.path().join("usr/local/bin/mur").exists(), "{row}");
                assert!(target.root().join(".murmur-deploy/host").exists(), "{row}");
                // The ledger entry stays while anything of the deployment is on the host.
                assert!(leftovers.ledger_entry.exists(), "{row}");
                kept();
                let deployments = home.path().join(".murmur/records/deployments");
                let local: Vec<_> = fs::read_dir(&deployments)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.file_name())
                    .collect();
                assert!(local.is_empty(), "{row}: {local:?}");

                let discard = mur(
                    home.path(),
                    &target,
                    &["destroy", &seeded.id, "--discard-records"],
                );
                let stdout = String::from_utf8_lossy(&discard.stdout);
                assert!(
                    discard.status.success(),
                    "{row}: --discard-records: {stdout}\n{}",
                    String::from_utf8_lossy(&discard.stderr)
                );
                assert!(stdout.contains("without copying it"), "{row}: {stdout}");
                assert!(!leftovers.group.exists(), "{row}");
                assert!(!target.root().join(".murmur").exists(), "{row}");
                assert!(!target.root().join(".murmur-deploy").exists(), "{row}");
                assert_eq!(
                    target.ufw_rules(),
                    [format!("{}/tcp", seeded.port)],
                    "{row}: the retry removed the operator's ufw rule"
                );
                assert!(read_deployments(home.path()).is_empty(), "{row}");
            }
            // Without the deployment's own records group there is nothing safe to copy or
            // remove.
            "realpath fails" => {
                let leftovers = leftovers.as_ref().unwrap();
                assert!(!out.status.success(), "{row}");
                assert!(stderr.contains("E-DEPLOY-013"), "{row}: {stderr}");
                assert!(stderr.contains(SENTINEL), "{row}: {stderr}");
                assert!(others_trace.exists(), "{row}");
                assert!(leftovers.group.exists(), "{row}");
                assert!(!local_copy(home.path(), &seeded.id).exists(), "{row}");
                kept();
            }
            // The host stopped answering after the stop: nothing more is sent, nothing removed.
            "ssh refused on the copy" => {
                let leftovers = leftovers.as_ref().unwrap();
                assert!(!out.status.success(), "{row}");
                assert!(stderr.contains("E-DEPLOY-013"), "{row}: {stderr}");
                assert!(stderr.contains("unreachable"), "{row}: {stderr}");
                assert_eq!(
                    target.commands().len(),
                    commands_before + 2,
                    "{row}: stop and copy, nothing after"
                );
                await_inactive(&target, &seeded.unit);
                assert_eq!(target.iptables_rules(), rules_before, "{row}");
                assert!(seeded.dir.join(".env").exists(), "{row}");
                assert!(leftovers.group.exists(), "{row}");
                assert!(leftovers.ledger_entry.exists(), "{row}");
                kept();
            }
            // Refused before any login: nothing reaches the host and no local file changes.
            // `--forget` then removes the record, still sending nothing, and leaves the pin.
            "host key changed" => {
                assert!(!out.status.success(), "{row}");
                assert!(stderr.contains("E-DEPLOY-016"), "{row}: {stderr}");
                let accept = format!(
                    "mur destroy {} --accept-host-key {HOST_KEY_B_FP}",
                    seeded.id
                );
                for text in [HOST_KEY_A_FP, HOST_KEY_B_FP, accept.as_str()] {
                    assert!(stderr.contains(text), "{row}: {text} missing: {stderr}");
                }
                assert_eq!(target.commands().len(), commands_before, "{row}: ssh sent");
                assert!(local_files() == local_before, "{row}: a local file changed");
                assert_eq!(target.host_state(), host_before, "{row}");
                assert!(target.unit_active(&seeded.unit), "{row}");
                kept();

                let forgot = mur(home.path(), &target, &["destroy", &seeded.id, "--forget"]);
                assert!(
                    forgot.status.success(),
                    "{row}: --forget: {}",
                    String::from_utf8_lossy(&forgot.stderr)
                );
                assert!(read_deployments(home.path()).is_empty(), "{row}");
                assert_eq!(target.commands().len(), commands_before, "{row}: ssh sent");
                assert_eq!(target.host_state(), host_before, "{row}");
                assert!(seeded.dir.join(".env").exists(), "{row}");
                assert_eq!(local_files()[1], local_before[1], "{row}: the pin changed");
            }
            other => unreachable!("{other}"),
        }
    }
}

/// Ctrl-C ends `mur destroy` by `SIGINT`, as it would with no handler, and leaves neither its SSH
/// connection's master nor its private directory: while a command runs on the host, and while the
/// connection is still logging in, which the terminal's signal does not reach.
#[test]
fn an_interrupted_destroy_ends_by_its_signal_and_closes_the_connection() {
    use std::os::unix::process::{CommandExt, ExitStatusExt};

    const NAME: &str = "an_interrupted_destroy_ends_by_its_signal_and_closes_the_connection";
    if skip_without_user_manager(NAME) {
        return;
    }
    for row in ["while the stop script runs", "while logging in"] {
        let home = TempDir::new().unwrap();
        enable_deploy_beta(home.path());
        let target = LoopbackTarget::new();
        let seeded = seed_manual_deployment(
            &target,
            home.path(),
            "dep_019f00000000700080000000000d15c0",
            1,
            true,
        );
        // The first `systemctl` the stop script runs waits for the gate's release.
        let gate = TempDir::new().unwrap();
        let (running, release) = (gate.path().join("running"), gate.path().join("release"));
        if row == "while logging in" {
            target.hold_logins();
        } else {
            let systemctl = target.path().join("noop-bin/systemctl");
            let held = target.path().join("noop-bin/systemctl.held");
            fs::rename(&systemctl, &held).unwrap();
            fs::write(
                &systemctl,
                format!(
                    "#!/bin/sh
if [ ! -e '{running}' ]; then
  : > '{running}'
  while [ ! -e '{release}' ]; do sleep 0.05; done
fi
exec '{held}' \"$@\"\n",
                    running = running.display(),
                    release = release.display(),
                    held = held.display()
                ),
            )
            .unwrap();
            fs::set_permissions(&systemctl, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("mur"))
            .env("HOME", home.path())
            .env("TMPDIR", tmp_dir(home.path()))
            .env("PATH", target.path_env())
            .args(["destroy", &seeded.id])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        let group = child.id() as i32;
        let deadline = Instant::now() + Duration::from_secs(120);
        while !(running.exists() || target.login_waiting()) {
            assert!(
                child.try_wait().unwrap().is_none(),
                "{row}: destroy ended before it got there"
            );
            assert!(
                Instant::now() < deadline,
                "{row}: destroy did not get there"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        // SAFETY: `kill` takes no pointers; the group is the destroy's own, led by the child.
        assert_eq!(unsafe { libc::kill(-group, libc::SIGINT) }, 0);
        fs::write(&release, "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                panic!("{row}: the interrupted destroy did not end");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(status.signal(), Some(libc::SIGINT), "{row}: {status:?}");
        assert!(target.masters_running().is_empty(), "{row}");
        assert!(control_dirs(home.path()).is_empty(), "{row}");
        assert_eq!(
            read_deployments(home.path()).len(),
            1,
            "{row}: the record went"
        );
    }
}

#[test]
fn a_second_deploy_to_a_host_is_refused_until_it_replaces_the_first() {
    const NAME: &str = "a_second_deploy_to_a_host_is_refused_until_it_replaces_the_first";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::with_manifest_lines(STAYS_UP);
    let target = LoopbackTarget::new();
    let home = deployer.home.path();
    fs::write(deployer.project.path().join("id_test"), "not a key\n").unwrap();
    let host_before = target.host_state();

    // ── A, deployed with a relative --ssh-key ─────────────────────────────────
    let a = deployer.deploy(
        &target,
        &real_mur(),
        &["--ssh-key", "id_test", "--no-precompile"],
        None,
    );
    let records = deployer.records();
    assert_eq!(records.len(), 1);
    let a_id = records[0]["deployment_id"].as_str().unwrap().to_string();
    assert_eq!(records[0]["ssh_user"], "root");
    assert_eq!(
        records[0]["ssh_key"].as_str(),
        deployer.project.path().join("id_test").to_str()
    );
    let a_unit = format!("mur-{a_id}.service");
    let a_dir = target
        .root()
        .join(format!("mur-{}", &a_id[a_id.len() - 6..]));
    let a_port: u16 = a.url.rsplit(':').next().unwrap().parse().unwrap();
    // One connection, closed when the deploy ended.
    assert_eq!(target.connections(), 1);
    assert!(target.masters_running().is_empty());
    assert!(deployer.control_dirs().is_empty());
    // The first contact pinned the host's key, and the record keeps its fingerprint.
    let known_hosts = home.join(".murmur/known_hosts");
    assert_eq!(records[0]["host_key_fingerprint"], HOST_KEY_A_FP);
    assert_eq!(pinned_keys(&known_hosts, "127.0.0.1"), [HOST_KEY_A]);
    assert!(a.stderr.contains(HOST_KEY_A_FP), "{}", a.stderr);

    // ── A's capsule is stopped: ls says so ────────────────────────────────────
    // Stopped through the manager, which no restart follows; a killed capsule would come back.
    assert!(target.main_pid(&a_unit) > 0);
    target.stop_unit(&a_unit);
    await_inactive(&target, &a_unit);
    let ls = mur(home, &target, &["deploy", "ls"]);
    let ls_out = String::from_utf8_lossy(&ls.stdout);
    assert!(row(&ls_out, &a_id).contains("not answering"), "{ls_out}");
    // ls asked A's host, whose door does not answer, whether the capsule ended: one connection.
    assert_eq!(target.connections(), 2);

    // ── a second deploy to the host is refused, sending nothing ───────────────
    let commands = target.commands().len();
    let scps = target.scp_destinations().len();
    let refused = deployer
        .deploy_command(&target.path_env(), &real_mur(), &["--no-precompile"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success(), "{stderr}");
    assert!(stderr.contains("E-DEPLOY-012"), "{stderr}");
    assert!(
        stderr.contains(&a_id) && stderr.contains(&a.url),
        "{stderr}"
    );
    assert_eq!(
        target.commands().len(),
        commands,
        "a command reached the host"
    );
    assert_eq!(
        target.scp_destinations().len(),
        scps,
        "an upload reached the host"
    );
    assert_eq!(deployer.records().len(), 1);
    assert_eq!(target.connections(), 2, "the refused deploy connected");

    // A's records group is on the host, and a running record when its session had no time to
    // end; the record-seal key once a session was sealed.
    let a_group = records_group(&target, &a_dir);
    assert!(a_group.is_dir(), "{} missing", a_group.display());
    let a_sealed = target.root().join(".murmur/keys/record-seal.pub").exists();
    let running_of = |group: &Path| -> Vec<std::path::PathBuf> {
        let needle = format!("{}/", group.display());
        fs::read_dir(target.root().join(".murmur/running"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension().is_some_and(|x| x == "json")
                    && fs::read_to_string(p).is_ok_and(|text| text.contains(&needle))
            })
            .collect()
    };
    let a_running = running_of(&a_group);

    // ── the host now presents another key: refused before anything is sent ───
    // Without --accept-host-key, and with one the host does not present, nothing reaches the
    // host and no local file changes.
    target.set_host_key(HOST_KEY_B);
    let files = || {
        [
            target.path().join("commands.log"),
            target.path().join("scp.log"),
            home.join(".murmur/deployments.json"),
            known_hosts.clone(),
        ]
        .map(|file| fs::read(file).unwrap_or_default())
    };
    let before = files();
    // (row, --accept-host-key, named, connections): the strict connection the host refuses; the
    // accept probe, once per key type when the host presents another key than the one accepted.
    for (row, extra, named, connections) in [
        (
            "no --accept-host-key",
            None,
            [
                HOST_KEY_A_FP,
                HOST_KEY_B_FP,
                format!("--accept-host-key {HOST_KEY_B_FP}").as_str(),
            ],
            1,
        ),
        (
            "another key accepted",
            Some(HOST_KEY_C_FP),
            [HOST_KEY_B_FP, HOST_KEY_C_FP, HOST_KEY_C_FP],
            4,
        ),
    ] {
        let connected = target.connections();
        let mut args = vec!["--replace", "--no-precompile"];
        args.extend(
            extra
                .map(|fp| ["--accept-host-key", fp])
                .into_iter()
                .flatten(),
        );
        let refused = deployer
            .deploy_command(&target.path_env(), &real_mur(), &args)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(!refused.status.success(), "{row}: {stderr}");
        assert!(stderr.contains("E-DEPLOY-016"), "{row}: {stderr}");
        for text in named {
            assert!(stderr.contains(text), "{row}: {text} missing: {stderr}");
        }
        assert!(files() == before, "{row}: a file changed");
        assert_eq!(target.connections() - connected, connections, "{row}");
        assert!(target.masters_running().is_empty(), "{row}");
        assert!(deployer.control_dirs().is_empty(), "{row}");
        assert!(a_dir.is_dir(), "{row}: A's directory is gone");
        assert!(
            target.unit_file(&a_unit).exists(),
            "{row}: A's unit file is gone"
        );
    }

    // ── --replace, accepting the new key, tears A down once B is recorded ────
    // Two connections: the accept probe, then the one that carries the deploy.
    let connected = target.connections();
    let b = deployer.deploy(
        &target,
        &real_mur(),
        &[
            "--replace",
            "--no-precompile",
            "--accept-host-key",
            HOST_KEY_B_FP,
        ],
        None,
    );
    assert_eq!(target.connections() - connected, 2);
    assert!(target.masters_running().is_empty());
    assert!(deployer.control_dirs().is_empty());
    let first = b.stdout.lines().next().unwrap_or_default();
    assert!(
        first.contains(&a_id),
        "A's teardown lines come first:\n{}",
        b.stdout
    );
    let records = deployer.records();
    assert_eq!(records.len(), 1, "{records:?}");
    let b_id = records[0]["deployment_id"].as_str().unwrap().to_string();
    assert_ne!(b_id, a_id);
    assert_eq!(records[0]["host_key_fingerprint"], HOST_KEY_B_FP);
    assert_eq!(pinned_keys(&known_hosts, "127.0.0.1"), [HOST_KEY_B]);
    let b_port: u16 = b.url.rsplit(':').next().unwrap().parse().unwrap();
    assert_eq!(
        target.iptables_rules(),
        [dnat_line(b_port)],
        "A's port was {a_port}"
    );
    assert!(!a_dir.exists(), "{} survived --replace", a_dir.display());
    for gone in a_running
        .iter()
        .flat_map(|record| [record.clone(), record.with_extension("control")])
        .chain([a_group.clone()])
    {
        assert!(!gone.exists(), "{} survived --replace", gone.display());
    }
    assert!(
        target.path().join("usr/local/bin/mur").is_file(),
        "--replace removed the shared mur"
    );
    assert!(b.stdout.contains("copied the records of"), "{}", b.stdout);
    assert_safe_copy(&local_copy(home, &a_id), a_sealed, common::deployer::KEY);
    assert!(
        b.stdout
            .contains(&format!("removed the stopped service {a_unit}")),
        "{}",
        b.stdout
    );
    assert!(
        !target.unit_file(&a_unit).exists(),
        "A's unit file survived --replace"
    );
    let ls = mur(home, &target, &["deploy", "ls"]);
    let ls_out = String::from_utf8_lossy(&ls.stdout);
    assert!(row(&ls_out, &b_id).contains("running"), "{ls_out}");
    assert!(!ls_out.contains("not answering"), "{ls_out}");

    // ── destroy B ─────────────────────────────────────────────────────────────
    let b_unit = format!("mur-{b_id}.service");
    let b_dir = target
        .root()
        .join(format!("mur-{}", &b_id[b_id.len() - 6..]));
    assert!(target.unit_active(&b_unit), "--replace stopped B");
    assert!(b_dir.is_dir(), "--replace removed B's directory");
    let connected = target.connections();
    let out = mur(home, &target, &["destroy", &b_id]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(target.connections() - connected, 1);
    assert!(target.masters_running().is_empty());
    assert!(deployer.control_dirs().is_empty());
    assert!(stdout.contains("copied the records of"), "{stdout}");
    assert!(stdout.contains("removed /usr/local/bin/mur"), "{stdout}");
    await_inactive(&target, &b_unit);
    target.await_no_processes(Duration::from_secs(30));
    assert!(
        target.iptables_rules().is_empty(),
        "{:?}",
        target.iptables_rules()
    );
    assert!(target.ufw_rules().is_empty(), "{:?}", target.ufw_rules());
    assert!(!b_dir.exists(), "{} survived destroy", b_dir.display());
    let ls = mur(home, &target, &["deploy", "ls"]);
    assert!(String::from_utf8_lossy(&ls.stdout).contains("no deployments"));
    // The host is as it was before A was deployed.
    assert_eq!(target.host_state(), host_before);

    // B's records stay readable here, from any directory.
    let b_copy = local_copy(home, &b_id);
    assert_safe_copy(&b_copy, true, common::deployer::KEY);
    let b_session = fs::read_dir(&b_copy)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|name| name.starts_with("ses_"))
        .unwrap();
    let elsewhere = TempDir::new().unwrap();
    let shown = assert_cmd::Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home)
        .current_dir(elsewhere.path())
        .args(["trace", "show", &b_session])
        .timeout(Duration::from_secs(60))
        .output()
        .unwrap();
    assert!(
        shown.status.success() && !shown.stdout.is_empty(),
        "trace show {b_session}: {}",
        String::from_utf8_lossy(&shown.stderr)
    );
}

#[test]
fn a_redeploy_uploads_mur_only_when_the_host_lacks_that_very_file() {
    const NAME: &str = "a_redeploy_uploads_mur_only_when_the_host_lacks_that_very_file";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::with_manifest_lines(STAYS_UP);
    let target = LoopbackTarget::new();
    let host_mur = target.path().join("usr/local/bin/mur");
    let real = real_mur();
    let real_bytes = fs::read(&real).unwrap();
    // The 12 hex characters of a binary's SHA-256 that a deploy keeping it names on stderr.
    let prefix = |bytes: &[u8]| murmur_artifact::sha256_hex(bytes)[..12].to_string();
    let lines_naming =
        |stderr: &str, prefix: &str| stderr.lines().filter(|line| line.contains(prefix)).count();
    let mur_uploads_since = |scps: usize| {
        target.scp_destinations()[scps..]
            .iter()
            .filter(|destination| destination.ends_with("/mur"))
            .count()
    };
    let mut tasks = 0;

    // ── A: a fresh host gets the binary ───────────────────────────────────────
    // Each command sends everything through one SSH connection, closed when it ends.
    let closed = |what: &str| {
        assert!(target.masters_running().is_empty(), "{what}");
        assert!(deployer.control_dirs().is_empty(), "{what}");
    };
    let a = deployer.deploy(&target, &real, &["--no-precompile"], None);
    assert_eq!(target.connections(), 1, "A");
    closed("A");
    assert_eq!(mur_uploads_since(0), 1, "{:?}", target.scp_destinations());
    assert_eq!(
        lines_naming(&a.stderr, &prefix(&real_bytes)),
        0,
        "{}",
        a.stderr
    );
    let a_id = deployer.records()[0]["deployment_id"]
        .as_str()
        .unwrap()
        .to_string();

    // ── B: the same binary again is kept, not uploaded or replaced ────────────
    let kept = fs::metadata(&host_mur).unwrap();
    let scps = target.scp_destinations().len();
    let commands = target.commands().len();
    let b = deployer.deploy(&target, &real, &["--replace", "--no-precompile"], None);
    assert_eq!(target.connections(), 2, "B");
    closed("B");
    assert_eq!(
        mur_uploads_since(scps),
        0,
        "{:?}",
        target.scp_destinations()
    );
    assert_eq!(
        lines_naming(&b.stderr, &prefix(&real_bytes)),
        1,
        "{}",
        b.stderr
    );
    let now = fs::metadata(&host_mur).unwrap();
    assert_eq!(
        (now.ino(), now.mtime(), now.mtime_nsec()),
        (kept.ino(), kept.mtime(), kept.mtime_nsec()),
        "the host's mur was replaced"
    );
    deployer.serve_one_task(&b.url, tasks);
    tasks += 1;
    // Asked after the systemd check, and before anything of A is touched.
    let sent = &target.commands()[commands..];
    let at = |what: &str| sent.iter().position(|command| command.contains(what));
    let probe = at("mur-sha256").expect("B asked for the host's mur");
    assert!(at(&a_id).is_some_and(|parked| parked > probe), "{sent:#?}");
    assert!(
        at("/run/systemd/system").is_some_and(|systemd| systemd < probe),
        "{sent:#?}"
    );

    // ── anything but that very file is uploaded and installed ─────────────────
    let scratch = TempDir::new().unwrap();
    let longer = scratch.path().join("mur-longer");
    fs::write(&longer, [real_bytes.as_slice(), b"\0"].concat()).unwrap();
    fs::set_permissions(&longer, fs::Permissions::from_mode(0o755)).unwrap();
    let elsewhere = target.path().join("elsewhere/mur");
    fs::create_dir_all(elsewhere.parent().unwrap()).unwrap();
    let rows: [(&str, &Path, &dyn Fn()); 6] = [
        ("another build", &longer, &|| {}),
        ("as many bytes, other content", &real, &|| {
            let mut other = real_bytes.clone();
            let middle = other.len() / 2;
            other[middle] ^= 0xff;
            fs::write(&host_mur, other).unwrap();
        }),
        ("truncated to half", &real, &|| {
            let file = fs::OpenOptions::new().write(true).open(&host_mur).unwrap();
            file.set_len(real_bytes.len() as u64 / 2).unwrap();
        }),
        ("a symlink to an identical copy", &real, &|| {
            fs::copy(&real, &elsewhere).unwrap();
            fs::remove_file(&host_mur).unwrap();
            symlink(&elsewhere, &host_mur).unwrap();
        }),
        ("identical, mode 644", &real, &|| {
            fs::set_permissions(&host_mur, fs::Permissions::from_mode(0o644)).unwrap();
        }),
        ("removed", &real, &|| fs::remove_file(&host_mur).unwrap()),
    ];
    for (row, binary, tamper) in rows {
        // A running capsule's binary cannot be written to (ETXTBSY).
        target.stop_capsules();
        tamper();
        let deployed = fs::read(binary).unwrap();
        let scps = target.scp_destinations().len();
        let out = deployer.deploy(&target, binary, &["--replace", "--no-precompile"], None);
        assert_eq!(
            mur_uploads_since(scps),
            1,
            "{row}: {:?}",
            target.scp_destinations()
        );
        assert_eq!(
            lines_naming(&out.stderr, &prefix(&deployed)),
            0,
            "{row}: {}",
            out.stderr
        );
        let placed = fs::symlink_metadata(&host_mur).unwrap();
        assert!(placed.file_type().is_file(), "{row}: {placed:?}");
        assert_eq!(placed.permissions().mode() & 0o7777, 0o755, "{row}");
        assert!(
            fs::read(&host_mur).unwrap() == deployed,
            "{row}: other bytes were placed"
        );
        deployer.serve_one_task(&out.url, tasks);
        tasks += 1;
    }

    // ── destroy the last deployment ───────────────────────────────────────────
    let last = deployer.records()[0]["deployment_id"]
        .as_str()
        .unwrap()
        .to_string();
    let connected = target.connections();
    let out = mur(deployer.home.path(), &target, &["destroy", &last]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(target.connections() - connected, 1, "destroy");
    closed("destroy");
}

/// What a refused deploy must leave as it was on `target`, A's capsule being `a_unit` in `a_dir`:
/// the `mur` A runs (inode, size, mtime), A's main process, [`LoopbackTarget::host_state`] without
/// the session records A's capsule writes on its own, every file of the host ledger with its
/// bytes, and the staging directories (none).
fn untouched_by_a_refusal(target: &LoopbackTarget, a_unit: &str) -> Vec<String> {
    let mur = fs::metadata(target.path().join("usr/local/bin/mur")).unwrap();
    let mut state = vec![
        format!(
            "mur {} {} {:?}",
            mur.ino(),
            mur.size(),
            mur.modified().unwrap()
        ),
        format!("main-pid {}", target.main_pid(a_unit)),
    ];
    state.extend(target.host_state().into_iter().filter(|line| {
        !["records", "running", "sessions"]
            .iter()
            .any(|own| line.starts_with(&format!("root/.murmur/{own}")))
    }));
    let mut ledger = walk(&target.root().join(".murmur-deploy"));
    ledger.sort();
    for path in ledger {
        let bytes = fs::read(&path).map(|bytes| format!("{bytes:?}"));
        state.push(format!("{} {bytes:?}", path.display()));
    }
    let homes = fs::read_dir(target.path().join("home"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path());
    for dir in std::iter::once(target.root()).chain(homes) {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with(".mur-deploy-")
            {
                state.push(format!("staging {}", entry.path().display()));
            }
        }
    }
    state
}

/// One machine reached by several names: the loopback target's `ssh` shim takes every host word
/// to the same target. A ledger entry a deploy left behind refuses the next deploy until
/// `--replace` clears it, with the firewall rules its `ufw-port` names. Once the host runs a
/// deployment, a deploy by any name, or from a machine without its record, also once its capsule
/// is stopped, is refused before it changes anything on the host. One with `--replace` takes the
/// held deployment down by whatever name it was made and recorded. The marker a deploy writes
/// lives in the root-only ledger, and nothing A's capsule writes in its work folder decides what
/// `--replace` tears down.
#[test]
fn a_host_runs_one_deployment_by_whatever_name_it_is_reached() {
    const NAME: &str = "a_host_runs_one_deployment_by_whatever_name_it_is_reached";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::with_manifest_lines(STAYS_UP);
    let target = LoopbackTarget::new();
    let home = deployer.home.path();
    let ledger = target.root().join(".murmur-deploy");
    let id_of = |record: &serde_json::Value| record["deployment_id"].as_str().unwrap().to_string();
    let dir_of = |id: &str| target.root().join(format!("mur-{}", &id[id.len() - 6..]));
    let port_of = |url: &str| -> u16 { url.rsplit(':').next().unwrap().parse().unwrap() };
    let mode = |path: &Path| fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777;
    let refused_by = |host: &str, extra: &[&str]| -> String {
        let mut args = vec!["--no-precompile"];
        args.extend(extra);
        let out = deployer
            .deploy_command_to(host, &target.path_env(), &real_mur(), &args)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success(), "--host {host}: {stderr}");
        stderr
    };
    let deployed_to = |host: &str, extra: &[&str]| -> String {
        let mut args = vec!["--replace", "--no-precompile"];
        args.extend(extra);
        let out = deployer
            .deploy_command_to(host, &target.path_env(), &real_mur(), &args)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success(),
            "--host {host}: {stdout}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        stdout
    };

    // ── a ledger entry a deploy left behind, with the rules it added ──────────
    const LEFT: &str = "dep_0193ab000000000000000000005eed01";
    let left_port = free_port();
    let left_entry = ledger.join(LEFT);
    fs::create_dir_all(&left_entry).unwrap();
    for dir in [&ledger, &left_entry] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(left_entry.join("ufw-port"), format!("{left_port}\n")).unwrap();
    let left_rule = format!("{left_port}/tcp");
    for (program, args) in [
        (
            "iptables",
            vec!["-t".to_string(), "nat".to_string(), "-A".to_string()]
                .into_iter()
                .chain(dnat_line(left_port).split(' ').skip(1).map(str::to_string))
                .collect::<Vec<_>>(),
        ),
        ("ufw", vec!["allow".to_string(), left_rule.clone()]),
        ("ufw", vec!["allow".to_string(), "22/tcp".to_string()]),
    ] {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        assert!(target.firewall(program, &args).status.success());
    }
    assert_eq!(target.iptables_rules(), [dnat_line(left_port)]);
    let host_before = target.host_state();
    let stderr = refused_by("127.0.0.1", &[]);
    assert!(stderr.contains("E-DEPLOY-012"), "{stderr}");
    assert!(stderr.contains(LEFT), "{stderr}");
    assert_eq!(
        target.host_state(),
        host_before,
        "the refused deploy changed the host"
    );

    // ── A, by address, with --replace: the left entry and its rules go ────────
    deployed_to("127.0.0.1", &[]);
    assert!(!left_entry.exists(), "the left entry survived --replace");
    let records = deployer.records();
    assert_eq!(records.len(), 1, "{records:?}");
    let a_id = id_of(&records[0]);
    let a_url = deployer.last_url();
    let a_unit = format!("mur-{a_id}.service");
    let a_dir = dir_of(&a_id);
    let a_port = port_of(&a_url);
    assert_eq!(target.iptables_rules(), [dnat_line(a_port)]);
    let mut ufw = target.ufw_rules();
    ufw.sort();
    let mut expected = vec!["22/tcp".to_string(), format!("{a_port}/tcp")];
    expected.sort();
    assert_eq!(ufw, expected, "the left entry's port was {left_port}");

    // A's marker is in its ledger entry, owner-only, and never in its work folder.
    let a_entry = ledger.join(&a_id);
    let a_marker = a_entry.join("deployment.json");
    assert!(
        !a_dir.join("deployment.json").exists(),
        "a marker inside the capsule's work folder"
    );
    let marker: serde_json::Value = serde_json::from_slice(&fs::read(&a_marker).unwrap()).unwrap();
    assert_eq!(
        marker,
        serde_json::json!({"deployment_id": a_id, "host": "127.0.0.1", "port": a_port, "url": a_url})
    );
    assert_eq!(mode(&a_marker), 0o600);
    assert_eq!(mode(&a_entry), 0o700);
    let mut served = 0;
    deployer.serve_one_task(&a_url, served);
    served += 1;

    // ── a second deploy, by any name, is refused and changes nothing ──────────
    let host_changes = |runs: &[Vec<String>]| -> Vec<Vec<String>> {
        runs.iter()
            .filter(|run| {
                run.first().is_some_and(|verb| {
                    [
                        "start",
                        "stop",
                        "restart",
                        "enable",
                        "disable",
                        "daemon-reload",
                    ]
                    .contains(&verb.as_str())
                })
            })
            .cloned()
            .collect()
    };
    for (row, host) in [
        ("by name", "localhost"),
        ("by an ssh alias", "mur-loopback-alias"),
        ("by address, from another machine", "127.0.0.1"),
    ] {
        if row.ends_with("another machine") {
            deployer.forget_records();
        }
        let before = untouched_by_a_refusal(&target, &a_unit);
        let scps = target.scp_destinations().len();
        let systemctl = target.systemctl_runs().len();
        let records_before = fs::read(deployments_json_path(home)).ok();

        let stderr = refused_by(host, &[]);
        assert!(stderr.contains("E-DEPLOY-012"), "{row}: {stderr}");
        assert!(stderr.contains(&a_id), "{row}: {stderr}");
        assert_eq!(
            untouched_by_a_refusal(&target, &a_unit),
            before,
            "{row}: the refused deploy changed the host"
        );
        assert_eq!(target.scp_destinations().len(), scps, "{row}: an upload");
        assert_eq!(
            host_changes(&target.systemctl_runs()[systemctl..]),
            Vec::<Vec<String>>::new(),
            "{row}"
        );
        assert_eq!(
            fs::read(deployments_json_path(home)).ok(),
            records_before,
            "{row}"
        );
        deployer.serve_one_task(&a_url, served);
        served += 1;
    }

    // ── a stopped deployment is still the host's ──────────────────────────────
    // Stopped through the manager, which no restart follows.
    target.stop_unit(&a_unit);
    await_inactive(&target, &a_unit);
    let before = untouched_by_a_refusal(&target, &a_unit);
    let stderr = refused_by("localhost", &[]);
    assert!(stderr.contains("E-DEPLOY-012"), "{stderr}");
    assert!(stderr.contains(&a_id), "{stderr}");
    assert_eq!(untouched_by_a_refusal(&target, &a_unit), before);
    assert!(target.unit_file(&a_unit).exists());
    assert!(a_marker.is_file());

    // ── what A's capsule can write in its work folder steers nothing ──────────
    // A forged marker naming another deployment on port 22, and a startup line naming port 22,
    // beside the ufw rule for 22 the operator relies on.
    const FORGED: &str = "dep_0000000000000000000000000000000f";
    fs::write(
        a_dir.join("deployment.json"),
        format!("{{\"deployment_id\":\"{FORGED}\",\"port\":22,\"host\":\"x\"}}\n"),
    )
    .unwrap();
    fs::write(
        a_dir.join("capsule.stdout"),
        "{\"url\":\"http://127.0.0.1:22\"}\n",
    )
    .unwrap();

    // ── --replace by name takes down A, which this machine has no record of ───
    let b_out = deployed_to("localhost", &[]);
    let first = b_out.lines().next().unwrap_or_default();
    assert!(
        first.contains(&a_id),
        "A's teardown lines come first:\n{b_out}"
    );
    assert!(!b_out.contains(FORGED), "{b_out}");
    assert!(
        target.ufw_rules().contains(&"22/tcp".to_string()),
        "--replace deleted the rule for a port A's capsule named: {:?}\n{b_out}",
        target.ufw_rules()
    );
    assert!(!target.unit_active(&a_unit));
    assert!(
        !target.unit_file(&a_unit).exists(),
        "A's unit file survived"
    );
    let a_state = std::path::PathBuf::from(format!("{}-state", a_dir.display()));
    for gone in [&a_dir, &a_state, &a_entry] {
        assert!(!gone.exists(), "{} survived --replace", gone.display());
    }
    assert!(
        local_copy(home, &a_id).is_dir(),
        "A's records were not copied:\n{b_out}"
    );
    assert!(target.path().join("usr/local/bin/mur").is_file());
    let records = deployer.records();
    assert_eq!(records.len(), 1, "{records:?}");
    let b_id = id_of(&records[0]);
    assert_ne!(b_id, a_id);
    assert_eq!(records[0]["ip"], "localhost");
    let b_port = port_of(records[0]["url"].as_str().unwrap());
    // A name no SSH config entry rewrites is the URL's host as typed.
    assert_eq!(records[0]["url"], format!("http://localhost:{b_port}"));
    assert_eq!(
        target.iptables_rules(),
        [dnat_line(b_port)],
        "A's port was {a_port}"
    );
    let b_unit = format!("mur-{b_id}.service");
    let b_dir = dir_of(&b_id);
    assert!(target.unit_active(&b_unit));

    // ── --replace by an alias takes down B, recorded here under another name ──
    // The alias resolves nowhere but in this machine's SSH config, whose HostName the URL names:
    // the check from here reaches it, and `mur deploy ls` finds it running. SSH, the record's
    // `ip` and the host marker keep the alias.
    target.ssh_alias("mur-loopback-alias", "127.0.0.1");
    let c_out = deployed_to("mur-loopback-alias", &[]);
    assert!(c_out.contains(&format!("removed record {b_id}")), "{c_out}");
    await_inactive(&target, &b_unit);
    assert!(!b_dir.exists(), "{} survived --replace", b_dir.display());
    assert!(
        !ledger.join(&b_id).exists(),
        "B's ledger entry survived --replace"
    );
    let records = deployer.records();
    assert_eq!(records.len(), 1, "{records:?}");
    let c_id = id_of(&records[0]);
    assert!(c_id != a_id && c_id != b_id, "{c_id}");
    assert_eq!(records[0]["ip"], "mur-loopback-alias");
    let c_port = port_of(records[0]["url"].as_str().unwrap());
    let c_url = format!("http://127.0.0.1:{c_port}");
    assert_eq!(records[0]["url"], c_url);
    assert!(
        c_out
            .lines()
            .any(|line| line == format!("url:        {c_url}")),
        "{c_out}"
    );
    let c_marker: serde_json::Value =
        serde_json::from_slice(&fs::read(ledger.join(&c_id).join("deployment.json")).unwrap())
            .unwrap();
    assert_eq!(c_marker["host"], "mur-loopback-alias");
    assert_eq!(c_marker["url"], c_url);
    let ls = mur(home, &target, &["deploy", "ls"]);
    let ls = String::from_utf8_lossy(&ls.stdout).into_owned();
    let c_row = row(&ls, &c_id);
    assert!(
        c_row.contains("running") && c_row.contains(&c_url),
        "{c_row}"
    );
    assert_eq!(
        target.iptables_rules(),
        [dnat_line(c_port)],
        "B's port was {b_port}"
    );
    let mut ufw = target.ufw_rules();
    ufw.sort();
    let mut expected = vec!["22/tcp".to_string(), format!("{c_port}/tcp")];
    expected.sort();
    assert_eq!(ufw, expected);
    let mut entries: Vec<String> = fs::read_dir(&ledger)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(entries, [c_id.clone(), "host".to_string()]);
    assert!(target.unit_active(&format!("mur-{c_id}.service")));

    // ── a failed --replace of C, with no record of it, names C's own URL ──────
    // The host marker holds the alias as C's `host`, which resolves nowhere, and C's `url`.
    let records_of_c = fs::read(deployments_json_path(home)).unwrap();
    deployer.forget_records();
    let stderr = refused_by("localhost", &["--replace", "--reach-check", "false"]);
    assert!(stderr.contains("E-DEPLOY-015"), "{stderr}");
    assert!(
        stderr
            .lines()
            .any(|line| line.contains(&c_id) && line.ends_with(&c_url)),
        "{stderr}"
    );
    fs::write(deployments_json_path(home), records_of_c).unwrap();

    // ── --replace by a new name, where the host's key is not the recorded one ──
    // No known-hosts file names this alias, so only this machine's record of C, which the host
    // reports, can tell. Refused before the teardown.
    let c_unit = format!("mur-{c_id}.service");
    target.set_host_key(HOST_KEY_B);
    let before = untouched_by_a_refusal(&target, &c_unit);
    let scps = target.scp_destinations().len();
    let stderr = refused_by("mur-rekeyed-alias", &["--replace"]);
    for text in ["E-DEPLOY-016", HOST_KEY_A_FP, HOST_KEY_B_FP, &c_id] {
        assert!(stderr.contains(text), "{text} missing: {stderr}");
    }
    assert_eq!(untouched_by_a_refusal(&target, &c_unit), before);
    assert_eq!(target.scp_destinations().len(), scps, "an upload");
    assert_eq!(id_of(&deployer.records()[0]), c_id);

    target.stop_capsules();
}

/// What a failed `--replace` must leave as it was on `target`, A's capsule being `a_unit` in
/// `a_dir`: the SHA-256 of the host's `mur`, this machine's `deployments.json`, every file of the
/// host ledger and of the host's artifact store with its bytes, A's unit file,
/// [`LoopbackTarget::host_state`] (units, unit files, enablement, firewall rules, every path but
/// what A's capsule and its sessions write: its work folder, records, conversations, record-seal
/// keys and compiled forms), and what [`LoopbackTarget::leftover_secrets`] finds.
fn left_as_it_was(target: &LoopbackTarget, home: &Path, a_unit: &str, a_dir: &Path) -> Vec<String> {
    let mur = fs::read(target.path().join("usr/local/bin/mur")).unwrap();
    let mut state = vec![
        format!("mur sha256 {}", murmur_artifact::sha256_hex(&mur)),
        format!(
            "deployments.json {:?}",
            fs::read(deployments_json_path(home)).ok()
        ),
        format!("unit-file {:?}", fs::read(target.unit_file(a_unit)).ok()),
    ];
    let a_inside = format!("{}/", a_dir.strip_prefix(target.path()).unwrap().display());
    state.extend(target.host_state().into_iter().filter(|line| {
        !line.starts_with(&a_inside)
            && ![
                "records",
                "running",
                "sessions",
                "conversations",
                "keys",
                "compiled",
            ]
            .iter()
            .any(|own| line.starts_with(&format!("root/.murmur/{own}")))
    }));
    let mut kept = walk(&target.root().join(".murmur-deploy"));
    kept.extend(walk(&target.root().join(".murmur/artifacts")));
    kept.sort();
    for path in kept {
        let bytes = fs::read(&path).map(|bytes| format!("{bytes:?}"));
        state.push(format!("{} {bytes:?}", path.display()));
    }
    let mut secrets = target.leftover_secrets();
    secrets.sort();
    state.extend(
        secrets
            .iter()
            .map(|path| format!("secret {}", path.display())),
    );
    state
}

/// A `--replace` deploy that fails once it has stopped the host's deployment A leaves A running
/// as it was: same unit, port, forwarding and ufw rule, binary, artifacts (though the new deploy
/// ships one rebuilt under the same version), door key (A's token still works) and record, and
/// nothing of the failed deployment, whether the new capsule never starts (on
/// another `mur`), starts on A's port but is not reachable, or the deploy is interrupted while it
/// starts. One that succeeds on A's port stops A only after the uploads, keeps the port's
/// forwarding, hands A's ufw rule to the new deployment, and leaves nothing else of A.
#[test]
fn a_failed_replace_keeps_the_working_deployment() {
    use std::{os::unix::process::CommandExt, process::Stdio};

    const NAME: &str = "a_failed_replace_keeps_the_working_deployment";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::with_manifest_lines(&format!("{STAYS_UP}{AUTHENTICATED}"));
    let target = LoopbackTarget::new();
    let home = deployer.home.path();
    let host_before = target.host_state();
    let port = free_port();
    let port_arg = port.to_string();
    let id_of = |record: &serde_json::Value| record["deployment_id"].as_str().unwrap().to_string();
    let ledger = target.root().join(".murmur-deploy");
    let token_of = |stdout: &str| {
        let (login, read_token) = door_command(stdout);
        let output = target.ssh_as(&login, &format!("{read_token} --credential operator"));
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };

    // ── A, on port P, answering with its operator token ───────────────────────
    let a = deployer.deploy(
        &target,
        &real_mur(),
        &["--port", &port_arg, "--no-precompile"],
        None,
    );
    let a_id = id_of(&deployer.records()[0]);
    let a_unit = format!("mur-{a_id}.service");
    let a_dir = target
        .root()
        .join(format!("mur-{}", &a_id[a_id.len() - 6..]));
    let a_state = std::path::PathBuf::from(format!("{}-state", a_dir.display()));
    let a_token = token_of(&a.stdout);
    assert_eq!(a.url, format!("http://127.0.0.1:{port}"));
    assert_eq!(
        fs::read_to_string(ledger.join(&a_id).join("ufw-port")).unwrap(),
        format!("{port}\n")
    );
    let mut served = 0;
    deployer.serve_one_task_with_token(&a.url, served, Some(&a_token));
    served += 1;
    let before = left_as_it_was(&target, home, &a_unit, &a_dir);

    // ── failed replaces: A runs again, as it was ──────────────────────────────
    // The skill is rebuilt under A's version, so each upload overwrites A's copy on the host.
    let rebuilt = TempDir::new().unwrap();
    let zip = common::create_skill_artifact(rebuilt.path(), SKILL, VERSION, "# echo, rebuilt\n");
    let install = mur(
        home,
        &target,
        &["install", "-g", "--no-precompile", zip.to_str().unwrap()],
    );
    assert!(install.status.success(), "{install:?}");
    let scripts = TempDir::new().unwrap();
    for dir in ["exits", "spins"] {
        fs::create_dir_all(scripts.path().join(dir)).unwrap();
    }
    let exits = target_mur(&scripts.path().join("exits"), EXITS_BEFORE_STARTUP_LINE);
    let spins = target_mur(&scripts.path().join("spins"), "  while :; do sleep 1; done");
    let replace = ["--replace", "--no-precompile"];
    let on_port: Vec<&str> = replace
        .iter()
        .copied()
        .chain(["--port", &port_arg, "--reach-check", "false"])
        .collect();
    let rows: [(&str, &Path, &[&str], &str); 3] = [
        (
            "never starts, on another mur",
            &exits,
            &replace,
            "E-DEPLOY-007",
        ),
        (
            "not reachable, on A's port",
            &real_mur(),
            &on_port,
            "E-DEPLOY-015",
        ),
        (
            "interrupted while it starts",
            &spins,
            &replace,
            "E-DEPLOY-014",
        ),
    ];
    for (row, mur, extra, code) in rows {
        let commands = target.commands().len();
        let connected = target.connections();
        let stderr = if code == "E-DEPLOY-014" {
            let mut child = deployer
                .deploy_process(&target.path_env(), mur, extra)
                .process_group(0)
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let mut pipe = child.stderr.take().unwrap();
            let reader = std::thread::spawn(move || {
                let mut text = String::new();
                let _ = pipe.read_to_string(&mut text);
                text
            });
            wait_until(Duration::from_secs(300), row, || {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "{row}: the deploy ended before it was interrupted"
                );
                // The startup wait's `ssh` is running, so the signal reaches it.
                let waiting = target.commands()[commands..]
                    .iter()
                    .any(|command| command.contains("capsule.stdout; end="));
                waiting
                    && target
                        .units()
                        .iter()
                        .any(|unit| *unit != a_unit && target.unit_active(unit))
            });
            let group = child.id() as i32;
            // SAFETY: `kill` takes no pointers; the group is the deploy's own, led by the child.
            assert_eq!(unsafe { libc::kill(-group, libc::SIGINT) }, 0);
            let mut status = None;
            wait_until(Duration::from_secs(120), row, || {
                status = child.try_wait().unwrap();
                status.is_some()
            });
            assert!(!status.unwrap().success(), "{row}");
            reader.join().unwrap()
        } else {
            let output = deployer
                .deploy_command(&target.path_env(), mur, extra)
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            assert!(!output.status.success(), "{row}: {stderr}");
            stderr
        };
        assert!(stderr.contains(code), "{row}: {stderr}");
        // Parking, the cleanup and A's restart all went through the deploy's one connection,
        // closed when it ended.
        assert_eq!(target.connections() - connected, 1, "{row}");
        assert!(target.masters_running().is_empty(), "{row}");
        assert!(deployer.control_dirs().is_empty(), "{row}");
        // A's line closes the message, after the failed deployment's cleanup.
        let lines: Vec<&str> = stderr.lines().collect();
        let recorded = lines
            .iter()
            .position(|line| line.contains("no deployment was recorded"))
            .unwrap_or_else(|| panic!("{row}: {stderr}"));
        assert!(
            lines[recorded + 1..]
                .iter()
                .any(|line| line.contains(&a_id) && line.contains("running again")),
            "{row}: {stderr}"
        );
        assert!(target.unit_active(&a_unit), "{row}: {stderr}");
        deployer.serve_one_task_with_token(&a.url, served, Some(&a_token));
        served += 1;
        assert_eq!(
            left_as_it_was(&target, home, &a_unit, &a_dir),
            before,
            "{row}: {stderr}"
        );
        assert_eq!(
            target
                .iptables_rules()
                .iter()
                .filter(|rule| **rule == dnat_line(port))
                .count(),
            1,
            "{row}"
        );
    }

    // ── a replace on A's port: A goes only once B is proven ───────────────────
    let commands = target.commands().len();
    let connected = target.connections();
    let b = deployer.deploy(
        &target,
        &real_mur(),
        &["--replace", "--port", &port_arg, "--no-precompile"],
        None,
    );
    assert_eq!(
        target.connections() - connected,
        1,
        "B's deploy and A's teardown"
    );
    assert!(target.masters_running().is_empty());
    assert!(deployer.control_dirs().is_empty());
    let records = deployer.records();
    assert_eq!(records.len(), 1, "{records:?}");
    let b_id = id_of(&records[0]);
    assert_ne!(b_id, a_id);
    assert_eq!(b.url, a.url);
    let b_token = token_of(&b.stdout);
    assert_ne!(b_token, a_token);
    deployer.serve_one_task_with_token(&b.url, served, Some(&b_token));

    // A was stopped after the staging directory was made and before the uploads were placed.
    let sent = &target.commands()[commands..];
    let at = |what: &dyn Fn(&String) -> bool| sent.iter().position(what);
    let staging = at(&|command| command.contains("mktemp -d")).expect("a staging directory");
    let parked = at(&|command| command.contains("systemctl stop") && command.contains(&a_unit))
        .expect("A was stopped");
    let placed = at(&|command| command.contains("/deploy/. ")).expect("a place command");
    assert!(staging < parked && parked < placed, "{sent:#?}");

    assert!(!target.unit_active(&a_unit));
    assert!(
        !target.unit_file(&a_unit).exists(),
        "A's unit file survived"
    );
    for gone in [&a_dir, &a_state, &ledger.join(&a_id)] {
        assert!(!gone.exists(), "{} survived --replace", gone.display());
    }
    assert!(!records_group(&target, &a_dir).exists());
    assert!(local_copy(home, &a_id).is_dir(), "{}", b.stdout);
    assert_eq!(target.iptables_rules(), [dnat_line(port)]);
    assert!(target.ufw_rules().contains(&format!("{port}/tcp")));
    assert_eq!(
        fs::read_to_string(ledger.join(&b_id).join("ufw-port")).unwrap(),
        format!("{port}\n"),
        "A's ufw rule is B's now"
    );
    let entries: Vec<_> = fs::read_dir(&ledger)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        entries
            .iter()
            .all(|name| !name.starts_with("mur.kept") && !name.starts_with("store.kept")),
        "{entries:?}"
    );

    // ── destroying B leaves the host as it was before A ───────────────────────
    let out = mur(home, &target, &["destroy", &b_id]);
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    await_inactive(&target, &format!("mur-{b_id}.service"));
    target.await_no_processes(Duration::from_secs(30));
    assert_eq!(target.host_state(), host_before);
}
