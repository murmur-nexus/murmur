//! `mur deploy run` runs the capsule as a systemd system service of its own,
//! `mur-<deployment id>.service`, from a unit file it enables for boot, and reports success only
//! once the capsule printed its startup line, stayed up through the settle time and answered on
//! its door. A capsule that is not up fails the deploy with its own reason, and nothing is left
//! running, recorded or installed. A deployed capsule that crashes comes back with the same door
//! tokens, one that keeps crashing stops being restarted, one that ends on purpose stays ended,
//! and `mur destroy` removes it for good.
//!
//! Every deploy here goes to a [`LoopbackTarget`], whose system manager is this user's systemd
//! user manager behind the target's `systemctl` stand-in; its reboot is
//! [`LoopbackTarget::simulate_reboot`].
#![cfg(feature = "beta-mur-deploy")]

use crate::common;

use std::{
    fs,
    net::{TcpListener, TcpStream},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use common::{
    deployer::{
        door_command, mur_against, real_mur, target_mur, wait_until, write_script, Deployer,
        AUTHENTICATED, EXITS_BEFORE_STARTUP_LINE, STAYS_UP,
    },
    loopback_target::{skip_without_user_manager, LoopbackTarget},
};
use tempfile::TempDir;

const MEMORY_LIMIT: &str = "3221225472";

/// The `0::` path of `pid`'s `/proc/<pid>/cgroup`; `None` once it has exited.
fn cgroup_of(pid: i32) -> Option<String> {
    fs::read_to_string(format!("/proc/{pid}/cgroup"))
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("0::").map(str::to_string))
}

/// Whether `path` is `ancestor` or lies below it.
fn at_or_below(path: &str, ancestor: &str) -> bool {
    path == ancestor || path.starts_with(&format!("{ancestor}/"))
}

/// Whether a component of `path` is a `murmur-<pid>-<n>.scope`, a transient scope a launch asks a
/// user manager for.
fn in_transient_launch_scope(path: &str) -> bool {
    path.split('/').any(|component| {
        component
            .strip_prefix("murmur-")
            .and_then(|rest| rest.strip_suffix(".scope"))
            .and_then(|rest| rest.split_once('-'))
            .is_some_and(|(pid, n)| {
                [pid, n]
                    .iter()
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            })
    })
}

/// Every cgroup directory at or below `dir`.
fn cgroups_below(dir: &Path) -> Vec<PathBuf> {
    let mut found = vec![dir.to_path_buf()];
    let mut index = 0;
    while index < found.len() {
        if let Ok(entries) = fs::read_dir(&found[index]) {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    found.push(entry.path());
                }
            }
        }
        index += 1;
    }
    found
}

#[test]
fn a_deployed_capsule_runs_in_its_own_service_and_stops_with_it() {
    const NAME: &str = "a_deployed_capsule_runs_in_its_own_service_and_stops_with_it";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::with_manifest_lines(&format!(
        "capabilities:\n  resources:\n    cgroup_memory_bytes: {MEMORY_LIMIT}\n"
    ));
    let target = LoopbackTarget::new();
    let deployed = deployer.deploy(&target, &real_mur(), &[], None);

    let records = deployer.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["status"], "running");
    let deployment_id = records[0]["deployment_id"].as_str().unwrap().to_string();
    let unit = format!("mur-{deployment_id}.service");

    assert_eq!(target.units(), std::slice::from_ref(&unit));
    assert!(
        target.systemd_runs().is_empty(),
        "{:?}",
        target.systemd_runs()
    );
    assert_eq!(target.unit_property(&unit, "Delegate"), "yes");
    assert_eq!(target.unit_property(&unit, "Restart"), "on-failure");
    assert_eq!(target.unit_enabled_state(&unit), "enabled-runtime");
    // A capsule that spawns nothing gets no mur-roost, and its store holds what the manifest
    // names, nothing more.
    let uploads = target.scp_destinations();
    assert!(
        uploads.iter().all(|path| !path.contains("mur-roost")),
        "{uploads:?}"
    );
    let store = target.root().join(".murmur/artifacts");
    let mut stored = Vec::new();
    for scope in fs::read_dir(&store).unwrap().flatten() {
        for name in fs::read_dir(scope.path()).unwrap().flatten() {
            for version in fs::read_dir(name.path()).unwrap().flatten() {
                stored.push(format!(
                    "{}/{}@{}",
                    scope.file_name().to_string_lossy(),
                    name.file_name().to_string_lossy(),
                    version.file_name().to_string_lossy()
                ));
            }
        }
    }
    stored.sort();
    assert_eq!(
        stored,
        [
            "local/echo-skill@0.1.0",
            "local/echo-tool@0.1.0",
            "local/murmur-driver-anthropic@0.1.0"
        ]
    );
    for command in target.commands() {
        for word in ["nohup", "--user", "--scope"] {
            assert!(!command.contains(word), "{word} in {command}");
        }
    }

    let main_pid = target.main_pid(&unit);
    let control_group = target.control_group(&unit);
    assert!(
        main_pid > 0 && !control_group.is_empty(),
        "{unit} is not running"
    );
    let cmdline = fs::read(format!("/proc/{main_pid}/cmdline")).unwrap();
    let args: Vec<String> = cmdline
        .split(|&b| b == 0)
        .map(|arg| String::from_utf8_lossy(arg).into_owned())
        .collect();
    assert!(
        args[0].ends_with("/usr/local/bin/mur") && args[1] == "run",
        "the unit's main process is not the capsule's mur: {args:?}"
    );

    let own = cgroup_of(std::process::id() as i32).unwrap();
    let processes = target.processes();
    assert!(!processes.is_empty());
    for pid in processes {
        let Some(cgroup) = cgroup_of(pid) else {
            continue;
        };
        assert!(
            at_or_below(&cgroup, &control_group),
            "pid {pid} is in {cgroup}, not in {control_group}"
        );
        assert!(
            !in_transient_launch_scope(&cgroup),
            "pid {pid} is in {cgroup}"
        );
        assert_ne!(cgroup, own, "pid {pid} is in the test's own cgroup");
    }
    let unit_dir = Path::new("/sys/fs/cgroup").join(control_group.trim_start_matches('/'));
    let limits: Vec<PathBuf> = cgroups_below(&unit_dir)
        .into_iter()
        .filter(|dir| {
            fs::read_to_string(dir.join("memory.max")).is_ok_and(|max| max.trim() == MEMORY_LIMIT)
        })
        .collect();
    assert!(
        !limits.is_empty(),
        "no cgroup below {} carries memory.max {MEMORY_LIMIT}",
        unit_dir.display()
    );

    deployer.serve_one_task(&deployed.url, 0);

    target.stop_unit(&unit);
    target.await_no_processes(Duration::from_secs(30));
    let door = deployed.url.trim_start_matches("http://");
    assert!(
        TcpStream::connect(door).is_err(),
        "the door {door} still answers after the unit stopped"
    );
}

