//! `mur deploy run` starts the capsule as a transient systemd system service of its own,
//! `mur-<deployment id>.service`, and reports success only once the capsule printed its startup
//! line, stayed up through the settle time and answered on its door. A capsule that is not up
//! fails the deploy with its own reason, and nothing is left running or recorded.
//!
//! Every deploy here goes to a [`LoopbackTarget`], whose system manager is this user's systemd
//! user manager behind the target's `systemd-run` and `systemctl` stand-ins.
#![cfg(feature = "beta-mur-deploy")]

use crate::common;

use std::{
    fs,
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use common::{
    deployer::{real_mur, Deployer},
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

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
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

    let runs = target.systemd_runs();
    assert_eq!(runs.len(), 1, "{runs:#?}");
    assert!(runs[0].contains(&format!("--unit={unit}")), "{runs:#?}");
    assert!(runs[0].contains(&"Delegate=yes".to_string()), "{runs:#?}");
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

/// A target `mur` that, for `run --manifest`, runs `body` instead; everything else goes to the
/// real `mur`.
fn target_mur(dir: &Path, body: &str) -> PathBuf {
    write_script(
        dir,
        "mur",
        &format!(
            "#!/bin/sh\nif [ \"$1\" = run ] && [ \"$2\" = --manifest ]; then\n{body}\nfi\n\
             exec '{}' \"$@\"\n",
            real_mur().display()
        ),
    )
}

#[test]
fn a_capsule_that_is_not_up_fails_the_deploy_and_leaves_nothing_behind() {
    const NAME: &str = "a_capsule_that_is_not_up_fails_the_deploy_and_leaves_nothing_behind";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::new();
    let scripts = TempDir::new().unwrap();
    let silent_port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    for dir in ["exits", "silent"] {
        fs::create_dir_all(scripts.path().join(dir)).unwrap();
    }
    let exits_at_once = target_mur(
        &scripts.path().join("exits"),
        "  echo 'sentinel: the capsule could not start' >&2\n  exit 3",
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
        mur: PathBuf,
        extra: &'a [&'a str],
        capsule_line: &'a str,
        within: Option<Duration>,
    }
    let rows = [
        Row {
            row: "exits during the settle time",
            mur: real_mur(),
            extra: &["--env", "MURMUR_A2A_TIMEOUT_SECS=1"],
            capsule_line: "no A2A message received within 1s",
            within: None,
        },
        Row {
            row: "exits before its startup line",
            mur: exits_at_once,
            extra: &[],
            capsule_line: "sentinel: the capsule could not start",
            within: Some(Duration::from_secs(30)),
        },
        Row {
            row: "door does not answer",
            mur: silent_door,
            extra: &[],
            capsule_line: "sentinel: listening nowhere",
            within: None,
        },
    ];
    for Row {
        row,
        mur,
        extra,
        capsule_line,
        within,
    } in rows
    {
        let target = LoopbackTarget::new();
        let started = Instant::now();
        let output = deployer
            .deploy_command(&target.path_env(), &mur, extra)
            .output()
            .unwrap();
        let took = started.elapsed();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{row}: {stderr}");
        assert!(stderr.contains("E-DEPLOY-007"), "{row}: {stderr}");
        assert!(stderr.contains(capsule_line), "{row}: {stderr}");
        if row == "door does not answer" {
            assert!(
                stderr.contains(&format!("127.0.0.1:{silent_port}")),
                "{row}: {stderr}"
            );
        }
        if let Some(within) = within {
            assert!(took < within, "{row}: the deploy took {took:?}");
        }
        assert!(
            deployer.records().is_empty(),
            "{row}: {:?}",
            deployer.records()
        );
        for command in target.commands() {
            for tool in ["iptables", "sysctl", "ufw"] {
                assert!(!command.contains(tool), "{row}: {command}");
            }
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
        target.await_no_processes(Duration::from_secs(10));
    }
}

/// The cleanup's `ssh` is refused, so the failed deploy cannot remove its directory: the error
/// still carries the capsule's own line, and names the directory it left on the host.
#[test]
fn a_failed_deploy_that_cannot_clean_up_names_what_it_left() {
    const NAME: &str = "a_failed_deploy_that_cannot_clean_up_names_what_it_left";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::new();
    let target = LoopbackTarget::new();
    let scripts = TempDir::new().unwrap();
    let mur = target_mur(
        scripts.path(),
        "  echo 'sentinel: the capsule could not start' >&2\n  exit 3",
    );
    let wrapper = TempDir::new().unwrap();
    write_script(
        wrapper.path(),
        "ssh",
        &format!(
            "#!/bin/sh\ncase \"$*\" in\n  *'echo files='*)\n    \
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
    let left: Vec<String> = fs::read_dir(target.root())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("mur-"))
        .collect();
    assert_eq!(left.len(), 1, "{left:?}");
    // Named with the command that removes it, which only a reported cleanup prints.
    let remove = format!("rm -rf /root/{}", left[0]);
    assert!(stderr.contains(&remove), "{stderr}");
    assert!(deployer.records().is_empty(), "{:?}", deployer.records());
    let units = target.units();
    assert_eq!(units.len(), 1, "{units:?}");
    assert!(!target.unit_active(&units[0]), "{} is active", units[0]);
}

/// Ctrl-C while the deploy waits for the capsule's startup line: the deploy stops the unit,
/// removes what it put on the host and fails with `E-DEPLOY-014`, recording nothing.
#[test]
fn an_interrupted_deploy_removes_what_it_put_on_the_host() {
    use std::{io::Read, os::unix::process::CommandExt, process::Stdio};

    const NAME: &str = "an_interrupted_deploy_removes_what_it_put_on_the_host";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::new();
    let target = LoopbackTarget::new();
    let scripts = TempDir::new().unwrap();
    let mur = target_mur(scripts.path(), "  while :; do sleep 1; done");
    let mut child = deployer
        .deploy_process(&target.path_env(), &mur, &[])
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

    let deadline = Instant::now() + Duration::from_secs(300);
    let unit = loop {
        if let Some(unit) = target
            .units()
            .into_iter()
            .find(|unit| target.unit_active(unit))
        {
            break unit;
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!(
                "the deploy ended before its unit was active: {status}\n{}",
                reader.join().unwrap()
            );
        }
        assert!(Instant::now() < deadline, "no unit became active");
        std::thread::sleep(Duration::from_millis(50));
    };
    // SAFETY: `kill` takes no pointers; the group is the deploy's own, led by the child.
    assert_eq!(unsafe { libc::kill(-(child.id() as i32), libc::SIGINT) }, 0);

    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("the interrupted deploy did not exit within 60 s");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let stderr = reader.join().unwrap();
    assert!(!status.success(), "{stderr}");
    assert!(stderr.contains("E-DEPLOY-014"), "{stderr}");
    assert!(deployer.records().is_empty(), "{:?}", deployer.records());
    assert!(!target.unit_active(&unit), "{unit} is active\n{stderr}");
    let left = target.leftover_secrets();
    assert!(left.is_empty(), "left on the target: {left:?}\n{stderr}");
    target.await_no_processes(Duration::from_secs(30));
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
