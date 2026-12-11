//! `mur deploy run --ssh-user <user>` deploys for any login that is root or has passwordless
//! `sudo`, leaving the target as a root login does; refuses a login that is neither before it
//! uploads anything; says why a refused login was refused; and uploads only through a fresh
//! staging directory in the login's home, so no leftover can block a retry.
//!
//! Every deploy here goes to a [`LoopbackTarget`], whose `ssh` shim gives each login its own
//! `HOME`, whose `id` stand-in reports `root` as uid 0, and whose `sudo` is a stand-in chosen per
//! target.
#![cfg(feature = "beta-mur-deploy")]

use crate::common;

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use common::{
    deployer::{real_mur, Deployer, DRIVER, SKILL, TOOL, VERSION},
    loopback_target::{skip_without_user_manager, LoopbackTarget, Sudo},
};
use tempfile::TempDir;

const AUTHENTICATED: &str = "network:\n  authentication:\n    scheme: bearer\n";
const AWS_ROOT: &str = "Please login as the user \"ubuntu\" rather than the user \"root\".";

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// Where deploy places the payload of the full name `name`, relative to the target's root.
fn remote_payload(name: &str) -> String {
    let bare = murmur_artifact::tool_name_of(name);
    format!(".murmur/artifacts/{name}/{VERSION}/{bare}-{VERSION}.mur.zip")
}

/// The staging directories every `scp` wrote into, in order of first use, failing the test when a
/// destination lies outside a `.mur-deploy-*` directory directly in `home`.
fn staging_dirs(target: &LoopbackTarget, home: &Path) -> Vec<PathBuf> {
    let prefix = format!("{}/.mur-deploy-", home.display());
    let mut dirs: Vec<PathBuf> = Vec::new();
    for destination in target.scp_destinations() {
        let rest = destination
            .strip_prefix(&prefix)
            .unwrap_or_else(|| panic!("scp wrote to {destination}, outside {prefix}*"));
        let dir = PathBuf::from(format!("{prefix}{}", rest.split('/').next().unwrap()));
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// The `.mur-deploy-*` entries in `home` now.
fn staging_entries(home: &Path) -> Vec<PathBuf> {
    fs::read_dir(home)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".mur-deploy-")
        })
        .map(|entry| entry.path())
        .collect()
}

fn is_privilege_probe(command: &str) -> bool {
    command.contains("sudo -n true")
}

fn is_elevated(command: &str) -> bool {
    command.starts_with("sudo -n -H -- sh -c '")
}

/// The staging directory's create and removal, the only commands after the privilege probe a
/// deploy sends as the login user.
fn is_staging_as_login(command: &str) -> bool {
    command.starts_with("find \"$HOME\" -maxdepth 1 -name '.mur-deploy-*' ")
        || (command.starts_with("rm -rf ") && command.contains("/.mur-deploy-"))
}

/// A sudo login and a root login both deploy, leave the unit active, serve a task through a token
/// read with the command the deploy printed, and leave the binary, the deployment directory, the store and the unit in
/// the same places; every upload goes through one staging directory in the login's home, gone
/// afterwards. Only the sudo login's root commands go through `sudo`.
#[test]
fn a_sudo_login_deploys_to_the_state_a_root_login_leaves() {
    const NAME: &str = "a_sudo_login_deploys_to_the_state_a_root_login_leaves";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::with_manifest_lines(AUTHENTICATED);
    for user in ["deployer", "root"] {
        deployer.forget_records();
        let target = LoopbackTarget::new();
        let seen = deployer.arrivals().len();
        let deployed = deployer.deploy(&target, &real_mur(), &["--ssh-user", user], None);

        let record = deployer.records().last().unwrap().clone();
        assert_eq!(record["status"], "running", "{user}");
        assert_eq!(record["ssh_user"], user, "{user}");
        let id = record["deployment_id"].as_str().unwrap().to_string();
        let unit = format!("mur-{id}.service");
        assert!(target.unit_active(&unit), "{user}: {unit} is not active");

        let dir = target.root().join(format!("mur-{}", &id[id.len() - 6..]));
        assert!(target.path().join("usr/local/bin/mur").is_file(), "{user}");
        assert!(dir.join("murmur.yaml").is_file(), "{user}");
        let env_mode = fs::metadata(dir.join(".env")).unwrap().permissions().mode();
        assert_eq!(env_mode & 0o777, 0o600, "{user}");
        for name in [DRIVER, TOOL, SKILL] {
            assert!(
                target.root().join(remote_payload(name)).is_file(),
                "{user}: {name}"
            );
        }

        let home = target.home_of(user);
        let dirs = staging_dirs(&target, &home);
        assert_eq!(dirs.len(), 1, "{user}: {dirs:?}");
        assert!(!dirs[0].exists(), "{user}: {} was left", dirs[0].display());
        assert!(staging_entries(&home).is_empty(), "{user}");

        let commands = target.commands();
        let probe = commands
            .iter()
            .position(|command| is_privilege_probe(command))
            .unwrap_or_else(|| panic!("{user}: no privilege probe in {commands:#?}"));
        let after = &commands[probe + 1..];
        let hint = deployed
            .stdout
            .lines()
            .find_map(|line| line.strip_prefix("door: bearer — read a token on the target: ssh "))
            .unwrap_or_else(|| panic!("{user}: no door line in {}", deployed.stdout))
            .to_string();
        let (login, read_token) = hint.split_once(' ').unwrap();
        assert_eq!(login, format!("{user}@127.0.0.1"));
        if user == "root" {
            for command in after {
                assert!(!command.contains("sudo"), "{user}: {command}");
            }
            assert!(read_token.starts_with("/usr/local/bin/mur token"), "{hint}");
        } else {
            let elevated: Vec<&String> = after
                .iter()
                .filter(|command| !is_staging_as_login(command))
                .collect();
            for command in &elevated {
                assert!(is_elevated(command), "{user}: {command}");
            }
            let sudo_runs = target.sudo_runs();
            assert_eq!(sudo_runs.len(), elevated.len() + 1, "{sudo_runs:#?}");
            assert_eq!(sudo_runs[0], ["-n", "true"]);
            for run in &sudo_runs[1..] {
                assert_eq!(run[..5], ["-n", "-H", "--", "sh", "-c"], "{run:?}");
            }
            assert!(
                read_token.starts_with("sudo -H /usr/local/bin/mur token"),
                "{hint}"
            );
        }

        let token = target.ssh_as(login, read_token);
        assert!(token.status.success(), "{user}: {token:?}");
        let token = String::from_utf8(token.stdout).unwrap();
        deployer.serve_one_task_with_token(&deployed.url, seen, Some(token.trim()));
        target.stop_capsules();
    }
}