#[test]
fn a_capsule_that_is_not_up_fails_the_deploy_and_leaves_nothing_behind() {
    const NAME: &str = "a_capsule_that_is_not_up_fails_the_deploy_and_leaves_nothing_behind";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::new();
    // A driver that serves only `other-model`, under a capsule on `test-model`.
    let unserved = Deployer::with_driver_models(
        "serves_only_listed_models: true\nmodels:\n  other-model:\n    max_output_tokens: 1000\n    \
         context_window: 2000\n",
    );
    let scripts = TempDir::new().unwrap();
    let silent_port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    for dir in ["exits", "silent"] {
        fs::create_dir_all(scripts.path().join(dir)).unwrap();
    }
    // A long warning, then a long error, then a short warning: the quote keeps each line whole
    // and puts the error first.
    let padding = "x".repeat(320);
    let exits_at_once = target_mur(
        &scripts.path().join("exits"),
        &format!(
            "  echo 'warning[W-TEST-001]: {padding} end-of-warning' >&2\n  \
             echo 'error[E-TEST-001]: {padding} end-of-error' >&2\n  \
             echo 'warning[W-TEST-002]: trailing' >&2\n  sleep 1\n  exit 3"
        ),
    );
    let silent_door = target_mur(
        &scripts.path().join("silent"),
        &format!(
            "  echo 'sentinel: listening nowhere' >&2\n  \
             echo '{{\"url\":\"http://127.0.0.1:{silent_port}\"}}'\n  \
             while :; do sleep 1; done"
        ),
    );

    struct Row<'a> {
        row: &'a str,
        deployer: &'a Deployer,
        mur: PathBuf,
        extra: &'a [&'a str],
        code: &'a str,
        capsule_line: &'a str,
        within: Option<Duration>,
        /// The start command exits 1 once the capsule has written its line, as `systemctl start`
        /// does for a capsule that ends before it reports.
        start_fails: bool,
    }
    let rows = [
        Row {
            row: "exits during the settle time",
            deployer: &deployer,
            mur: real_mur(),
            extra: &["--env", "MURMUR_A2A_TIMEOUT_SECS=1"],
            code: "E-DEPLOY-007",
            capsule_line: "no A2A message received within 1s",
            within: None,
            start_fails: false,
        },
        Row {
            row: "exits before its startup line",
            deployer: &deployer,
            mur: exits_at_once,
            extra: &[],
            code: "E-DEPLOY-007",
            capsule_line: "end-of-error",
            within: Some(Duration::from_secs(30)),
            start_fails: false,
        },
        Row {
            row: "door does not answer",
            deployer: &deployer,
            mur: silent_door.clone(),
            extra: &[],
            code: "E-DEPLOY-007",
            capsule_line: "sentinel: listening nowhere",
            within: None,
            start_fails: false,
        },
        Row {
            row: "the start command fails",
            deployer: &deployer,
            mur: silent_door,
            extra: &[],
            code: "E-DEPLOY-003",
            capsule_line: "sentinel: listening nowhere",
            within: None,
            start_fails: true,
        },
        // Refused on this machine, before anything reaches the host, with or without --replace.
        Row {
            row: "model the driver does not serve",
            deployer: &unserved,
            mur: real_mur(),
            extra: &["--replace"],
            code: "E-RUN-068",
            capsule_line: "nothing was sent to 127.0.0.1",
            within: Some(Duration::from_secs(30)),
            start_fails: false,
        },
    ];
    for Row {
        row,
        deployer,
        mur,
        extra,
        code,
        capsule_line,
        within,
        start_fails,
    } in rows
    {
        let target = LoopbackTarget::new();
        let wrapper = TempDir::new().unwrap();
        let mut path_env = target.path_env();
        if start_fails {
            write_script(
                wrapper.path(),
                "ssh",
                &format!(
                    "#!/bin/sh\ncase \"$*\" in\n  *'systemctl start mur-'*)\n    \
                     '{shim}' \"$@\"\n    \
                     until grep -q sentinel '{root}'/mur-*/capsule.stderr 2>/dev/null; do \
                     sleep 0.05; done\n    exit 1 ;;\nesac\nexec '{shim}' \"$@\"\n",
                    shim = target.path().join("shim/ssh").display(),
                    root = target.root().display()
                ),
            );
            path_env = format!("{}:{path_env}", wrapper.path().display());
        }
        let started = Instant::now();
        let output = deployer
            .deploy_command(&path_env, &mur, extra)
            .output()
            .unwrap();
        let took = started.elapsed();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{row}: {stderr}");
        assert!(stderr.contains(code), "{row}: {stderr}");
        assert!(stderr.contains(capsule_line), "{row}: {stderr}");
        if row == "exits before its startup line" {
            assert!(stderr.contains("end-of-warning"), "{row}: {stderr}");
            let at = |line: &str| {
                stderr
                    .find(line)
                    .unwrap_or_else(|| panic!("{row}: no {line}: {stderr}"))
            };
            assert!(
                at("error[E-TEST-001]") < at("warning[W-TEST-001]")
                    && at("warning[W-TEST-001]") < at("warning[W-TEST-002]"),
                "{row}: {stderr}"
            );
        }
        if row == "door does not answer" {
            assert!(
                stderr.contains(&format!("127.0.0.1:{silent_port}")),
                "{row}: {stderr}"
            );
        }
        if row == "model the driver does not serve" {
            assert!(stderr.contains("'test-model'"), "{row}: {stderr}");
            assert!(deployer.upstream.requests().is_empty(), "{row}: {stderr}");
            assert_eq!(target.commands(), Vec::<String>::new(), "{row}: {stderr}");
            assert_eq!(
                target.scp_destinations(),
                Vec::<String>::new(),
                "{row}: {stderr}"
            );
            assert!(deployer.records().is_empty(), "{row}");
            continue;
        }
        if let Some(within) = within {
            assert!(took < within, "{row}: the deploy took {took:?}");
        }
        assert!(
            deployer.records().is_empty(),
            "{row}: {:?}",
            deployer.records()
        );
        // The port was never opened, so no firewall tool ran, the cleanup's included.
        let runs = target.firewall_runs();
        for tool in ["iptables", "sysctl", "ufw"] {
            assert!(!runs.iter().any(|run| run == tool), "{row}: {runs:?}");
        }
        let units = target.units();
        assert_eq!(units.len(), 1, "{row}: {units:?}");
        assert!(
            !target.unit_active(&units[0]),
            "{row}: {} is active",
            units[0]
        );
        let left = target.leftover_secrets();
        assert!(
            left.is_empty(),
            "{row}: left on the target: {left:?}\n{stderr}"
        );
        // No unit file is left for a boot to start.
        assert!(
            !target.unit_file(&units[0]).exists(),
            "{row}: {} was left",
            target.unit_file(&units[0]).display()
        );
        let enabled = target.unit_enabled_state(&units[0]);
        assert!(!enabled.starts_with("enabled"), "{row}: {enabled}");
        target.await_no_processes(Duration::from_secs(10));
        // One SSH connection carried the deploy and its cleanup, and it is closed.
        assert_eq!(target.connections(), 1, "{row}");
        assert!(target.masters_running().is_empty(), "{row}");
        assert!(deployer.control_dirs().is_empty(), "{row}");
    }
}

