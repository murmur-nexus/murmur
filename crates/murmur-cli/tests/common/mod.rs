#![allow(dead_code)]

/// The strict A2A v1.0 checks the runtime's own tests use, compiled from the same file so a served
/// card and every exchange [`wire_recorder`] records are judged against the same vendored
/// `a2a.proto`.
#[path = "../../../capsule-runtime/src/a2a_conformance.rs"]
pub mod a2a_conformance;
pub mod attestation;
pub mod deployer;
pub mod deployments;
pub mod door_capsule;
pub mod formation;
pub mod github_release;
pub mod hook_wat;
pub mod idle_capsule;
pub mod leaks;
pub mod loopback_target;
pub mod oauth_browser;
/// Ports claimed across every test process, compiled from the runtime's own copy so every crate's
/// tests share one range and one lock directory.
#[path = "../../../capsule-runtime/src/pinned_port.rs"]
pub mod pinned_port;
pub mod recording_upstream;
pub mod stream;
pub mod wire_recorder;

use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    thread,
};

use assert_cmd::{assert::Assert, Command};
use capsule_runtime::{
    capability_policy_from_runtime_manifest, stage_session, ArtifactRequest, StageRequest,
    StagedSession,
};
use murmur_artifact::{load_runtime_manifest, ArtifactRuntime, ContainmentClass, LocalRegistry};
use serde_json::{json, Value};
use tempfile::TempDir;
use zip::{
    write::{FileOptions, SimpleFileOptions},
    CompressionMethod, ZipWriter,
};

/// A capsule its parent ended on purpose wound down from `SIGTERM`: the trace at `trace_path`
/// closes with a `canceled` `session_end`, and `mur trace show` opens it, exits 0 and says so.
pub fn assert_trace_ends_canceled(trace_path: &Path) {
    let contents = fs::read_to_string(trace_path)
        .unwrap_or_else(|error| panic!("no trace at {} ({error})", trace_path.display()));
    let last: Value = contents
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .expect("the trace has lines");
    assert_eq!(last["event_type"], "session_end", "{last}");
    assert_eq!(last["exit_status"], "canceled", "{last}");
    let output = std::process::Command::new(assert_cmd::cargo::cargo_bin("mur"))
        .args(["trace", "show"])
        .arg(trace_path)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "mur trace show refused the trace: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("\nstatus:     canceled\n"), "{stdout}");
}

/// The first file named `name` anywhere beneath `root`, for tests that have to find a session's
/// `trace.jsonl` without knowing the session id the run chose.
pub fn find_file(root: &Path, name: &str) -> Option<PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().is_some_and(|file| file == name) {
                return Some(path);
            }
        }
    }
    None
}

/// `<home>/.murmur/token_tables/cl100k-<digest16>.bin`, the shared token table every launch maps.
pub fn token_table_path(home: &Path) -> PathBuf {
    capsule_runtime::token_table::shared_table_path(&home.join(".murmur"))
}

/// Asserts the shared token table under `home` is what `mur install` and `mur precompile` write:
/// a `0600` file in a `0700` `token_tables/`, whose sha256 is the digest built into `mur`.
/// Returns its path.
pub fn assert_verified_token_table(home: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = token_table_path(home);
    let mode = |path: &Path| {
        fs::metadata(path)
            .unwrap_or_else(|err| panic!("{}: {err}", path.display()))
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode(&path), 0o600, "{}", path.display());
    assert_eq!(mode(path.parent().unwrap()), 0o700);
    assert_eq!(
        murmur_artifact::sha256_hex(&fs::read(&path).unwrap()),
        capsule_runtime::token_table::CL100K_TABLE_SHA256
    );
    path
}

/// Counts the renames onto one name in a directory, from an inotify watch made before the
/// writers start.
///
/// The kernel merges an event identical to the last unread one, cookie aside, so unread
/// `IN_MOVED_TO` events of the same name collapse into one. Watching `IN_MOVED_FROM` too puts
/// each staged file's own name between them: every rename queues its `FROM` and `TO` under the
/// directory's lock, so no two `TO` events are adjacent.
#[cfg(target_os = "linux")]
pub struct RenameWatch {
    events: fs::File,
}

#[cfg(target_os = "linux")]
impl RenameWatch {
    #[allow(unsafe_code)]
    pub fn on(dir: &Path) -> Self {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        use std::os::unix::ffi::OsStrExt;

        // SAFETY: `inotify_init1` takes flags only and returns a new descriptor or -1.
        let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        assert!(
            raw >= 0,
            "inotify_init1: {}",
            std::io::Error::last_os_error()
        );
        // SAFETY: `raw` is a descriptor this call just created and nothing else owns.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).unwrap();
        // SAFETY: `path` is NUL-terminated and outlives the call; `fd` is open.
        let watch = unsafe {
            libc::inotify_add_watch(
                fd.as_raw_fd(),
                path.as_ptr(),
                libc::IN_MOVED_FROM | libc::IN_MOVED_TO,
            )
        };
        assert!(
            watch >= 0,
            "inotify_add_watch {}: {}",
            dir.display(),
            std::io::Error::last_os_error()
        );
        Self {
            events: fs::File::from(fd),
        }
    }

    /// How many `IN_MOVED_TO` events named `name` arrived since the watch was made, or since the
    /// last call.
    pub fn renames_onto(&self, name: &std::ffi::OsStr) -> usize {
        use std::io::Read;
        use std::os::unix::ffi::OsStrExt;

        let mut buf = vec![0u8; 64 * 1024];
        let mut renames = 0;
        loop {
            let read = match (&self.events).read(&mut buf) {
                Ok(read) => read,
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => return renames,
                Err(err) => panic!("reading inotify events: {err}"),
            };
            // Each event is `wd: i32, mask: u32, cookie: u32, len: u32` and `len` bytes of
            // NUL-padded name.
            let mut at = 0;
            while at + 16 <= read {
                let field = |offset: usize| {
                    u32::from_ne_bytes(buf[at + offset..at + offset + 4].try_into().unwrap())
                };
                let (mask, len) = (field(4), field(12) as usize);
                let event_name = &buf[at + 16..at + 16 + len];
                let event_name =
                    &event_name[..event_name.iter().position(|&byte| byte == 0).unwrap_or(len)];
                if mask & libc::IN_MOVED_TO != 0 && event_name == name.as_bytes() {
                    renames += 1;
                }
                at += 16 + len;
            }
        }
    }
}

/// `<home>/.murmur/records`, where every session's records directory is kept.
pub fn records_root(home: &Path) -> PathBuf {
    home.join(".murmur").join("records")
}

/// The records group of `workdir_root` under `home`: the directory a run was given as
/// `--workdir`, or `<manifest-dir>/workdir`, mirrored under `<home>/.murmur/records` the way the
/// runtime mirrors it, without reading this process's `HOME`.
pub fn records_group(home: &Path, workdir_root: &Path) -> PathBuf {
    capsule_runtime::records_group_under(&home.join(".murmur"), workdir_root)
}

/// `session_id`'s records directory among the sessions of `workdir_root`.
pub fn session_records_dir(home: &Path, workdir_root: &Path, session_id: &str) -> PathBuf {
    records_group(home, workdir_root).join(session_id)
}

/// The most recent session's records directory among the sessions of `workdir_root`, or `None`
/// when it has none.
pub fn newest_session_records(home: &Path, workdir_root: &Path) -> Option<PathBuf> {
    let group = records_group(home, workdir_root);
    let mut sessions: Vec<PathBuf> = fs::read_dir(&group)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_dir()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("ses_"))
        })
        .collect();
    sessions.sort();
    sessions.pop()
}

/// The `HOME` this test process staged its in-process sessions under: the scratch home
/// [`stage_agent_session`] and its siblings point `$HOME` at.
pub fn process_home() -> PathBuf {
    redirect_home_away_from_the_developers();
    PathBuf::from(std::env::var_os("HOME").expect("a scratch HOME"))
}