/// A login whose `sudo` wants a password, and one with no `sudo`, are refused with `E-DEPLOY-009`
/// right after the privilege probe: nothing is uploaded, no other command is sent, nothing is
/// recorded.
#[test]
fn a_login_without_passwordless_sudo_is_refused_before_anything_is_uploaded() {
    let deployer = Deployer::new();
    for (row, sudo, answer) in [
        (
            "password required",
            Sudo::PasswordRequired,
            Some("sudo: a password is required"),
        ),
        ("no sudo", Sudo::Absent, None),
    ] {
        let target = LoopbackTarget::with_sudo(sudo);
        let started = Instant::now();
        let output = deployer
            .deploy_command(&target.path_env(), &real_mur(), &["--ssh-user", "deployer"])
            .output()
            .unwrap();
        let took = started.elapsed();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{row}: {stderr}");
        assert!(stderr.contains("E-DEPLOY-009"), "{row}: {stderr}");
        assert!(took < Duration::from_secs(15), "{row}: took {took:?}");
        for part in ["--ssh-user root", "NOPASSWD"].into_iter().chain(answer) {
            assert!(stderr.contains(part), "{row}: {part} missing from {stderr}");
        }
        assert!(
            !target.path().join("scp.log").exists(),
            "{row}: {:?}",
            target.scp_destinations()
        );
        let commands = target.commands();
        assert_eq!(commands.len(), 2, "{row}: {commands:#?}");
        assert!(is_privilege_probe(&commands[1]), "{row}: {commands:#?}");
        assert!(deployer.records().is_empty(), "{row}");
    }
}

/// A root login the server refuses with the AWS image's forced command is reported at once as a
/// refused login quoting the server and naming the user it asks for; that user then deploys.
#[test]
fn a_refused_root_login_says_why_at_once_and_the_named_user_deploys() {
    const NAME: &str = "a_refused_root_login_says_why_at_once_and_the_named_user_deploys";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::new();
    let target = LoopbackTarget::new();
    let wrapper = TempDir::new().unwrap();
    write_script(
        wrapper.path(),
        "ssh",
        &format!(
            "#!/bin/sh\ncase \"$*\" in *PubkeyAuthentication=no*) exec '{shim}' \"$@\" ;; esac\n\
             for arg in \"$@\"; do\n  case \"$arg\" in\n    root@*)\n      \
             printf '%s\\n\\n' '{AWS_ROOT}'\n      exit 142 ;;\n  esac\ndone\n\
             exec '{shim}' \"$@\"\n",
            shim = target.path().join("shim/ssh").display()
        ),
    );
    let path_env = format!("{}:{}", wrapper.path().display(), target.path_env());

    let started = Instant::now();
    let output = deployer
        .deploy_command(&path_env, &real_mur(), &[])
        .output()
        .unwrap();
    let took = started.elapsed();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("E-DEPLOY-003"), "{stderr}");
    assert!(took < Duration::from_secs(15), "took {took:?}: {stderr}");
    assert!(stderr.contains("login refused"), "{stderr}");
    assert!(!stderr.contains("host unreachable"), "{stderr}");
    assert!(stderr.contains(AWS_ROOT), "{stderr}");
    assert!(stderr.contains("--ssh-user ubuntu"), "{stderr}");
    assert!(!target.path().join("scp.log").exists());
    assert!(deployer.records().is_empty());

    let output = deployer
        .deploy_command(&path_env, &real_mur(), &["--ssh-user", "ubuntu"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let records = deployer.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["ssh_user"], "ubuntu");
    target.stop_capsules();
}

