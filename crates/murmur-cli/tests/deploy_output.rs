//! `mur deploy run` says where the capsule is in every output mode, publishes it on the port
//! `--port` names, and opens that port with steps that report.
//!
//! Every deploy here goes to a [`LoopbackTarget`], whose system manager is this user's systemd
//! user manager behind the target's `systemd-run` and `systemctl` stand-ins, and whose `sysctl`,
//! `iptables` and `ufw` are stand-ins that touch nothing.
#![cfg(feature = "beta-mur-deploy")]

use crate::common;

use std::{
    fs,
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

use common::{
    deployer::{capsule_stderr, real_mur, Deployer, STAYS_UP},
    loopback_target::{skip_without_user_manager, LoopbackTarget},
};
use tempfile::TempDir;

/// A port nothing listens on just now: bound on loopback, then released.
fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

/// The value of the plain output line headed `label:`; fails the test when there is none.
fn field<'a>(stdout: &'a str, label: &str) -> &'a str {
    let prefix = format!("{label}:");
    stdout
        .lines()
        .find_map(|line| line.strip_prefix(prefix.as_str()))
        .map(str::trim)
        .unwrap_or_else(|| panic!("no `{prefix}` line in {stdout:?}"))
}

/// The deployment id of every record `deployments.json` holds.
fn record_ids(deployer: &Deployer) -> Vec<String> {
    deployer
        .records()
        .iter()
        .map(|record| record["deployment_id"].as_str().unwrap().to_string())
        .collect()
}

/// The commands the target was sent whose text holds `needle`, leaving out the one that writes the
/// durable unit file, whose `ExecStartPre=` repeats the exposure.
fn commands_with(target: &LoopbackTarget, needle: &str) -> Vec<String> {
    target
        .commands()
        .into_iter()
        .filter(|command| command.contains(needle) && !command.contains("systemctl enable "))
        .collect()
}

/// The commands that write a unit file naming the capsule's `mur run` and then `systemctl
/// <verb>` it: `start` for the first unit file, one per deploy; `enable` for the final one, one
/// per deploy that passed every check.
fn unit_writes(target: &LoopbackTarget, verb: &str) -> Vec<String> {
    target
        .commands()
        .into_iter()
        .filter(|command| {
            command.contains(START) && command.contains(&format!("systemctl {verb} mur-"))
        })
        .collect()
}

/// The unit file's `mur run`.
const START: &str = "/usr/local/bin/mur run --manifest ";
/// The exposure script, one per deploy whose capsule came up.
const EXPOSURE: &str = "net.ipv4.conf.all.route_localnet=1";

