//! Guest workers: the processes a session's WASM guests run in.
//!
//! A `mur run` session is one supervisor process and up to three workers, one per guest kind
//! ([`WorkerKind`]), each started only when the capsule has a guest of that kind. A worker holds
//! the Wasmtime engine and every store of its kind and serves WASI filesystem, clocks, random,
//! the execution limits and the wall-clock bound itself. Every other host import is a host call
//! to the supervisor over the worker's connection, naming the supervisor-issued call it belongs
//! to; the supervisor answers it with the objects it registered for that call, and only while the
//! call is in flight on that connection.
//!
//! The supervisor keeps everything a guest must never hold: the trace and records, every
//! credential gateway and its key, formation and door tokens, the cgroup scope and the session
//! processes. No frame it sends a worker carries a key or a token.
//!
//! The wire format is in [`wire`]: `u32` little-endian length-prefixed `postcard` frames over one
//! Unix socket, which a worker process holds as fd 3.

// Raw syscalls are what the probe bodies are for; every `unsafe` block in it carries its SAFETY
// note.
#[cfg(all(feature = "escape-probe", target_os = "linux"))]
#[allow(unsafe_code)]
mod escape_probe;
mod http;
mod launch;
mod remote;
mod supervisor;
pub(crate) mod wire;
mod worker;

use std::ffi::OsString;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

use crate::errors::RuntimeError;

pub(crate) use http::RemoteHttp;
pub(crate) use launch::{Launcher, WorkerSandbox};
pub(crate) use remote::RemoteProcessDriver;
#[cfg(debug_assertions)]
pub(crate) use supervisor::debug_oauth_refresh_panic;
pub use supervisor::GuestWorkers;
pub(crate) use supervisor::{current_window, run_in_window, AttemptWindow};
pub(crate) use wire::StreamEvent;
pub use worker::RemoteLink;

/// The guest-worker protocol version both sides state in the handshake.
pub const PROTOCOL_VERSION: u32 = 1;

/// The hidden `mur` subcommand a worker process is started with.
pub const ENTRY: &str = "__guest-worker";

/// The three worker kinds. A guest is assigned by its artifact's `runtime:` kind, never by the
/// role of one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum WorkerKind {
    /// Every `runtime: driver` artifact, the `transport: process` driver and a script capsule's
    /// own component.
    Driver,
    /// Every `runtime: tool` WASM artifact.
    Tools,
    /// Every `runtime: hook` artifact.
    Hooks,
}

impl WorkerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Driver => "driver",
            Self::Tools => "tools",
            Self::Hooks => "hooks",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "driver" => Some(Self::Driver),
            "tools" => Some(Self::Tools),
            "hooks" => Some(Self::Hooks),
            _ => None,
        }
    }

    /// The worker kind that holds an artifact of `runtime`, or `None` for a skill, which runs no
    /// guest.
    pub fn for_runtime(runtime: murmur_artifact::ArtifactRuntime) -> Option<Self> {
        use murmur_artifact::ArtifactRuntime;
        match runtime {
            ArtifactRuntime::Tool => Some(Self::Tools),
            ArtifactRuntime::Driver => Some(Self::Driver),
            ArtifactRuntime::Hook => Some(Self::Hooks),
            ArtifactRuntime::Skill => None,
        }
    }

    /// The worker's async runtime threads: the tools worker serves concurrent bridged tool calls.
    const fn runtime_threads(self) -> usize {
        match self {
            Self::Tools => 4,
            Self::Driver | Self::Hooks => 2,
        }
    }

    /// The most blocking threads the worker's async runtime starts (`max_blocking_threads`). WASI
    /// file work runs on them; past the bound it queues, so the worker's task count stays fixed
    /// under the guest-worker cgroup's `pids.max`, which counts threads.
    pub(crate) const fn blocking_threads(self) -> usize {
        match self {
            Self::Tools => TOOLS_BLOCKING_THREADS,
            Self::Driver => DRIVER_BLOCKING_THREADS,
            Self::Hooks => HOOKS_BLOCKING_THREADS,
        }
    }

    /// The most tasks one worker of this kind puts in the guest-worker cgroup: its main thread,
    /// the epoch ticker, the stdin reader Wasmtime's WASI starts on a guest's first stdin read, its
    /// PID-namespace relay ([`WORKER_FIXED_TASKS`]), its runtime threads and its blocking bound.
    pub(crate) const fn worst_case_tasks(self) -> usize {
        WORKER_FIXED_TASKS + self.runtime_threads() + self.blocking_threads()
    }
}

/// [`WorkerKind::blocking_threads`] of the tools worker, which serves concurrent tool calls.
const TOOLS_BLOCKING_THREADS: usize = 14;
/// [`WorkerKind::blocking_threads`] of the driver worker.
const DRIVER_BLOCKING_THREADS: usize = 7;
/// [`WorkerKind::blocking_threads`] of the hooks worker.
const HOOKS_BLOCKING_THREADS: usize = 7;