/// A deploy succeeds only once the capsule answers at the URL it reports, probed from this machine
/// or checked by `--reach-check`. `--host 127.0.0.2` stands for a port a firewall rejects: the
/// shims still reach the target and the door answers on 127.0.0.1 there, but nothing listens on
/// 127.0.0.2, which refuses the connection. `--host mur-unresolvable.invalid` stands for a name
/// SSH reaches that does not resolve on this machine. A failed probe names what it found; a failed
/// check leaves the host as any other failed deploy does.
#[test]
fn a_deploy_succeeds_only_when_its_reach_check_answers() {
    const NAME: &str = "a_deploy_succeeds_only_when_its_reach_check_answers";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::with_manifest_lines(STAYS_UP);

    struct Row<'a> {
        row: &'a str,
        host: &'a str,
        reach_check: Option<&'a str>,
        passes: bool,
        /// A line the failed deploy quotes from the check's stderr, followed by the URL.
        quoted: Option<&'a str>,
        /// The words naming what the probe from this machine found.
        cause: Option<&'a str>,
        /// The flag the `fix:` line for that finding points to.
        fix: Option<&'a str>,
    }
    let rows = [
        Row {
            row: "unreachable from this machine",
            host: "127.0.0.2",
            reach_check: None,
            passes: false,
            quoted: None,
            cause: Some("refused"),
            fix: Some("--port"),
        },
        Row {
            row: "name does not resolve",
            host: "mur-unresolvable.invalid",
            reach_check: None,
            passes: false,
            quoted: None,
            cause: Some("does not resolve"),
            fix: Some("--host"),
        },
        Row {
            row: "stated check fails",
            host: "127.0.0.1",
            reach_check: Some(
                r#"echo "sentinel: the bastion cannot reach $MUR_DEPLOY_URL" >&2; exit 7"#,
            ),
            passes: false,
            quoted: Some("sentinel: the bastion cannot reach "),
            cause: None,
            fix: None,
        },
        Row {
            row: "stated check passes",
            host: "127.0.0.2",
            reach_check: Some(
                r#"echo sentinel-check-stdout; bash -c "exec 3<>/dev/tcp/127.0.0.1/$MUR_DEPLOY_PORT""#,
            ),
            passes: true,
            quoted: None,
            cause: None,
            fix: None,
        },
    ];
    for Row {
        row,
        host,
        reach_check,
        passes,
        quoted,
        cause,
        fix,
    } in rows
    {
        let target = LoopbackTarget::new();
        let port = common::free_port().to_string();
        let url = format!("http://{host}:{port}");
        let mut extra = vec!["--port", &port, "--no-precompile"];
        if let Some(check) = reach_check {
            extra.extend(["--reach-check", check]);
        }
        let output = deployer
            .deploy_command_to(host, &target.path_env(), &real_mur(), &extra)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        if passes {
            assert!(output.status.success(), "{row}: {stderr}");
            assert!(!stdout.contains("sentinel-check-stdout"), "{row}: {stdout}");
            let records = deployer.records();
            assert_eq!(records.len(), 1, "{row}: {records:?}");
            assert_eq!(records[0]["url"], url.as_str(), "{row}");
            target.stop_capsules();
            deployer.forget_records();
            continue;
        }
        assert!(!output.status.success(), "{row}: {stderr}");
        assert!(stderr.contains("E-DEPLOY-015"), "{row}: {stderr}");
        assert!(stderr.contains(&url), "{row}: {stderr}");
        if let Some(quoted) = quoted {
            assert!(
                stderr.contains(&format!("{quoted}{url}")),
                "{row}: {stderr}"
            );
        }
        if let Some(cause) = cause {
            assert!(stderr.contains(cause), "{row}: {stderr}");
        }
        if let Some(fix) = fix {
            let fix_line = stderr
                .lines()
                .find(|line| line.trim_start().starts_with("fix:"))
                .unwrap_or_default();
            assert!(fix_line.contains(fix), "{row}: {stderr}");
        }
        assert!(stdout.is_empty(), "{row}: {stdout}");
        assert!(
            deployer.records().is_empty(),
            "{row}: {:?}",
            deployer.records()
        );
        let units = target.units();
        assert_eq!(units.len(), 1, "{row}: {units:?}");
        assert!(
            !target.unit_active(&units[0]),
            "{row}: {} is active",
            units[0]
        );
        let left = target.leftover_secrets();
        assert!(
            left.is_empty(),
            "{row}: left on the target: {left:?}\n{stderr}"
        );
        assert!(
            target.iptables_rules().is_empty(),
            "{row}: {:?}",
            target.iptables_rules()
        );
        assert!(
            target.ufw_rules().is_empty(),
            "{row}: {:?}",
            target.ufw_rules()
        );
        target.await_no_processes(Duration::from_secs(30));
    }
}

