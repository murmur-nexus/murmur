//! A launch inside a delegated parent cgroup takes that parent instead of asking systemd for a
//! scope, driven through the real binary.
//!
//! The construction gives an unprivileged user a delegated parent with no session bus: a transient
//! `systemd-run --user --scope -p Delegate=yes` scope, entered through a user, mount and cgroup
//! namespace (`unshare -Urm -C`) so the scope is the root of the visible hierarchy, with a tmpfs
//! over `/sys/fs` and a fresh cgroup2 mount at `/sys/fs/cgroup`. The wrapper shell moves itself
//! into `/sys/fs/cgroup/launcher` and (unless a test leaves them off) enables `memory pids cpu`
//! for the root's children, and the session bus is hidden from everything inside. Each test runs
//! one shell script there, which starts `mur` and writes what it saw to files in an output folder.
//! One test adds a pid namespace with its own `/proc` ([`Construction::WithPids`]), so its script
//! can hand a new launch the pid of one it killed. A host where the construction cannot be built
//! prints `[SKIP-HOST]` and the case returns.

use crate::common;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

const DRIVER: &str = "local/fixture-process-driver";
const DRIVER_VERSION: &str = "0.1.0";

/// The controllers the construction enables for the parent's children by default.
const ENABLE_CPU_MEMORY_PIDS: &str = "+memory +pids +cpu";

/// The default and `io`: what a systemd user scope delegates when its user manager has `io`.
const ENABLE_WITH_IO: &str = "+memory +pids +cpu +io";

/// Writes `$ENABLE`, when set, to the construction root's `cgroup.subtree_control`, retrying for a
/// few seconds. The kernel can refuse the write while a child of this shell that ran in the root,
/// though already reaped, is still counted there.
macro_rules! enable_controllers {
    () => {
        "{ [ -z \"$ENABLE\" ] || { n=0; \
         until echo \"$ENABLE\" 2>/dev/null > /sys/fs/cgroup/cgroup.subtree_control; do \
         [ $n -lt 500 ] || { echo 'cgroup.subtree_control write refused' >&2; exit 1; }; \
         n=$((n+1)); sleep 0.01; done; }; }"
    };
}

/// The setup the construction's `sh -c` runs before it `exec`s the test's script: a cgroup2 mount
/// of the namespace's own root, the wrapper moved into `launcher`, then `$ENABLE` written to the
/// root's `cgroup.subtree_control` when set.
const SETUP: &str = concat!(
    "mount -t tmpfs tmpfs /sys/fs && mkdir /sys/fs/cgroup && \
     mount -t cgroup2 cgroup2 /sys/fs/cgroup && mkdir /sys/fs/cgroup/launcher && \
     echo $$ > /sys/fs/cgroup/launcher/cgroup.procs && \
     ",
    enable_controllers!(),
    " && exec \"$0\" \"$@\""
);

/// [`Construction::WithPids`]'s first setup: the cgroup2 mount as in [`SETUP`], then the wrapper
/// moved into `outer`, so that the `unshare` it becomes, which stays behind as the pid namespace's
/// parent, leaves the root free of processes; then that `unshare` enters a pid namespace with its
/// own `/proc` and runs [`SETUP_IN_PIDS`] as its pid 1.
const SETUP_WITH_PIDS: &str = "mount -t tmpfs tmpfs /sys/fs && mkdir /sys/fs/cgroup && \
     mount -t cgroup2 cgroup2 /sys/fs/cgroup && mkdir /sys/fs/cgroup/outer && \
     echo $$ > /sys/fs/cgroup/outer/cgroup.procs && \
     exec unshare -p -f --mount-proc sh -c \"$SETUP_IN_PIDS\" \"$0\" \"$@\"";

/// [`SETUP`] past the mount, run as pid 1 of [`Construction::WithPids`]'s pid namespace.
const SETUP_IN_PIDS: &str = concat!(
    "mkdir /sys/fs/cgroup/launcher && \
     echo $$ > /sys/fs/cgroup/launcher/cgroup.procs && \
     ",
    enable_controllers!(),
    " && exec \"$0\" \"$@\""
);

fn mur_path() -> PathBuf {
    assert_cmd::cargo::cargo_bin("mur")
}

/// Which construction a script runs in.
#[derive(Debug, Clone, Copy)]
enum Construction {
    /// User (root mapped to this uid), mount and cgroup namespaces, set up by [`SETUP`].
    Plain,
    /// [`Construction::Plain`], then a pid namespace with its own `/proc`, set up by
    /// [`SETUP_WITH_PIDS`]: the script's shell is pid 1, sees only the construction's processes,
    /// and can choose the next pid through `/proc/sys/kernel/ns_last_pid`. Its parent sits in
    /// `/sys/fs/cgroup/outer` beside `launcher`.
    WithPids,
}

/// `sh -c script` inside `construction`, with `enable` written to the parent's
/// `cgroup.subtree_control` (nothing when empty), `HOME`, `$MUR` and `vars` set, and the session
/// bus hidden from everything inside: `systemd-run` itself still needs it to reach the user
/// manager, so it is removed only past that point.
fn in_construction(
    construction: Construction,
    enable: &str,
    home: &Path,
    cwd: &Path,
    script: &str,
    vars: &[(&str, &str)],
) -> Command {
    let mut command = Command::new("systemd-run");
    command
        .args([
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            "-p",
            "Delegate=yes",
            "--",
            "env",
            "-u",
            "DBUS_SESSION_BUS_ADDRESS",
            "XDG_RUNTIME_DIR=/nonexistent-for-this-test",
            "unshare",
            "-Urm",
            "-C",
            "sh",
            "-c",
            match construction {
                Construction::Plain => SETUP,
                Construction::WithPids => SETUP_WITH_PIDS,
            },
            "sh",
            "-c",
            script,
        ])
        .env("SETUP_IN_PIDS", SETUP_IN_PIDS)
        .env("ENABLE", enable)
        .env("HOME", home)
        .env("MUR", mur_path())
        .current_dir(cwd);
    for (name, value) in vars {
        command.env(name, value);
    }
    command
}