/// `text` without its ANSI escape sequences.
fn without_ansi(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.next() == Some('[') {
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// `text` quoted for `sh`.
fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[test]
fn a_chosen_port_is_published_and_every_output_mode_says_where() {
    const NAME: &str = "a_chosen_port_is_published_and_every_output_mode_says_where";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::with_manifest_lines(STAYS_UP);
    let target = LoopbackTarget::new();

    // ── --port through a pipe: three plain lines ─────────────────────────────
    let port = free_port();
    let deployed = deployer.deploy(&target, &real_mur(), &["--port", &port.to_string()], None);
    let ids = record_ids(&deployer);
    assert_eq!(ids.len(), 1);
    let url = format!("http://127.0.0.1:{port}");
    assert_eq!(field(&deployed.stdout, "url"), url, "{}", deployed.stdout);
    assert_eq!(field(&deployed.stdout, "port"), port.to_string());
    assert_eq!(field(&deployed.stdout, "deployment"), ids[0]);
    assert_eq!(deployer.last_url(), url);
    for styling in ["┌", "\x1b["] {
        assert!(
            !deployed.stdout.contains(styling),
            "{styling:?} on a piped stdout: {}",
            deployed.stdout
        );
    }
    let starts = unit_writes(&target, "start");
    assert_eq!(starts.len(), 1, "{starts:#?}");
    assert!(
        starts[0].contains(&format!(" --port {port}'")),
        "{}",
        starts[0]
    );
    let exposures = commands_with(&target, EXPOSURE);
    assert_eq!(exposures.len(), 1, "{exposures:#?}");
    assert!(
        exposures[0].contains(&format!("--dport {port} ")),
        "{}",
        exposures[0]
    );
    deployer.serve_one_task(&url, 0);
    target.stop_capsules();

    // ── a port something else holds: the capsule cannot bind it ──────────────
    // A fresh target: the first one holds a deployment, which refuses every other deploy there.
    // The failed deploy cleans up after itself, so it leaves nothing that refuses the next one.
    deployer.forget_records();
    let target = LoopbackTarget::new();
    let holder = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = holder.local_addr().unwrap().port();
    let output = deployer
        .deploy_command(
            &target.path_env(),
            &real_mur(),
            &["--port", &port.to_string()],
        )
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("E-DEPLOY-007"), "{stderr}");
    assert!(stderr.contains("E-RUN-010"), "{stderr}");
    assert!(output.stdout.is_empty(), "{:?}", output.stdout);
    assert!(
        record_ids(&deployer).is_empty(),
        "the failed deploy was recorded"
    );
    let entries: Vec<String> = fs::read_dir(target.root().join(".murmur-deploy"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("dep_"))
        .collect();
    assert!(entries.is_empty(), "the failed deploy left {entries:?}");

    // ── --json, no --port, on that target: one JSON line ─────────────────────
    let deployed = deployer.deploy(&target, &real_mur(), &["--json"], None);
    let ids = record_ids(&deployer);
    assert_eq!(ids.len(), 1);
    let lines: Vec<&str> = deployed.stdout.lines().collect();
    assert_eq!(lines.len(), 1, "{}", deployed.stdout);
    let line = lines[0];
    let positions: Vec<usize> = ["deployment_id", "host", "port", "url"]
        .iter()
        .map(|key| {
            line.find(&format!("\"{key}\":"))
                .unwrap_or_else(|| panic!("no {key} in {line}"))
        })
        .collect();
    assert!(positions.windows(2).all(|w| w[0] < w[1]), "{line}");
    let object: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!(object.as_object().unwrap().len(), 4, "{line}");
    assert_eq!(object["deployment_id"], ids[0].as_str());
    assert_eq!(object["host"], "127.0.0.1");
    let json_port = object["port"].as_u64().expect("port is a number");
    // The listener still holds `port`: this deploy's own capsule bound another.
    assert_ne!(json_port, u64::from(port), "{line}");
    drop(holder);
    assert_eq!(object["url"], format!("http://127.0.0.1:{json_port}"));
    assert_eq!(object["url"], deployer.last_url().as_str());
    // One start for the failed deploy, one for this one; only this one passed every check.
    let starts = unit_writes(&target, "start");
    assert_eq!(starts.len(), 2, "{starts:#?}");
    assert!(!starts[1].contains("--port"), "{}", starts[1]);
    // The OS assigned this capsule's port: the final unit pins it for every later start.
    let enables = unit_writes(&target, "enable");
    assert_eq!(enables.len(), 1, "{enables:#?}");
    assert!(
        enables[0].contains(&format!(" --port {json_port}'")),
        "{}",
        enables[0]
    );
    target.stop_capsules();

    // ── stdout a terminal: the box ───────────────────────────────────────────
    let Some(script) = capsule_runtime::find_on_path("script") else {
        eprintln!("[SKIP-HOST] {NAME}: no `script` on PATH for the terminal part");
        return;
    };
    deployer.forget_records();
    let target = LoopbackTarget::new();
    let process = deployer.deploy_process(&target.path_env(), &real_mur(), &[]);
    let command_line = std::iter::once(process.get_program())
        .chain(process.get_args())
        .map(|word| sh_quote(&word.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(" ");
    let mut under_pty = std::process::Command::new(script);
    under_pty.args(["-qec", &command_line, "/dev/null"]);
    for (key, value) in process.get_envs() {
        match value {
            Some(value) => under_pty.env(key, value),
            None => under_pty.env_remove(key),
        };
    }
    if let Some(dir) = process.get_current_dir() {
        under_pty.current_dir(dir);
    }
    let output = assert_cmd::Command::from_std(under_pty)
        .timeout(Duration::from_secs(600))
        .output()
        .unwrap();
    let shown = without_ansi(&String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "{shown}\ncapsule stderr:\n{}",
        capsule_stderr(&target)
    );
    let ids = record_ids(&deployer);
    assert_eq!(ids.len(), 1);
    let url = deployer.last_url();
    let box_port = url.rsplit(':').next().unwrap();
    let row = |label: &str, value: &str| {
        shown.lines().any(|line| {
            line.contains('│')
                && line
                    .trim_start_matches([' ', '│'])
                    .strip_prefix(label)
                    .is_some_and(|rest| rest.trim_end_matches([' ', '│', '\r']).trim() == value)
        })
    };
    assert!(row("url", &url), "{shown}");
    assert!(row("port", box_port), "{shown}");
    assert!(row("deployment", &ids[0]), "{shown}");
    assert!(shown.contains('┌'), "{shown}");

    target.stop_capsules();
}

#[test]
fn a_port_the_target_cannot_open_fails_and_a_ufw_that_cannot_warns() {
    const NAME: &str = "a_port_the_target_cannot_open_fails_and_a_ufw_that_cannot_warns";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::with_manifest_lines(STAYS_UP);
    for (program, step) in [
        ("sysctl", "route_localnet"),
        ("iptables", "iptables"),
        ("ufw", "ufw"),
        ("ufw", "inactive"),
    ] {
        let target = LoopbackTarget::new();
        let sentinel = format!("sentinel: {program} refused");
        if step == "inactive" {
            // The ufw row's deployment is recorded on this same host address.
            deployer.forget_records();
            target.set_ufw_inactive();
        } else {
            target.fail_on_target(program, &sentinel);
        }
        let port = free_port().to_string();
        let records_before = deployer.records().len();
        let output = deployer
            .deploy_command(
                &target.path_env(),
                &real_mur(),
                &["--port", &port, "--no-precompile"],
            )
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            target.firewall_runs().iter().any(|run| run == program),
            "{program}: the stand-in never ran: {:?}\n{stderr}",
            target.firewall_runs()
        );
        // An inactive ufw filters nothing: no rule is added, nothing warns, nothing is noted for
        // destroy to remove.
        if step == "inactive" {
            assert!(output.status.success(), "{step}: {stderr}");
            assert!(!stderr.contains("W-DEPLOY-004"), "{step}: {stderr}");
            assert!(target.ufw_rules().is_empty(), "{:?}", target.ufw_rules());
            let ids = record_ids(&deployer);
            let entry = target
                .root()
                .join(".murmur-deploy")
                .join(&ids[ids.len() - 1]);
            assert!(entry.is_dir(), "no ledger entry {}", entry.display());
            assert!(!entry.join("ufw-port").exists(), "{step}");
            target.stop_capsules();
            continue;
        }
        if program == "ufw" {
            assert!(output.status.success(), "{program}: {stderr}");
            let warning = stderr
                .lines()
                .find(|line| line.contains("warning[W-DEPLOY-004]"))
                .unwrap_or_else(|| panic!("{program}: no W-DEPLOY-004 in {stderr}"));
            assert!(warning.contains(&sentinel), "{warning}");
            assert!(
                warning.contains(&format!("ufw allow {port}/tcp")),
                "{warning}"
            );
            assert_eq!(field(&stdout, "port"), port, "{stdout}");
            let ids = record_ids(&deployer);
            assert_eq!(ids.len(), records_before + 1);
            assert_eq!(field(&stdout, "deployment"), ids[ids.len() - 1]);
            assert_eq!(field(&stdout, "url"), format!("http://127.0.0.1:{port}"));
            target.stop_capsules();
            continue;
        }
        assert!(!output.status.success(), "{program}: {stderr}");
        let error = stderr
            .lines()
            .find(|line| line.contains("E-DEPLOY-010"))
            .unwrap_or_else(|| panic!("{program}: no E-DEPLOY-010 in {stderr}"));
        assert!(error.contains(step), "{program}: {error}");
        assert!(stderr.contains(&sentinel), "{program}: {stderr}");
        assert!(stdout.is_empty(), "{program}: {stdout}");
        assert_eq!(deployer.records().len(), records_before, "{program}");
        let units = target.units();
        assert_eq!(units.len(), 1, "{program}: {units:?}");
        assert!(!target.unit_active(&units[0]), "{program}: {}", units[0]);
        let left = target.leftover_secrets();
        assert!(
            left.is_empty(),
            "{program}: left on the target: {left:?}\n{stderr}"
        );
        target.await_no_processes(Duration::from_secs(30));
        if program == "sysctl" {
            let runs = target.firewall_runs();
            assert!(
                !runs.iter().any(|run| run == "iptables" || run == "ufw"),
                "a step ran after the failed sysctl: {runs:?}"
            );
        }
    }
}

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// A target `mur` that, like a clap without the flag, refuses `run <flag> … --help`, and forwards
/// everything else to the real `mur`.
fn mur_refusing(dir: &Path, flag: &str) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    write_script(
        dir,
        "mur",
        &format!(
            "#!/bin/sh\nif [ \"$1\" = run ] && [ \"$2\" = {flag} ]; then\n  \
             echo \"error: unexpected argument '{flag}' found\" >&2\n  exit 2\nfi\n\
             exec '{}' \"$@\"\n",
            real_mur().display()
        ),
    )
}

/// A target `mur` without `mur run --port` refuses a deploy given `--port` before anything starts.
/// A deploy that needs `--port` or `--door-key-file` only to keep the port or the tokens across a
/// restart still deploys, with one `W-DEPLOY-005` per missing flag, and leaves the flag out.
#[test]
fn a_target_mur_without_run_port_is_refused_before_the_start() {
    const NAME: &str = "a_target_mur_without_run_port_is_refused_before_the_start";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::with_manifest_lines(STAYS_UP);
    let scripts = TempDir::new().unwrap();
    let old_mur = mur_refusing(&scripts.path().join("no-port"), "--port");

    let target = LoopbackTarget::new();
    let output = deployer
        .deploy_command(
            &target.path_env(),
            &old_mur,
            &["--port", &free_port().to_string(), "--no-precompile"],
        )
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("E-DEPLOY-011"), "{stderr}");
    assert!(output.stdout.is_empty());
    assert!(target.units().is_empty(), "{:?}", target.units());
    assert!(deployer.records().is_empty());
    let left = target.leftover_secrets();
    assert!(left.is_empty(), "left on the target: {left:?}\n{stderr}");

    // The OS assigns the port: it cannot be pinned, so a restart may move it.
    let target = LoopbackTarget::new();
    let deployed = deployer.deploy(&target, &old_mur, &["--no-precompile"], None);
    assert_eq!(deployer.records().len(), 1);
    let warnings = deployed.warnings("W-DEPLOY-005");
    assert_eq!(warnings.len(), 1, "{}", deployed.stderr);
    assert!(warnings[0].contains("--port"), "{}", warnings[0]);
    let enables = unit_writes(&target, "enable");
    assert_eq!(enables.len(), 1, "{enables:#?}");
    assert!(!enables[0].contains("--port"), "{}", enables[0]);
    target.stop_capsules();

    // An authenticated capsule whose target `mur` cannot keep its door key.
    let authenticated = Deployer::with_manifest_lines(&format!(
        "{STAYS_UP}network:\n  authentication:\n    scheme: bearer\n"
    ));
    let no_key_file = mur_refusing(&scripts.path().join("no-key-file"), "--door-key-file");
    let target = LoopbackTarget::new();
    let deployed = authenticated.deploy(&target, &no_key_file, &["--no-precompile"], None);
    assert_eq!(authenticated.records().len(), 1);
    let warnings = deployed.warnings("W-DEPLOY-005");
    assert_eq!(warnings.len(), 1, "{}", deployed.stderr);
    assert!(warnings[0].contains("--door-key-file"), "{}", warnings[0]);
    let unit = format!(
        "mur-{}.service",
        authenticated.records()[0]["deployment_id"]
            .as_str()
            .unwrap()
    );
    let exec_start = target.unit_property(&unit, "ExecStart");
    assert!(exec_start.contains("mur run --manifest"), "{exec_start}");
    assert!(!exec_start.contains("--door-key-file"), "{exec_start}");
    target.stop_capsules();
}