/// The cleanup's `ssh` is refused, so the failed deploy cannot remove its directories: the error
/// still carries the capsule's own line, and names what it left on the host.
#[test]
fn a_failed_deploy_that_cannot_clean_up_names_what_it_left() {
    const NAME: &str = "a_failed_deploy_that_cannot_clean_up_names_what_it_left";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::new();
    let target = LoopbackTarget::new();
    let scripts = TempDir::new().unwrap();
    let mur = target_mur(scripts.path(), EXITS_BEFORE_STARTUP_LINE);
    let wrapper = TempDir::new().unwrap();
    write_script(
        wrapper.path(),
        "ssh",
        &format!(
            "#!/bin/sh\ncase \"$*\" in\n  *'echo \"files='*)\n    \
             echo 'ssh: connect to host 127.0.0.1 port 22: Connection refused' >&2\n    \
             exit 255 ;;\nesac\nexec '{}' \"$@\"\n",
            target.path().join("shim/ssh").display()
        ),
    );
    let path_env = format!("{}:{}", wrapper.path().display(), target.path_env());
    let output = deployer
        .deploy_command(&path_env, &mur, &[])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("E-DEPLOY-007"), "{stderr}");
    assert!(
        stderr.contains("sentinel: the capsule could not start"),
        "{stderr}"
    );
    let mut left: Vec<String> = fs::read_dir(target.root())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("mur-"))
        .collect();
    left.sort();
    assert_eq!(left.len(), 2, "{left:?}");
    assert_eq!(left[1], format!("{}-state", left[0]), "{left:?}");
    // Named with the command that removes them, which only a reported cleanup prints.
    let remove = format!("rm -rf /root/{} /root/{}", left[0], left[1]);
    assert!(stderr.contains(&remove), "{stderr}");
    assert!(deployer.records().is_empty(), "{:?}", deployer.records());
    let units = target.units();
    assert_eq!(units.len(), 1, "{units:?}");
    assert!(!target.unit_active(&units[0]), "{} is active", units[0]);
}

