//! A launch started in a delegated systemd user scope adopts it, confirmed by the systemd user
//! manager over the session bus, driven through the real binary.
//!
//! Every case starts `mur` through `systemd-run --user --scope` with the session bus kept, so the
//! user manager can be asked about the scope it created. A host with no session bus or user
//! manager, or where such a scope does not come up below `user@<uid>.service` with memory, pids
//! and cpu, prints `[SKIP-HOST]` and the case returns. Only this test's own pids are looked at:
//! other sessions on the host run `mur` too.

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use tempfile::TempDir;

const DRIVER: &str = "local/fixture-process-driver";
const DRIVER_VERSION: &str = "0.1.0";

/// What `mur doctor` appends when starting `mur` in a delegated user scope would get it adopted.
const HINT: &str = "start mur with systemd-run --user --scope -p Delegate=yes <mur command> to \
                    have its scope adopted";

/// The prefix of the launch warning for a confirmed scope that was not adopted.
const WARNING: &str = "[capsule-runtime] warning: the systemd user manager confirms run-";

fn mur_path() -> PathBuf {
    assert_cmd::cargo::cargo_bin("mur")
}

/// This process's effective uid, field 2 of `Uid:` in `/proc/self/status`.
fn euid() -> u32 {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix("Uid:"))
                .and_then(|uids| uids.split_whitespace().nth(1))
                .and_then(|euid| euid.parse().ok())
        })
        .expect("the effective uid in /proc/self/status")
}

/// `systemd-run --user --scope --quiet --collect -p Delegate=<delegate> -- <command…>`, with the
/// session bus kept.
fn in_user_scope(delegate: &str, command: &[&str]) -> Command {
    let mut run = Command::new("systemd-run");
    run.args([
        "--user",
        "--scope",
        "--quiet",
        "--collect",
        "-p",
        &format!("Delegate={delegate}"),
        "--",
    ])
    .args(command);
    run
}

