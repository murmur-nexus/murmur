//! `mur destroy` against a real OpenSSH server: the first contact pins the host key in
//! `~/.murmur/known_hosts` under the name `ssh` itself chose (`[127.0.0.1]:<port>`), a changed key
//! is refused with `E-DEPLOY-016`, and `--accept-host-key` replaces the pin. The user's ssh config
//! shares connections (`ControlMaster`), and a host may hold keys of several types.
//!
//! The server is an unprivileged `/usr/sbin/sshd` on a loopback port whose `ForceCommand` only
//! echoes, so nothing mur sends runs on this machine, even where `sudo` needs no password. Each
//! teardown therefore fails (`E-DEPLOY-013`): it is the host-key check before it that is tested.
#![cfg(feature = "beta-mur-deploy")]

use crate::common;

use std::{
    fs,
    net::TcpStream,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use common::{
    deployments::{enable_deploy_beta, read_deployments, record, write_records},
    free_port,
    loopback_target::pinned_keys,
};
use tempfile::TempDir;

const SSHD: &str = "/usr/sbin/sshd";
const DEPLOYMENT_ID: &str = "dep_019f00000000700080000000000a11ce";

/// A running `sshd`, killed by PID when dropped.
struct Sshd(Child);

impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Starts `sshd` on `port` with `host_keys`, and waits up to 10 s for the port to accept. `Err`
/// says why it could not. It logs at `VERBOSE`, one `Connection from` line per TCP connection,
/// appending to `<dir>/sshd.log` ([`connections`]).
fn start_sshd(dir: &Path, port: u16, host_keys: &[&str]) -> Result<Sshd, String> {
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("sshd.log"))
        .map_err(|e| format!("sshd.log: {e}"))?;
    let mut command = Command::new(SSHD);
    command.args(["-D", "-e", "-f", "/dev/null", "-p", &port.to_string()]);
    for key in host_keys {
        command.arg("-h").arg(dir.join(key));
    }
    let child = command
        .args([
            "-o",
            "ListenAddress=127.0.0.1",
            "-o",
            "PidFile=none",
            "-o",
            "UsePAM=no",
            "-o",
            "StrictModes=no",
            "-o",
        ])
        .arg(format!(
            "AuthorizedKeysFile={}",
            dir.join("authorized_keys").display()
        ))
        .args([
            "-o",
            "ForceCommand=echo mur-ssh-ok",
            "-o",
            "LogLevel=VERBOSE",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log))
        .spawn()
        .map_err(|e| format!("{SSHD}: {e}"))?;
    let sshd = Sshd(child);
    let deadline = Instant::now() + Duration::from_secs(10);
    let probe = loop {
        if let Ok(stream) = TcpStream::connect(("127.0.0.1", port)) {
            break stream;
        }
        if Instant::now() >= deadline {
            return Err(format!("{SSHD} did not accept on port {port} within 10 s"));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // This probe is a connection too: wait until `sshd` has logged it, so [`connections`] counts
    // only the ones that follow.
    let logged = format!(
        "Connection from 127.0.0.1 port {} ",
        probe.local_addr().unwrap().port()
    );
    drop(probe);
    while !fs::read_to_string(dir.join("sshd.log")).is_ok_and(|log| log.contains(&logged)) {
        if Instant::now() >= deadline {
            return Err(format!(
                "{SSHD} did not log its first connection within 10 s"
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(sshd)
}

/// How many TCP connections the `sshd`s started in `dir` accepted so far.
fn connections(dir: &Path) -> usize {
    fs::read_to_string(dir.join("sshd.log"))
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains("Connection from "))
        .count()
}

/// What a destroy against `home` left of its SSH connection: the `mur-ssh-*` directories in its
/// `TMPDIR`, and the pids of processes whose arguments name that `TMPDIR`.
fn connection_leftovers(home: &Path) -> (Vec<PathBuf>, Vec<String>) {
    let tmp = home.join("tmp");
    let dirs = fs::read_dir(&tmp)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("mur-ssh-"))
        .map(|entry| entry.path())
        .collect();
    let needle = format!("{}/mur-ssh-", tmp.display());
    let processes = fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter(|entry| {
            entry.file_name().to_string_lossy().parse::<u32>().is_ok()
                && fs::read(entry.path().join("cmdline"))
                    .is_ok_and(|cmdline| String::from_utf8_lossy(&cmdline).contains(&needle))
        })
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    (dirs, processes)
}

/// Generates a key pair of `key_type` at `path`; `Err` when `ssh-keygen` cannot.
fn keygen(path: &Path, key_type: &str) -> Result<(), String> {
    let status = Command::new("ssh-keygen")
        .args(["-t", key_type, "-N", "", "-q", "-f"])
        .arg(path)
        .status()
        .map_err(|e| format!("ssh-keygen: {e}"))?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| format!("ssh-keygen exited {status}"))
}

/// The fingerprint `ssh-keygen -lf` prints for the public key at `path`.
fn fingerprint(path: &Path) -> String {
    let out = Command::new("ssh-keygen")
        .arg("-lf")
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .nth(1)
        .unwrap()
        .to_string()
}

/// The `<type> <blob>` of the public key at `path`.
fn key_of(path: &Path) -> String {
    let line = fs::read_to_string(path).unwrap();
    line.split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
}

fn destroy(home: &Path, bin: &Path, extra: &[&str]) -> (bool, String) {
    let tmp = home.join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    let out = Command::new(assert_cmd::cargo::cargo_bin("mur"))
        .env("HOME", home)
        .env("TMPDIR", &tmp)
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .args(["destroy", DEPLOYMENT_ID])
        .args(extra)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn destroy_pins_refuses_and_accepts_a_real_sshd_host_key() {
    let dir = TempDir::new().unwrap();
    let d = dir.path();
    if !Path::new(SSHD).is_file() {
        eprintln!("skipped: no {SSHD}");
        return;
    }
    for (key, key_type) in [
        ("client", "ed25519"),
        ("host1", "ed25519"),
        ("host2", "ed25519"),
        ("host3", "ed25519"),
        ("old-ecdsa", "ecdsa"),
        ("new-ecdsa", "ecdsa"),
    ] {
        if let Err(reason) = keygen(&d.join(key), key_type) {
            eprintln!("skipped: {reason}");
            return;
        }
    }
    fs::copy(d.join("client.pub"), d.join("authorized_keys")).unwrap();
    fs::set_permissions(d.join("authorized_keys"), fs::Permissions::from_mode(0o600)).unwrap();
    let port = free_port();
    let sshd = match start_sshd(d, port, &["host1"]) {
        Ok(sshd) => sshd,
        Err(reason) => {
            eprintln!("skipped: {reason}");
            return;
        }
    };

    // `-F` keeps this user's ssh config out of the test. The config in its place leaves a shared
    // connection open after each login, which outlives the `sshd` restarts below.
    let config = d.join("ssh_config");
    fs::write(
        &config,
        format!(
            "ControlMaster auto\nControlPath {}/cm-%C\nControlPersist 30\n",
            d.display()
        ),
    )
    .unwrap();
    let bin = d.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(
        bin.join("ssh"),
        format!(
            "#!/bin/sh\nexec /usr/bin/ssh -F {} -p {port} \"$@\"\n",
            config.display()
        ),
    )
    .unwrap();
    fs::set_permissions(bin.join("ssh"), fs::Permissions::from_mode(0o755)).unwrap();

    let home = TempDir::new().unwrap();
    enable_deploy_beta(home.path());
    let mut seeded = record(DEPLOYMENT_ID, "127.0.0.1", "http://127.0.0.1:9");
    seeded["ssh_user"] = std::env::var("USER")
        .unwrap_or_else(|_| "root".to_string())
        .into();
    seeded["ssh_key"] = d.join("client").display().to_string().into();
    write_records(home.path(), &[seeded]);
    let known_hosts: PathBuf = home.path().join(".murmur/known_hosts");
    let name = format!("[127.0.0.1]:{port}");
    let fp1 = fingerprint(&d.join("host1.pub"));
    let fp2 = fingerprint(&d.join("host2.pub"));
    let recorded = || read_deployments(home.path())[0]["host_key_fingerprint"].clone();

    // Each destroy opens one connection that carries everything (the accept's probe aside), and
    // leaves neither its master nor its private directory.
    let connected = |before: usize, opened: usize, step: &str| {
        assert_eq!(connections(d) - before, opened, "{step}");
        // The master removes its socket just before it exits.
        let deadline = Instant::now() + Duration::from_secs(5);
        let (dirs, processes) = loop {
            let left = connection_leftovers(home.path());
            if left.1.is_empty() || Instant::now() >= deadline {
                break left;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(dirs.is_empty(), "{step}: {dirs:?}");
        assert!(processes.is_empty(), "{step}: {processes:?}");
    };

    // 1. The first contact pins host key 1; the teardown that follows fails on the forced command.
    let before = connections(d);
    let (ok, stderr) = destroy(home.path(), &bin, &[]);
    connected(before, 1, "first contact");
    assert!(!ok, "{stderr}");
    assert!(stderr.contains("E-DEPLOY-013"), "{stderr}");
    assert_eq!(
        pinned_keys(&known_hosts, &name),
        [key_of(&d.join("host1.pub"))]
    );
    assert_eq!(recorded(), fp1.as_str());

    // 2. Rebuilt with host key 2: refused, nothing changed here.
    drop(sshd);
    let sshd = start_sshd(d, port, &["host2"]).expect("sshd restarts");
    let pins = fs::read(&known_hosts).unwrap();
    let records = fs::read(home.path().join(".murmur/deployments.json")).unwrap();
    let before = connections(d);
    let (ok, stderr) = destroy(home.path(), &bin, &[]);
    connected(before, 1, "rotated key");
    assert!(!ok, "{stderr}");
    assert!(stderr.contains("E-DEPLOY-016"), "{stderr}");
    assert!(stderr.contains(&fp1) && stderr.contains(&fp2), "{stderr}");
    assert_eq!(fs::read(&known_hosts).unwrap(), pins);
    assert_eq!(
        fs::read(home.path().join(".murmur/deployments.json")).unwrap(),
        records
    );

    // 3. Accepting key 2 replaces the pin and the record's fingerprint.
    let before = connections(d);
    let (ok, stderr) = destroy(home.path(), &bin, &["--accept-host-key", &fp2]);
    connected(before, 2, "accepted key");
    assert!(!ok, "{stderr}");
    assert!(stderr.contains("E-DEPLOY-013"), "{stderr}");
    assert_eq!(
        pinned_keys(&known_hosts, &name),
        [key_of(&d.join("host2.pub"))]
    );
    assert_eq!(recorded(), fp2.as_str());

    // Accepting the key already pinned changes nothing and says nothing about it.
    let (_, stderr) = destroy(home.path(), &bin, &["--accept-host-key", &fp2]);
    assert!(stderr.contains("E-DEPLOY-013"), "{stderr}");
    assert!(!stderr.contains("accepted the SSH host key"), "{stderr}");

    // 4. An ECDSA key is pinned, and the host is rebuilt with keys of two types: the refusal names
    // the new ECDSA key, and the command it gives accepts that key.
    drop(sshd);
    let sshd = start_sshd(d, port, &["host3", "new-ecdsa"]).expect("sshd restarts");
    fs::write(
        &known_hosts,
        format!("{name} {}\n", key_of(&d.join("old-ecdsa.pub"))),
    )
    .unwrap();
    let mut records = read_deployments(home.path());
    records[0]["host_key_fingerprint"] = fingerprint(&d.join("old-ecdsa.pub")).into();
    write_records(home.path(), &records);
    let ecdsa = fingerprint(&d.join("new-ecdsa.pub"));
    let (_, stderr) = destroy(home.path(), &bin, &[]);
    assert!(stderr.contains("E-DEPLOY-016"), "{stderr}");
    assert!(
        stderr.contains(&format!("--accept-host-key {ecdsa}")),
        "{stderr}"
    );
    let (_, stderr) = destroy(home.path(), &bin, &["--accept-host-key", &ecdsa]);
    assert!(stderr.contains("E-DEPLOY-013"), "{stderr}");
    assert_eq!(
        pinned_keys(&known_hosts, &name),
        [key_of(&d.join("new-ecdsa.pub"))]
    );
    assert_eq!(recorded(), ecdsa.as_str());

    // Close the shared connection the last login left open.
    let _ = Command::new(bin.join("ssh"))
        .args(["-O", "exit", "127.0.0.1"])
        .env("HOME", home.path())
        .output();
    drop(sshd);
}