/// Ctrl-C once the `.env` is on the host, in both places it can land: while the install command
/// runs there and while the deploy waits for the capsule's startup line. The deploy fails with
/// `E-DEPLOY-014`, records nothing, and leaves no unit running and no file behind.
#[test]
fn an_interrupted_deploy_removes_what_it_put_on_the_host() {
    use std::{io::Read, os::unix::process::CommandExt, process::Stdio};

    const NAME: &str = "an_interrupted_deploy_removes_what_it_put_on_the_host";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::new();
    let scripts = TempDir::new().unwrap();
    let mur = target_mur(scripts.path(), "  while :; do sleep 1; done");
    for (row, during_install) in [
        ("while the files are installed", true),
        ("while the capsule starts", false),
    ] {
        let target = LoopbackTarget::new();
        let gate = TempDir::new().unwrap();
        let at = |name: &str| gate.path().join(name);
        let mut path_env = target.path_env();
        if during_install {
            // As over a real `ssh`, the install command on the host is not in the deploy's process
            // group and carries on when its `ssh` client is killed.
            write_script(
                gate.path(),
                "ssh",
                &format!(
                    "#!/bin/sh\ncase \"$*\" in\n  *'/deploy/. '*)\n    echo $$ > '{client}'\n    \
                     setsid '{shim}' \"$@\" >/dev/null 2>&1 &\n    wait $!\n    exit $? ;;\nesac\n\
                     exec '{shim}' \"$@\"\n",
                    client = at("client").display(),
                    shim = target.path().join("shim/ssh").display()
                ),
            );
            // Holds the install command before it has created the deploy's directory.
            write_script(
                &target.path().join("noop-bin"),
                "mv",
                &format!(
                    "#!/bin/sh\n: > '{}'\nwhile [ ! -e '{}' ]; do sleep 0.05; done\n\
                     exec /bin/mv \"$@\"\n",
                    at("installing").display(),
                    at("release").display()
                ),
            );
            path_env = format!("{}:{path_env}", gate.path().display());
        }
        let mut child = deployer
            .deploy_process(&path_env, &mur, &[])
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
        let group = child.id() as i32;

        wait_until(Duration::from_secs(300), row, || {
            assert!(
                child.try_wait().unwrap().is_none(),
                "{row}: the deploy ended before it was interrupted"
            );
            if during_install {
                at("installing").exists()
            } else {
                // The startup wait's `ssh` is running, so the signal reaches it. Sent in the
                // instant before it starts, the signal is acted on only once the wait times out.
                let waiting = target
                    .commands()
                    .iter()
                    .any(|command| command.contains("capsule.stdout; end="));
                waiting && target.units().iter().any(|unit| target.unit_active(unit))
            }
        });
        // Whether the signal also ends the install command's `ssh`: if it does, the host's
        // command is let go only after the deploy and its cleanup are over.
        let client_signalled = during_install && {
            let client = fs::read_to_string(at("client")).unwrap();
            // SAFETY: `getpgid` takes no pointers.
            unsafe { libc::getpgid(client.trim().parse().unwrap()) == group }
        };
        // SAFETY: `kill` takes no pointers; the group is the deploy's own, led by the child.
        assert_eq!(unsafe { libc::kill(-group, libc::SIGINT) }, 0);
        if during_install && !client_signalled {
            fs::write(at("release"), "").unwrap();
        }

        let mut status = None;
        let exits = format!("{row}: the interrupted deploy exits");
        wait_until(Duration::from_secs(60), &exits, || {
            status = child.try_wait().unwrap();
            status.is_some()
        });
        if client_signalled {
            fs::write(at("release"), "").unwrap();
        }
        let stderr = reader.join().unwrap();
        assert!(!status.unwrap().success(), "{row}: {stderr}");
        assert!(stderr.contains("E-DEPLOY-014"), "{row}: {stderr}");
        assert!(deployer.records().is_empty(), "{:?}", deployer.records());
        target.await_no_processes(Duration::from_secs(30));
        for unit in target.units() {
            assert!(
                !target.unit_active(&unit),
                "{row}: {unit} is active\n{stderr}"
            );
        }
        let left = target.leftover_secrets();
        assert!(
            left.is_empty(),
            "{row}: left on the target: {left:?}\n{stderr}"
        );
        // The cleanup went through the deploy's one connection, which is closed.
        assert_eq!(target.connections(), 1, "{row}: {stderr}");
        assert!(target.masters_running().is_empty(), "{row}");
        assert!(deployer.control_dirs().is_empty(), "{row}");
    }
}