/// The tasks of one worker beside its runtime's threads: the main thread, the epoch ticker, the
/// WASI stdin reader and the PID-namespace relay process.
const WORKER_FIXED_TASKS: usize = 4;

/// [`WorkerKind::worst_case_tasks`] of all three workers together: 48, so a declared
/// `cgroup_pids_max` of 64 leaves the kernel headroom. The docs' resource-limits page states it.
pub(crate) const WORKERS_WORST_CASE_TASKS: usize = WorkerKind::Driver.worst_case_tasks()
    + WorkerKind::Tools.worst_case_tasks()
    + WorkerKind::Hooks.worst_case_tasks();

const _: () = assert!(WORKERS_WORST_CASE_TASKS <= 48);

const PLACEMENT_UNSPLIT: u8 = 0;
const PLACEMENT_SUPERVISOR: u8 = 1;
const PLACEMENT_WORKER: u8 = 2;

/// What this process is, for the store guard: set once by `mur` before any command runs.
static PLACEMENT: AtomicU8 = AtomicU8::new(PLACEMENT_UNSPLIT);

/// Where a process stands with respect to guest workers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Placement {
    /// No caller registered worker processes: a library embedder or capsule-runtime's own tests.
    Unsplit,
    /// A process that uses worker processes and is not one: `mur`.
    Supervisor,
    /// A guest worker.
    Worker,
}

/// Registers that this process runs its guests in worker processes. `mur` calls this once before
/// any command runs; from then on a store created outside a worker is refused.
pub fn use_worker_processes() {
    let _ = PLACEMENT.compare_exchange(
        PLACEMENT_UNSPLIT,
        PLACEMENT_SUPERVISOR,
        Ordering::SeqCst,
        Ordering::SeqCst,
    );
}

#[cfg(test)]
thread_local! {
    /// A placement a test puts its own thread at, ahead of the process-wide one.
    static TEST_PLACEMENT: std::cell::Cell<Option<Placement>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with this thread at `placement`, for a test that drives a store site as a supervisor
/// would without changing the process-wide placement other tests read.
#[cfg(test)]
pub(crate) fn with_placement<R>(placement: Placement, f: impl FnOnce() -> R) -> R {
    TEST_PLACEMENT.with(|cell| cell.set(Some(placement)));
    let result = f();
    TEST_PLACEMENT.with(|cell| cell.set(None));
    result
}

pub(crate) fn current_placement() -> Placement {
    #[cfg(test)]
    if let Some(placement) = TEST_PLACEMENT.with(std::cell::Cell::get) {
        return placement;
    }
    match PLACEMENT.load(Ordering::SeqCst) {
        PLACEMENT_SUPERVISOR => Placement::Supervisor,
        PLACEMENT_WORKER => Placement::Worker,
        _ => Placement::Unsplit,
    }
}

/// The launcher a session's workers are started with, or `None` when guests run in this process.
pub(crate) fn session_launcher() -> Option<Launcher> {
    match current_placement() {
        Placement::Supervisor => Some(Launcher::own_image()),
        Placement::Unsplit | Placement::Worker => None,
    }
}

/// A place in capsule-runtime that creates a Wasmtime store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StoreSite {
    Tool,
    Driver,
    Hook,
    ProcessDriver,
    Capsule,
}

impl StoreSite {
    fn describe(self) -> &'static str {
        match self {
            Self::Tool => "a tool",
            Self::Driver => "an inference driver",
            Self::Hook => "a hook",
            Self::ProcessDriver => "a process driver",
            Self::Capsule => "a script capsule's component",
        }
    }
}

/// Whether a store for `site` may be created in a process at `placement`: anywhere but a process
/// that uses worker processes and is not itself one.
pub(crate) fn store_allowed(placement: Placement, site: StoreSite) -> Result<(), RuntimeError> {
    match placement {
        Placement::Unsplit | Placement::Worker => Ok(()),
        Placement::Supervisor => Err(RuntimeError::Runtime(format!(
            "refused to create a store for {} in the supervisor: guests run only in guest workers",
            site.describe()
        ))),
    }
}

/// [`store_allowed`] for this process.
pub(crate) fn check_store_placement(site: StoreSite) -> Result<(), RuntimeError> {
    store_allowed(current_placement(), site)
}

/// What `mur __guest-worker …` asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerEntry {
    Kind(WorkerKind),
    /// `mur __guest-worker` with anything but exactly one kind.
    Misuse,
}

/// The worker entry `args` (the whole argv) asks for, or `None` when this is not a worker start.
pub fn entry_kind(args: impl IntoIterator<Item = OsString>) -> Option<WorkerEntry> {
    let mut args = args.into_iter().skip(1);
    if args.next()?.to_str() != Some(ENTRY) {
        return None;
    }
    let kind = args.next();
    if args.next().is_some() {
        return Some(WorkerEntry::Misuse);
    }
    Some(
        kind.and_then(|kind| kind.to_str().and_then(WorkerKind::parse))
            .map_or(WorkerEntry::Misuse, WorkerEntry::Kind),
    )
}

