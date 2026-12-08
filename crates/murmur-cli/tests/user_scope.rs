//! A launch attached to the persistent user scope `cgroup.user_scope` names, driven through the
//! real binary against the real systemd user manager.
//!
//! The test plays the operator: it starts a delegated user scope named `mur-test-us-<pid>.scope`
//! with a `holder` and a `launches` leaf, exactly as `mur doctor` prints the `.scope` setup, and
//! stops it at the end. Every launch runs in a `Delegate=no` user scope that also holds another
//! process, the way a terminal runs it, so without the setting it would ask the user manager for a
//! scope of its own. A host with no session bus or user manager, or where such a scope does not
//! come up below `user@<uid>.service` with memory, pids and cpu, prints `[SKIP-HOST]` and the case
//! returns. Only this test's own pids and units are looked at: other sessions on the host run `mur`
//! too.

use crate::common;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;

const DRIVER: &str = "local/fixture-process-driver";
const DRIVER_VERSION: &str = "0.1.0";

/// The docs anchor the launch warning ends with.
const WARNING_URL: &str =
    "https://docs.murmur.nexus/reference/resource-limits/#persistent-user-scope";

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

/// The named controllers the user manager delegates, `+`-prefixed and space-joined: what the
/// setup enables for the unit's children.
fn enable_line() -> String {
    let uid = euid();
    let listed = fs::read_to_string(format!(
        "/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/cgroup.controllers"
    ))
    .unwrap_or_default();
    let listed: BTreeSet<&str> = listed.split_whitespace().collect();
    ["memory", "pids", "cpu", "io"]
        .iter()
        .filter(|controller| listed.contains(*controller))
        .map(|controller| format!("+{controller}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The operator's persistent user scope: started as `mur doctor` prints the `.scope` setup, and
/// stopped when dropped.
struct OperatorUnit {
    name: String,
    /// The unit's cgroup, absolute.
    cgroup: String,
    child: Child,
}

impl OperatorUnit {
    /// Starts `name` with `Delegate=<delegate>` and waits up to 10 s for its `launches` leaf.
    fn start(name: &str, delegate: &str) -> Self {
        let body = format!(
            "C=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); mkdir -p \"$C/holder\" \
             \"$C/launches\" && echo $$ > \"$C/holder/cgroup.procs\" && echo \"{}\" > \
             \"$C/cgroup.subtree_control\" && exec sleep infinity",
            enable_line()
        );
        let child = Command::new("systemd-run")
            .args([
                "--user",
                "--scope",
                &format!("--unit={name}"),
                "-p",
                &format!("Delegate={delegate}"),
                "-p",
                "TasksMax=infinity",
                "sh",
                "-c",
                &body,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("systemd-run");
        let mut unit = Self {
            name: name.to_string(),
            cgroup: String::new(),
            child,
        };
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            let group = unit_property(name, "ControlGroup");
            if !group.is_empty() {
                let cgroup = format!("/sys/fs/cgroup{group}");
                if Path::new(&cgroup).join("launches").is_dir() {
                    unit.cgroup = cgroup;
                    return unit;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("{name} did not come up with its launches leaf");
    }

    fn leaf(&self) -> String {
        format!("{}/launches", self.cgroup)
    }

    /// The `murmur-*-p` directories directly under the unit's cgroup.
    fn launch_cgroups(&self) -> Vec<String> {
        let mut found: Vec<String> = fs::read_dir(&self.cgroup)
            .map(|entries| {
                entries
                    .flatten()
                    .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
                    .filter(|name| name.starts_with("murmur-") && name.ends_with("-p"))
                    .collect()
            })
            .unwrap_or_default();
        found.sort();
        found
    }
}

impl Drop for OperatorUnit {
    fn drop(&mut self) {
        let _ = Command::new("systemctl")
            .args(["--user", "stop", &self.name])
            .status();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `systemctl --user show -p <property> --value <unit>`, trimmed.
fn unit_property(unit: &str, property: &str) -> String {
    Command::new("systemctl")
        .args(["--user", "show", "-p", property, "--value", unit])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_default()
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
    /// The capsule, with `~/.murmur/config.yaml` naming `user_scope` when it is `Some`.
    fn new(hold_secs: u32, user_scope: Option<&str>) -> Self {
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
        if let Some(unit) = user_scope {
            let config = home.path().join(".murmur/config.yaml");
            fs::create_dir_all(config.parent().unwrap()).unwrap();
            let mut contents = fs::read_to_string(&config).unwrap_or_default();
            contents.push_str(&format!("cgroup:\n  user_scope: {unit}\n"));
            fs::write(&config, contents).unwrap();
        }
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
                "name: user-scope\nversion: 0.1.0\nartifacts:\n  - name: {DRIVER}\n    \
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
            .env_remove("MURMUR_HOST_WARNINGS_REPORTED")
            .current_dir(self.project.path());
        command
    }
}

/// `command` started the way a terminal runs it: in a `Delegate=no` user scope that also holds a
/// `sleep` standing in for the shell, with the session bus kept. The `sleep` ends with the scope's
/// command.
fn in_terminal_scope(command: &str) -> Command {
    let script = format!("sleep 60 & S=$!\n{command}\nR=$?\nkill $S\nexit $R");
    in_user_scope("no", &["sh", "-c", &script])
}

/// `mur run` of the capsule with a task, as a terminal runs it.
const RUN: &str = "\"$MUR\" run --manifest \"$MANIFEST\" --task \"do the thing\"";

/// What [`watch`] saw while a launch ran.
struct Watched {
    /// The `mur` process's pid.
    pid: u32,
    /// Every distinct `0::` path of the `mur` process seen, in order.
    cgroups: Vec<String>,
    /// The `murmur-*` units the user manager listed while it ran.
    units: BTreeSet<String>,
    /// Every `murmur-*-p` directory seen under the unit's cgroup.
    launch_cgroups: BTreeSet<String>,
    /// Every directory seen below `<unit>/murmur-<pid>-p`.
    session_cgroups: BTreeSet<String>,
}

impl Watched {
    fn last_cgroup(&self) -> &str {
        self.cgroups.last().map(String::as_str).unwrap_or_default()
    }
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

/// The `murmur-*` units the user manager lists.
fn murmur_units() -> BTreeSet<String> {
    Command::new("systemctl")
        .args([
            "--user",
            "list-units",
            "--all",
            "--plain",
            "--no-legend",
            "murmur-*",
        ])
        .output()
        .map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(|line| line.split_whitespace().next())
                .filter(|unit| unit.starts_with("murmur-"))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The pid of the `mur` process below `root`: `root` itself once it has exec'd `mur`, else its
/// first descendant whose command line runs the binary.
fn mur_pid_below(root: u32) -> Option<u32> {
    let mur = mur_path();
    let runs_mur = |pid: u32| {
        fs::read(format!("/proc/{pid}/cmdline"))
            .ok()
            .and_then(|cmdline| {
                cmdline
                    .split(|byte| *byte == 0)
                    .next()
                    .map(|first| Path::new(&*String::from_utf8_lossy(first)) == mur)
            })
            .unwrap_or(false)
    };
    let mut pending = vec![root];
    while let Some(pid) = pending.pop() {
        if runs_mur(pid) {
            return Some(pid);
        }
        let children =
            fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap_or_default();
        pending.extend(
            children
                .split_whitespace()
                .filter_map(|child| child.parse::<u32>().ok()),
        );
    }
    None
}

/// Spawns `command` with its output in files and polls the `mur` below it, the user manager's
/// units and `unit`'s cgroups every 20 ms until it exits.
fn watch(mut command: Command, unit: Option<&OperatorUnit>) -> (Watched, Output) {
    let folder = TempDir::new().unwrap();
    let stdout = folder.path().join("stdout");
    let stderr = folder.path().join("stderr");
    let before = murmur_units();
    let mut child = command
        .stdout(fs::File::create(&stdout).unwrap())
        .stderr(fs::File::create(&stderr).unwrap())
        .spawn()
        .expect("spawn");
    let mut watched = Watched {
        pid: 0,
        cgroups: Vec::new(),
        units: BTreeSet::new(),
        launch_cgroups: BTreeSet::new(),
        session_cgroups: BTreeSet::new(),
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
        if watched.pid == 0 {
            watched.pid = mur_pid_below(child.id()).unwrap_or(0);
        }
        if watched.pid != 0 {
            let cgroup = cgroup_of(watched.pid);
            if !cgroup.is_empty() && watched.cgroups.last() != Some(&cgroup) {
                watched.cgroups.push(cgroup);
            }
        }
        watched
            .units
            .extend(murmur_units().difference(&before).cloned());
        if let Some(unit) = unit {
            watched.launch_cgroups.extend(unit.launch_cgroups());
            if watched.pid != 0 {
                let own = Path::new(&unit.cgroup).join(format!("murmur-{}-p", watched.pid));
                if let Ok(entries) = fs::read_dir(&own) {
                    watched.session_cgroups.extend(
                        entries
                            .flatten()
                            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                            .filter_map(|entry| entry.file_name().to_str().map(str::to_string)),
                    );
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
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

fn assert_ok(output: &Output) {
    assert!(output.status.success(), "{}", all(output));
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("status:  ok"),
        "{}",
        all(output)
    );
}

/// The `cgroup.user_scope` launch warning lines in `stderr`.
fn user_scope_warnings(stderr: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(stderr)
        .lines()
        .filter(|line| line.contains("cgroup.user_scope"))
        .map(str::to_string)
        .collect()
}

/// The name of this test process's operator unit with `suffix`.
fn unit_name(suffix: &str) -> String {
    format!("mur-test-us-{}{suffix}.scope", std::process::id())
}

/// The `murmur-*-p` directories directly under the unit's cgroup after the run.
fn leftovers(unit: &OperatorUnit) -> Vec<String> {
    unit.launch_cgroups()
}

/// One launch with `cgroup.user_scope` naming a running delegated unit is attached to its
/// `launches` leaf and builds under `<unit>/murmur-<pid>-p`, with no unit of its own, no warning,
/// and the leaf still there afterwards.
#[test]
fn a_launch_is_attached_to_the_configured_user_scope() {
    let test = "a_launch_is_attached_to_the_configured_user_scope";
    if skip(test) {
        return;
    }
    let unit = OperatorUnit::start(&unit_name(""), "yes");
    let capsule = Capsule::new(3, Some(&unit.name));
    let (watched, output) = watch(capsule.prepared(in_terminal_scope(RUN)), Some(&unit));
    assert_ok(&output);
    let pid = watched.pid;
    assert_ne!(pid, 0, "{}", all(&output));
    assert!(
        watched
            .last_cgroup()
            .ends_with(&format!("/{}/launches", unit.name)),
        "{:?}\n{}",
        watched.cgroups,
        all(&output)
    );
    assert!(
        watched.launch_cgroups.contains(&format!("murmur-{pid}-p")),
        "{:?}",
        watched.launch_cgroups
    );
    assert!(
        watched
            .session_cgroups
            .iter()
            .any(|name| name.starts_with("murmur-ses_")),
        "no session cgroup under murmur-{pid}-p: {:?}",
        watched.session_cgroups
    );
    assert!(
        !watched
            .units
            .iter()
            .any(|name| name.starts_with(&format!("murmur-{pid}-"))),
        "{:?}",
        watched.units
    );
    assert!(
        user_scope_warnings(&output.stderr).is_empty(),
        "{}",
        all(&output)
    );
    assert!(Path::new(&unit.leaf()).is_dir(), "the leaf was removed");
    assert!(Path::new(&unit.cgroup).join("holder").is_dir());
    assert_eq!(leftovers(&unit), Vec::<String>::new());
}

/// Twelve launches at once from one terminal, each run every 20 ms: every one is seen in the leaf
/// with its own `murmur-<pid>-p`, none gets a unit of its own, and the leaf alone is left.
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
    find "$UNIT_CGROUP" -maxdepth 1 -name 'murmur-*-p' | sed 's/^/dir /'
    systemctl --user list-units --all --plain --no-legend 'murmur-*' | sed 's/^/unit /'
    sleep 0.02
  done > "$OUT/snap.txt"
) & SNAP=$!
for i in 1 2 3 4 5 6 7 8 9 10 11 12; do wait "$(cat "$OUT/$i.pid")"; echo $? > "$OUT/$i.code"; done
touch "$OUT/stop"; wait $SNAP
"#;

#[test]
fn twelve_launches_are_attached_to_one_leaf() {
    let test = "twelve_launches_are_attached_to_one_leaf";
    if skip(test) {
        return;
    }
    let unit = OperatorUnit::start(&unit_name(""), "yes");
    let capsule = Capsule::new(2, Some(&unit.name));
    let out = TempDir::new().unwrap();
    let output = capsule
        .prepared(in_terminal_scope(TWELVE))
        .env("OUT", out.path())
        .env("UNIT_CGROUP", &unit.cgroup)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", all(&output));
    let read = |name: &str| fs::read_to_string(out.path().join(name)).unwrap_or_default();
    let snapshots = read("snap.txt");
    let leaf = format!("/{}/launches", unit.name);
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
        assert!(
            read(&format!("{i}.out")).contains("status:  ok"),
            "launch {i}: {}",
            read(&format!("{i}.out"))
        );
        assert!(
            user_scope_warnings(read(&format!("{i}.err")).as_bytes()).is_empty(),
            "launch {i}: {}",
            read(&format!("{i}.err"))
        );
        assert!(
            snapshots
                .lines()
                .any(|line| line.starts_with(&format!("{pid} ")) && line.ends_with(&leaf)),
            "launch {i} (pid {pid}) was never seen in {leaf}:\n{snapshots}"
        );
        let own = format!("dir {}/murmur-{pid}-p", unit.cgroup);
        assert!(
            snapshots.lines().any(|line| line == own),
            "launch {i} (pid {pid}) never had its murmur-{pid}-p:\n{snapshots}"
        );
        assert!(
            !snapshots
                .lines()
                .any(|line| line.starts_with(&format!("unit murmur-{pid}-"))),
            "a unit was started for launch {i} (pid {pid}):\n{snapshots}"
        );
    }
    assert_eq!(pids.len(), 12);
    assert!(Path::new(&unit.leaf()).is_dir(), "the leaf was removed");
    assert_eq!(leftovers(&unit), Vec::<String>::new());
}

/// A launch whose configured unit cannot be used: one warning line naming why, the launch on the
/// plain path in its own transient scope, and nothing printed by a launch that inherits
/// `MURMUR_HOST_WARNINGS_REPORTED=1`.
fn falls_back(test: &str, unit: &str, reason: &str) {
    let capsule = Capsule::new(1, Some(unit));
    let (watched, output) = watch(capsule.prepared(in_terminal_scope(RUN)), None);
    assert_ok(&output);
    let pid = watched.pid;
    let lines = user_scope_warnings(&output.stderr);
    assert_eq!(lines.len(), 1, "{test}: {}", all(&output));
    let line = &lines[0];
    let lead = format!(
        "[capsule-runtime] warning: cgroup.user_scope names {unit}, but this launch is not \
         attached to it ("
    );
    assert!(line.starts_with(&lead), "{test}: {line}");
    assert!(line.ends_with(WARNING_URL), "{test}: {line}");
    assert!(
        line.contains(&format!(
            "({reason}), so it asks the systemd user manager for a scope of \
                                its own \u{2014} see "
        )),
        "{test}: {line}"
    );
    assert!(
        watched
            .last_cgroup()
            .ends_with(&format!("/murmur-{pid}-0.scope/murmur-supervisor")),
        "{test}: {:?}",
        watched.cgroups
    );

    let mut quiet_run = capsule.prepared(in_terminal_scope(RUN));
    quiet_run.env("MURMUR_HOST_WARNINGS_REPORTED", "1");
    let (_, quiet) = watch(quiet_run, None);
    assert_ok(&quiet);
    assert!(
        user_scope_warnings(&quiet.stderr).is_empty(),
        "{test}: {}",
        all(&quiet)
    );
}

#[test]
fn a_unit_that_cannot_be_used_falls_back_to_the_plain_path() {
    let test = "a_unit_that_cannot_be_used_falls_back_to_the_plain_path";
    if skip(test) {
        return;
    }
    let undelegated = OperatorUnit::start(&unit_name("-no"), "no");
    falls_back(
        test,
        &undelegated.name,
        &format!("unit {} does not have Delegate=yes", undelegated.name),
    );
    let absent = format!("mur-test-absent-{}.scope", std::process::id());
    falls_back(
        test,
        &absent,
        &format!("no unit {absent} is loaded in the systemd user manager"),
    );
    let murmur = format!("murmur-test-{}.scope", std::process::id());
    falls_back(
        test,
        &murmur,
        &format!(
            "cgroup.user_scope {murmur} starts with murmur-, the prefix of the cgroups mur \
             creates and removes itself"
        ),
    );
}

/// With no `cgroup:` key a launch takes the plain path exactly as before: its own transient scope,
/// and no `cgroup.user_scope` line.
#[test]
fn with_the_setting_off_nothing_changes() {
    let test = "with_the_setting_off_nothing_changes";
    if skip(test) {
        return;
    }
    let capsule = Capsule::new(1, None);
    let (watched, output) = watch(capsule.prepared(in_terminal_scope(RUN)), None);
    assert_ok(&output);
    assert!(
        user_scope_warnings(&output.stderr).is_empty(),
        "{}",
        all(&output)
    );
    assert!(
        watched.last_cgroup().ends_with(&format!(
            "/murmur-{}-0.scope/murmur-supervisor",
            watched.pid
        )),
        "{:?}",
        watched.cgroups
    );
}

/// `mur doctor --json` run as a terminal runs it: its document and text.
fn doctor(capsule: &Capsule) -> (serde_json::Value, String) {
    let output = capsule
        .prepared(in_terminal_scope("\"$MUR\" doctor --json"))
        .output()
        .unwrap();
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

/// The `W-RUN-020` findings of `document`.
fn unused_findings(document: &serde_json::Value) -> Vec<serde_json::Value> {
    document["findings"]
        .as_array()
        .map(|findings| {
            findings
                .iter()
                .filter(|finding| finding["code"] == "W-RUN-020")
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// The `.scope` setup doctor prints for `unit`.
fn scope_setup(unit: &str) -> String {
    format!(
        "systemd-run --user --scope --unit={unit} -p Delegate=yes -p TasksMax=infinity sh -c \
         'C=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); mkdir -p \"$C/holder\" \
         \"$C/launches\" && echo $$ > \"$C/holder/cgroup.procs\" && echo \"{}\" > \
         \"$C/cgroup.subtree_control\" && exec sleep infinity' > /dev/null 2>&1 &",
        enable_line()
    )
}

#[test]
fn doctor_reports_a_used_user_scope() {
    let test = "doctor_reports_a_used_user_scope";
    if skip(test) {
        return;
    }
    let unit = OperatorUnit::start(&unit_name(""), "yes");
    let capsule = Capsule::new(1, Some(&unit.name));
    let (document, text) = doctor(&capsule);
    let host = &document["cgroup_host"];
    assert_eq!(host["scope_source"], "user-scope", "{host}");
    assert_eq!(host["ready"], true, "{host}");
    assert_eq!(host["burst_route"], "user-scope", "{host}");
    let scope = &host["user_scope"];
    let remove = format!("systemctl --user stop {}", unit.name);
    assert_eq!(scope["unit"], unit.name.as_str(), "{scope}");
    assert_eq!(scope["cgroup"], unit.cgroup.as_str(), "{scope}");
    assert_eq!(scope["leaf"], unit.leaf().as_str(), "{scope}");
    assert_eq!(scope["adopts"], true, "{scope}");
    assert_eq!(scope["reason"], serde_json::Value::Null, "{scope}");
    assert_eq!(scope["setup"], serde_json::Value::Null, "{scope}");
    assert_eq!(scope["remove"], remove.as_str(), "{scope}");
    assert_eq!(
        scope["systemd_answer"]["unit"],
        unit.name.as_str(),
        "{scope}"
    );
    assert_eq!(scope["systemd_answer"]["delegate"], true, "{scope}");
    assert_eq!(scope["systemd_answer"]["confirms"], true, "{scope}");
    assert_eq!(scope["systemd_answer"]["failed"], serde_json::Value::Null);
    let block = cgroup_scope_block(&text);
    assert!(
        block.contains(&format!(
            " \u{2014} a launch is attached to the persistent user scope {} ({})\n",
            unit.name,
            unit.leaf()
        )),
        "{block}"
    );
    assert!(
        block.contains(&format!(
            "\n  user scope: {name} is used \u{2014} a launch is attached to {} (the systemd user \
             manager confirms {name} has Delegate=yes)\n      remove it with: {remove}\n  bursts: \
             suited \u{2014} every launch is attached to {name} by one request to the systemd \
             user manager, with no scope of its own\n",
            unit.leaf(),
            name = unit.name
        )),
        "{block}"
    );
    assert!(unused_findings(&document).is_empty(), "{document}");
    assert!(!text.contains("W-RUN-020"), "{text}");
    assert!(Path::new(&unit.leaf()).is_dir());
}

/// Doctor for a unit that is not used: the reason, the setup and removal, and `W-RUN-020`.
fn assert_not_used(test: &str, document: &serde_json::Value, text: &str, unit: &str, reason: &str) {
    let host = &document["cgroup_host"];
    assert_eq!(host["scope_source"], "user-manager", "{test}: {host}");
    let scope = &host["user_scope"];
    let remove = format!("systemctl --user stop {unit}");
    assert_eq!(scope["unit"], unit, "{test}: {scope}");
    assert_eq!(scope["adopts"], false, "{test}: {scope}");
    assert_eq!(scope["reason"], reason, "{test}: {scope}");
    assert_eq!(
        scope["setup"],
        scope_setup(unit).as_str(),
        "{test}: {scope}"
    );
    assert_eq!(scope["remove"], remove.as_str(), "{test}: {scope}");
    let block = cgroup_scope_block(text);
    assert!(
        block.contains(&format!(
            "\n  user scope: {unit} is not used \u{2014} {reason}; a launch asks the systemd user \
             manager for a scope of its own\n      install it once with:\n          {}\n      \
             remove it with: {remove}\n  bursts: ",
            scope_setup(unit)
        )),
        "{test}: {block}"
    );
    let findings = unused_findings(document);
    assert_eq!(findings.len(), 1, "{test}: {document}");
    let message = format!(
        "cgroup.user_scope names {unit}, but a launch here is not attached to it: {reason}"
    );
    assert_eq!(
        findings[0]["message"],
        message.as_str(),
        "{test}: {document}"
    );
    assert_eq!(findings[0]["severity"], "warning", "{test}");
    assert_eq!(findings[0]["block"], "cgroup-scope", "{test}");
    assert_eq!(
        findings[0]["fix"],
        "install it once as mur doctor prints, or remove cgroup.user_scope \u{2014} see \
         https://docs.murmur.nexus/reference/diagnostics/#w-run-020",
        "{test}"
    );
    assert!(
        text.lines()
            .any(|line| line == format!("[mur doctor] warning[W-RUN-020]: {message}")),
        "{test}: {text}"
    );
    assert_eq!(document["verdict"], "ready", "{test}: {document}");
}

#[test]
fn doctor_reports_an_absent_user_scope() {
    let test = "doctor_reports_an_absent_user_scope";
    if skip(test) {
        return;
    }
    let absent = format!("mur-test-absent-{}.scope", std::process::id());
    let capsule = Capsule::new(1, Some(&absent));
    let (document, text) = doctor(&capsule);
    assert_not_used(
        test,
        &document,
        &text,
        &absent,
        &format!("no unit {absent} is loaded in the systemd user manager"),
    );
    let scope = &document["cgroup_host"]["user_scope"];
    assert_eq!(scope["cgroup"], serde_json::Value::Null, "{scope}");
    assert_eq!(scope["leaf"], serde_json::Value::Null, "{scope}");
    assert_eq!(scope["systemd_answer"]["confirms"], false, "{scope}");
}

#[test]
fn doctor_reports_a_failing_user_scope() {
    let test = "doctor_reports_a_failing_user_scope";
    if skip(test) {
        return;
    }
    let unit = OperatorUnit::start(&unit_name("-no"), "no");
    let capsule = Capsule::new(1, Some(&unit.name));
    let (document, text) = doctor(&capsule);
    assert_not_used(
        test,
        &document,
        &text,
        &unit.name,
        &format!("unit {} does not have Delegate=yes", unit.name),
    );
    let scope = &document["cgroup_host"]["user_scope"];
    assert_eq!(scope["cgroup"], unit.cgroup.as_str(), "{scope}");
    assert_eq!(scope["systemd_answer"]["delegate"], false, "{scope}");
}

#[test]
fn doctor_reports_no_user_scope_when_not_configured() {
    let test = "doctor_reports_no_user_scope_when_not_configured";
    if skip(test) {
        return;
    }
    let capsule = Capsule::new(1, None);
    let (document, text) = doctor(&capsule);
    let host = &document["cgroup_host"];
    if host["scope_source"] != "user-manager" {
        eprintln!("[SKIP-HOST] {test}: this host has no user-manager path: {host}");
        return;
    }
    assert_eq!(
        host["user_scope"],
        serde_json::json!({
            "unit": null,
            "cgroup": null,
            "leaf": null,
            "adopts": false,
            "reason": null,
            "systemd_answer": null,
            "setup": null,
            "remove": null,
        }),
        "{host}"
    );
    assert!(
        cgroup_scope_block(&text).contains(
            "\n  user scope: not configured \u{2014} set cgroup.user_scope in \
             ~/.murmur/config.yaml to a unit installed once, and every launch is attached to it \
             instead of asking for a scope of its own \u{2014} see \
             https://docs.murmur.nexus/reference/resource-limits/#persistent-user-scope\n  \
             bursts: slower"
        ),
        "{text}"
    );
    assert!(unused_findings(&document).is_empty(), "{document}");
}