/// The target answers the systemd probe as a host without systemd would: deploy stops there with
/// `E-DEPLOY-008`, before anything is uploaded or started.
#[test]
fn a_target_without_systemd_is_refused_before_anything_is_uploaded() {
    let deployer = Deployer::new();
    let target = LoopbackTarget::new();
    let wrapper = TempDir::new().unwrap();
    write_script(
        wrapper.path(),
        "ssh",
        &format!(
            "#!/bin/sh\ncase \"$*\" in\n  *'[ -d /run/systemd/system ]'*) echo none; exit 0 ;;\n\
             esac\nexec '{}' \"$@\"\n",
            target.path().join("shim/ssh").display()
        ),
    );
    let path_env = format!("{}:{}", wrapper.path().display(), target.path_env());
    let output = deployer
        .deploy_command(&path_env, &real_mur(), &[])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("E-DEPLOY-008"), "{stderr}");
    assert_eq!(
        fs::read_to_string(target.path().join("scp.log")).unwrap_or_default(),
        "",
        "deploy uploaded to a target without systemd"
    );
    let commands = target.commands();
    assert!(
        commands
            .iter()
            .all(|command| command == "echo mur-ssh-ok" || command.contains("sudo -n true")),
        "the target ran more than the SSH and privilege checks before the probe: {commands:#?}"
    );
    assert!(deployer.records().is_empty());
}

/// The status code the door at `address` answers a `SendMessage` with, presenting `token` when
/// there is one; `None` when nothing answers.
fn door_status(address: &str, token: Option<&str>) -> Option<u16> {
    use std::io::{Read, Write};
    let mut stream = TcpStream::connect(address).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .ok()?;
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"GetTask","params":{"id":"tsk_none"}}"#;
    let authorization = token
        .map(|token| format!("Authorization: Bearer {token}\r\n"))
        .unwrap_or_default();
    write!(
        stream,
        "POST / HTTP/1.0\r\nHost: {address}\r\nContent-Type: application/json\r\n\
         A2A-Version: 1.0\r\n{authorization}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .ok()?;
    let mut head = [0u8; 12];
    stream.read_exact(&mut head).ok()?;
    std::str::from_utf8(&head[9..12]).ok()?.parse().ok()
}

/// Every regular file at or below `dir`, skipping symbolic links.
fn files_below(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => stack.push(entry.path()),
                Ok(kind) if kind.is_file() => files.push(entry.path()),
                _ => {}
            }
        }
    }
    files
}

/// The files at or below `dir` whose bytes hold `needle`. Files over 32 MiB (the `mur` binary,
/// compiled forms) are skipped: neither a token nor a key is ever written into one.
fn files_holding(dir: &Path, needle: &[u8]) -> Vec<PathBuf> {
    files_below(dir)
        .into_iter()
        .filter(|path| fs::metadata(path).is_ok_and(|m| m.len() <= 32 << 20))
        .filter(|path| {
            fs::read(path).is_ok_and(|bytes| bytes.windows(needle.len()).any(|w| w == needle))
        })
        .collect()
}

fn sigkill(target: &LoopbackTarget, pid: u32) {
    let killed = target.ssh(&format!("kill -9 {pid}"));
    assert!(killed.status.success(), "{killed:?}");
}