/// `None` when `construction` works here — inside it this process's cgroup is `/launcher`, its
/// parent enables the controllers and no session bus is reachable — else why it does not.
fn construction_unavailable(construction: Construction) -> Option<String> {
    if !cfg!(target_os = "linux") {
        return Some("cgroups are Linux-only".to_string());
    }
    let script = "sed -n 's/^0:://p' /proc/self/cgroup; cat /sys/fs/cgroup/cgroup.subtree_control";
    let output = in_construction(
        construction,
        ENABLE_CPU_MEMORY_PIDS,
        Path::new("/"),
        Path::new("/"),
        script,
        &[],
    )
    .output();
    match output {
        Err(error) => Some(format!("systemd-run or unshare could not be run: {error}")),
        Ok(output) => {
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            let mut lines = text.lines();
            let cgroup = lines.next().unwrap_or_default();
            let enabled: BTreeSet<&str> = lines.next().unwrap_or_default().split(' ').collect();
            if output.status.success()
                && cgroup == "/launcher"
                && ["memory", "pids", "cpu"]
                    .iter()
                    .all(|controller| enabled.contains(controller))
            {
                None
            } else {
                Some(format!(
                    "the delegated parent construction did not come up ({}): {}{}",
                    output.status,
                    text.trim(),
                    String::from_utf8_lossy(&output.stderr).trim()
                ))
            }
        }
    }
}

fn skip(test: &str) -> bool {
    skip_in(Construction::Plain, test)
}

/// [`skip`] for `construction`.
fn skip_in(construction: Construction, test: &str) -> bool {
    if let Some(why) = construction_unavailable(construction) {
        eprintln!("[SKIP-HOST] {test}: {why}");
        return true;
    }
    capsule_runtime::skip_without_egress_namespace(test)
}

/// A process-transport capsule whose fake harness holds its turn open for `hold_secs` seconds,
/// with `resources` (YAML lines under `capabilities.resources:`, may be empty). Its fixture
/// process driver runs in a guest worker and its harness in the session cgroup, so a launch needs
/// a cgroup scope.
struct Capsule {
    home: TempDir,
    project: TempDir,
    _artifacts: TempDir,
    manifest: PathBuf,
    /// The file whose creation ends the hold early, for a capsule built with
    /// [`Capsule::held_until_released`].
    release: PathBuf,
}

impl Capsule {
    fn new(hold_secs: u32, resources: &str) -> Self {
        Self::build(hold_secs, resources, false)
    }

    /// [`Capsule::new`] with no resources, whose turn is held for at most `max_hold_secs` and ends
    /// as soon as a script creates [`Capsule::release`].
    fn held_until_released(max_hold_secs: u32) -> Self {
        Self::build(max_hold_secs, "", true)
    }

    fn build(hold_secs: u32, resources: &str, released: bool) -> Self {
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
        let release = project.path().join("release");
        let release_export = if released {
            format!("export FIXTURE_HARNESS_RELEASE={}\n", release.display())
        } else {
            String::new()
        };
        let harness = common::write_fake_harness(
            &project.path().join("harness.sh"),
            &format!(
                "export FIXTURE_HARNESS_PROFILE=held\nexport \
                 FIXTURE_HARNESS_HOLD_SECS={hold_secs}\n{release_export}"
            ),
        );
        let resources = if resources.is_empty() {
            String::new()
        } else {
            format!("  resources:\n{resources}")
        };
        let manifest = project.path().join("murmur.yaml");
        fs::write(
            &manifest,
            format!(
                "name: delegated-parent\nversion: 0.1.0\nartifacts:\n  - name: {DRIVER}\n    \
                 version: {DRIVER_VERSION}\n    runtime: driver\ncapabilities:\n  containment: \
                 scoped\n  env:\n    allow: [HOME, PATH, FIXTURE_HARNESS_PROFILE]\n{resources}\
                 inference:\n  transport: process\n  driver:\n    artifact: {DRIVER}\n  \
                 command: {}\n",
                harness.display()
            ),
        )
        .unwrap();
        Self {
            home,
            project,
            _artifacts: artifacts,
            manifest,
            release,
        }
    }

    /// Runs `script` in the construction with `$MANIFEST` this capsule's manifest and `$OUT` a
    /// fresh output folder, which is returned once the script has finished.
    fn in_parent(&self, enable: &str, script: &str) -> Out {
        self.in_construction(Construction::Plain, enable, script)
    }

    /// [`Capsule::in_parent`] in `construction`.
    fn in_construction(&self, construction: Construction, enable: &str, script: &str) -> Out {
        let out = TempDir::new().unwrap();
        let output = in_construction(
            construction,
            enable,
            self.home.path(),
            self.project.path(),
            script,
            &[
                ("MANIFEST", self.manifest.to_str().unwrap()),
                ("OUT", out.path().to_str().unwrap()),
            ],
        )
        .output()
        .unwrap();
        assert!(
            output.status.success(),
            "the construction's script failed ({}):\n{}{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Out(out)
    }

    /// Whether any session wrote a trace under this capsule's `HOME`.
    fn any_trace(&self) -> bool {
        fn walk(path: &Path) -> bool {
            fs::read_dir(path).is_ok_and(|entries| {
                entries.flatten().any(|entry| {
                    let path = entry.path();
                    if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                        walk(&path)
                    } else {
                        path.file_name().is_some_and(|name| name == "trace.jsonl")
                    }
                })
            })
        }
        walk(&self.home.path().join(".murmur"))
    }
}

/// The output folder of one script.
struct Out(TempDir);

impl Out {
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.path().join(name)).unwrap_or_default()
    }

    /// What launch `name` printed: `<name>.out`, `<name>.err` and the exit code in
    /// `<name>.code`.
    fn launch(&self, name: &str) -> Launch {
        Launch {
            code: self.read(&format!("{name}.code")).trim().parse().ok(),
            pid: self
                .read(&format!("{name}.pid"))
                .trim()
                .parse()
                .unwrap_or(0),
            stdout: self.read(&format!("{name}.out")),
            stderr: self.read(&format!("{name}.err")),
        }
    }
}

struct Launch {
    code: Option<i32>,
    pid: u32,
    stdout: String,
    stderr: String,
}

impl Launch {
    fn all(&self) -> String {
        format!(
            "--- pid {} exit {:?} ---\n--- stdout ---\n{}\n--- stderr ---\n{}",
            self.pid, self.code, self.stdout, self.stderr
        )
    }
}