/// Three root-login attempts: a read-only leftover at the old fixed upload name blocks nothing; a
/// failed upload removes its staging directory and records nothing; and a staging directory a
/// killed deploy left behind is swept by a later deploy once it is a day old.
#[test]
fn leftovers_never_block_a_retry_and_a_failed_attempt_cleans_up() {
    const NAME: &str = "leftovers_never_block_a_retry_and_a_failed_attempt_cleans_up";
    if capsule_runtime::skip_without_egress_namespace(NAME) || skip_without_user_manager(NAME) {
        return;
    }
    let deployer = Deployer::new();

    // 1. A read-only file at the fixed name an earlier deploy uploaded through.
    {
        deployer.forget_records();
        let target = LoopbackTarget::new();
        let leftover = target.path().join("tmp/mur-upload");
        fs::write(&leftover, "an earlier attempt").unwrap();
        fs::set_permissions(&leftover, fs::Permissions::from_mode(0o444)).unwrap();
        deployer.deploy(&target, &real_mur(), &[], None);
        assert_eq!(fs::read_to_string(&leftover).unwrap(), "an earlier attempt");
        for command in target.commands() {
            assert!(!command.contains("mur-upload"), "{command}");
        }
        target.stop_capsules();
    }

    // 2. The artifact upload fails.
    {
        deployer.forget_records();
        let target = LoopbackTarget::new();
        let wrapper = TempDir::new().unwrap();
        write_script(
            wrapper.path(),
            "scp",
            &format!(
                "#!/bin/sh\nfor last; do :; done\ncase \"$last\" in\n  */artifacts)\n    \
                 echo 'scp: dest open: Failure' >&2\n    exit 1 ;;\nesac\nexec '{}' \"$@\"\n",
                target.path().join("shim/scp").display()
            ),
        );
        let path_env = format!("{}:{}", wrapper.path().display(), target.path_env());
        let recorded = deployer.records().len();
        let output = deployer
            .deploy_command(&path_env, &real_mur(), &[])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{stderr}");
        assert!(stderr.contains("E-DEPLOY-003"), "{stderr}");
        assert!(stderr.contains("dest open: Failure"), "{stderr}");
        assert_eq!(
            deployer.records().len(),
            recorded,
            "the failed deploy was recorded"
        );
        assert_eq!(staging_dirs(&target, &target.root()).len(), 1);
        assert!(
            staging_entries(&target.root()).is_empty(),
            "{:?}",
            staging_entries(&target.root())
        );
    }

    // 3. A deploy killed during the binary upload, then a retry.
    {
        deployer.forget_records();
        let target = LoopbackTarget::new();
        let wrapper = TempDir::new().unwrap();
        let marker = wrapper.path().join("blocked");
        write_script(
            wrapper.path(),
            "scp",
            &format!(
                "#!/bin/sh\nfor last; do :; done\ncase \"$last\" in\n  */.mur-deploy-*/mur)\n    \
                 if [ ! -e '{marker}' ]; then\n      echo $$ > '{marker}.new'\n      \
                 mv '{marker}.new' '{marker}'\n      exec sleep 600\n    fi ;;\nesac\n\
                 exec '{}' \"$@\"\n",
                target.path().join("shim/scp").display(),
                marker = marker.display()
            ),
        );
        let path_env = format!("{}:{}", wrapper.path().display(), target.path_env());
        let mut killed = deployer
            .deploy_process(&path_env, &real_mur(), &[])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(300);
        while !marker.exists() {
            assert!(
                Instant::now() < deadline,
                "the deploy never reached the binary upload"
            );
            assert!(
                killed.try_wait().unwrap().is_none(),
                "the deploy ended early"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        killed.kill().unwrap();
        killed.wait().unwrap();
        let blocked: i32 = fs::read_to_string(&marker).unwrap().trim().parse().unwrap();
        // SAFETY: `kill` takes no pointers; a pid that has exited is ESRCH.
        unsafe {
            libc::kill(blocked, libc::SIGKILL);
        }

        let left = staging_entries(&target.root());
        assert_eq!(left.len(), 1, "{left:?}");
        let backdated = Command::new("touch")
            .args(["-d", "2 days ago"])
            .arg(&left[0])
            .status()
            .unwrap();
        assert!(backdated.success());

        let output = deployer
            .deploy_command(&path_env, &real_mur(), &[])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        // The killed deploy's upload never reached the `scp` shim, so only the retry's is logged.
        let dirs = staging_dirs(&target, &target.root());
        assert_eq!(dirs.len(), 1, "{dirs:?}");
        assert_ne!(dirs[0], left[0]);
        assert!(
            !left[0].exists(),
            "the day-old staging directory was not swept"
        );
        assert!(staging_entries(&target.root()).is_empty());
        target.stop_capsules();
    }
}