/// Name prefixes of variables the platform itself sets in a worker before `main` runs, and that
/// a worker therefore does not refuse. On macOS, CoreFoundation sets `__CF_USER_TEXT_ENCODING`
/// (the user's text encoding) in every process that links it; `mur` links it through its DNS
/// resolver and time-zone dependencies.
const MACOS_PLATFORM_PREFIXES: &[&[u8]] = &[b"__CF_"];

/// The most variable names a worker's refusal lists before it says how many more there are.
const REFUSAL_NAME_CAP: usize = 8;

/// The names in `names` a worker refuses to start with, sorted and deduplicated. `macos` drops
/// the names the macOS platform sets itself ([`MACOS_PLATFORM_PREFIXES`]); without it every name
/// is refused, since a worker is started with an empty environment.
pub fn unexpected_variables(names: impl IntoIterator<Item = OsString>, macos: bool) -> Vec<String> {
    use std::os::unix::ffi::OsStrExt;
    let mut unexpected: Vec<String> = names
        .into_iter()
        .filter(|name| {
            !(macos
                && MACOS_PLATFORM_PREFIXES
                    .iter()
                    .any(|prefix| name.as_bytes().starts_with(prefix)))
        })
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    unexpected.sort();
    unexpected.dedup();
    unexpected
}

/// `names` as a comma-separated list of at most [`REFUSAL_NAME_CAP`] names, then `and N more`.
fn name_list(names: &[String]) -> String {
    let shown = names[..names.len().min(REFUSAL_NAME_CAP)].join(", ");
    match names.len().saturating_sub(REFUSAL_NAME_CAP) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// A worker process's whole life. Refuses an environment holding a variable `mur` did not set
/// and a missing connection with exit code 2; otherwise serves until `Shutdown` or end of file.
pub fn worker_main(entry: WorkerEntry) -> i32 {
    let kind = match entry {
        WorkerEntry::Kind(kind) => kind,
        WorkerEntry::Misuse => {
            crate::diagnostic::to_stderr(&format!(
                "mur {ENTRY} is an internal entry started by mur run; it is not a command"
            ));
            return 2;
        }
    };
    // Names only: a value is never read, so none can reach the refusal.
    let unexpected = unexpected_variables(
        std::env::vars_os().map(|(name, _)| name),
        cfg!(target_os = "macos"),
    );
    if !unexpected.is_empty() {
        let names = name_list(&unexpected);
        crate::diagnostic::to_stderr(&format!(
            "mur {ENTRY} {kind}: refused to start: its environment holds variables mur did not \
             set: {names}; a guest worker starts with an empty environment",
            kind = kind.as_str()
        ));
        let reason = format!(
            "it refused to start: its environment holds variables mur did not set: {names}"
        );
        // The supervisor, when there is one, reports the reason in `E-RUN-066`.
        if let Some(mut stream) = connection_on_fd3() {
            let _ = wire::write_frame(&mut stream, &wire::FromWorker::Refused { reason });
        }
        return 2;
    }
    let Some(stream) = connection_on_fd3() else {
        crate::diagnostic::to_stderr(&format!(
            "mur {ENTRY} {kind}: refused to start: fd 3 is not its connection; it is an internal \
             entry started by mur run",
            kind = kind.as_str()
        ));
        return 2;
    };
    PLACEMENT.store(PLACEMENT_WORKER, Ordering::SeqCst);
    worker::serve(kind, stream)
}

#[allow(unsafe_code)]
fn connection_on_fd3() -> Option<std::os::unix::net::UnixStream> {
    use std::os::fd::FromRawFd;
    // SAFETY: fstat writes into a zeroed struct we own.
    let is_socket = unsafe {
        let mut stat: libc::stat = std::mem::zeroed();
        libc::fstat(3, &mut stat) == 0 && (stat.st_mode & libc::S_IFMT) == libc::S_IFSOCK
    };
    if !is_socket {
        return None;
    }
    // SAFETY: fd 3 is the socket the supervisor started this process with. `main` reaches this
    // before anything else runs or opens a descriptor, so nothing else owns fd 3.
    let stream = unsafe { std::os::unix::net::UnixStream::from_raw_fd(3) };
    // CLOEXEC, so no guest-spawned process could inherit it.
    // SAFETY: integer arguments only.
    unsafe {
        let flags = libc::fcntl(3, libc::F_GETFD);
        if flags >= 0 {
            libc::fcntl(3, libc::F_SETFD, flags | libc::FD_CLOEXEC);
        }
    }
    Some(stream)
}

#[cfg(test)]
mod tests;