/// `None` when a `Delegate=yes` user scope comes up here below `user@<euid>.service` with memory,
/// pids and cpu, else why not.
fn user_scope_unavailable() -> Option<String> {
    if !cfg!(target_os = "linux") {
        return Some("cgroups are Linux-only".to_string());
    }
    let script = "P=$(sed -n 's/^0:://p' /proc/self/cgroup); echo \"$P\"; \
                  cat \"/sys/fs/cgroup$P/cgroup.controllers\"";
    let output = match in_user_scope("yes", &["sh", "-c", script]).output() {
        Ok(output) => output,
        Err(error) => return Some(format!("systemd-run could not be run: {error}")),
    };
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut lines = text.lines();
    let cgroup = lines.next().unwrap_or_default();
    let controllers: BTreeSet<&str> = lines.next().unwrap_or_default().split(' ').collect();
    let manager = format!("/user@{}.service/", euid());
    if output.status.success()
        && cgroup.contains(&manager)
        && cgroup.ends_with(".scope")
        && ["memory", "pids", "cpu"]
            .iter()
            .all(|controller| controllers.contains(controller))
    {
        None
    } else {
        Some(format!(
            "a systemd-run --user --scope -p Delegate=yes scope did not come up below the user \
             manager with memory, pids and cpu ({}): {} {}",
            output.status,
            text.trim(),
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn skip(test: &str) -> bool {
    if let Some(why) = user_scope_unavailable() {
        eprintln!("[SKIP-HOST] {test}: {why}");
        return true;
    }
    capsule_runtime::skip_without_egress_namespace(test)
}

/// A process-transport capsule whose fake harness holds its turn open for `hold_secs` seconds. Its
/// fixture process driver runs in a guest worker and its harness in the session cgroup, so a launch
/// needs a cgroup scope.
struct Capsule {
    home: TempDir,
    project: TempDir,
    _artifacts: TempDir,
    manifest: PathBuf,
}

impl Capsule {
    fn new(hold_secs: u32) -> Self {
        let home = common::scratch_off_tmp();
        let artifacts = TempDir::new().unwrap();
        let project = common::scratch_off_tmp();
        let driver = common::create_driver_artifact_with_auth(
            artifacts.path(),
            DRIVER,
            DRIVER_VERSION,
            &common::fixture_path("process-driver/tool/process-driver.wasm"),
            "",
        );
        common::publish_local(&home, &driver).success();
        let harness = common::write_fake_harness(
            &project.path().join("harness.sh"),
            &format!(
                "export FIXTURE_HARNESS_PROFILE=held\nexport FIXTURE_HARNESS_HOLD_SECS={hold_secs}\n"
            ),
        );
        let manifest = project.path().join("murmur.yaml");
        fs::write(
            &manifest,
            format!(
                "name: delegated-scope\nversion: 0.1.0\nartifacts:\n  - name: {DRIVER}\n    \
                 version: {DRIVER_VERSION}\n    runtime: driver\ncapabilities:\n  containment: \
                 scoped\n  env:\n    allow: [HOME, PATH, FIXTURE_HARNESS_PROFILE]\ninference:\n  \
                 transport: process\n  driver:\n    artifact: {DRIVER}\n  command: {}\n",
                harness.display()
            ),
        )
        .unwrap();
        Self {
            home,
            project,
            _artifacts: artifacts,
            manifest,
        }
    }

    /// `command` with this capsule's `HOME`, `$MUR`, `$MANIFEST` and the project as its folder.
    fn prepared(&self, mut command: Command) -> Command {
        command
            .env("HOME", self.home.path())
            .env("MUR", mur_path())
            .env("MANIFEST", &self.manifest)
            .current_dir(self.project.path());
        command
    }

    /// The arguments of `mur run` of this capsule with a task.
    fn run_args(&self) -> Vec<String> {
        vec![
            mur_path().display().to_string(),
            "run".to_string(),
            "--manifest".to_string(),
            self.manifest.display().to_string(),
            "--task".to_string(),
            "do the thing".to_string(),
        ]
    }
}

/// What [`watch`] saw while a launch ran.
struct Watched {
    /// The last `0::` path of `/proc/<pid>/cgroup` seen ending in `/murmur-supervisor`, else the
    /// last one seen at all.
    cgroup: String,
    /// The `systemctl --user` units named for this pid seen while it ran.
    units: BTreeSet<String>,
}

/// The `0::` path of `/proc/<pid>/cgroup`, empty when gone.
fn cgroup_of(pid: u32) -> String {
    fs::read_to_string(format!("/proc/{pid}/cgroup"))
        .unwrap_or_default()
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .unwrap_or_default()
        .to_string()
}

/// The `murmur-<pid>-*` units the user manager lists.
fn units_of(pid: u32) -> BTreeSet<String> {
    let pattern = format!("murmur-{pid}-*");
    let output = Command::new("systemctl")
        .args([
            "--user",
            "list-units",
            "--all",
            "--plain",
            "--no-legend",
            &pattern,
        ])
        .output();
    output
        .map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(|line| line.split_whitespace().next())
                .filter(|unit| unit.starts_with(&format!("murmur-{pid}-")))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Spawns `command` with its output in files and polls its cgroup and units every 50 ms until it
/// exits.
fn watch(mut command: Command) -> (Watched, Output) {
    let folder = TempDir::new().unwrap();
    let stdout = folder.path().join("stdout");
    let stderr = folder.path().join("stderr");
    let mut child = command
        .stdout(fs::File::create(&stdout).unwrap())
        .stderr(fs::File::create(&stderr).unwrap())
        .spawn()
        .expect("spawn");
    let pid = child.id();
    let mut watched = Watched {
        cgroup: String::new(),
        units: BTreeSet::new(),
    };
    let until = Instant::now() + Duration::from_secs(240);
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            break status;
        }
        if Instant::now() >= until {
            let _ = child.kill();
            break child.wait().expect("wait");
        }
        let cgroup = cgroup_of(pid);
        if !cgroup.is_empty() && !watched.cgroup.ends_with("/murmur-supervisor") {
            watched.cgroup = cgroup;
        }
        watched.units.extend(units_of(pid));
        std::thread::sleep(Duration::from_millis(50));
    };
    let output = Output {
        status,
        stdout: fs::read(&stdout).unwrap_or_default(),
        stderr: fs::read(&stderr).unwrap_or_default(),
    };
    (watched, output)
}

fn all(output: &Output) -> String {
    format!(
        "--- exit {} ---\n--- stdout ---\n{}\n--- stderr ---\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// `mur doctor --json`'s document and text from `output`.
fn doctor_report(output: &Output) -> (serde_json::Value, String) {
    let json = String::from_utf8_lossy(&output.stdout).into_owned();
    let text = String::from_utf8_lossy(&output.stderr).into_owned();
    let document = serde_json::from_str(&json).unwrap_or_else(|error| {
        panic!("doctor --json printed no document ({error}):\n{json}\n{text}")
    });
    (document, text)
}

/// The `Cgroup scope` block of doctor's text.
fn cgroup_scope_block(text: &str) -> String {
    text.lines()
        .skip_while(|line| *line != "Cgroup scope")
        .take_while(|line| !line.is_empty())
        .map(|line| format!("{line}\n"))
        .collect()
}

/// The codes of `document`'s findings, in order.
fn finding_codes(document: &serde_json::Value) -> Vec<String> {
    document["findings"]
        .as_array()
        .map(|findings| {
            findings
                .iter()
                .filter_map(|finding| finding["code"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The `bursts:` line's lead for a launch that asks the systemd user manager for its scope.
const BURSTS_SLOWER: &str = "\n  bursts: slower \u{2014} every launch asks the systemd user \
     manager for a scope of its own; for bursts, start the launcher once in one delegated user \
     scope, so every launch adopts it as its delegated parent:\n      systemd-run --user --scope -p \
     Delegate=yes sh -c '";

/// The `user scope:` line on the user-manager route when `cgroup.user_scope` is not set, which
/// sits between `delegated scope:` and `bursts:`.
const USER_SCOPE_NOT_CONFIGURED: &str = "\n  user scope: not configured \u{2014} set \
     cgroup.user_scope in ~/.murmur/config.yaml to a unit installed once, and every launch is \
     attached to it instead of asking for a scope of its own \u{2014} see \
     https://docs.murmur.nexus/reference/resource-limits/#persistent-user-scope";

/// The last component of a cgroup path.
fn last(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or_default()
}

/// The `murmur-<…>` components of a cgroup path.
fn murmur_components(path: &str) -> Vec<&str> {
    path.split('/')
        .filter(|part| part.starts_with("murmur-"))
        .collect()
}

fn assert_ok(output: &Output) {
    assert!(output.status.success(), "{}", all(output));
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("status:  ok"),
        "{}",
        all(output)
    );
}

/// The launch warning lines in `stderr`.
fn warnings(stderr: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(stderr)
        .lines()
        .filter(|line| line.starts_with("[capsule-runtime] warning: the systemd user manager"))
        .map(str::to_string)
        .collect()
}

/// `mur` started directly in a `Delegate=yes` user scope builds its cgroups in that scope with no
/// request to the user manager: the running process sits in `run-<…>.scope/murmur-supervisor`,
/// no `murmur-<pid>-*` unit exists for it, and doctor and `--explain-scope` started the same way
/// say the scope is adopted.
#[test]
fn a_mur_started_in_a_delegated_user_scope_adopts_it() {
    let test = "a_mur_started_in_a_delegated_user_scope_adopts_it";
    if skip(test) {
        return;
    }
    let capsule = Capsule::new(3);
    let args = capsule.run_args();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (watched, output) = watch(capsule.prepared(in_user_scope("yes", &args)));
    assert_ok(&output);
    assert!(
        watched.cgroup.ends_with("/murmur-supervisor"),
        "{}\n{}",
        watched.cgroup,
        all(&output)
    );
    let scope = watched.cgroup.trim_end_matches("/murmur-supervisor");
    assert!(
        last(scope).starts_with("run-") && last(scope).ends_with(".scope"),
        "{}",
        watched.cgroup
    );
    assert_eq!(
        murmur_components(&watched.cgroup),
        vec!["murmur-supervisor"],
        "no murmur-<pid>-p and no murmur-<pid>-0.scope: {}",
        watched.cgroup
    );
    assert!(watched.units.is_empty(), "{:?}", watched.units);
    assert!(warnings(&output.stderr).is_empty(), "{}", all(&output));

    let doctor = capsule
        .prepared(in_user_scope(
            "yes",
            &[mur_path().to_str().unwrap(), "doctor", "--json"],
        ))
        .output()
        .unwrap();
    let (document, text) = doctor_report(&doctor);
    let host = &document["cgroup_host"];
    assert_eq!(host["scope_source"], "delegated-scope", "{host}");
    assert_eq!(host["ready"], true, "{host}");
    assert_eq!(host["delegated_scope"]["adopts"], true, "{host}");
    assert_eq!(
        host["delegated_scope"]["systemd_answer"]["delegate"], true,
        "{host}"
    );
    assert_eq!(
        host["delegated_scope"]["systemd_answer"]["confirms"], true,
        "{host}"
    );
    let path = host["delegated_scope"]["path"].as_str().unwrap_or_default();
    let unit = last(path);
    let block = cgroup_scope_block(&text);
    assert!(
        block.contains(&format!(
            "a launch adopts mur's own delegated scope {path}\n"
        )),
        "{block}"
    );
    assert!(
        block.contains(&format!(
            "\n  delegated scope: would be adopted \u{2014} {path} (the systemd user manager \
             confirms {unit} has Delegate=yes)\n"
        )),
        "{block}"
    );
    assert_eq!(host["burst_route"], "per-launch-scope", "{host}");
    assert!(
        block.contains(
            "\n  bursts: not suited \u{2014} this mur runs alone in a delegated user scope, one \
             scope per launch, and a burst of such scopes fails in systemd-run itself; for \
             bursts, start the launcher once in one delegated user scope:\n      systemd-run \
             --user --scope -p Delegate=yes sh -c '"
        ),
        "{block}"
    );
    let finding = document["findings"]
        .as_array()
        .and_then(|findings| {
            findings
                .iter()
                .find(|finding| finding["code"] == "W-RUN-018")
        })
        .unwrap_or_else(|| panic!("no W-RUN-018 finding: {document}"));
    assert_eq!(finding["severity"], "warning", "{finding}");
    assert_eq!(finding["block"], "cgroup-scope", "{finding}");
    let fix = finding["fix"].as_str().unwrap_or_default();
    assert!(
        fix.contains("systemd-run --user --scope -p Delegate=yes sh -c '")
            && fix.ends_with("https://docs.murmur.nexus/reference/diagnostics/#w-run-018"),
        "{finding}"
    );
    assert_eq!(document["verdict"], "ready", "{document}");
    assert!(
        text.lines().any(|line| line
            == "[mur doctor] warning[W-RUN-018]: mur doctor runs alone in a delegated user \
                scope: one systemd-run --user --scope per launch serves one launch, and a burst \
                of them fails in systemd-run itself"),
        "{text}"
    );

    let explain = capsule
        .prepared(in_user_scope(
            "yes",
            &[
                mur_path().to_str().unwrap(),
                "run",
                "--manifest",
                capsule.manifest.to_str().unwrap(),
                "--explain-scope",
            ],
        ))
        .output()
        .unwrap();
    assert!(explain.status.success(), "{}", all(&explain));
    assert!(
        String::from_utf8_lossy(&explain.stdout).contains("\n  cgroup scope: delegated\n"),
        "{}",
        all(&explain)
    );
}

/// The wrapper the server guide shows: it moves itself into `<scope>/launcher`, enables the
/// controllers for the scope's children and runs `$SCRIPT`.
const WRAPPER: &str = "C=/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/self/cgroup); \
     mkdir \"$C/launcher\" && echo $$ > \"$C/launcher/cgroup.procs\" && \
     echo '+memory +pids +cpu' > \"$C/cgroup.subtree_control\" && echo \"$C\" > \"$OUT/scope\" && \
     exec sh -c \"$SCRIPT\"";

/// Twelve launches from a wrapper in a `Delegate=yes` user scope, watching each one's cgroup, the
/// scope's launch cgroups and supervisor leaves, and the user manager's units while they run, then
/// doctor.
const TWELVE: &str = r#"
for i in 1 2 3 4 5 6 7 8 9 10 11 12; do
  "$MUR" run --manifest "$MANIFEST" --task "do the thing" > "$OUT/$i.out" 2> "$OUT/$i.err" &
  echo $! > "$OUT/$i.pid"
done
(
  while [ ! -e "$OUT/stop" ]; do
    for i in 1 2 3 4 5 6 7 8 9 10 11 12; do
      p=$(cat "$OUT/$i.pid"); c=$(sed -n 's/^0:://p' /proc/$p/cgroup 2>/dev/null)
      [ -n "$c" ] && echo "$p $c"
    done
    find "$(cat "$OUT/scope")" -maxdepth 1 -name 'murmur-*-p' | sed 's/^/dir /'
    find "$(cat "$OUT/scope")" -name murmur-supervisor | sed 's/^/supervisor /'
    systemctl --user list-units --all --plain --no-legend 'murmur-*' | sed 's/^/unit /'
    sleep 0.05
  done > "$OUT/snap.txt"
) & SNAP=$!
for i in 1 2 3 4 5 6 7 8 9 10 11 12; do wait "$(cat "$OUT/$i.pid")"; echo $? > "$OUT/$i.code"; done
touch "$OUT/stop"; wait $SNAP
find "$(cat "$OUT/scope")" -name 'murmur-*-p' > "$OUT/leftover.txt"
(cd "$(dirname "$MANIFEST")" && "$MUR" doctor --json > "$OUT/doctor.json" 2> "$OUT/doctor.err")
"#;

/// Twelve launches from a launcher in a `Delegate=yes` user scope each adopt the scope as their
/// parent: every launch succeeds with its `<scope>/murmur-<pid>-p` while `mur` itself stays in
/// `<scope>/launcher`, no `murmur-supervisor` appears under the scope, the user manager lists no
/// `murmur-<pid>-*` unit for them, nothing is left afterwards, and doctor says the parent would be
/// adopted because the user manager confirms it.
#[test]
fn twelve_launches_adopt_a_delegated_user_scope_as_parent() {
    let test = "twelve_launches_adopt_a_delegated_user_scope_as_parent";
    if skip(test) {
        return;
    }
    let capsule = Capsule::new(2);
    let out = TempDir::new().unwrap();
    let output = capsule
        .prepared(in_user_scope("yes", &["sh", "-c", WRAPPER]))
        .env("OUT", out.path())
        .env("SCRIPT", TWELVE)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", all(&output));
    let read = |name: &str| fs::read_to_string(out.path().join(name)).unwrap_or_default();
    let scope_path = read("scope").trim().to_string();
    let scope = last(&scope_path).to_string();
    assert!(scope.starts_with("run-"), "{scope_path}");
    let snapshots = read("snap.txt");
    let mut pids = BTreeSet::new();
    for i in 1..=12 {
        let pid: u32 = read(&format!("{i}.pid")).trim().parse().unwrap();
        pids.insert(pid);
        assert_eq!(
            read(&format!("{i}.code")).trim(),
            "0",
            "launch {i} (pid {pid}):\n{}\n{}",
            read(&format!("{i}.out")),
            read(&format!("{i}.err"))
        );
        let own = format!("{scope_path}/murmur-{pid}-p");
        assert!(
            snapshots.lines().any(|line| line == format!("dir {own}")),
            "launch {i} (pid {pid}) never had {own}:\n{snapshots}"
        );
        let launcher = format!("{scope}/launcher");
        let seen: Vec<&str> = snapshots
            .lines()
            .filter(|line| line.starts_with(&format!("{pid} ")))
            .collect();
        assert!(
            !seen.is_empty() && seen.iter().all(|line| line.ends_with(&launcher)),
            "launch {i} (pid {pid}) left .../{launcher}:\n{snapshots}"
        );
        assert!(
            !snapshots
                .lines()
                .any(|line| line.starts_with(&format!("unit murmur-{pid}-"))),
            "a unit was started for launch {i} (pid {pid}):\n{snapshots}"
        );
    }
    assert_eq!(pids.len(), 12);
    assert!(
        !snapshots
            .lines()
            .any(|line| line.starts_with("supervisor ")),
        "a supervisor leaf was created under an adopted parent:\n{snapshots}"
    );
    assert_eq!(read("leftover.txt"), "", "left behind");
    let text = read("doctor.err");
    let block = cgroup_scope_block(&text);
    assert!(
        block.contains(&format!(
            "\n  delegated parent: would be adopted \u{2014} {scope_path} (the systemd user \
             manager confirms {scope} has Delegate=yes)\n  bursts: suited \u{2014} every launch \
             started here builds under the delegated parent, with no request to the systemd user \
             manager\n"
        )),
        "{block}"
    );
    let document: serde_json::Value =
        serde_json::from_str(&read("doctor.json")).expect("doctor json");
    assert_eq!(
        document["cgroup_host"]["burst_route"], "delegated-parent",
        "{document}"
    );
    assert!(
        !finding_codes(&document)
            .iter()
            .any(|code| code == "W-RUN-018"),
        "{document}"
    );
}

/// `command` started the way a terminal or login session runs it: in a `Delegate=no` user scope
/// that also holds another process (a `sleep` standing in for the shell), with the session bus
/// kept. The `sleep`'s pid is written to `pid_file`. The `sleep` holds none of the command's
/// standard streams, so a caller that reads them to the end (`output()`) returns when the command
/// exits rather than when the `sleep` does.
fn in_terminal_scope(command: &str, pid_file: &std::path::Path) -> Command {
    let script = format!(
        "sleep 30 </dev/null >/dev/null 2>&1 & echo $! > '{}'; exec {command}",
        pid_file.display()
    );
    in_user_scope("no", &["sh", "-c", &script])
}

/// Ends the `sleep` [`in_terminal_scope`] started.
fn end_terminal(pid_file: &std::path::Path) {
    if let Ok(pid) = fs::read_to_string(pid_file) {
        let _ = Command::new("kill").arg(pid.trim()).status();
    }
}

/// A launch from a plain login or terminal session, whose scope answers `Delegate=no` and holds
/// other processes, is not adopted: it runs on the user-manager path, doctor names why neither
/// candidate was adopted and prints the `systemd-run` hint, and the launch prints no new warning.
#[test]
fn a_plain_session_launch_is_not_adopted() {
    let test = "a_plain_session_launch_is_not_adopted";
    if skip(test) {
        return;
    }
    let capsule = Capsule::new(2);
    let folder = TempDir::new().unwrap();
    let doctor_sleep = folder.path().join("doctor.sleep");
    let doctor = capsule
        .prepared(in_terminal_scope("\"$MUR\" doctor --json", &doctor_sleep))
        .output()
        .unwrap();
    end_terminal(&doctor_sleep);
    let (document, text) = doctor_report(&doctor);
    let host = &document["cgroup_host"];
    if host["scope_source"] != "user-manager" || host["ready"] != true {
        eprintln!("[SKIP-HOST] {test}: this host has no ready user-manager path: {host}");
        return;
    }
    assert_eq!(host["delegated_parent"]["adopts"], false, "{host}");
    assert_eq!(host["delegated_scope"]["adopts"], false, "{host}");
    let unit = last(host["cgroup"].as_str().unwrap_or_default()).to_string();
    let reason = format!(
        "the systemd user manager does not confirm mur's cgroup: unit {unit} does not have \
         Delegate=yes"
    );
    assert_eq!(host["delegated_scope"]["reason"], reason.as_str(), "{host}");
    assert_eq!(host["delegated_scope"]["hint"], HINT, "{host}");
    let block = cgroup_scope_block(&text);
    assert!(
        block.contains(&format!(
            "\n  delegated scope: not adopted \u{2014} {reason}; \
             {HINT}{USER_SCOPE_NOT_CONFIGURED}{BURSTS_SLOWER}"
        )),
        "{block}"
    );
    assert_eq!(host["burst_route"], "user-manager", "{host}");
    assert!(
        !finding_codes(&document)
            .iter()
            .any(|code| code == "W-RUN-018"),
        "{document}"
    );
    assert!(!text.contains("W-RUN-018"), "{text}");

    let run_sleep = folder.path().join("run.sleep");
    let (watched, output) = watch(capsule.prepared(in_terminal_scope(
        "\"$MUR\" run --manifest \"$MANIFEST\" --task \"do the thing\"",
        &run_sleep,
    )));
    end_terminal(&run_sleep);
    assert_ok(&output);
    let pid = output_pid(&watched);
    assert!(
        watched
            .cgroup
            .ends_with(&format!("/murmur-{pid}-0.scope/murmur-supervisor")),
        "{}",
        watched.cgroup
    );
    assert!(warnings(&output.stderr).is_empty(), "{}", all(&output));
}

/// The pid of the process [`watch`] ran: the unit name it saw, else the cgroup's.
fn output_pid(watched: &Watched) -> u32 {
    watched
        .units
        .iter()
        .chain(std::iter::once(&watched.cgroup))
        .find_map(|name| {
            name.split('/')
                .find_map(|part| part.strip_prefix("murmur-"))
                .and_then(|rest| rest.split('-').next())
                .and_then(|pid| pid.parse().ok())
        })
        .unwrap_or(0)
}

/// A wrapper in a `Delegate=no` scope that runs one launch and doctor from its launcher leaf.
const ONE_AND_DOCTOR: &str = r#"
"$MUR" run --manifest "$MANIFEST" --task "do the thing" > "$OUT/run.out" 2> "$OUT/run.err"; echo $? > "$OUT/run.code"
(cd "$(dirname "$MANIFEST")" && "$MUR" doctor --json > "$OUT/doctor.json" 2> "$OUT/doctor.err")
"#;

/// A `Delegate=no` user scope is declined, as `mur` started in it and as a launcher's parent: both
/// launches succeed on the user-manager path, and doctor names the `Delegate` answer. This is the
/// scope adopting by ownership alone would have taken.
#[test]
fn a_delegate_no_scope_is_declined() {
    let test = "a_delegate_no_scope_is_declined";
    if skip(test) {
        return;
    }
    let capsule = Capsule::new(2);

    // mur directly in the scope.
    let args = capsule.run_args();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (watched, output) = watch(capsule.prepared(in_user_scope("no", &args)));
    assert_ok(&output);
    let pid = output_pid(&watched);
    assert!(
        watched
            .cgroup
            .ends_with(&format!("/murmur-{pid}-0.scope/murmur-supervisor")),
        "{}",
        watched.cgroup
    );
    let doctor = capsule
        .prepared(in_user_scope(
            "no",
            &[mur_path().to_str().unwrap(), "doctor", "--json"],
        ))
        .output()
        .unwrap();
    let (document, text) = doctor_report(&doctor);
    let host = &document["cgroup_host"];
    assert_eq!(host["scope_source"], "user-manager", "{host}");
    let unit = last(host["cgroup"].as_str().unwrap_or_default()).to_string();
    assert!(
        unit.starts_with("run-") && unit.ends_with(".scope"),
        "{host}"
    );
    let reason = format!(
        "the systemd user manager does not confirm mur's cgroup: unit {unit} does not have \
         Delegate=yes"
    );
    assert_eq!(host["delegated_scope"]["reason"], reason.as_str(), "{host}");
    assert_eq!(host["delegated_scope"]["hint"], HINT, "{host}");
    assert_eq!(
        host["delegated_scope"]["systemd_answer"]["delegate"], false,
        "{host}"
    );
    assert!(
        cgroup_scope_block(&text).contains(&format!(
            "\n  delegated scope: not adopted \u{2014} {reason}; {HINT}\n"
        )),
        "{text}"
    );

    // A launcher in the scope.
    let out = TempDir::new().unwrap();
    let output = capsule
        .prepared(in_user_scope("no", &["sh", "-c", WRAPPER]))
        .env("OUT", out.path())
        .env("SCRIPT", ONE_AND_DOCTOR)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", all(&output));
    let read = |name: &str| fs::read_to_string(out.path().join(name)).unwrap_or_default();
    assert_eq!(
        read("run.code").trim(),
        "0",
        "{}\n{}",
        read("run.out"),
        read("run.err")
    );
    assert!(
        read("run.out").contains("status:  ok"),
        "{}",
        read("run.out")
    );
    let scope = last(read("scope").trim()).to_string();
    let document: serde_json::Value =
        serde_json::from_str(&read("doctor.json")).expect("doctor json");
    let host = &document["cgroup_host"];
    assert_eq!(
        host["delegated_parent"]["reason"],
        format!(
            "parent is not a delegation boundary: its parent is also owned by this uid, and the \
             systemd user manager does not confirm it: unit {scope} does not have Delegate=yes"
        )
        .as_str(),
        "{host}"
    );
    assert_eq!(host["scope_source"], "user-manager", "{host}");
}

/// A Python listener on a Unix socket that accepts every connection and never writes.
const SILENT_BUS: &str = r#"
import socket, sys, time
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.bind(sys.argv[1]); s.listen(16)
held = []
end = time.time() + 120
s.settimeout(1)
while time.time() < end:
    try:
        held.append(s.accept()[0])
    except socket.timeout:
        pass
"#;

/// A session bus that accepts the connection and never answers declines within the 2 s bound:
/// doctor in a `Delegate=yes` scope finishes, and its delegated scope is not adopted for that
/// reason.
#[test]
fn a_bus_that_does_not_answer_is_declined() {
    let test = "a_bus_that_does_not_answer_is_declined";
    if skip(test) {
        return;
    }
    let capsule = Capsule::new(1);
    let folder = TempDir::new().unwrap();
    let socket = folder.path().join("bus");
    let mut listener = Command::new("python3")
        .args(["-I", "-c", SILENT_BUS])
        .arg(&socket)
        .spawn()
        .expect("python3");
    let until = Instant::now() + Duration::from_secs(10);
    while !socket.exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        socket.exists(),
        "the listener did not bind {}",
        socket.display()
    );
    let address = format!("DBUS_SESSION_BUS_ADDRESS=unix:path={}", socket.display());
    let started = Instant::now();
    let doctor = capsule
        .prepared(in_user_scope(
            "yes",
            &[
                "env",
                &address,
                mur_path().to_str().unwrap(),
                "doctor",
                "--json",
            ],
        ))
        .output()
        .unwrap();
    let took = started.elapsed();
    let _ = listener.kill();
    let _ = listener.wait();
    assert!(took < Duration::from_secs(60), "doctor took {took:?}");
    let (document, _) = doctor_report(&doctor);
    let scope = &document["cgroup_host"]["delegated_scope"];
    assert_eq!(scope["adopts"], false, "{scope}");
    assert!(
        scope["reason"]
            .as_str()
            .unwrap_or_default()
            .ends_with("the systemd user manager did not answer within 2 s"),
        "{scope}"
    );
    assert_eq!(scope["systemd_answer"]["confirms"], false, "{scope}");
}

/// A `Delegate=yes` scope that also holds another process is confirmed but cannot be adopted: the
/// launch succeeds on the user-manager path and warns once, naming why; with the host warnings
/// already reported it does not.
#[test]
fn a_confirmed_scope_that_is_shared_warns() {
    let test = "a_confirmed_scope_that_is_shared_warns";
    if skip(test) {
        return;
    }
    let capsule = Capsule::new(1);
    let folder = TempDir::new().unwrap();
    let shared = |reported: bool, name: &str| {
        let pid_file = folder.path().join(format!("{name}.sleep"));
        let script = format!(
            "sleep 30 & echo $! > '{}'; exec \"$MUR\" run --manifest \"$MANIFEST\" --task \
             \"do the thing\"",
            pid_file.display()
        );
        let mut command = capsule.prepared(in_user_scope("yes", &["sh", "-c", &script]));
        if reported {
            command.env("MURMUR_HOST_WARNINGS_REPORTED", "1");
        }
        let (watched, output) = watch(command);
        if let Ok(pid) = fs::read_to_string(&pid_file) {
            let _ = Command::new("kill").arg(pid.trim()).status();
        }
        (watched, output)
    };

    let (watched, output) = shared(false, "first");
    assert_ok(&output);
    let pid = output_pid(&watched);
    assert!(
        watched
            .cgroup
            .ends_with(&format!("/murmur-{pid}-0.scope/murmur-supervisor")),
        "{}",
        watched.cgroup
    );
    let warned = warnings(&output.stderr);
    assert_eq!(warned.len(), 1, "{}", all(&output));
    assert!(warned[0].starts_with(WARNING), "{}", warned[0]);
    // The `sleep` is the other process.
    assert!(
        warned[0].contains(
            "; mur's own cgroup was not adopted either: mur's cgroup holds processes other than \
             this launch, so it cannot hand controllers to cgroups below it), so it asks"
        ),
        "{}",
        warned[0]
    );
    assert!(
        warned[0]
            .ends_with("see https://docs.murmur.nexus/reference/resource-limits/#delegated-scope"),
        "{}",
        warned[0]
    );

    let (_, output) = shared(true, "reported");
    assert_ok(&output);
    assert!(warnings(&output.stderr).is_empty(), "{}", all(&output));
}