/// A killed capsule is started again 2 s later and its door takes the token read
/// at deploy time; after a reboot it is back on the same port, forwarded again, with the same
/// token; the key lives in the root-only state directory and the token nowhere but the running
/// record; `mur destroy` removes the unit file and both directories, so a reboot brings nothing
/// back.
#[test]
fn a_deployed_capsule_comes_back_with_its_token_until_it_is_destroyed() {
    const NAME: &str = "a_deployed_capsule_comes_back_with_its_token_until_it_is_destroyed";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::with_manifest_lines(&format!("{STAYS_UP}{AUTHENTICATED}"));
    let target = LoopbackTarget::new();
    let deployed = deployer.deploy(&target, &real_mur(), &[], None);
    let id = deployer.records()[0]["deployment_id"]
        .as_str()
        .unwrap()
        .to_string();
    let unit = format!("mur-{id}.service");
    let short = &id[id.len() - 6..];
    let dir = target.root().join(format!("mur-{short}"));
    let state = target.root().join(format!("mur-{short}-state"));
    let address = deployed.url.trim_start_matches("http://").to_string();
    let port: u16 = address.rsplit(':').next().unwrap().parse().unwrap();

    let (login, read_token) = door_command(&deployed.stdout);
    assert!(!read_token.contains("ses_"), "{read_token}");
    let token_of = |credential: &str| {
        let output = target.ssh_as(&login, &format!("{read_token} --credential {credential}"));
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    let token = token_of("operator");
    let watcher = token_of("watcher");
    assert!(token.starts_with("mdt1.") && watcher.starts_with("mdt1."));

    // ── The key, root-only, outside the work folder ───────────────────────────
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&state), 0o700);
    let key_file = state.join("door.key");
    let key = fs::read(&key_file).unwrap();
    assert_eq!(key.len(), 32);
    assert_eq!(mode(&key_file), 0o600);
    // Owned by the account the capsule runs as, which on this target is the one running the test.
    let owner = |path: &Path| fs::metadata(path).unwrap().uid();
    assert_eq!(owner(&key_file), owner(deployer.home.path()));
    assert!(files_holding(&dir, &key).is_empty());

    // ── SIGKILL, and the capsule is back with the same tokens ─────────────────
    let killed = target.main_pid(&unit);
    assert!(killed > 0, "{unit} is not running");
    sigkill(&target, killed);
    wait_until(
        Duration::from_secs(60),
        "a new main process and an answering door",
        || {
            let pid = target.main_pid(&unit);
            pid > 0 && pid != killed && door_status(&address, None).is_some()
        },
    );
    assert_eq!(target.unit_property(&unit, "NRestarts"), "1");
    let seen = deployer.arrivals().len();
    deployer.serve_one_task_with_token(&deployed.url, seen, Some(&token));
    assert_eq!(token_of("operator"), token);
    assert_eq!(token_of("watcher"), watcher);
    assert_eq!(door_status(&address, None), Some(401));

    // ── A reboot brings it back on its port, forwarded again ──────────────────
    let before_reboot = target.main_pid(&unit);
    target.simulate_reboot();
    assert!(
        target.unit_active(&unit),
        "{unit} did not come back at boot"
    );
    assert_ne!(target.main_pid(&unit), before_reboot);
    let dnat =
        format!("nat PREROUTING -p tcp --dport {port} -j DNAT --to-destination 127.0.0.1:{port}");
    assert_eq!(target.iptables_rules(), [dnat]);
    wait_until(
        Duration::from_secs(60),
        "the door answering after the reboot",
        || door_status(&address, None).is_some(),
    );
    deployer.serve_one_task_with_token(&deployed.url, seen + 1, Some(&token));
    assert_eq!(token_of("operator"), token);

    // ── The token is in the running records only, the key in its file only ────
    let token_bytes = token.as_bytes();
    let running = target.root().join(".murmur/running");
    let holding = files_holding(target.path(), token_bytes);
    assert!(!holding.is_empty());
    for path in &holding {
        assert!(
            path.starts_with(&running),
            "the token is in {}",
            path.display()
        );
    }
    assert!(files_holding(deployer.home.path(), token_bytes).is_empty());
    for command in target.commands() {
        assert!(!command.contains(&token), "the token was sent: {command}");
    }
    let unit_text = fs::read_to_string(target.unit_file(&unit)).unwrap();
    assert!(!unit_text.contains(&token));
    for property in ["ExecStart", "ExecStartPre", "Environment"] {
        assert!(
            !target.unit_property(&unit, property).contains(&token),
            "{property}"
        );
    }
    let mut key_holders = files_holding(target.path(), &key);
    key_holders.extend(files_holding(deployer.home.path(), &key));
    assert_eq!(key_holders, std::slice::from_ref(&key_file));

    // ── Destroy, then a reboot brings nothing back ────────────────────────────
    let out = mur_against(deployer.home.path(), &target, &["destroy", &id]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains(&format!("stopped {unit}")), "{stdout}");
    assert!(stdout.contains(&format!("mur-{short}-state")), "{stdout}");
    assert!(!target.unit_file(&unit).exists());
    let enabled = target.unit_enabled_state(&unit);
    assert!(!enabled.starts_with("enabled"), "{enabled}");
    assert!(!dir.exists() && !state.exists());
    target.simulate_reboot();
    target.await_no_processes(Duration::from_secs(30));
    assert!(
        TcpStream::connect(&address).is_err(),
        "{address} answers after destroy"
    );
}