/// Shell functions every script uses: `launch NAME` starts `mur run` of `$MANIFEST` in the
/// background with its pid in `$OUT/NAME.pid`; `finish NAME` waits for it and writes its exit
/// code; `snapshots` appends, every 50 ms until `$OUT/stop` exists, every `murmur-*` cgroup under
/// the root, its children and every child of `launcher` with its `populated` value, then
/// `mur <pid> <cgroup>` for every launch still running, to `$OUT/snap.txt`; `doctor`
/// runs `mur doctor --json` in the manifest's folder, its document in `$OUT/doctor.json`, its text
/// in `$OUT/doctor.err` and its exit code in `$OUT/doctor.code`; `launcher_left` writes, a second
/// after the launches, every process left in `launcher` but the script's shell tools to
/// `$OUT/launcher-left.txt`.
const FUNCTIONS: &str = r#"
launch() { "$MUR" run --manifest "$MANIFEST" --task "do the thing" > "$OUT/$1.out" 2> "$OUT/$1.err" & echo $! > "$OUT/$1.pid"; }
finish() { wait "$(cat "$OUT/$1.pid")"; echo $? > "$OUT/$1.code"; }
snapshots() {
  while [ ! -e "$OUT/stop" ]; do
    for d in /sys/fs/cgroup/murmur-* /sys/fs/cgroup/murmur-*/* /sys/fs/cgroup/launcher/*; do
      [ -d "$d" ] && echo "$d $(grep populated "$d/cgroup.events")"
    done
    for f in "$OUT"/*.pid; do
      [ -e "$f" ] && p=$(cat "$f") && c=$(sed -n 's/^0:://p' "/proc/$p/cgroup" 2>/dev/null) && [ -n "$c" ] && echo "mur $p $c"
    done
    echo ---
    sleep 0.05
  done >> "$OUT/snap.txt"
}
leftovers() { find /sys/fs/cgroup -name 'murmur-*' > "$OUT/leftover.txt"; }
launcher_left() {
  sleep 1
  for p in $(cat /sys/fs/cgroup/launcher/cgroup.procs); do
    [ "$p" = "$$" ] && continue
    c=$(cat "/proc/$p/comm" 2>/dev/null) || continue
    case "$c" in sh|cat|grep|sed|tr|cut|find|ls|sleep) ;; *) echo "$p $c" ;; esac
  done > "$OUT/launcher-left.txt"
}
doctor() { (cd "$(dirname "$MANIFEST")" && "$MUR" doctor --json > "$OUT/doctor.json" 2> "$OUT/doctor.err"; echo $? > "$OUT/doctor.code"); }
"#;

/// Twelve launches at once, with snapshots of the cgroup tree while they run.
const TWELVE: &str = r#"
snapshots & SNAP=$!
for i in 1 2 3 4 5 6 7 8 9 10 11 12; do launch $i; done
for i in 1 2 3 4 5 6 7 8 9 10 11 12; do finish $i; done
touch "$OUT/stop"; wait $SNAP
leftovers
launcher_left
"#;

fn script(body: &str) -> String {
    format!("{FUNCTIONS}{body}")
}

/// The `murmur-<pid>-p` directories directly under the root that `snap.txt` saw, by pid.
fn adopted_pids(snapshots: &str) -> BTreeSet<u32> {
    snapshots
        .lines()
        .filter_map(|line| line.strip_prefix("/sys/fs/cgroup/murmur-"))
        .filter_map(|rest| rest.split(['/', ' ']).next())
        .filter_map(|name| name.strip_suffix("-p"))
        .filter_map(|pid| pid.parse().ok())
        .collect()
}

/// The cgroup of every `mur <pid> <cgroup>` line `snap.txt` saw, by pid.
fn launch_cgroups(snapshots: &str) -> std::collections::BTreeMap<u32, BTreeSet<String>> {
    let mut seen = std::collections::BTreeMap::<u32, BTreeSet<String>>::new();
    for line in snapshots.lines() {
        let mut fields = line.split(' ');
        if fields.next() != Some("mur") {
            continue;
        }
        if let (Some(pid), Some(cgroup)) =
            (fields.next().and_then(|p| p.parse().ok()), fields.next())
        {
            seen.entry(pid).or_default().insert(cgroup.to_string());
        }
    }
    seen
}

/// Twelve concurrent launches with no session bus, inside a parent that enables the controllers,
/// each take the parent: every launch succeeds with its session cgroup in a `murmur-<pid>-p` of
/// its own, stays in the wrapper's `launcher` the whole run, no `murmur-supervisor` is created
/// anywhere, nothing but processes is added to `launcher`, and nothing is left once they have
/// exited.
#[test]
fn twelve_launches_adopt_the_parent_with_no_session_bus() {
    let test = "twelve_launches_adopt_the_parent_with_no_session_bus";
    if skip(test) {
        return;
    }
    let capsule = Capsule::new(1, "");
    let out = capsule.in_parent(ENABLE_CPU_MEMORY_PIDS, &script(TWELVE));

    let launches: Vec<Launch> = (1..=12).map(|i| out.launch(&i.to_string())).collect();
    for launch in &launches {
        assert_eq!(launch.code, Some(0), "{}", launch.all());
    }
    let pids: BTreeSet<u32> = launches.iter().map(|launch| launch.pid).collect();
    assert_eq!(pids.len(), 12, "{pids:?}");

    let snapshots = out.read("snap.txt");
    assert_eq!(
        adopted_pids(&snapshots),
        pids,
        "each launch, and nothing else, has a murmur-<pid>-p of its own:\n{snapshots}"
    );
    let laid_out = pids.iter().any(|pid| {
        let own = format!("/sys/fs/cgroup/murmur-{pid}-p/");
        snapshots.lines().any(|line| {
            line.starts_with(&format!("{own}murmur-ses_")) && line.ends_with("populated 1")
        })
    });
    assert!(
        laid_out,
        "no launch showed a populated session cgroup in its murmur-<pid>-p:\n{snapshots}"
    );
    assert!(
        !snapshots.contains("murmur-supervisor"),
        "a launch created a supervisor leaf:\n{snapshots}"
    );
    assert!(
        !snapshots.contains("/sys/fs/cgroup/launcher/"),
        "a launch built a cgroup in the wrapper's launcher:\n{snapshots}"
    );
    let cgroups = launch_cgroups(&snapshots);
    assert_eq!(
        cgroups.keys().copied().collect::<BTreeSet<_>>(),
        pids,
        "every launch was seen running:\n{snapshots}"
    );
    for (pid, seen) in &cgroups {
        assert_eq!(
            seen,
            &BTreeSet::from(["/launcher".to_string()]),
            "mur {pid} left the launcher's cgroup"
        );
    }
    assert_eq!(out.read("leftover.txt"), "", "left behind");
    assert_eq!(
        out.read("launcher-left.txt"),
        "",
        "processes left in launcher after every launch exited"
    );
}

/// With the controllers left disabled for the parent's children every launch declines the parent,
/// finds no session bus, and is refused with `E-RUN-012` naming the decline; none starts a
/// session or leaves a cgroup.
#[test]
fn twelve_launches_refuse_when_the_parent_enables_no_controllers() {
    let test = "twelve_launches_refuse_when_the_parent_enables_no_controllers";
    if skip(test) {
        return;
    }
    let capsule = Capsule::new(1, "");
    let out = capsule.in_parent("", &script(TWELVE));

    for i in 1..=12 {
        let launch = out.launch(&i.to_string());
        assert_ne!(launch.code, Some(0), "{}", launch.all());
        assert!(
            launch.stderr.contains("error[E-RUN-012]"),
            "{}",
            launch.all()
        );
        assert!(
            launch.stderr.contains(
                "no delegated parent was adopted: parent does not enable memory,pids,cpu"
            ),
            "{}",
            launch.all()
        );
        assert!(!launch.stdout.contains("session:"), "{}", launch.all());
    }
    assert!(
        !capsule.any_trace(),
        "a refused launch wrote a session trace"
    );
    let leftovers = out.read("leftover.txt");
    assert!(
        !leftovers.lines().any(|line| line.ends_with("-p")),
        "{leftovers}"
    );
}

/// A capsule that declares `cgroup_io_bytes_per_sec` needs `io` enabled on the parent: with only
/// `memory pids cpu` enabled it is refused naming the missing `io`, and the same capsule without
/// the declaration launches in a `murmur-<pid>-p`.
#[test]
fn a_declared_io_limit_needs_io_enabled_on_the_parent() {
    let test = "a_declared_io_limit_needs_io_enabled_on_the_parent";
    if skip(test) {
        return;
    }
    let declared = Capsule::new(1, "    cgroup_io_bytes_per_sec: 10485760\n");
    let out = declared.in_parent(
        ENABLE_CPU_MEMORY_PIDS,
        &script("launch io; finish io; leftovers\n"),
    );
    let refused = out.launch("io");
    assert_ne!(refused.code, Some(0), "{}", refused.all());
    assert!(
        refused.stderr.contains("error[E-RUN-012]"),
        "{}",
        refused.all()
    );
    assert!(
        refused
            .stderr
            .contains("no delegated parent was adopted: parent does not enable io"),
        "{}",
        refused.all()
    );

    let undeclared = Capsule::new(1, "");
    let out = undeclared.in_parent(
        ENABLE_CPU_MEMORY_PIDS,
        &script(
            "snapshots & SNAP=$!\nlaunch plain; finish plain\ntouch \"$OUT/stop\"; wait $SNAP\n\
             leftovers\n",
        ),
    );
    let launched = out.launch("plain");
    assert_eq!(launched.code, Some(0), "{}", launched.all());
    let snapshots = out.read("snap.txt");
    assert_eq!(
        adopted_pids(&snapshots),
        BTreeSet::from([launched.pid]),
        "{snapshots}"
    );
    assert_eq!(out.read("leftover.txt"), "", "left behind");
}

/// Shell functions the killed-launch scripts add: `await_session NAME` waits up to a minute for
/// launch `NAME`'s `murmur-<pid>-p` to hold a populated session cgroup; `kill_launch NAME` writes
/// every pid in its tree to `$OUT/NAME.tree`, kills the launch with `SIGKILL` and reaps it;
/// `alive NAME` appends every process of that tree but the launch that is still running and not a
/// zombie to `$OUT/alive.txt`; `events NAME` copies its `murmur-<pid>-p`'s `cgroup.events` to
/// `$OUT/NAME.events`.
const KILLED: &str = r#"
own() { echo "/sys/fs/cgroup/murmur-$(cat "$OUT/$1.pid")-p"; }
await_session() {
  n=0; until grep -qsx 'populated 1' "$(own "$1")"/murmur-ses_*/cgroup.events || [ $n -ge 1200 ]; do sleep 0.05; n=$((n+1)); done
}
kill_launch() {
  cat "$(own "$1")"/cgroup.procs "$(own "$1")"/*/cgroup.procs > "$OUT/$1.tree" 2>/dev/null
  kill -9 "$(cat "$OUT/$1.pid")"; wait "$(cat "$OUT/$1.pid")"
}
alive() {
  for p in $(cat "$OUT/$1.tree"); do
    [ "$p" = "$(cat "$OUT/$1.pid")" ] && continue
    s=$(cut -d' ' -f3 "/proc/$p/stat" 2>/dev/null) && [ "$s" != Z ] && echo "$1 $p $s" >> "$OUT/alive.txt"
  done
}
events() { cat "$(own "$1")/cgroup.events" > "$OUT/$1.events" 2>/dev/null; }
"#;

/// Whether launch `name`'s tree, written by `kill_launch`, held its capsule's processes and not
/// the launch itself: the capsule reached its cgroups before the launch was killed, and `mur`
/// stayed outside its own `murmur-<pid>-p`.
fn assert_reached_its_cgroups(out: &Out, name: &str) {
    let launch = out.launch(name);
    let tree = out.read(&format!("{name}.tree"));
    assert!(
        !tree.trim().is_empty(),
        "launch {name} never populated its cgroups: {tree:?}\n{}",
        launch.all()
    );
    assert!(
        !tree.lines().any(|pid| pid.trim() == launch.pid.to_string()),
        "mur was inside its own murmur-<pid>-p: {tree:?}"
    );
}

/// A launch killed with `SIGKILL` runs no exit hook: its processes die with it and its
/// `murmur-<pid>-p` stays, unpopulated. The next launch, with a fresh pid, creates its own name
/// without listing the parent and leaves the leftover alone; `mur doctor` names it, and
/// `mur cgroup sweep` removes it while another launch keeps running untouched.
#[test]
fn a_killed_launch_is_left_by_the_next_and_removed_by_mur_cgroup_sweep() {
    let test = "a_killed_launch_is_left_by_the_next_and_removed_by_mur_cgroup_sweep";
    if skip(test) {
        return;
    }
    // `live` runs from this capsule too: its hold ends once the script has looked at it.
    let held = Capsule::held_until_released(60);
    let next = Capsule::new(1, "");
    let body = format!(
        r#"{KILLED}
launch live; launch held
await_session live; await_session held
kill_launch held
sleep 3
alive held
H=$(own held)
[ -d "$H" ] && echo present > "$OUT/held.present"
events held
MANIFEST={next}; launch next; finish next
[ -d "$H" ] && echo present > "$OUT/held.after-next"
[ -d "$(own next)" ] && echo present > "$OUT/next.present"
doctor
"$MUR" cgroup sweep > "$OUT/sweep.out" 2> "$OUT/sweep.err"; echo $? > "$OUT/sweep.code"
[ -d "$H" ] && echo present > "$OUT/held.after-sweep"
[ -d "$(own live)" ] && echo present > "$OUT/live.after-sweep"
events live
: > '{release}'
finish live
leftovers
"#,
        next = next.manifest.display(),
        release = held.release.display()
    );
    let out = held.in_parent(ENABLE_CPU_MEMORY_PIDS, &script(&body));

    let killed = out.launch("held");
    assert_reached_its_cgroups(&out, "held");
    assert_eq!(
        out.read("alive.txt"),
        "",
        "descendants alive 3 s after SIGKILL"
    );
    assert_eq!(
        out.read("held.present").trim(),
        "present",
        "{}",
        killed.all()
    );
    assert!(
        out.read("held.events")
            .lines()
            .any(|line| line == "populated 0"),
        "{}",
        out.read("held.events")
    );

    let second = out.launch("next");
    assert_eq!(second.code, Some(0), "{}", second.all());
    assert_ne!(second.pid, killed.pid);
    assert_eq!(
        out.read("held.after-next").trim(),
        "present",
        "the next launch removed the leftover"
    );
    assert_eq!(out.read("next.present"), "", "{}", second.all());

    let leftover = format!("/sys/fs/cgroup/murmur-{}-p", killed.pid);
    let (_, document, text) = doctor_report(&out);
    assert_eq!(
        document["cgroup_host"]["delegated_parent"]["stale_cgroups"],
        serde_json::json!([leftover]),
        "{}",
        document["cgroup_host"]
    );
    let block = cgroup_scope_block(&text);
    assert!(
        block.contains(&format!(
            "\n  stale cgroups: 1 under /sys/fs/cgroup left by launches that are gone \
             (murmur-{}-p) \u{2014} mur cgroup sweep removes them\n",
            killed.pid
        )),
        "{block}"
    );

    let sweep = out.read("sweep.out");
    assert_eq!(
        out.read("sweep.code").trim(),
        "0",
        "{sweep}{}",
        out.read("sweep.err")
    );
    let lines: Vec<&str> = sweep.lines().collect();
    assert_eq!(lines.first(), Some(&"swept /sys/fs/cgroup"), "{sweep}");
    assert!(
        lines.contains(&format!("  removed  murmur-{}-p", killed.pid).as_str()),
        "{sweep}"
    );
    let summary = lines.last().copied().unwrap_or_default();
    let running: usize = summary
        .strip_prefix("removed 1, running ")
        .and_then(|rest| rest.strip_suffix(", left 0"))
        .and_then(|count| count.parse().ok())
        .unwrap_or_else(|| panic!("summary {summary:?}:\n{sweep}"));
    assert!(running >= 1, "{sweep}");
    assert_eq!(out.read("held.after-sweep"), "", "{sweep}");
    assert_eq!(out.read("live.after-sweep").trim(), "present", "{sweep}");
    assert!(
        out.read("live.events")
            .lines()
            .any(|line| line == "populated 1"),
        "the running launch's cgroup emptied: {}",
        out.read("live.events")
    );

    let live = out.launch("live");
    assert_eq!(live.code, Some(0), "{}", live.all());
    assert_eq!(out.read("leftover.txt"), "", "left behind");
}

/// In a pid namespace whose next pid the script chooses, a launch that gets the pid of a launch
/// killed earlier finds its own name already taken and sweeps the parent: the leftover of a second
/// killed launch goes with its own stale name, while the cgroup of a running launch and a
/// directory named for the live shell (pid 1) stay.
#[test]
fn a_killed_launchs_leftover_is_swept_when_its_pid_comes_back() {
    let test = "a_killed_launchs_leftover_is_swept_when_its_pid_comes_back";
    if skip_in(Construction::WithPids, test) {
        return;
    }
    // `live` runs from this capsule too: its hold ends once the script has looked at it.
    let held = Capsule::held_until_released(60);
    let next = Capsule::new(1, "");
    let body = format!(
        r#"{KILLED}
launch live; launch a; launch b
await_session live; await_session a; await_session b
kill_launch a; kill_launch b
sleep 3
alive a; alive b
mkdir "/sys/fs/cgroup/murmur-$$-p"; echo $$ > "$OUT/shell.pid"
A=$(cat "$OUT/a.pid")
MANIFEST={next}
if echo $((A - 1)) 2> "$OUT/ns_last_pid.err" > /proc/sys/kernel/ns_last_pid; then
  launch next
else
  echo failed >> "$OUT/ns_last_pid.err"
fi
finish next
[ -d "$(own a)" ] && echo present > "$OUT/a.after-next"
[ -d "$(own b)" ] && echo present > "$OUT/b.after-next"
[ -d "$(own live)" ] && echo present > "$OUT/live.after-next"
events live
[ -d "/sys/fs/cgroup/murmur-$$-p" ] && echo present > "$OUT/shell.after-next"
: > '{release}'
finish live
rmdir "/sys/fs/cgroup/murmur-$$-p"
leftovers
"#,
        next = next.manifest.display(),
        release = held.release.display()
    );
    let out = held.in_construction(
        Construction::WithPids,
        ENABLE_CPU_MEMORY_PIDS,
        &script(&body),
    );

    let written = out.read("ns_last_pid.err");
    assert!(
        !written.contains("failed"),
        "writing /proc/sys/kernel/ns_last_pid failed: {written}"
    );
    assert_reached_its_cgroups(&out, "a");
    assert_reached_its_cgroups(&out, "b");
    assert_eq!(
        out.read("alive.txt"),
        "",
        "descendants alive 3 s after SIGKILL"
    );
    let a = out.launch("a");
    let second = out.launch("next");
    assert_eq!(
        second.pid, a.pid,
        "pid reuse was not arranged: the next launch got pid {} instead of {}",
        second.pid, a.pid
    );
    assert_eq!(second.code, Some(0), "{}", second.all());
    assert_eq!(out.read("a.after-next"), "", "{}", second.all());
    assert_eq!(
        out.read("b.after-next"),
        "",
        "the sweep left the other killed launch's cgroup: {}",
        second.all()
    );
    assert_eq!(out.read("live.after-next").trim(), "present");
    assert!(
        out.read("live.events")
            .lines()
            .any(|line| line == "populated 1"),
        "the running launch's cgroup emptied: {}",
        out.read("live.events")
    );
    assert_eq!(
        out.read("shell.after-next").trim(),
        "present",
        "the sweep removed the directory named for the live shell (pid {})",
        out.read("shell.pid").trim()
    );
    let live = out.launch("live");
    assert_eq!(live.code, Some(0), "{}", live.all());
    assert_eq!(out.read("leftover.txt"), "", "left behind");
}

/// Kills the held launch with `SIGKILL` once `$READY` (a shell condition over `$own`, its
/// `murmur-<pid>-p`, polled with `$POLL` between tries) holds, after recording every pid in every
/// `cgroup.procs` of the visible tree but the script's own shell in `$OUT/tree.txt`. Three seconds
/// later it writes the recorded pids still alive and not zombies to `$OUT/alive.txt`, every
/// process left in `launcher` that is not one of the script's shell tools to
/// `$OUT/launcher-left.txt`, each capsule cgroup's `populated` line to `$OUT/capsule-events.txt`,
/// then runs `$NEXT` to the end, records whether the killed launch's `murmur-<pid>-p` is still
/// there in `$OUT/own-after-next.txt`, runs `mur cgroup sweep` and records the leftovers.
const KILL_WHEN_READY: &str = r#"
launch held; P=$(cat "$OUT/held.pid"); own=/sys/fs/cgroup/murmur-$P-p
session_populated() {
  for e in "$own"/murmur-ses_*/cgroup.events; do
    case "$e" in *-workers-*) continue ;; esac
    grep -qx 'populated 1' "$e" 2>/dev/null && return 0
  done
  return 1
}
until eval "$READY" || ! kill -0 "$P" 2>/dev/null; do $POLL; done
for f in $(find /sys/fs/cgroup -name cgroup.procs); do cat "$f"; done 2>/dev/null | grep -vx "$$" > "$OUT/tree.txt"
ls "$own" > "$OUT/own-at-kill.txt" 2>/dev/null
kill -9 "$P"; wait "$P"
sleep 3
for p in $(cat "$OUT/tree.txt"); do
  s=$(cut -d' ' -f3 "/proc/$p/stat" 2>/dev/null) && [ "$s" != Z ] && echo "$p $s $(tr '\0' ' ' < /proc/$p/cmdline)" >> "$OUT/alive.txt"
