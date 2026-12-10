//! `mur deploy ls` says whether each deployment's door answers now; `mur destroy` takes a manual
//! deployment down on its host (service, port forwarding, ufw rule, files) and says what it
//! changed, keeping the record when it could not change something; `mur deploy run` refuses a host
//! that already has a deployment unless given `--replace`, which tears that one down first, and
//! uploads its `mur` only when the host's `/usr/local/bin/mur` is not already that very file.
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
    deployer::{mur_against as mur, real_mur, Deployer, STAYS_UP},
    deployments::{
        deploy_keys_dir, deploy_staging_dir, deployments_json_path, enable_deploy_beta,
        read_deployments, record, seed_deployment_dirs, write_records,
    },
    free_port,
    loopback_target::{skip_without_user_manager, LoopbackTarget},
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
    // Another port's rule, which destroy must leave alone.
    let other = seeded.port.wrapping_add(1).max(1);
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
    assert_eq!(target.iptables_rules().len(), 3);
    let commands_before = target.commands().len();

    let out = mur(home.path(), &target, &["destroy", &seeded.id[..12]]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    // Service, two forwarding rules, ufw rule, directory, record: one line per change.
    assert_eq!(stdout.lines().count(), 5, "{stdout}");
    assert_eq!(
        target.commands().len(),
        commands_before + 1,
        "one teardown ssh command"
    );
    await_inactive(&target, &seeded.unit);
    target.await_no_processes(Duration::from_secs(30));
    assert_eq!(target.iptables_rules(), [dnat_line(other)]);
    assert!(target.ufw_rules().is_empty(), "{:?}", target.ufw_rules());
    assert!(!seeded.dir.exists(), "{} survived", seeded.dir.display());
    assert!(
        !seeded.state.exists(),
        "{} survived",
        seeded.state.display()
    );
    assert!(!target.unit_file(&seeded.unit).exists());
    let enabled = target.unit_enabled_state(&seeded.unit);
    assert!(!enabled.starts_with("enabled"), "{enabled}");
    assert!(read_deployments(home.path()).is_empty());
    assert!(!deploy_keys_dir(home.path(), &seeded.id).exists());
    assert!(!deploy_staging_dir(home.path(), &seeded.id).exists());

    let again = mur(home.path(), &target, &["destroy", &seeded.id]);
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("E-IO-003"));
    assert_eq!(target.commands().len(), commands_before + 1);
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
        let rules_before = target.iptables_rules();
        let commands_before = target.commands().len();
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
            other => unreachable!("{other}"),
        }

        let out = mur(home.path(), &target, &args);
        let stderr = String::from_utf8_lossy(&out.stderr);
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
            other => unreachable!("{other}"),
        }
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

    // ── A's capsule is stopped: ls says so ────────────────────────────────────
    // Stopped through the manager, which no restart follows; a killed capsule would come back.
    assert!(target.main_pid(&a_unit) > 0);
    target.stop_unit(&a_unit);
    await_inactive(&target, &a_unit);
    let ls = mur(home, &target, &["deploy", "ls"]);
    let ls_out = String::from_utf8_lossy(&ls.stdout);
    assert!(row(&ls_out, &a_id).contains("not answering"), "{ls_out}");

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

    // ── --replace tears A down first ──────────────────────────────────────────
    let b = deployer.deploy(
        &target,
        &real_mur(),
        &["--replace", "--no-precompile"],
        None,
    );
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
    let b_port: u16 = b.url.rsplit(':').next().unwrap().parse().unwrap();
    assert_eq!(
        target.iptables_rules(),
        [dnat_line(b_port)],
        "A's port was {a_port}"
    );
    assert!(!a_dir.exists(), "{} survived --replace", a_dir.display());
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
    let out = mur(home, &target, &["destroy", &b_id]);
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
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
    let a = deployer.deploy(&target, &real, &["--no-precompile"], None);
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
    // Asked after A's teardown and the systemd check.
    let sent = &target.commands()[commands..];
    let at = |what: &str| sent.iter().rposition(|command| command.contains(what));
    let probe = at("mur-sha256").expect("B asked for the host's mur");
    assert!(
        at(&a_id).is_some_and(|teardown| teardown < probe),
        "{sent:#?}"
    );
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
}