/// Whether a process id is still alive, by `kill(pid, 0)`.
#[cfg(unix)]
pub fn pid_alive(pid: i32) -> bool {
    // SAFETY: signal 0 performs the permission and existence check and delivers nothing.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Send `signal` to `pid`, ignoring whether it was delivered.
#[cfg(unix)]
#[allow(unsafe_code)]
pub fn signal(pid: u32, signal: i32) {
    // SAFETY: `kill` takes two integers and dereferences nothing.
    unsafe {
        libc::kill(pid as libc::pid_t, signal);
    }
}

/// Every `ses_*` directory beneath `root`.
pub fn sessions_under(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("ses_"))
                {
                    found.push(path.clone());
                }
                stack.push(path);
            }
        }
    }
    found
}

/// An inference endpoint that accepts every connection and never answers on it, for a capsule
/// whose turn must stay in flight.
pub fn never_replying() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming().flatten() {
            // Held rather than dropped: a closed connection would fail the turn, where the case
            // needs one that never ends.
            held.push(stream);
        }
    });
    endpoint
}

/// Wait for a process to be gone, failing the test if it outlives `limit`.
#[cfg(unix)]
pub fn assert_dead_within(pid: i32, limit: std::time::Duration) {
    let start = std::time::Instant::now();
    while start.elapsed() < limit {
        if !pid_alive(pid) {
            return;
        }
        thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("the harness (pid {pid}) was still alive after {limit:?}");
}

/// The host pid of the process harness that wrote `pid` (its `$$`) while running in `workdir`:
/// in the session's PID namespace that is a namespace pid, translated through the process whose
/// working directory is `workdir`; with no PID namespace it is already the host pid. `None` when no
/// such process is alive.
#[allow(dead_code)]
pub fn harness_host_pid(workdir: &Path, pid: i32) -> Option<i32> {
    capsule_runtime::network_namespace::host_pid_in_workdir(workdir, pid).or_else(|| {
        let workdir = fs::canonicalize(workdir).ok()?;
        fs::read_link(format!("/proc/{pid}/cwd"))
            .is_ok_and(|cwd| cwd == workdir)
            .then_some(pid)
    })
}

/// Panics unless, within `limit`, no process has `workdir` as its working directory: a process
/// harness and everything it started run there, so this is the harness and its children all gone,
/// read on the host rather than through a pid the harness wrote from inside its PID namespace.
#[allow(dead_code)]
pub fn assert_nothing_runs_in_within(workdir: &Path, limit: std::time::Duration) {
    let workdir = fs::canonicalize(workdir).unwrap_or_else(|_| workdir.to_path_buf());
    let in_workdir = || -> Vec<i32> {
        fs::read_dir("/proc")
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok())
                    .filter(|pid| {
                        fs::read_link(format!("/proc/{pid}/cwd")).is_ok_and(|cwd| cwd == workdir)
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let start = std::time::Instant::now();
    loop {
        let left = in_workdir();
        if left.is_empty() {
            return;
        }
        assert!(
            start.elapsed() < limit,
            "processes {left:?} still run in {} after {limit:?}",
            workdir.display()
        );
        thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Write `home/.murmur/config.yaml` with `registry.sources: []`, the config that names no
/// third-party source: the built-in `murmur` source stays, and every other scope is served by its
/// owner's `murmur-artifacts` repository.
pub fn write_no_source_config(home: &Path) {
    let dir = home.join(".murmur");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("config.yaml"), "registry:\n  sources: []\n").unwrap();
}

/// Every reserved scope, written out so that a name dropped from
/// [`murmur_artifact::RESERVED_SCOPES`] fails the tests that read this.
pub const RESERVED_SCOPES: [&str; 17] = [
    "local",
    "murmur",
    "murmurnexus",
    "murmur-artifacts",
    "murmur-official",
    "mur-cli",
    "nexus",
    "mur",
    "mcc",
    "official",
    "verified",
    "security",
    "builtin",
    "core",
    "system",
    "std",
    "map",
];

/// Write `home/.murmur/config.yaml` allowing `scopes` in `registry.scopes.allow`, `*` for every
/// scope, and naming no third-party source: each allowed scope but `murmur` is served by its
/// owner's `murmur-artifacts` repository.
pub fn write_scopes_config(home: &Path, scopes: &[&str]) {
    let dir = home.join(".murmur");
    fs::create_dir_all(&dir).unwrap();
    let allow = scopes
        .iter()
        .map(|scope| format!("'{scope}'"))
        .collect::<Vec<_>>()
        .join(", ");
    fs::write(
        dir.join("config.yaml"),
        format!("registry:\n  sources: []\n  scopes:\n    allow: [{allow}]\n"),
    )
    .unwrap();
}

/// The full name `local/<name>`: what an artifact installed from its `.mur.zip` file or by
/// `mur publish` is declared, granted and spawned under. A model knows it by `name` alone.
pub fn local(name: &str) -> String {
    format!("local/{name}")
}

pub fn publish_local(home: &TempDir, artifact_path: &Path) -> Assert {
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.env("HOME", home.path())
        .args(["publish", artifact_path.to_str().unwrap()])
        .assert()
}

/// Replaces the payload and `.sha256` that `home`'s global store holds for `name@version` with
/// `artifact_path`'s bytes, bypassing the store's own checks: how a test stages a payload
/// `mur install` and `mur publish` refuse, to see what the launch makes of it.
pub fn overwrite_stored_payload(home: &TempDir, name: &str, version: &str, artifact_path: &Path) {
    let registry = LocalRegistry::new(home.path().join(".murmur").join("artifacts"));
    let name = murmur_artifact::ArtifactName::parse(name).unwrap();
    let payload = registry.artifact_path_for(&name, version);
    assert!(payload.is_file(), "{} is not stored", payload.display());
    let bytes = fs::read(artifact_path).unwrap();
    fs::write(&payload, &bytes).unwrap();
    fs::write(
        registry.sha256_path_for(&name, version),
        murmur_artifact::sha256_hex(&bytes),
    )
    .unwrap();
}

/// Install an artifact into the project store of `project_dir` via `mur install <path>`.
/// The project directory must already contain murmur.yaml so that
/// `find_project_root()` can locate it.
///
/// Sets no `HOME`, so it passes `--no-precompile`: a compiled form would otherwise be written into
/// the operator's own `~/.murmur`.
pub fn install_artifact_to_project(project_dir: &Path, artifact_path: &Path) -> Assert {
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.current_dir(project_dir)
        .args([
            "install",
            "--no-precompile",
            artifact_path.to_str().unwrap(),
        ])
        .assert()
}

/// [`install_artifact_to_project`] under the scratch `home`, with `extra_args` after the path, so
/// install precompiles into `home` unless `extra_args` says otherwise.
pub fn install_artifact_to_project_with_home(
    project_dir: &Path,
    home: &TempDir,
    artifact_path: &Path,
    extra_args: &[&str],
) -> Assert {
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.env("HOME", home.path())
        .current_dir(project_dir)
        .args(["install", artifact_path.to_str().unwrap()])
        .args(extra_args)
        .assert()
}

pub fn run_capsule(home: &TempDir, manifest_path: &Path) -> Assert {
    run_capsule_with_env(home, manifest_path, &[])
}

/// `run_capsule` with `extra_env` set on the `mur` process itself, for tests that need a
/// host variable present in the runtime's environment to observe whether it reaches a guest.
pub fn run_capsule_with_env(
    home: &TempDir,
    manifest_path: &Path,
    extra_env: &[(&str, &str)],
) -> Assert {
    let mut cmd = Command::cargo_bin("mur").unwrap();
    cmd.env("HOME", home.path());
    for (key, value) in extra_env {
        cmd.env(key, value);
    }
    cmd.args([
        "run",
        "--manifest",
        manifest_path.to_str().unwrap(),
        "--verbose",
    ])
    .assert()
}

/// Whether this host can hand `mur` a delegated cgroup v2 scope.
///
/// A capsule that declares `capabilities.shell.allow` or `capabilities.resources` refuses to
/// launch without one (`E-RUN-012`), so a test that launches such a capsule has nothing to observe
/// on a host that cannot delegate — a containerised CI runner, notably. Pair it with
/// [`skip_without_host_support`], which prints the line CI counts.
///
/// The probe itself lives in `capsule-runtime` beside the code it describes, so these tests and
/// the runtime's own answer the question the same way.
pub fn cgroup_delegation_available() -> bool {
    capsule_runtime::cgroup_delegation_available()
}

/// Skip guard for a test that launches a subprocess-capable capsule, written as
/// `if common::skip_without_host_support("test_name") { return; }`.
///
/// Covers both fail-closed launch gates, not just [`cgroup_delegation_available`]: such a capsule
/// also needs its own network namespace, and a runner under AppArmor's unprivileged-userns
/// restriction refuses that while delegating a cgroup scope perfectly well.
///
/// Prints one `[SKIP-HOST]`-prefixed line per skipped test, which the CI job's summary step
/// counts to report how much of the suite the runner could not exercise. Cargo swallows a passing
/// test's output, so the line only reaches the log under `--nocapture`.
pub fn skip_without_host_support(test_name: &str) -> bool {
    capsule_runtime::skip_without_host_support(test_name)
}

/// Whether this run is a CI run, where a missing prerequisite must fail a test, never skip it.
pub fn on_ci() -> bool {
    std::env::var_os("CI").is_some_and(|value| !value.is_empty())
}

/// Skip guard for a test that starts git, written as
/// `if common::skip_without_git("test_name") { return; }` before the test starts any program.
///
/// Where `git --version` cannot be started (`Permission denied`, not installed) it prints one
/// `[SKIP] <test>: ...` line naming git and returns true. Under `CI` it returns false, so the
/// test runs on and fails as it would without the guard.
pub fn skip_without_git(test_name: &str) -> bool {
    if on_ci() {
        return false;
    }
    let started = std::process::Command::new("git")
        .arg("--version")
        .output()
        .map_err(|error| error.to_string())
        .and_then(|output| match output.status.success() {
            true => Ok(()),
            false => Err(format!("`git --version` exited with {}", output.status)),
        });
    match started {
        Ok(()) => false,
        Err(why) => {
            eprintln!("[SKIP] {test_name}: git cannot run here ({why})");
            true
        }
    }
}

/// Skip guard for a test that reads the history of the checkout it was built in, written as
/// `if common::skip_without_git_history("test_name") { return; }`.
///
/// Prints one `[SKIP] <test>: ...` line naming git and returns true when git cannot run or the
/// sources have no commit. Under `CI` it returns false.
pub fn skip_without_git_history(test_name: &str) -> bool {
    if on_ci() {
        return false;
    }
    if skip_without_git(test_name) {
        return true;
    }
    let head = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output();
    match head {
        Ok(output) if output.status.success() => false,
        _ => {
            eprintln!("[SKIP] {test_name}: the sources have no git history to read a commit from");
            true
        }
    }
}

/// The containment tiers a scenario runs at on this host: `scoped` always, `sealed` when the host
/// reaches it. Prints a `[SKIP-HOST]` line for the `sealed` variant when it does not.
pub fn tiers(test_name: &str) -> Vec<&'static str> {
    let mut tiers = vec!["scoped"];
    let achieved = capsule_runtime::detect_containment_decision(ContainmentClass::Sealed)
        .0
        .achieved();
    if achieved >= ContainmentClass::Sealed {
        tiers.push("sealed");
    } else {
        eprintln!(
            "[SKIP-HOST] {test_name} (sealed): this host reaches {achieved}, the variant needs sealed"
        );
    }
    tiers
}

/// The provider-bound `system` text: a plain string, or the concatenated `text` of the block array
/// the anthropic driver sends when it places cache breakpoints.
pub fn system_text(system: &serde_json::Value) -> Option<String> {
    if let Some(text) = system.as_str() {
        return Some(text.to_string());
    }
    let blocks = system.as_array()?;
    Some(
        blocks
            .iter()
            .filter_map(|block| block.get("text").and_then(serde_json::Value::as_str))
            .collect(),
    )
}

/// Appends `exports.peer_tasks.accept: true` to the manifest at `manifest_path`, for a test that
/// posts a peer-origin request and needs it to reach the task path rather than the door's consent
/// refusal. The manifest must declare no `exports:` block of its own.
pub fn consent_to_peer_tasks(manifest_path: &Path) {
    let mut manifest = fs::read_to_string(manifest_path).unwrap();
    assert!(!manifest.contains("\nexports:"), "{manifest}");
    if !manifest.ends_with('\n') {
        manifest.push('\n');
    }
    manifest.push_str("exports:\n  peer_tasks:\n    accept: true\n");
    fs::write(manifest_path, manifest).unwrap();
}

pub fn fixture_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(relative)
}

/// Writes the fixture fake harness to `path` with `exports` (shell lines, each ending in a
/// newline) ahead of its body, executable: the harness a test points `inference.command` at when
/// it bakes a profile into the script. One file rather than a wrapper that execs the fixture or
/// reads a profile file, because the harness runs under the capsule's class, which grants it its
/// own binary and its `#!` interpreter and nothing else outside the work folder.
///
/// Written beside `path` and renamed over it, so a test may call it again to change the profile
/// between two runs while a harness of the earlier run still reads the old file.
#[allow(dead_code)]
pub fn write_fake_harness(path: &Path, exports: &str) -> PathBuf {
    let fixture = fs::read_to_string(fixture_path("process-driver/fake-harness")).unwrap();
    let (shebang, body) = fixture.split_once('\n').unwrap();
    let staged = path.with_extension("staged");
    fs::write(&staged, format!("{shebang}\n{exports}{body}")).unwrap();
    let mut perms = fs::metadata(&staged).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    fs::set_permissions(&staged, perms).unwrap();
    fs::rename(&staged, path).unwrap();
    path.to_path_buf()
}

/// The fixture process driver's `harness-needs` build: it declares the fake harness's session
/// memory folder `~/fake-harness-sessions` (read-write) and the host `example.invalid:443`.
#[allow(dead_code)]
pub fn process_driver_needs_wasm() -> PathBuf {
    fixture_path("process-driver/tool/process-driver-needs.wasm")
}

/// The top-level `capabilities:` lines granting [`process_driver_needs_wasm`]'s path need, for a
/// capsule whose fake harness keeps a memory: the profiles that remember a session write it under
/// `$HOME/fake-harness-sessions`. Its host need is [`HARNESS_NEEDS_HOST`].
#[allow(dead_code)]
pub const HARNESS_NEEDS_PATHS_GRANT: &str =
    "  harness:\n    paths:\n      - { path: ~/fake-harness-sessions, access: read-write }\n";

/// The `capabilities.network.allow` entry admitting [`process_driver_needs_wasm`]'s host need.
#[allow(dead_code)]
pub const HARNESS_NEEDS_HOST: &str = "example.invalid";

/// A scratch `HOME` outside `/tmp` holding an empty `fake-harness-sessions`, the folder the
/// needs build's path need names: a granted need is checked at its host path, and one under
/// `/tmp` would be refused, or reported missing when absent.
#[allow(dead_code)]
pub fn harness_needs_home() -> TempDir {
    let home = scratch_off_tmp();
    fs::create_dir_all(home.path().join("fake-harness-sessions")).unwrap();
    home
}

/// A scratch directory outside `/tmp`, which a contained tier replaces with a private one: for a
/// test `HOME` a process harness's granted folder lives under, or anything else the harness must
/// reach at its host path.
#[allow(dead_code)]
pub fn scratch_off_tmp() -> TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

/// Point `$HOME` at a scratch directory that lives as long as the test process.
///
/// Staging in-process means the runtime resolves `$HOME` from the test binary's own environment,
/// and an `http` capsule keeps a conversation record under it — so without this a suite that
/// stages a session writes into the developer's home. Set once, never per test: `set_var` mutates
/// process-global state that the launch reads on another thread, so a per-test value would race
/// with every sibling test in the same binary. No caller needs `$HOME` to be its own temp home:
/// the artifact store is passed to `stage_session` explicitly.
fn redirect_home_away_from_the_developers() {
    static SCRATCH_HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    let home = SCRATCH_HOME.get_or_init(|| {
        // A binary that pointed `$HOME` at a scratch directory of its own keeps it.
        if let Some(existing) = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|home| home.starts_with(std::env::temp_dir()))
        {
            return existing;
        }
        let dir = tempfile::tempdir().expect("a scratch home");
        let path = dir.path().to_path_buf();
        // Held for the process: `$HOME` must not dangle while a later test is still launching.
        std::mem::forget(dir);
        std::env::set_var("HOME", &path);
        path
    });
    debug_assert_eq!(
        std::env::var_os("HOME").map(PathBuf::from).as_ref(),
        Some(home)
    );
}

pub fn stage_agent_session(
    home: &TempDir,
    project_dir: &Path,
    manifest_path: &Path,
) -> StagedSession {
    stage_agent_session_inner(
        home,
        project_dir,
        manifest_path,
        None,
        None,
        ContainmentClass::Advisory,
        None,
    )
}

/// `stage_agent_session` for a launch staged with `deadline`, as `mur run --deadline` stages one.
pub fn stage_agent_session_with_deadline(
    home: &TempDir,
    project_dir: &Path,
    manifest_path: &Path,
    deadline: capsule_runtime::session_status::SessionDeadline,
) -> StagedSession {
    stage_agent_session_inner(
        home,
        project_dir,
        manifest_path,
        None,
        None,
        ContainmentClass::Advisory,
        Some(deadline),
    )
}

/// `stage_agent_session` with `floor` as the declared containment floor, the value `mur run`
/// combines from the manifest, the workspace config and `--containment`, and with `workdir` as
/// the accessible workdir when given, the shape `mur run --workdir` takes.
pub fn stage_agent_session_at_floor(
    home: &TempDir,
    project_dir: &Path,
    manifest_path: &Path,
    floor: ContainmentClass,
    workdir: Option<&Path>,
) -> StagedSession {
    stage_agent_session_inner(
        home,
        project_dir,
        manifest_path,
        None,
        workdir.map(Path::to_path_buf),
        floor,
        None,
    )
}

/// `stage_agent_session` with an explicit accessible workdir, the shape `mur run --workdir` takes.
///
/// For the one property that needs the accessible workdir's path known *before* the session is
/// scripted: with no override the runtime mints `<manifest_dir>/workdir/<random session id>`, so a
/// test cannot name a file inside it up front.
pub fn stage_agent_session_with_workdir(
    home: &TempDir,
    project_dir: &Path,
    manifest_path: &Path,
    workdir: &Path,
) -> StagedSession {
    stage_agent_session_inner(
        home,
        project_dir,
        manifest_path,
        None,
        Some(workdir.to_path_buf()),
        ContainmentClass::Advisory,
        None,
    )
}

/// `stage_agent_session` for a launch that continues the session whose records directory is
/// `prior_records_dir` under `context_id`, the pair `mur run --resume` resolves before staging.
/// The session id is the directory's name, as it is for any records directory the runtime made.
pub fn stage_agent_session_resuming(
    home: &TempDir,
    project_dir: &Path,
    manifest_path: &Path,
    prior_records_dir: &Path,
    context_id: &str,
) -> StagedSession {
    stage_agent_session_inner(
        home,
        project_dir,
        manifest_path,
        Some((prior_records_dir.to_path_buf(), context_id.to_string())),
        None,
        ContainmentClass::Advisory,
        None,
    )
}

/// `stage_agent_session`, returning staging's refusal instead of panicking on it.
pub fn try_stage_agent_session(
    home: &TempDir,
    project_dir: &Path,
    manifest_path: &Path,
) -> Result<StagedSession, capsule_runtime::RuntimeError> {
    try_stage_agent_session_inner(
        home,
        project_dir,
        manifest_path,
        None,
        None,
        ContainmentClass::Advisory,
        None,
    )
}

fn stage_agent_session_inner(
    home: &TempDir,
    project_dir: &Path,
    manifest_path: &Path,
    resume: Option<(PathBuf, String)>,
    workdir: Option<PathBuf>,
    floor: ContainmentClass,
    session_deadline: Option<capsule_runtime::session_status::SessionDeadline>,
) -> StagedSession {
    try_stage_agent_session_inner(
        home,
        project_dir,
        manifest_path,
        resume,
        workdir,
        floor,
        session_deadline,
    )
    .unwrap()
}

fn try_stage_agent_session_inner(
    home: &TempDir,
    project_dir: &Path,
    manifest_path: &Path,
    resume: Option<(PathBuf, String)>,
    workdir: Option<PathBuf>,
    floor: ContainmentClass,
    session_deadline: Option<capsule_runtime::session_status::SessionDeadline>,
) -> Result<StagedSession, capsule_runtime::RuntimeError> {
    let runtime_manifest = load_runtime_manifest(manifest_path).unwrap();

    redirect_home_away_from_the_developers();

    let mut allowlisted_tools = HashSet::new();
    let mut requested_artifacts = Vec::new();
    for artifact in &runtime_manifest.artifacts {
        if matches!(artifact.runtime, ArtifactRuntime::Tool) {
            allowlisted_tools.insert(artifact.name.clone());
        }
        requested_artifacts.push(ArtifactRequest {
            name: artifact.name.clone(),
            version: artifact.version.clone(),
            runtime: artifact.runtime.clone(),
            source: artifact.source.clone(),
            on_overflow: artifact.on_overflow,
            config: artifact.config.clone(),
            gateway: artifact.gateway.clone(),
            capabilities: artifact.capabilities.clone(),
        });
    }

    let local_registry = LocalRegistry::new(home.path().join(".murmur").join("artifacts"));

    stage_session(
        std::sync::Arc::new(local_registry),
        StageRequest {
            code_mode: None,
            source_supply: None,
            expected_workdir_identity: None,
            parent_workdir_snapshot: None,
            session_deadline,
            manifest_file: Some(manifest_path.to_path_buf()),
            credentials_file: None,
            manifest_dir: project_dir.to_path_buf(),
            capsule_name: runtime_manifest.name.clone(),
            capsule_version: runtime_manifest.version.clone(),
            capsule_artifact: None,
            capsule_component_bytes: Vec::new(),
            artifacts: requested_artifacts,
            allowlisted_tools,
            lock_expectations: None,
            capability_policy: capability_policy_from_runtime_manifest(&runtime_manifest),
            inference: runtime_manifest.inference.clone(),
            system_prompt_overridden: false,
            context: runtime_manifest.context.clone(),
            context_id: resume.as_ref().map(|(_, context_id)| context_id.clone()),
            resume: resume
                .as_ref()
                .map(|(prior_records_dir, _)| capsule_runtime::ResumeRequest {
                    from_session: prior_records_dir
                        .file_name()
                        .expect("a records directory has a name")
                        .to_string_lossy()
                        .into_owned(),
                    trace_dir: prior_records_dir.clone(),
                    mode: capsule_runtime::ResumeMode::Full,
                }),
            forget_session: false,
            otel_endpoint: None,
            eval_config_json: None,
            case_id: None,
            dataset_id: None,
            // The manifest's own block, exactly as `mur run` passes it, so a test capsule
            // declaring `lifecycle:` gets the lifecycle it declared rather than the default.
            lifecycle: runtime_manifest.lifecycle.clone(),
            lifecycle_override: None,
            // Carried through the same way `mur run` carries it, so a test manifest's `trace:`
            // block reaches the session's writer instead of being silently dropped.
            trace: runtime_manifest.trace,
            workdir,
            bind_addr: "127.0.0.1".to_string(),
            internal_port: None,
            declared_containment_floor: floor,
            exports: runtime_manifest.exports.clone(),
            control: None,
            door_authentication: None,
            door_key_file: None,
            spawn_grant: None,
            machine_tokens_per_day: None,
            formation_id: None,
            formation_member: None,
        },
    )
}

/// The `max_output_tokens` every model in [`FIXTURE_DRIVER_MODELS`] declares.
pub const FIXTURE_MAX_OUTPUT_TOKENS: u32 = 8192;
/// The `context_window` every model in [`FIXTURE_DRIVER_MODELS`] declares: wider than any test
/// conversation, so nothing compacts unless its manifest sets `context.max_tokens`.
pub const FIXTURE_CONTEXT_WINDOW: u32 = 1_000_000;

/// The `models:` table the fixture drivers declare, for every model id the suites' manifests name.
/// A `transport: http` capsule takes its output cap and context window from its driver's table,
/// so a driver that lists none of them refuses a capsule that sets no `inference.max_tokens`.
pub const FIXTURE_DRIVER_MODELS: &str = "models:
  test-model:
    max_output_tokens: 8192
    context_window: 1000000
  test:
    max_output_tokens: 8192
    context_window: 1000000
  some-model:
    max_output_tokens: 8192
    context_window: 1000000
  my-model:
    max_output_tokens: 8192
    context_window: 1000000
  claude-x:
    max_output_tokens: 8192
    context_window: 1000000
  claude-test-model:
    max_output_tokens: 8192
    context_window: 1000000
  claude-haiku-4-5:
    max_output_tokens: 8192
    context_window: 1000000
  claude-sonnet-4-5:
    max_output_tokens: 8192
    context_window: 1000000
  gpt-4:
    max_output_tokens: 8192
    context_window: 1000000
  gpt-5:
    max_output_tokens: 8192
    context_window: 1000000
";

/// The tool-progress fixture driver's `models:` table: it reads its model as the way to report a
/// tool call, so each mode is a model it serves, beside every model in [`FIXTURE_DRIVER_MODELS`].
pub fn tool_progress_driver_models() -> String {
    let modes: String = [
        "tool-progress",
        "tool-progress-streaming",
        "tool-progress-large",
        "tool-progress-unruly",
    ]
    .iter()
    .map(|mode| {
        format!(
            "  {mode}:\n    max_output_tokens: {FIXTURE_MAX_OUTPUT_TOKENS}\n    context_window: \
             {FIXTURE_CONTEXT_WINDOW}\n"
        )
    })
    .collect();
    format!("{FIXTURE_DRIVER_MODELS}{modes}")
}

/// The `upstream_auth:` block [`create_driver_artifact`] packs: the provider takes the key as
/// `x-api-key`.
pub const FIXTURE_DRIVER_AUTH: &str = "upstream_auth:\n  header: x-api-key\n  value: \"{key}\"\n";

/// A WASM driver artifact. Like every `create_*_artifact` helper here, `name` may be a full name:
/// the artifact is packed and its file named by the bare part, so installing the file files it as
/// `local/<bare>`. Its manifest declares [`FIXTURE_DRIVER_AUTH`] and [`FIXTURE_DRIVER_MODELS`].
pub fn create_driver_artifact(dir: &Path, name: &str, version: &str, wasm_path: &Path) -> PathBuf {
    // A `transport: http` capsule refuses a driver that does not say how its provider takes the key.
    create_driver_artifact_with_auth(
        dir,
        name,
        version,
        wasm_path,
        &format!("{FIXTURE_DRIVER_AUTH}{FIXTURE_DRIVER_MODELS}"),
    )
}

/// [`create_driver_artifact`] with `auth_block` appended verbatim to the bundled `murmur.yaml`
/// (empty for none) in place of its `upstream_auth:` and `models:` blocks.
pub fn create_driver_artifact_with_auth(
    dir: &Path,
    name: &str,
    version: &str,
    wasm_path: &Path,
    auth_block: &str,
) -> PathBuf {
    let name = murmur_artifact::tool_name_of(name);
    let artifact_path = dir.join(format!("{name}-{version}.mur.zip"));
    let file = fs::File::create(&artifact_path).unwrap();
    let mut zip = ZipWriter::new(file);
    let options: SimpleFileOptions =
        FileOptions::default().compression_method(CompressionMethod::Deflated);

    zip.start_file("murmur.yaml", options).unwrap();
    writeln!(zip, "name: {name}").unwrap();
    writeln!(zip, "version: {version}").unwrap();
    writeln!(zip, "runtime: driver").unwrap();
    zip.write_all(auth_block.as_bytes()).unwrap();

    zip.start_file("tool.wasm", options).unwrap();
    zip.write_all(&fs::read(wasm_path).unwrap()).unwrap();

    zip.finish().unwrap();
    artifact_path
}

/// A WASM tool artifact: `runtime: tool` and the component at `tool.wasm`.
pub fn create_tool_artifact(dir: &Path, name: &str, version: &str, wasm_path: &Path) -> PathBuf {
    create_tool_artifact_with_auth(dir, name, version, wasm_path, "")
}

/// [`create_tool_artifact`] with `auth_block` appended verbatim to the bundled `murmur.yaml`
/// (empty for none).
pub fn create_tool_artifact_with_auth(
    dir: &Path,
    name: &str,
    version: &str,
    wasm_path: &Path,
    auth_block: &str,
) -> PathBuf {
    let name = murmur_artifact::tool_name_of(name);
    let artifact_path = dir.join(format!("{name}-{version}.mur.zip"));
    let file = fs::File::create(&artifact_path).unwrap();
    let mut zip = ZipWriter::new(file);
    let options: SimpleFileOptions =
        FileOptions::default().compression_method(CompressionMethod::Deflated);

    zip.start_file("murmur.yaml", options).unwrap();
    writeln!(zip, "name: {name}").unwrap();
    writeln!(zip, "version: {version}").unwrap();
    writeln!(zip, "runtime: tool").unwrap();
    zip.write_all(auth_block.as_bytes()).unwrap();

    zip.start_file("tool.wasm", options).unwrap();
    zip.write_all(&fs::read(wasm_path).unwrap()).unwrap();

    zip.finish().unwrap();
    artifact_path
}

/// The value of the top-level `key:` line of a `murmur.yaml`, unquoted.
pub fn manifest_field(manifest_yaml: &str, key: &str) -> String {
    let prefix = format!("{key}:");
    manifest_yaml
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .map(|value| value.trim().trim_matches('"').to_string())
        .unwrap_or_else(|| panic!("no top-level {key}: in\n{manifest_yaml}"))
}

/// An artifact built elsewhere and copied into the fixtures, packed as its own source packs it:
/// `manifest` verbatim as `murmur.yaml` and `payload` under its own file name, which the
/// manifest's `requires_files` names. Written to `dir` as `<name>-<version>.mur.zip`.
pub fn create_vendored_artifact(dir: &Path, manifest: &Path, payload: &Path) -> PathBuf {
    let manifest_yaml = fs::read_to_string(manifest).unwrap();
    let name = manifest_field(&manifest_yaml, "name");
    let version = manifest_field(&manifest_yaml, "version");
    let payload_name = payload.file_name().unwrap().to_str().unwrap();
    let artifact_path = dir.join(format!("{name}-{version}.mur.zip"));
    let mut zip = ZipWriter::new(fs::File::create(&artifact_path).unwrap());
    let options: SimpleFileOptions =
        FileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file("murmur.yaml", options).unwrap();
    zip.write_all(manifest_yaml.as_bytes()).unwrap();
    zip.start_file(payload_name, options).unwrap();
    zip.write_all(&fs::read(payload).unwrap()).unwrap();
    zip.finish().unwrap();
    artifact_path
}

pub fn create_hook_artifact(dir: &Path, name: &str, version: &str, wasm_path: &Path) -> PathBuf {
    let name = murmur_artifact::tool_name_of(name);
    let artifact_path = dir.join(format!("{name}-{version}.mur.zip"));
    let file = fs::File::create(&artifact_path).unwrap();
    let mut zip = ZipWriter::new(file);
    let options: SimpleFileOptions =
        FileOptions::default().compression_method(CompressionMethod::Deflated);

    zip.start_file("murmur.yaml", options).unwrap();
    writeln!(zip, "name: {name}").unwrap();
    writeln!(zip, "version: {version}").unwrap();
    writeln!(zip, "runtime: hook").unwrap();

    zip.start_file("hook.wasm", options).unwrap();
    zip.write_all(&fs::read(wasm_path).unwrap()).unwrap();

    zip.finish().unwrap();
    artifact_path
}

/// The description [`create_skill_artifact`] gives a skill whose guidance is `skill_content`: its
/// first non-empty line, trimmed, single-quoted for YAML.
fn skill_description(name: &str, skill_content: &str) -> String {
    let line = skill_content
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map_or_else(
            || format!("Guidance from the {name} skill."),
            str::to_string,
        );
    format!("'{}'", line.replace('\'', "''"))
}

/// The standard Agent Skills front block [`create_skill_artifact`] puts before `skill_content`:
/// a skill call and a bound system prompt hand the model only what follows it.
pub fn skill_front_block(name: &str, version: &str, skill_content: &str) -> String {
    let name = murmur_artifact::tool_name_of(name);
    format!(
        "---\nname: {name}\ndescription: {}\nmetadata:\n  version: \"{version}\"\n---\n",
        skill_description(name, skill_content)
    )
}

/// Create a skill artifact .mur.zip as `mur build` packs one: a `murmur.yaml` and a `SKILL.md`
/// holding [`skill_front_block`] followed by `skill_content`, which is exactly what a call to the
/// skill returns. Both describe the skill by the first line of `skill_content`.
pub fn create_skill_artifact(
    dir: &Path,
    name: &str,
    version: &str,
    skill_content: &str,
) -> PathBuf {
    let skill_md = format!(
        "{}{skill_content}",
        skill_front_block(name, version, skill_content)
    );
    let name = murmur_artifact::tool_name_of(name);
    let artifact_path = dir.join(format!("{name}-{version}.mur.zip"));
    let file = fs::File::create(&artifact_path).unwrap();
    let mut zip = ZipWriter::new(file);
    let options: SimpleFileOptions =
        FileOptions::default().compression_method(CompressionMethod::Deflated);

    zip.start_file("murmur.yaml", options).unwrap();
    writeln!(zip, "name: {name}").unwrap();
    writeln!(zip, "version: {version}").unwrap();
    writeln!(zip, "runtime: skill").unwrap();
    writeln!(
        zip,
        "description: {}",
        skill_description(name, skill_content)
    )
    .unwrap();

    zip.start_file(murmur_artifact::SKILL_MD_ENTRY, options)
        .unwrap();
    zip.write_all(skill_md.as_bytes()).unwrap();

    zip.finish().unwrap();
    artifact_path
}

/// Create a skill artifact .mur.zip in the layout `mur build` wrote before skills followed the
/// Agent Skills standard: a `murmur.yaml` and a lowercase `skill.md`, which every store write and
/// every launch refuses.
pub fn create_old_layout_skill_artifact(
    dir: &Path,
    name: &str,
    version: &str,
    skill_content: &str,
) -> PathBuf {
    let name = murmur_artifact::tool_name_of(name);
    let artifact_path = dir.join(format!("{name}-{version}.mur.zip"));
    let file = fs::File::create(&artifact_path).unwrap();
    let mut zip = ZipWriter::new(file);
    let options: SimpleFileOptions =
        FileOptions::default().compression_method(CompressionMethod::Deflated);

    zip.start_file("murmur.yaml", options).unwrap();
    writeln!(zip, "name: {name}").unwrap();
    writeln!(zip, "version: {version}").unwrap();
    writeln!(zip, "runtime: skill").unwrap();

    zip.start_file("skill.md", options).unwrap();
    zip.write_all(skill_content.as_bytes()).unwrap();

    zip.finish().unwrap();
    artifact_path
}

/// A pinned port, claimed for the lifetime of the test process and kept from every other test
/// process on the host.
///
/// For tests that need the number itself: to write into a manifest before the capsule that binds
/// it launches, or to assert on after the capsule releases it. See [`pinned_port`] for why an
/// OS-assigned `:0` port serves neither and how the claim holds across processes.
pub fn free_port() -> u16 {
    pinned_port::claim()
}

pub struct ScriptedServer {
    pub endpoint: String,
    requests: Arc<Mutex<Vec<Value>>>,
    join: Option<thread::JoinHandle<()>>,
}

impl ScriptedServer {
    pub fn start(responses: Vec<String>) -> Self {
        Self::start_with_delay(responses, std::time::Duration::ZERO)
    }

    /// `start`, with `delay` slept before each response is written.
    ///
    /// For the one property that needs a launch to take measurable wall-clock time: a retention
    /// policy whose age window is shorter than the run itself must still leave the running
    /// session's own directory standing.
    pub fn start_with_delay(responses: Vec<String>, delay: std::time::Duration) -> Self {
        Self::start_inner(responses, delay, None)
    }

    /// `start`, holding each response until `gate` has seen its expected number of requests
    /// across every server sharing it, or [`RequestGate::TIMEOUT`] has passed.
    ///
    /// For races that need every client's request in flight at once: no response is written, so
    /// no call can finish, until all of them have been sent.
    pub fn start_gated(responses: Vec<String>, gate: Arc<RequestGate>) -> Self {
        Self::start_inner(responses, std::time::Duration::ZERO, Some(gate))
    }

    /// A server answering up to `limit` requests, each with `answer(request)`: a provider whose
    /// reply depends on what it was sent, as a model's does.
    pub fn start_answering(
        limit: usize,
        answer: impl FnMut(&Value) -> String + Send + 'static,
    ) -> Self {
        Self::serve(limit, answer, std::time::Duration::ZERO, None)
    }

    fn start_inner(
        responses: Vec<String>,
        delay: std::time::Duration,
        gate: Option<Arc<RequestGate>>,
    ) -> Self {
        let limit = responses.len();
        let mut responses = responses.into_iter();
        Self::serve(
            limit,
            move |_| responses.next().expect("one response per request"),
            delay,
            gate,
        )
    }

    fn serve(
        limit: usize,
        mut answer: impl FnMut(&Value) -> String + Send + 'static,
        delay: std::time::Duration,
        gate: Option<Arc<RequestGate>>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let endpoint = format!("http://{addr}");

        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_for_thread = Arc::clone(&requests);

        let join = thread::spawn(move || {
            for _ in 0..limit {
                let (mut stream, _) = listener.accept().unwrap();
                let request_body = read_http_request_body(&mut stream).unwrap_or_default();
                let parsed = serde_json::from_str::<Value>(&request_body)
                    .unwrap_or_else(|_| json!({"_raw": request_body}));
                let body = answer(&parsed);
                requests_for_thread.lock().unwrap().push(parsed);

                if let Some(gate) = gate.as_ref() {
                    gate.arrive_and_wait();
                }
                if !delay.is_zero() {
                    thread::sleep(delay);
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );

                // A client that disconnected during the delay — a cancelled inference call drops
                // the whole connection — must not take this thread down with it: the case is
                // about what the agent did next, and a panicked server thread answers nothing.
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });

        Self {
            endpoint,
            requests,
            join: Some(join),
        }
    }

    pub fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for ScriptedServer {
    fn drop(&mut self) {
        // Drop the JoinHandle without joining — this detaches the thread.
        // If the ScriptedServer is dropped while the server thread is still
        // blocked in accept() (the agent made fewer requests than scripted),
        // we must not block the test runner. The detached thread will exit
        // once the test process ends.
        let _ = self.join.take();
    }
}

/// How long a [`held_provider`] holds its request when the test never releases it.
pub const HELD_REQUEST_LIMIT: std::time::Duration = std::time::Duration::from_secs(240);

/// A provider answering its one request with `body`, only once the test releases it: the receiver
/// fires when the request arrives, so the test knows the task is running and not yet finished,
/// and a send on the sender lets it be answered. Arrival is signalled from inside the handler
/// because [`ScriptedServer::requests`] records a request only after it is answered.
pub fn held_provider(
    body: String,
) -> (
    ScriptedServer,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::Sender<()>,
) {
    let (arrived_tx, arrived_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let server = ScriptedServer::start_answering(1, move |_| {
        let _ = arrived_tx.send(());
        let _ = release_rx.recv_timeout(HELD_REQUEST_LIMIT);
        body.clone()
    });
    (server, arrived_rx, release_tx)
}

/// Shared by [`ScriptedServer::start_gated`] servers: each holds its response until `expected`
/// requests have arrived across all of them.
pub struct RequestGate {
    expected: usize,
    arrived: Mutex<usize>,
    all_arrived: Condvar,
}

impl RequestGate {
    /// How long a gated server waits for the rest before answering anyway, so a client that never
    /// sends cannot hang the suite.
    pub const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

    pub fn new(expected: usize) -> Arc<Self> {
        Arc::new(Self {
            expected,
            arrived: Mutex::new(0),
            all_arrived: Condvar::new(),
        })
    }

    /// Requests that have arrived so far, across every server sharing this gate.
    pub fn arrived(&self) -> usize {
        *self.arrived.lock().unwrap()
    }

    fn arrive_and_wait(&self) {
        let mut arrived = self.arrived.lock().unwrap();
        *arrived += 1;
        self.all_arrived.notify_all();
        let _ = self
            .all_arrived
            .wait_timeout_while(arrived, Self::TIMEOUT, |arrived| *arrived < self.expected)
            .unwrap();
    }
}

fn read_http_request_body(stream: &mut std::net::TcpStream) -> std::io::Result<String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];

    let header_end;
    loop {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Ok(String::new());
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(index) = find_header_end(&buffer) {
            header_end = index;
            break;
        }
    }

    let headers = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let content_length = headers
        .lines()
        .find_map(|line| {
            let mut parts = line.splitn(2, ':');
            let key = parts.next()?.trim().to_ascii_lowercase();
            let value = parts.next()?.trim();
            (key == "content-length")
                .then(|| value.parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);

    let mut body = buffer[header_end + 4..].to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }

    Ok(String::from_utf8_lossy(&body[..content_length]).to_string())
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

/// The text of the last `user` message in a recorded driver request.
pub fn last_user_text(request: &Value) -> String {
    let last_user = request["messages"]
        .as_array()
        .and_then(|messages| messages.iter().rev().find(|m| m["role"] == "user"))
        .unwrap_or_else(|| panic!("the request carries a user message: {request}"));
    match &last_user["content"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        other => panic!("unexpected user content: {other}"),
    }
}

/// The `tool_result` block a scripted server saw posted back for one `tool_use` id.
///
/// Scans every request in order, so the first post of a given id wins — a session that retries a
/// call still reports what the tool answered the first time.
pub fn find_tool_result(requests: &[Value], tool_id: &str) -> Option<Value> {
    for request in requests {
        for message in request.get("messages")?.as_array()? {
            if message.get("role").and_then(Value::as_str) != Some("user") {
                continue;
            }
            let Some(content) = message.get("content").and_then(Value::as_array) else {
                continue;
            };
            for block in content {
                if block.get("type").and_then(Value::as_str) == Some("tool_result")
                    && block.get("tool_use_id").and_then(Value::as_str) == Some(tool_id)
                {
                    return Some(block.clone());
                }
            }
        }
    }
    None
}

/// A `tool_result` block's text.
///
/// The runtime sends the tool's `data`, falling back to its `summary`, rather than the whole JSON
/// envelope. The Anthropic driver writes that as either a plain string or an array of
/// `{type: "text", text: …}` blocks, so both shapes have to be read here.
pub fn extract_result_text(tool_result: &Value) -> String {
    if let Some(text) = tool_result.get("content").and_then(Value::as_str) {
        return text.to_string();
    }
    tool_result
        .get("content")
        .and_then(|content| content.as_array())
        .and_then(|blocks| {
            blocks.iter().find_map(|block| {
                (block.get("type").and_then(Value::as_str) == Some("text"))
                    .then(|| block.get("text").and_then(Value::as_str))
                    .flatten()
                    .map(str::to_string)
            })
        })
        .unwrap_or_default()
}

/// An anthropic `tool_use` reply calling `name` with `input` under `tool_id`.
pub fn tool_use_response(tool_id: &str, name: &str, input: Value) -> String {
    json!({
        "id": "msg_tool",
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": [{"type": "tool_use", "id": tool_id, "name": name, "input": input}],
        "stop_reason": "tool_use",
        "usage": {"input_tokens": 1, "output_tokens": 1}
    })
    .to_string()
}

/// The text of the tool result the runtime fed back for `tool_id`, with the untrusted fence
/// stripped by [`unfence`].
pub fn tool_result_text(requests: &[Value], tool_id: &str) -> Option<String> {
    find_tool_result(requests, tool_id).map(|block| unfence(&extract_result_text(&block)))
}

/// What the untrusted fence wrapped, for a result that carries one.
///
/// A tool that ran carries a fence. A dispatch that never reached a tool — a refused handle, a
/// referee's refusal, a peer outside `capabilities.peer_fetch.allow` — comes back as the runtime's
/// own failure text and carries none, so that shape is passed through unchanged. The fence itself
/// is covered in `untrusted_fence.rs`.
pub fn unfence(text: &str) -> String {
    let Some((open, rest)) = text.split_once('\n') else {
        return text.to_string();
    };
    if !open.starts_with("<untrusted-content source=tool:") || !open.ends_with('>') {
        return text.to_string();
    }
    rest.strip_suffix("\n</untrusted-content>")
        .unwrap_or_else(|| {
            panic!("a fenced tool result must end at the closing marker; got:\n{text}")
        })
        .to_string()
}

/// Pack a `murmur.yaml` of `name`'s bare part, `version` and `manifest_body`, plus `component` as
/// a `(entry name, file)` pair, and publish it into the local registry rooted at `store` under the
/// full name `name` as an `artifact_runtime` artifact.
pub fn publish_to_store(
    store: &Path,
    name: &str,
    version: &str,
    artifact_runtime: &str,
    manifest_body: &str,
    component: Option<(&str, &Path)>,
) {
    let mut cursor = std::io::Cursor::new(Vec::<u8>::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("murmur.yaml", options).unwrap();
        zip.write_all(
            format!(
                "name: {}\nversion: {version}\n{manifest_body}",
                murmur_artifact::tool_name_of(name)
            )
            .as_bytes(),
        )
        .unwrap();
        if let Some((entry, path)) = component {
            zip.start_file(entry, options).unwrap();
            zip.write_all(&fs::read(path).unwrap()).unwrap();
        }
        zip.finish().unwrap();
    }
    murmur_artifact::Registry::publish(
        &LocalRegistry::new(store),
        murmur_artifact::ArtifactMeta {
            name: murmur_artifact::ArtifactName::parse(name).unwrap(),
            version: version.to_string(),
            runtime: murmur_artifact::RuntimeType::Wasm,
            artifact_runtime: artifact_runtime.to_string(),
            description: None,
            tags: Vec::new(),
            wit_contracts: None,
            owner_id: None,
            built_at_level: None,
        },
        &cursor.into_inner(),
    )
    .unwrap();
}

/// The opening of every `E-CAP-003` reason the cargo-built `mur` can give for `sealed` on this
/// host: one per [`capsule_runtime::sealed::SealedBlocker`], each rendered as
/// [`capsule_runtime::SealedShortfall::reason`] renders it, before the probe sentence.
///
/// A missing AppArmor profile is worded for the profile gap `mur` reads, so the expected text is
/// derived from the same readings: the kernel's loaded profiles, the cargo-built binary's own
/// path (it is started by that path, so through no symlink) and the installed profile file.
pub fn sealed_refusal_reasons() -> Vec<String> {
    let profile_gap = capsule_runtime::classify_profile_gap(&capsule_runtime::ProfileGapReadings {
        loaded: capsule_runtime::loaded_apparmor_profiles(),
        exe: std::fs::canonicalize(assert_cmd::cargo::cargo_bin("mur")).ok(),
        link: None,
        installed: capsule_runtime::inspect_installed_profile(),
    });
    capsule_runtime::sealed::SealedBlocker::ALL
        .iter()
        .map(|blocker| {
            capsule_runtime::SealedShortfall {
                blocker: *blocker,
                failed_call: None,
                errno: None,
                userns_grant: capsule_runtime::UsernsGrant::Withheld,
                attachment: capsule_runtime::ProfileAttachment::Unconfined,
                profile_gap: profile_gap.clone(),
            }
            .reason()
        })
        .collect()
}

/// `mur run --explain-scope --json`, which resolves the capability scope and creates nothing.
pub fn explain_scope_json(home: &TempDir, manifest: &Path) -> Value {
    let stdout = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .args([
            "run",
            "--manifest",
            manifest.to_str().unwrap(),
            "--json",
            "--explain-scope",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    serde_json::from_slice(&stdout).expect("--explain-scope --json emits one JSON object")
}

/// The work folder `mur run --verbose` reports in its startup block.
pub fn parse_workdir_from_stdout(stdout: &str) -> PathBuf {
    parse_startup_path(stdout, "workdir: ")
}

/// The session's records directory `mur run --verbose` reports in its startup block.
pub fn parse_records_from_stdout(stdout: &str) -> PathBuf {
    parse_startup_path(stdout, "records: ")
}

/// The path after `marker` on its line of `mur run --verbose`'s startup block.
fn parse_startup_path(stdout: &str, marker: &str) -> PathBuf {
    let start = stdout
        .find(marker)
        .unwrap_or_else(|| panic!("missing '{marker}' in stdout:\n{stdout}"));
    PathBuf::from(
        stdout[start + marker.len()..]
            .lines()
            .next()
            .unwrap_or_default()
            .trim(),
    )
}

/// How long a test waits for a launched capsule to report its URL. A liveness bound sized for a
/// loaded host, not a claim about how fast a capsule starts.
pub const CAPSULE_URL_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// URI of the agent card's door extension: every JSON-RPC method the door answers. Written out
/// here rather than imported because it is the wire contract an external client reads.
pub const DOOR_EXTENSION_URI: &str =
    "https://docs.murmur.nexus/reference/agent-card/#murmur-door-v1";

/// URI of the agent card's capsule extension: the session and what the capsule may do.
pub const CAPSULE_EXTENSION_URI: &str =
    "https://docs.murmur.nexus/reference/agent-card/#murmur-capsule-v1";

/// URI of the agent card's stream extension: the murmur frames the capsule's stream can write.
pub const STREAM_EXTENSION_URI: &str =
    "https://docs.murmur.nexus/reference/streaming-protocol/#murmur-stream-v1";

/// The extension in `card.capabilities.extensions` whose `uri` is `uri`; fails the test when the
/// card has no such extension.
pub fn card_extension<'a>(card: &'a Value, uri: &str) -> &'a Value {
    card["capabilities"]["extensions"]
        .as_array()
        .and_then(|extensions| extensions.iter().find(|extension| extension["uri"] == uri))
        .unwrap_or_else(|| panic!("the card has no extension {uri}: {card}"))
}

/// The `params` of [`card_extension`]; fails the test when it has none.
pub fn card_extension_params<'a>(card: &'a Value, uri: &str) -> &'a serde_json::Map<String, Value> {
    card_extension(card, uri)["params"]
        .as_object()
        .unwrap_or_else(|| panic!("the card's extension {uri} has no params: {card}"))
}

/// The methods the card's door extension lists, in order.
pub fn card_door_methods(card: &Value) -> Vec<&str> {
    card_extension_params(card, DOOR_EXTENSION_URI)["methods"]
        .as_array()
        .unwrap_or_else(|| panic!("the door extension's methods are not an array: {card}"))
        .iter()
        .map(|method| method.as_str().expect("each method is a string"))
        .collect()
}

/// The frames the card's stream extension lists, in order.
pub fn card_stream_frames(card: &Value) -> Vec<&str> {
    card_extension_params(card, STREAM_EXTENSION_URI)["frames"]
        .as_array()
        .unwrap_or_else(|| panic!("the stream extension's frames are not an array: {card}"))
        .iter()
        .map(|frame| frame.as_str().expect("each frame is a string"))
        .collect()
}

/// The card's capsule extension `params`: `sessionId`, `tools`, `shell`, `network`, `planes`.
pub fn card_capsule_params(card: &Value) -> &serde_json::Map<String, Value> {
    card_extension_params(card, CAPSULE_EXTENSION_URI)
}

/// Fails the test with every error a strict `lf.a2a.v1.AgentCard` parse of `card` raises.
pub fn assert_a2a_agent_card(card: &Value) {
    if let Err(errors) = a2a_conformance::check_agent_card(card) {
        panic!("the served card is not an A2A v1.0 AgentCard: {errors:#?}\n{card:#}");
    }
}

/// Every record of the `trace.jsonl` at `path`, asserting that the file ends in a newline and that
/// every line parses: a trace with a torn tail is not a readable one.
pub fn read_whole_trace(path: &Path) -> Vec<Value> {
    let trace = fs::read_to_string(path).unwrap();
    assert!(trace.ends_with('\n'), "{}: a torn tail", path.display());
    trace
        .lines()
        .enumerate()
        .map(|(number, line)| {
            serde_json::from_str(line).unwrap_or_else(|_| {
                panic!(
                    "{}: line {} does not parse: {line}",
                    path.display(),
                    number + 1
                )
            })
        })
        .collect()
}

/// Each record's `event_type`, in file order.
pub fn event_kinds(events: &[Value]) -> Vec<&str> {
    events
        .iter()
        .map(|event| event["event_type"].as_str().unwrap_or_default())
        .collect()
}

/// A formation member wound down because its formation ended: exactly one `formation_ended`
/// naming `formation_id` and carrying its own ids and timestamp, ahead of every record the
/// wind-down writes — each `task_canceled`, `task_rejected` and cancelled `task_end` — and
/// `session_end` last. A task the member finished before its formation ended keeps its earlier
/// `task_end`.
pub fn assert_wound_down_by_formation(events: &[Value], formation_id: &str) {
    let kinds = event_kinds(events);
    let ended: Vec<usize> = kinds
        .iter()
        .enumerate()
        .filter(|(_, kind)| **kind == "formation_ended")
        .map(|(index, _)| index)
        .collect();
    assert_eq!(ended.len(), 1, "{kinds:?}");
    let record = &events[ended[0]];
    assert_eq!(record["formation_id"], formation_id, "{kinds:?}");
    assert!(record["event_id"].as_str().is_some(), "{record}");
    assert!(record["parent_id"].as_str().is_some(), "{record}");
    assert!(record["timestamp"].as_u64().is_some(), "{record}");
    for (index, event) in events.iter().enumerate() {
        let wound_down = match kinds[index] {
            "task_canceled" | "task_rejected" => true,
            "task_end" => event["exit_status"] == "canceled",
            _ => false,
        };
        if wound_down {
            assert!(index > ended[0], "{kinds:?}");
        }
    }
    assert_eq!(kinds.last(), Some(&"session_end"), "{kinds:?}");
}

/// The one JSON value `output`'s stdout holds, ending its line, failing when stdout holds
/// anything else.
#[allow(dead_code)]
pub fn json_document(output: &std::process::Output) -> serde_json::Value {
    let text = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut values = serde_json::Deserializer::from_str(&text).into_iter::<serde_json::Value>();
    let value = values
        .next()
        .unwrap_or_else(|| panic!("stdout holds no JSON value:\n{text}\nstderr:\n{stderr}"))
        .unwrap_or_else(|error| panic!("stdout is not JSON ({error}):\n{text}"));
    assert!(
        values.next().is_none(),
        "stdout holds more than one value:\n{text}"
    );
    assert!(text.ends_with("}\n"), "{text:?}");
    value
}