done
for p in $(cat /sys/fs/cgroup/launcher/cgroup.procs); do
  [ "$p" = "$$" ] && continue
  c=$(cat "/proc/$p/comm" 2>/dev/null) || continue
  case "$c" in sh|cat|grep|sed|tr|cut|find|ls) ;; *) echo "$p $c" >> "$OUT/launcher-left.txt" ;; esac
done
for e in "$own"/*/cgroup.events; do [ -e "$e" ] && echo "$e $(grep populated "$e")"; done > "$OUT/capsule-events.txt"
MANIFEST=$NEXT; launch next; finish next
[ -d "$own" ] && echo present > "$OUT/own-after-next.txt"
"$MUR" cgroup sweep > "$OUT/sweep.out" 2>&1
leftovers
"#;

/// Runs [`KILL_WHEN_READY`] with `ready` and checks what it saw: the killed launch's recorded
/// processes are gone, nothing of it stays in `launcher`, its capsule cgroups are empty, the next
/// launch succeeds without touching the leftover (its own name is fresh), and `mur cgroup sweep`
/// then removes it, leaving nothing behind.
fn assert_a_killed_launch_leaves_no_process(ready: &str, poll: &str) -> Out {
    let held = Capsule::new(60, "");
    let next = Capsule::new(1, "");
    let body = format!(
        "READY='{ready}'\nPOLL='{poll}'\nNEXT={}\n{KILL_WHEN_READY}",
        next.manifest.display()
    );
    let out = held.in_parent(ENABLE_CPU_MEMORY_PIDS, &script(&body));
    let killed = out.launch("held");
    assert!(
        !out.read("tree.txt").trim().is_empty(),
        "no process was recorded\n{}",
        killed.all()
    );
    assert_eq!(
        out.read("alive.txt"),
        "",
        "recorded processes alive 3 s after SIGKILL (at the kill murmur-{}-p held: {:?})",
        killed.pid,
        out.read("own-at-kill.txt")
    );
    assert_eq!(out.read("launcher-left.txt"), "", "left in launcher");
    let events = out.read("capsule-events.txt");
    assert!(
        events.lines().all(|line| line.ends_with("populated 0")),
        "{events}"
    );
    let second = out.launch("next");
    assert_eq!(second.code, Some(0), "{}", second.all());
    assert_eq!(
        out.read("own-after-next.txt").trim(),
        "present",
        "the next launch listed the parent though its own name was fresh"
    );
    assert_eq!(
        out.read("leftover.txt"),
        "",
        "left behind after mur cgroup sweep: {}",
        out.read("sweep.out")
    );
    out
}

/// A launch killed with `SIGKILL` while its session cgroup holds the capsule's held command
/// leaves no process behind: not in its capsule cgroups and not beside `mur` in `launcher`.
#[test]
fn a_launch_killed_mid_session_leaves_no_process() {
    let test = "a_launch_killed_mid_session_leaves_no_process";
    if skip(test) {
        return;
    }
    let out = assert_a_killed_launch_leaves_no_process("session_populated", "sleep 0.05");
    assert!(
        out.read("own-at-kill.txt").contains("murmur-ses_"),
        "killed before the session started: {:?}",
        out.read("own-at-kill.txt")
    );
}

/// A launch killed with `SIGKILL` as soon as its `murmur-<pid>-p` appears, while it is still
/// staging, leaves no process behind either.
#[test]
fn a_launch_killed_while_staging_leaves_no_process() {
    let test = "a_launch_killed_while_staging_leaves_no_process";
    if skip(test) {
        return;
    }
    // No sleep between tries: the kill lands within microseconds of the directory appearing.
    assert_a_killed_launch_leaves_no_process("[ -d $own ]", ":");
}

/// Under an adopted parent the declared limits land on the session cgroup and the guest-worker
/// cgroup exactly as under a systemd scope, `murmur-<pid>-p` itself carries none, the launch stays
/// in the wrapper's `launcher`, in neither capsule cgroup, and its guest workers sit in
/// `murmur-<pid>-p/murmur-<session>-workers-<pid>-<n>`, none in `launcher`.
#[test]
fn declared_limits_land_on_the_session_cgroup_under_an_adopted_parent() {
    let test = "declared_limits_land_on_the_session_cgroup_under_an_adopted_parent";
    if skip(test) {
        return;
    }
    let capsule = Capsule::new(
        5,
        "    cgroup_memory_bytes: 268435456\n    cgroup_pids_max: 64\n",
    );
    let body = r#"
launch held; P=$(cat "$OUT/held.pid"); own=/sys/fs/cgroup/murmur-$P-p
session() { ls -d "$own"/murmur-ses_* 2>/dev/null | grep -v -- -workers- | head -1; }
n=0; until grep -qx 'populated 1' "$(session)/cgroup.events" 2>/dev/null || [ $n -ge 1200 ]; do sleep 0.05; n=$((n+1)); done
S=$(session); W=$(ls -d "$own"/murmur-ses_*-workers-* | head -1)
cat "$S/memory.max" > "$OUT/ses.memory.max"; cat "$S/pids.max" > "$OUT/ses.pids.max"
cat "$W/memory.max" > "$OUT/workers.memory.max"; cat "$W/pids.max" > "$OUT/workers.pids.max"
for p in $(cat "$W/cgroup.procs"); do
  echo "$p $(tr '\0' ' ' < /proc/$p/cmdline)" >> "$OUT/workers.txt"
done
cat "$own/memory.max" > "$OUT/own.memory.max"; cat "$own/pids.max" > "$OUT/own.pids.max"
sed -n 's/^0:://p' "/proc/$P/cgroup" > "$OUT/held.cgroup"
for p in $(cat /sys/fs/cgroup/launcher/cgroup.procs); do
  echo "$p $(tr '\0' ' ' < /proc/$p/cmdline 2>/dev/null)" >> "$OUT/launcher.txt"
done
cat "$S/cgroup.procs" > "$OUT/ses.procs"
finish held
leftovers
"#;
    let out = capsule.in_parent(ENABLE_CPU_MEMORY_PIDS, &script(body));

    let launch = out.launch("held");
    assert_eq!(launch.code, Some(0), "{}", launch.all());
    assert_eq!(out.read("ses.memory.max").trim(), "268435456");
    assert_eq!(out.read("ses.pids.max").trim(), "64");
    assert_eq!(out.read("workers.memory.max").trim(), "268435456");
    assert_eq!(out.read("workers.pids.max").trim(), "64");
    assert_eq!(out.read("own.memory.max").trim(), "max");
    assert_eq!(out.read("own.pids.max").trim(), "max");
    assert_eq!(out.read("held.cgroup").trim(), "/launcher");
    let launcher = out.read("launcher.txt");
    let workers = launcher
        .lines()
        .filter(|line| line.contains("__guest-worker"))
        .count();
    assert!(
        launcher
            .lines()
            .any(|line| line.starts_with(&format!("{} ", launch.pid))),
        "{launcher}"
    );
    assert_eq!(workers, 0, "a guest worker in the launcher:\n{launcher}");
    let session = out.read("ses.procs");
    assert!(
        !session.trim().is_empty(),
        "nothing ran in the session cgroup"
    );
    assert!(
        !session
            .lines()
            .any(|pid| pid.trim() == launch.pid.to_string()),
        "mur in the session cgroup:\n{session}"
    );
    let in_workers = out.read("workers.txt");
    assert!(
        in_workers
            .lines()
            .any(|line| line.contains("__guest-worker")),
        "no guest worker in the guest-worker cgroup:\n{in_workers}"
    );
    assert!(
        !in_workers
            .lines()
            .any(|line| line.starts_with(&format!("{} ", launch.pid))),
        "mur in the guest-worker cgroup:\n{in_workers}"
    );
    assert_eq!(out.read("leftover.txt"), "", "left behind");
}

/// `mur run --explain-scope` prints the same bytes on an adopted parent with no session bus as on
/// a systemd scope with one, `cgroup scope: delegated` included, and leaves nothing behind. The
/// parent enables `io` as the systemd scope outside does, so the `io.max` probe answers alike.
#[test]
fn explain_scope_is_identical_on_an_adopted_parent() {
    let test = "explain_scope_is_identical_on_an_adopted_parent";
    if skip(test) {
        return;
    }
    if !common::cgroup_delegation_available() {
        eprintln!("[SKIP-HOST] {test}: outside the construction this host cannot delegate a scope");
        return;
    }
    let capsule = Capsule::new(1, "");
    let out = capsule.in_parent(
        ENABLE_WITH_IO,
        &script(
            "\"$MUR\" run --manifest \"$MANIFEST\" --explain-scope > \"$OUT/explain.out\" \
             2> \"$OUT/explain.err\"; echo $? > \"$OUT/explain.code\"\nleftovers\n",
        ),
    );
    let inside = out.launch("explain");
    assert_eq!(inside.code, Some(0), "{}", inside.all());

    let outside = Command::new(mur_path())
        .args([
            "run",
            "--manifest",
            capsule.manifest.to_str().unwrap(),
            "--explain-scope",
        ])
        .env("HOME", capsule.home.path())
        .current_dir(capsule.project.path())
        .output()
        .unwrap();
    assert!(
        outside.status.success(),
        "{}",
        String::from_utf8_lossy(&outside.stderr)
    );
    let outside = String::from_utf8_lossy(&outside.stdout).into_owned();
    assert!(
        inside.stdout.contains("\n  cgroup scope: delegated\n"),
        "{}",
        inside.all()
    );
    assert_eq!(inside.stdout, outside);
    assert_eq!(out.read("leftover.txt"), "", "left behind");
}

/// The `E-RUN-012` fix for the construction's parent, which enables nothing for its children.
const FIX_PARENT: &str = "enable the controllers for the children of /sys/fs/cgroup, with no \
     process left directly in it (see \
     https://docs.murmur.nexus/reference/resource-limits/#delegated-parent):\n    \
     echo \"+memory +pids +cpu +io\" > /sys/fs/cgroup/cgroup.subtree_control";

/// The cause the construction's parent gives when it enables nothing.
const CAUSE_PARENT: &str = "the cgroup above mur's (/sys/fs/cgroup) is delegated to uid 0 but \
     does not enable memory, pids, cpu for its children";

/// `mur doctor --json`'s exit code, document and text from `out`.
fn doctor_report(out: &Out) -> (Option<i32>, serde_json::Value, String) {
    let json = out.read("doctor.json");
    let text = out.read("doctor.err");
    let document = serde_json::from_str(&json).unwrap_or_else(|error| {
        panic!("doctor --json printed no document ({error}):\n{json}\n{text}")
    });
    (out.read("doctor.code").trim().parse().ok(), document, text)
}

/// The findings of `document` in `block`.
fn findings_in<'a>(document: &'a serde_json::Value, block: &str) -> Vec<&'a serde_json::Value> {
    document["findings"]
        .as_array()
        .map(|findings| {
            findings
                .iter()
                .filter(|finding| finding["block"] == block)
                .collect()
        })
        .unwrap_or_default()
}

/// The `Cgroup scope` block of doctor's text, from its heading to the blank line after it, each
/// line ending in a newline.
fn cgroup_scope_block(text: &str) -> String {
    text.lines()
        .skip_while(|line| *line != "Cgroup scope")
        .take_while(|line| !line.is_empty())
        .map(|line| format!("{line}\n"))
        .collect()
}

/// A launch refused under a parent that enables nothing names that cause after `this host:` and
/// carries the command that enables the controllers as its hint.
#[test]
fn a_refusal_names_the_parent_cause_and_its_fix() {
    let test = "a_refusal_names_the_parent_cause_and_its_fix";
    if skip(test) {
        return;
    }
    let capsule = Capsule::new(1, "");
    let out = capsule.in_parent("", &script("launch refused; finish refused\n"));
    let refused = out.launch("refused");
    assert_ne!(refused.code, Some(0), "{}", refused.all());
    for expected in [
        "error[E-RUN-012]",
        "no delegated parent was adopted: parent does not enable memory,pids,cpu",
        &format!("; this host: {CAUSE_PARENT}; on Linux the runtime refuses"),
        &format!("\n  hint: {FIX_PARENT}"),
        "\n    echo \"+memory +pids +cpu +io\" > /sys/fs/cgroup/cgroup.subtree_control",
    ] {
        assert!(
            refused.stderr.contains(expected),
            "{expected}\n{}",
            refused.all()
        );
    }
}

/// On a parent that is adopted, doctor prints the host setup lines and nothing more: no cause, no
/// fix, no `cgroup-scope` finding, and `cgroup_host` says ready.
#[test]
fn doctor_is_quiet_on_an_adopted_parent() {
    let test = "doctor_is_quiet_on_an_adopted_parent";
    if skip(test) {
        return;
    }
    let capsule = Capsule::new(1, "");
    let out = capsule.in_parent(ENABLE_CPU_MEMORY_PIDS, &script("doctor; leftovers\n"));
    let (_, document, text) = doctor_report(&out);
    let host = &document["cgroup_host"];
    assert_eq!(host["setup"], "other", "{host}");
    assert_eq!(host["cgroup"], "/launcher", "{host}");
    assert_eq!(host["scope_source"], "delegated-parent", "{host}");
    assert_eq!(host["ready"], true, "{host}");
    assert_eq!(host["delegated_parent"]["adopts"], true, "{host}");
    assert_eq!(host["delegated_parent"]["path"], "/sys/fs/cgroup", "{host}");
    assert!(host["cause"].is_null() && host["fix"].is_null(), "{host}");
    assert!(
        findings_in(&document, "cgroup-scope").is_empty(),
        "{document}"
    );
    let block = cgroup_scope_block(&text);
    assert!(block.contains("\n  cgroup scope: delegated\n"), "{block}");
    assert!(
        block.contains(
            "\n  host setup: cgroup /launcher \u{2014} a launch adopts the delegated parent \
             /sys/fs/cgroup\n"
        ),
        "{block}"
    );
    assert!(
        block.contains("\n  delegated parent: would be adopted \u{2014} /sys/fs/cgroup\n"),
        "{block}"
    );
    assert!(block.contains("\n  open files: "), "{block}");
    assert!(
        !block.contains("cause:") && !block.contains("fix:"),
        "{block}"
    );
    assert_eq!(out.read("leftover.txt"), "", "left behind");
}

/// On a parent that enables nothing, doctor names the cause and prints the command that fixes it,
/// as `cgroup_host` and as the `E-RUN-012` finding's fix, and does not run it: the parent's
/// `cgroup.subtree_control` is still empty afterwards.
#[test]
fn doctor_prints_the_fix_for_a_parent_that_enables_nothing() {
    let test = "doctor_prints_the_fix_for_a_parent_that_enables_nothing";
    if skip(test) {
        return;
    }
    let capsule = Capsule::new(1, "");
    let out = capsule.in_parent(
        "",
        &script(
            "doctor\ncat /sys/fs/cgroup/cgroup.subtree_control > \"$OUT/subtree_control\"\n\
             leftovers\n",
        ),
    );
    let (code, document, text) = doctor_report(&out);
    assert_eq!(code, Some(1), "{text}");
    let host = &document["cgroup_host"];
    assert_eq!(host["ready"], false, "{host}");
    assert_eq!(host["scope_source"], "none", "{host}");
    assert_eq!(
        host["missing"],
        serde_json::json!(["memory", "pids", "cpu"]),
        "{host}"
    );
    assert_eq!(host["cause"], CAUSE_PARENT, "{host}");
    assert_eq!(host["fix"], FIX_PARENT, "{host}");
    let scope_findings = findings_in(&document, "cgroup-scope");
    assert_eq!(scope_findings.len(), 1, "{document}");
    assert_eq!(scope_findings[0]["code"], "E-RUN-012", "{document}");
    assert_eq!(scope_findings[0]["fix"], host["fix"], "{document}");
    let block = cgroup_scope_block(&text);
    assert!(
        block.contains(&format!("\n  cause: {CAUSE_PARENT}\n")),
        "{block}"
    );
    assert!(
        block.contains(
            "\n  fix: enable the controllers for the children of /sys/fs/cgroup, with no process \
             left directly in it (see \
             https://docs.murmur.nexus/reference/resource-limits/#delegated-parent):\n      echo \
             \"+memory +pids +cpu +io\" > /sys/fs/cgroup/cgroup.subtree_control\n"
        ),
        "{block}"
    );
    assert_eq!(
        out.read("subtree_control").trim(),
        "",
        "doctor applied the fix"
    );
    let leftovers = out.read("leftover.txt");
    assert!(
        !leftovers.lines().any(|line| line.ends_with("-p")),
        "{leftovers}"
    );
}