/// A capsule whose lifecycle ends it after one task exits 0 on its own: it is not restarted, its
/// state directory remembers the end, and a reboot does not start it. A stop mark a power cut left
/// behind does not hide the end.
#[test]
fn a_deployed_capsule_that_ends_on_its_own_stays_ended() {
    const NAME: &str = "a_deployed_capsule_that_ends_on_its_own_stays_ended";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::with_manifest_lines(&format!(
        "lifecycle:\n  task_acceptance: single\n  after_task: exit\n{AUTHENTICATED}"
    ));
    let target = LoopbackTarget::new();
    // An idle window far past the deploy's checks: the task, not the window, ends the capsule.
    let deployed = deployer.deploy(
        &target,
        &real_mur(),
        &["--allow-exit", "--env", "MURMUR_A2A_TIMEOUT_SECS=900"],
        None,
    );
    let id = deployer.records()[0]["deployment_id"]
        .as_str()
        .unwrap()
        .to_string();
    let unit = format!("mur-{id}.service");
    let state = target
        .root()
        .join(format!("mur-{}-state", &id[id.len() - 6..]));
    let (login, read_token) = door_command(&deployed.stdout);
    let token = target.ssh_as(&login, &read_token);
    assert!(token.status.success(), "{token:?}");
    let token = String::from_utf8(token.stdout).unwrap().trim().to_string();

    // A power cut between `ExecStop=` and `ExecStopPost=` leaves the stop mark on disk for the
    // next boot to find.
    target.stop_unit(&unit);
    fs::write(state.join("stop-requested"), "").unwrap();
    let started = target.ssh(&format!("systemctl start {unit}"));
    assert!(started.status.success(), "{started:?}");
    let address = deployed.url.trim_start_matches("http://");
    wait_until(
        Duration::from_secs(60),
        "the door answering after the power cut",
        || door_status(address, None).is_some(),
    );

    deployer.serve_one_task_with_token(&deployed.url, 0, Some(&token));
    wait_until(
        Duration::from_secs(120),
        "the capsule ending after its task",
        || target.unit_property(&unit, "ActiveState") == "inactive",
    );
    assert_eq!(target.unit_property(&unit, "NRestarts"), "0");
    assert!(state.join("ended").exists());
    assert!(!state.join("stop-requested").exists());
    // `mur deploy ls` reads the end from the host, before and after a reboot.
    let listed_ended = |when: &str| {
        let ls = mur_against(deployer.home.path(), &target, &["deploy", "ls"]);
        let ls_out = String::from_utf8_lossy(&ls.stdout);
        let row = ls_out
            .lines()
            .find(|line| line.contains(&id))
            .unwrap_or_else(|| panic!("{when}: no row for {id}: {ls_out}"));
        assert!(
            row.contains("ended") && !row.contains("not answering"),
            "{when}: {row}"
        );
    };
    listed_ended("after the end");

    target.simulate_reboot();
    assert!(!target.unit_active(&unit));
    assert_eq!(target.unit_property(&unit, "ActiveState"), "inactive");
    assert_eq!(target.unit_property(&unit, "ConditionResult"), "no");
    assert_eq!(target.unit_status_code(&unit), 3);
    assert!(TcpStream::connect(address).is_err(), "{address} answers");
    listed_ended("after a reboot");
}

/// A capsule that crashes at every start is restarted at most five times in five minutes,
/// then stays `failed`: `systemctl status` still shows it and `mur deploy ls` lists it as not
/// answering.
#[test]
fn a_deployed_capsule_that_keeps_crashing_stops_being_restarted() {
    const NAME: &str = "a_deployed_capsule_that_keeps_crashing_stops_being_restarted";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::with_manifest_lines(STAYS_UP);
    let scripts = TempDir::new().unwrap();
    let trigger = scripts.path().join("crash");
    let runs = scripts.path().join("runs");
    let mur = target_mur(
        scripts.path(),
        &format!(
            "  echo run >> '{}'\n  if [ -e '{}' ]; then exit 3; fi",
            runs.display(),
            trigger.display()
        ),
    );
    let target = LoopbackTarget::new();
    deployer.deploy(&target, &mur, &["--no-precompile"], None);
    let id = deployer.records()[0]["deployment_id"]
        .as_str()
        .unwrap()
        .to_string();
    let unit = format!("mur-{id}.service");

    fs::write(&trigger, "").unwrap();
    let pid = target.main_pid(&unit);
    assert!(pid > 0);
    sigkill(&target, pid);
    wait_until(
        Duration::from_secs(120),
        "the unit failing for good",
        || target.unit_property(&unit, "ActiveState") == "failed",
    );
    // The deploy's own start came before the durable unit file's `daemon-reload`, which sets
    // the start counter back, so only the restarts after the kill count towards the limit.
    let starts = fs::read_to_string(&runs).unwrap().lines().count();
    let restarted = starts - 1;
    assert!(
        (4..=5).contains(&restarted),
        "{restarted} restarts within the start limit window"
    );
    // systemd 255 also counts the restart the start limit refused.
    let restarts: usize = target.unit_property(&unit, "NRestarts").parse().unwrap();
    assert!(
        (restarted..=restarted + 1).contains(&restarts),
        "NRestarts {restarts} after {restarted} restarts"
    );
    // Which result a start-limit stop leaves depends on the systemd version: 255 keeps the last
    // run's `exit-code`.
    let result = target.unit_property(&unit, "Result");
    assert!(
        result == "start-limit-hit" || result == "exit-code",
        "Result {result}"
    );
    assert_eq!(target.unit_property(&unit, "LoadState"), "loaded");
    assert_eq!(target.unit_status_code(&unit), 3);

    let ls = mur_against(deployer.home.path(), &target, &["deploy", "ls"]);
    let ls_out = String::from_utf8_lossy(&ls.stdout);
    let row = ls_out
        .lines()
        .find(|line| line.contains(&id))
        .unwrap_or_else(|| panic!("no row for {id} in {ls_out}"));
    assert!(row.contains("not answering"), "{ls_out}");
}
