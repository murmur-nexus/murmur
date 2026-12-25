//! Linux cgroup v2 scoping for everything a capsule runs: its subprocess tree and its guest workers.
//!
//! ## Where a launch's processes live
//!
//! | cgroup | Holds | Declared `cgroup_*` limits |
//! |---|---|---|
//! | the supervisor's: the cgroup its launcher started it in under an adopted parent, otherwise `<base>/`[`SUPERVISOR_LEAF`] | `mur`, its scope watchers, the session network-namespace holders | none |
//! | `murmur-<pid>-p`, the launch cgroup under an adopted parent ([`delegated_base`]), a sibling of the supervisor's; it is the base | nothing directly: the two capsule cgroups below | none |
//! | `<base>/murmur-<session>-<pid>-<n>`, the session cgroup ([`prepare_scope`]) | shell commands, `murmur:process` programs and every process they start | `memory.max`, `memory.swap.max`, `pids.max`, `cpu.max`, `io.max` |
//! | `<base>/murmur-<session>-workers-<pid>-<n>`, the guest-worker cgroup ([`prepare_worker_scope`]) | the `driver`, `tools` and `hooks` guest workers and their PID-namespace relays | `memory.max`, `memory.swap.max`, `pids.max`, `cpu.max` |
//!
//! Under an adopted parent `mur` never writes its own pid into a cgroup the launch creates, so the
//! launch removes no cgroup it was ever in, and the exit hook kills `murmur-<pid>-p` without moving
//! `mur` first. A limit on the launcher's cgroup bounds `mur` and a capsule child until the child's
//! `pre_exec` moves it, and never the capsule cgroups, which are in a sibling subtree.
//!
//! The two capsule cgroups each carry the declared values on their own, so a capsule as a whole
//! stays under twice each one. Kept apart, a shell fork bomb or memory hog cannot starve or
//! OOM-kill the driver, and the session cgroup's counters (read for one shell call's attribution)
//! never move for a worker. `io.max` is on the session cgroup only: it is best effort and reported
//! per session, and a second unreported ceiling would claim what nothing checks.
//!
//! `resources::apply_hard_rlimits` bounds each spawned process individually. That is necessary
//! and not sufficient: `RLIMIT_NPROC` is a **per-uid** ceiling, checked against every thread the
//! uid owns on the host, so it cannot bound one tree, and no rlimit bounds *aggregate* memory or
//! CPU across a tree at all. A cgroup v2 scope does exactly what rlimits structurally cannot:
//! `pids.max`, `memory.max` and `cpu.max` apply to every task in the scope together, and the
//! kernel enforces them at fork/allocate time rather than after the fact. `memory.swap.max` is
//! written as [`SCOPE_SWAP_MAX`] beside `memory.max`, so the memory ceiling bounds the tree's
//! whole footprint rather than only its resident pages. A spawn that joins a
//! scope therefore gets no `RLIMIT_NPROC` at all, and `pids.max` is its only process bound — see
//! `resources::NprocBound`.
//!
//! ## Install requirement: systemd user cgroup delegation
//!
//! Creating a cgroup requires write access to a cgroup directory, and this runtime has none by
//! default. The usual alternative — start as root, create the cgroup, then drop privileges —
//! is not available here: nothing in this codebase ever runs as root or drops privileges (there
//! is no setuid or privilege-drop path anywhere in `capsule-runtime` or `murmur-cli`), so there
//! is no privileged phase to create a cgroup from. The mechanism that fits how this runtime
//! actually runs is **systemd user delegation**: the user unit or scope `mur` runs under carries
//! `Delegate=yes` for `memory pids cpu io`, which hands the unprivileged user write access to
//! its own cgroup subtree. This is the same mechanism rootless Docker and Podman use for the
//! identical problem. The exact unit configuration is in
//! `docs/content/reference/resource-limits-manual-verification.md`.
//!
//! ## Self-relocation before probing an inherited cgroup
//!
//! cgroup v2 refuses to enable controllers for a cgroup's children while that cgroup still holds
//! tasks, so a bounded child can only be built under a base this process is the *sole* occupant
//! of. An interactive shell's cgroup holds the shell, its pane scope, and everything else the
//! user is running; under `cargo test`, `cargo` stays resident beside every test binary. Stepping
//! aside into [`SUPERVISOR_LEAF`] moves only this process, so co-residency alone makes the base
//! unusable regardless of delegation.
//!
//! [`move_self_into_own_systemd_scope`] asks the systemd *user* manager over the session bus for
//! a freshly created transient scope carrying `Delegate=yes`, moving this process into a
//! brand-new cgroup — a sibling of whatever it left, not a child — that it is the sole occupant
//! of by construction. The step-aside logic below then always succeeds, since nothing else is
//! ever in that scope to contend with.
//!
//! The request is best-effort and silent: with no systemd, no session bus, or a policy denial,
//! the runtime probes whatever cgroup it inherited, exactly as it does when this step is skipped.
//!
//! Before that request, the `parent` module checks whether the process already sits in a cgroup
//! whose parent is a delegated subtree this uid owns — a system unit with `Delegate=yes` and
//! `User=`, or a cgroup namespace rooted at a delegated cgroup — and when every check passes takes
//! it: `<parent>/murmur-<pid>-p` becomes the base, `mur` stays in the cgroup its launcher started
//! it in, and systemd is never asked. Hundreds of launches at once then do not queue on the user
//! manager, and no session bus is needed.
//!
//! ## Fail closed, but only where the threat exists
//!
//! On Linux, a capsule that can spawn *any* subprocess and cannot be given a cgroup
//! refuses to launch (`RuntimeError::CgroupDelegationUnavailable`) rather than running that
//! subprocess tree unbounded. A capsule that declares no subprocess capability at all needs no
//! scope and is never blocked — there is no process tree to bound. On macOS, cgroups cannot
//! exist at all, so this module is inert and the runtime falls back to rlimits-only enforcement
//! with a `W-SEC-010` warning; refusing every launch on the primary development platform for a
//! kernel feature that platform will never have would be a policy, not a protection.
//!
//! ## A scope outlives no runtime
//!
//! Each scope [`CgroupScope::create`] makes on Linux has a watcher: a process forked from the
//! runtime that blocks reading a pipe whose write end only the runtime holds. When the read
//! returns end-of-file — the scope's `Drop` closed it, or the kernel closed it because the runtime
//! died by any means, `SIGKILL` and the OOM killer included — the watcher kills the scope and
//! exits. A parent-death signal would reach only a direct child, and a backgrounded server is a
//! grandchild; the pipe reaches every death at once. The watcher stays in the runtime's own
//! cgroup, never in the scope it kills, and holds none of the runtime's other descriptors, so it
//! keeps no pipe from reaching end-of-file and no port bound.
//!
//! ## Cross-platform shape
//!
//! Following `sandbox.rs`: the types here are defined unconditionally and stay type-checked and
//! unit-testable on macOS, with the *behavior* gated internally by `cfg(target_os = "linux")`
//! and cross-platform-dead surface marked `#[cfg_attr(not(target_os = "linux"), allow(dead_code))]`.
//! Nothing is hidden behind a module-level `cfg`.

use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
#[cfg(target_os = "linux")]
use std::time::Duration;

mod host_setup;
#[cfg(target_os = "linux")]
mod parent;
#[cfg(target_os = "linux")]
mod unit_delegation;
#[cfg(target_os = "linux")]
mod user_scope;

pub use host_setup::{
    burst_warning, open_files_warning, render_launch_host, unused_user_scope_warning, BurstRoute,
    BurstWarning, DelegatedParentReport, DelegatedScopeReport, HostSetup, LaunchHostReport,
    OpenFiles, OpenFilesWarning, ScopeSource, SystemdAnswerReport, UnusedUserScopeWarning,
    UserManagerReport, UserScopeReport, HINT_DELEGATED_SCOPE, OPEN_FILES_FLOOR,
};

use crate::resources::HostResourceLimits;

/// Where the unified cgroup v2 hierarchy is mounted on a conventional host. Only used as the
/// fallback when `/proc/mounts` does not name a `cgroup2` mount explicitly.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const DEFAULT_CGROUP2_MOUNT: &str = "/sys/fs/cgroup";

/// The `cpu.max` period, in microseconds. The kernel's own default; the quota this module
/// writes is expressed against it (`cgroup_cpu_percent * 1000` µs of every 100 000 µs).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const CPU_MAX_PERIOD_US: u64 = 100_000;

/// `memory.swap.max` for every scope: no swap at all.
///
/// `memory.max` alone bounds only resident pages; with `memory.swap.max` at the kernel default
/// `max`, a tree over `cgroup_memory_bytes` is pushed out to swap instead of being OOM-killed and
/// keeps growing there. Zero makes `cgroup_memory_bytes` the tree's whole memory footprint, which
/// is what the manifest field promises.
pub const SCOPE_SWAP_MAX: &str = "0";

/// One cgroup interface file a scope's limits are written to, and the value written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScopeLimit {
    pub(crate) file: &'static str,
    pub(crate) value: String,
    /// Whether a kernel that exposes no such file still yields a bounded scope. Only
    /// `memory.swap.max` is: it is absent when swap support is compiled out or swap accounting
    /// is off at boot, and on such a kernel there is no per-cgroup swap control to write. A file
    /// that exists and refuses the write is fatal either way.
    pub(crate) absent_ok: bool,
}

/// The limit writes a scope is created with, in write order. `io.max` is not among them: it is
/// best-effort and reported separately (see [`CgroupScope::apply_io_max`]). `cpu.max` is among
/// them only when `cgroup_cpu_percent` is set; without it the scope keeps the kernel's
/// `max 100000`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn scope_limits(limits: &HostResourceLimits) -> Vec<ScopeLimit> {
    let required = |file, value| ScopeLimit {
        file,
        value,
        absent_ok: false,
    };
    let mut writes = vec![
        required("memory.max", limits.cgroup_memory_bytes.to_string()),
        ScopeLimit {
            file: "memory.swap.max",
            value: SCOPE_SWAP_MAX.to_string(),
            absent_ok: true,
        },
        required("pids.max", limits.cgroup_pids_max.to_string()),
    ];
    if let Some(percent) = limits.cgroup_cpu_percent {
        writes.push(required(
            "cpu.max",
            format!(
                "{} {CPU_MAX_PERIOD_US}",
                u64::from(percent) * (CPU_MAX_PERIOD_US / 100)
            ),
        ));
    }
    writes
}

/// The writes of an unconfined session's scope: one per `cgroup_*` field `declared` names, and
/// nothing else — no `memory.swap.max` and no default for an undeclared field. `io.max` is
/// written separately, and only when declared.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn declared_scope_limits(
    declared: &murmur_artifact::ResourceCapabilities,
) -> Vec<ScopeLimit> {
    let required = |file, value| ScopeLimit {
        file,
        value,
        absent_ok: false,
    };
    let mut writes = Vec::new();
    if let Some(bytes) = declared.cgroup_memory_bytes {
        writes.push(required("memory.max", bytes.to_string()));
    }
    if let Some(pids) = declared.cgroup_pids_max {
        writes.push(required("pids.max", pids.to_string()));
    }
    if let Some(percent) = declared.cgroup_cpu_percent {
        writes.push(required(
            "cpu.max",
            format!(
                "{} {CPU_MAX_PERIOD_US}",
                u64::from(percent) * (CPU_MAX_PERIOD_US / 100)
            ),
        ));
    }
    writes
}

/// Whether this kernel gives a cgroup a `memory.swap.max` to write, as `mur doctor` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwapControl {
    /// A cgroup on this host carries `memory.swap.max`, so a scope's swap is bounded at
    /// [`SCOPE_SWAP_MAX`].
    Exposed,
    /// A cgroup on this host carries `memory.max` and no `memory.swap.max`: the kernel has no
    /// per-cgroup swap control, and a scope's swap is unbounded.
    Absent,
    /// No cgroup this process can see has the memory controller enabled, so the question cannot
    /// be answered from here. Also the answer off Linux.
    Unknown,
}

/// Probe whether this kernel exposes `memory.swap.max`, without creating or moving anything.
///
/// Walks from this process's own cgroup up to the hierarchy root and answers from the first
/// cgroup that has the memory controller (a `memory.max` file): the file set a cgroup gets is the
/// kernel's, so one cgroup with `memory.max` and no `memory.swap.max` speaks for every scope this
/// host would create.
#[must_use]
pub fn probe_swap_control() -> SwapControl {
    #[cfg(not(target_os = "linux"))]
    {
        SwapControl::Unknown
    }

    #[cfg(target_os = "linux")]
    {
        let mount = std::fs::read_to_string("/proc/mounts")
            .map(|contents| parse_cgroup2_mount(&contents))
            .unwrap_or_else(|_| DEFAULT_CGROUP2_MOUNT.to_string());
        let Some(own) = std::fs::read_to_string("/proc/self/cgroup")
            .ok()
            .and_then(|contents| parse_unified_cgroup_path(&contents))
        else {
            return SwapControl::Unknown;
        };
        let root = PathBuf::from(mount);
        let mut dir = root.join(own.trim_start_matches('/'));
        loop {
            if dir.join("memory.max").exists() {
                return if dir.join("memory.swap.max").exists() {
                    SwapControl::Exposed
                } else {
                    SwapControl::Absent
                };
            }
            if dir == root || !dir.pop() || !dir.starts_with(&root) {
                return SwapControl::Unknown;
            }
        }
    }
}

/// How many swap areas `/proc/swaps` lists as active, or `None` where it cannot be read.
#[must_use]
pub fn active_swap_areas() -> Option<usize> {
    let contents = std::fs::read_to_string("/proc/swaps").ok()?;
    Some(count_swap_areas(&contents))
}

/// Count the device lines in `/proc/swaps` contents, below its one header line.
fn count_swap_areas(contents: &str) -> usize {
    contents
        .lines()
        .skip(1)
        .filter(|line| !line.trim().is_empty())
        .count()
}

/// Controllers that must be delegated and settable. `io` is deliberately absent: it is
/// best-effort (see [`CgroupScope::apply_io_max`]).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const REQUIRED_CONTROLLERS: &[&str] = &["memory", "pids", "cpu"];

/// Name of the leaf cgroup the runtime moves *itself* into when its delegated base still holds
/// processes. cgroup v2's "no internal processes" rule forbids enabling controllers in a
/// cgroup's `subtree_control` while that cgroup directly contains tasks, so the manager has to
/// step down into its own leaf first — the same move rootless Podman/Docker make.
///
/// It holds `mur`, the scope watchers and the session network-namespace holders, and carries no
/// declared limit. Shell commands run in the session cgroup beside it and guest workers in the
/// guest-worker cgroup beside that (see the module documentation).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const SUPERVISOR_LEAF: &str = "murmur-supervisor";

/// A cgroup v2 scope created for one capsule session, holding that session's whole
/// subprocess tree.
///
/// Constructed once per launch (never per subprocess) so that `pids.max` and `memory.max` bound
/// the tree *in aggregate* — a per-call scope would let N sequential shell calls each spend the
/// full budget, which is precisely the aggregate case rlimits already fail to cover.
#[derive(Debug)]
pub(crate) struct CgroupScope {
    /// Absolute path of the scope directory, e.g.
    /// `/sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/mur.scope/murmur-ses_abc123`.
    path: PathBuf,
    /// `cgroup.procs`, opened write-only in the **parent** before any fork. The forked child's
    /// `pre_exec` closure only ever writes its own pid to this already-open descriptor — it
    /// never performs a path lookup, matching how `sandbox.rs` pre-opens its Landlock fds rather
    /// than opening paths inside `pre_exec`.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    procs_fd: Option<std::os::fd::OwnedFd>,
    /// Who is inside the scope right now, which decides whether a counter delta can be pinned on
    /// one call. Behind its own `Arc` so a [`ScopeOccupancy`] can outlive the borrow it was
    /// taken from and move to a demoted command's thread.
    occupancy: Arc<Occupancy>,
    /// The process that kills the scope once the runtime is gone. `None` off Linux and for a
    /// scope with no directory.
    #[cfg(target_os = "linux")]
    watcher: Option<ScopeWatcher>,
}

/// The scope's occupancy counters.
///
/// The scope's kill/denial counters are shared by every process in it, so a delta read across one
/// call's window is evidence about that call only when nothing else ran in the scope during the
/// window. These two counters are what answer that.
#[derive(Debug, Default)]
struct Occupancy {
    /// Shell commands and `murmur:process` programs inside the scope now.
    occupants: AtomicU64,
    /// Entries since the scope was created. Never decremented: a later entry is visible as a
    /// higher number even after it has left.
    entries: AtomicU64,
}

impl Occupancy {
    /// Mark one spawn as inside the scope until the returned guard drops.
    fn enter(self: &Arc<Self>) -> ScopeOccupancy {
        // Every access is `SeqCst`, and `entries` is read on both sides of the `occupants`
        // increment. An entry that raced in between the two increments — counted in one, not yet
        // in the other — moves `entries` past what was read first, so neither call can think it
        // was alone while the other was already on its way in.
        let entries_before = self.entries.load(Ordering::SeqCst);
        let others_inside = self.occupants.fetch_add(1, Ordering::SeqCst) > 0;
        let sequence = self.entries.fetch_add(1, Ordering::SeqCst);
        ScopeOccupancy {
            occupancy: Arc::clone(self),
            alone_at_entry: !others_inside && sequence == entries_before,
            sequence,
        }
    }
}

/// One spawn's stay inside a [`CgroupScope`]. Leaves the scope on drop.
///
/// Held for as long as the process it was taken for runs — a demoted command carries it to its
/// own thread — so a sibling's window overlaps it exactly when the two processes did.
#[derive(Debug)]
pub(crate) struct ScopeOccupancy {
    occupancy: Arc<Occupancy>,
    alone_at_entry: bool,
    sequence: u64,
}

impl ScopeOccupancy {
    /// Whether this spawn had the scope to itself from entry until now: nobody was inside when it
    /// entered, and nobody has entered since.
    pub(crate) fn exclusive(&self) -> bool {
        self.alone_at_entry && self.occupancy.entries.load(Ordering::SeqCst) == self.sequence + 1
    }
}

impl Drop for ScopeOccupancy {
    fn drop(&mut self) {
        self.occupancy.occupants.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Snapshot of the kernel-maintained kill/denial counters on a scope.
///
/// Read before and after a subprocess runs, so attribution rests on the *delta* for that call
/// rather than on a session-cumulative total that any earlier call could have moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct CgroupEventCounters {
    /// `memory.events`' `oom_kill` — tasks the kernel killed for exceeding `memory.max`.
    pub(crate) oom_kill: u64,
    /// `pids.events`' `max` — forks refused for exceeding `pids.max`.
    pub(crate) pids_max: u64,
}

impl CgroupEventCounters {
    /// The named limit this delta unambiguously attributes to, or `None`.
    ///
    /// Both counters are maintained by the kernel and incremented only by the condition they
    /// name, so a nonzero delta is evidence rather than inference — the property that makes
    /// these two safe to report where a bare `SIGKILL` is not (see
    /// [`crate::resources::limit_from_signal`]).
    ///
    /// The evidence is about the scope, not about any one process in it. A delta read across one
    /// call's window is about that call only when the call was alone in the scope for the whole
    /// window ([`ScopeOccupancy::exclusive`]); `shell::attribute_resource_limit` is where that
    /// rule is applied.
    pub(crate) fn attribution_since(&self, before: Self) -> Option<&'static str> {
        if self.oom_kill > before.oom_kill {
            return Some("cgroup_memory_bytes");
        }
        if self.pids_max > before.pids_max {
            return Some("cgroup_pids_max");
        }
        None
    }
}

/// Whether the declared `capabilities.resources.cgroup_io_bytes_per_sec` ceiling is actually on
/// this session's cgroup scope.
///
/// Four states rather than a `bool` because "the write failed" and "there was never a scope to
/// write to" are different findings with different remediations, and neither is the same as "this
/// value was never established". [`Self::NotProbed`] is the `Default` so a report nobody filled in
/// claims nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum IoMaxStatus {
    /// The `io.max` write succeeded against the device backing the workdir. The ceiling is on the
    /// scope.
    Enforced,
    /// A scope exists and the `io.max` write did not succeed. `memory.max` and `pids.max` are
    /// still enforced on it, and so is `cpu.max` when `cgroup_cpu_percent` sets a cap; I/O
    /// bandwidth is not bounded. What `W-SEC-021` reports.
    Unavailable,
    /// No scope was asked for: either this capsule declares no way to reach a subprocess,
    /// or this is not Linux, where cgroups cannot exist. Not a shortfall — there is no process
    /// tree for a ceiling to apply to.
    NotRequired,
    /// Nobody asked. The `Default`, so a [`IoMaxReport`] that was constructed rather than measured
    /// asserts nothing about the host.
    #[default]
    NotProbed,
}

/// The declared I/O ceiling and what became of it, carried into `--explain-scope`, into
/// `session_start.effective_grants` and into `W-SEC-021`.
///
/// `io.max` is non-fatal, so a ceiling that did not apply refuses nothing. This value is what
/// carries that outcome alongside the claim, so the manifest's declared ceiling and what the
/// kernel accepted cannot disagree in silence.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize)]
pub struct IoMaxReport {
    /// The effective `capabilities.resources.cgroup_io_bytes_per_sec`, after
    /// [`HostResourceLimits::resolve`] has applied its default. Reported whatever the status, so a
    /// reader can see what was asked for as well as what happened to it.
    pub declared_bytes_per_sec: u64,
    /// What happened to it.
    pub status: IoMaxStatus,
    /// Why, for every status but [`IoMaxStatus::Enforced`]. Absent from the JSON when there is
    /// nothing to say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl IoMaxReport {
    /// The ceiling applied.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn enforced(declared_bytes_per_sec: u64) -> Self {
        Self {
            declared_bytes_per_sec,
            status: IoMaxStatus::Enforced,
            reason: None,
        }
    }

    /// A scope exists and the ceiling is not on it.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn unavailable(declared_bytes_per_sec: u64, reason: impl Into<String>) -> Self {
        Self {
            declared_bytes_per_sec,
            status: IoMaxStatus::Unavailable,
            reason: Some(reason.into()),
        }
    }

    /// No cgroup scope is required because this capsule can reach no subprocess.
    ///
    /// Public, and takes no reason argument: `mur run --explain-scope` has to produce the
    /// byte-for-byte report a launch produces — `trace.rs`'s `session_start_effective_grants_match_explain_scope_json`
    /// asserts the two objects are equal — so the wording lives here rather than once per caller.
    #[must_use]
    pub fn no_scope_required(declared_bytes_per_sec: u64) -> Self {
        Self::not_required(declared_bytes_per_sec, NO_SCOPE_REASON)
    }

    /// No scope was asked for. Always carries its reason: "not required" is the one status whose
    /// two causes — a capsule that can spawn nothing, and a platform with no cgroups — a reader
    /// cannot tell apart from the status alone.
    fn not_required(declared_bytes_per_sec: u64, reason: impl Into<String>) -> Self {
        Self {
            declared_bytes_per_sec,
            status: IoMaxStatus::NotRequired,
            reason: Some(reason.into()),
        }
    }
}

/// Whether this session's subprocesses get a delegated cgroup v2 scope, the precondition every
/// capsule that can run a subprocess is refused without (`E-RUN-012`).
///
/// [`Self::NotProbed`] is the `Default` so a report nobody filled in claims nothing, on
/// [`IoMaxStatus`]'s terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CgroupScopeStatus {
    /// A child cgroup was created under the delegated base: at launch the session's scope, under
    /// `--explain-scope` and `mur doctor` a throwaway one removed again.
    Delegated,
    /// No child cgroup could be created, so a launch of a capsule that needs one is refused with
    /// `E-RUN-012`. Never seen at launch: a refused launch writes no `session_start`.
    Unavailable,
    /// No scope was asked for: the capsule declares no way to run a subprocess, or this is
    /// not Linux.
    NotRequired,
    /// Nobody asked. The `Default`.
    #[default]
    NotProbed,
}

/// What became of this session's cgroup scope, carried into `--explain-scope`, into
/// `session_start.effective_grants.cgroup_scope` and into `mur doctor`'s `cgroup scope:` line.
///
/// Filled from a performed operation, never inferred: at launch from [`prepare_scope`]'s outcome,
/// under `--explain-scope` and `mur doctor` from [`probe_scope`], which creates and removes a
/// child cgroup through the same calls a launch makes.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize)]
pub struct CgroupScopeReport {
    /// What happened.
    pub status: CgroupScopeStatus,
    /// The symbolic errno of the call that failed, for [`CgroupScopeStatus::Unavailable`] when
    /// that call left one (`EROFS`, `EACCES`, …). Absent from the JSON otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub errno: Option<String>,
    /// Why, for [`CgroupScopeStatus::Unavailable`] and [`CgroupScopeStatus::NotRequired`]. For
    /// `unavailable` it is the reason text `E-RUN-012` prints on the same host. Absent from the
    /// JSON for `delegated`, which carries no path because the path differs between processes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl CgroupScopeReport {
    /// A child cgroup was created.
    fn delegated() -> Self {
        Self {
            status: CgroupScopeStatus::Delegated,
            errno: None,
            reason: None,
        }
    }

    /// No child cgroup could be created, for the reason `error` gives.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn unavailable(error: &CgroupError) -> Self {
        Self {
            status: CgroupScopeStatus::Unavailable,
            errno: error.errno.map(crate::network_namespace::errno_label),
            reason: Some(error.message.clone()),
        }
    }

    /// No scope was asked for, for `reason`.
    fn not_required(reason: &str) -> Self {
        Self {
            status: CgroupScopeStatus::NotRequired,
            errno: None,
            reason: Some(reason.to_string()),
        }
    }

    /// No scope is required because this capsule can reach no subprocess. Public on
    /// [`IoMaxReport::no_scope_required`]'s terms.
    #[must_use]
    pub fn no_scope_required() -> Self {
        Self::not_required(NO_CGROUP_SCOPE_REASON)
    }

    /// The report for a scope [`prepare_scope`] returned: delegated when it created one, not
    /// required otherwise.
    fn of_prepared(scope: Option<&Arc<CgroupScope>>, required: bool) -> Self {
        match (scope, required) {
            (Some(_), _) => Self::delegated(),
            (None, false) => Self::no_scope_required(),
            (None, true) => Self::not_required(NOT_LINUX_CGROUP_REASON),
        }
    }
}

/// The `cgroup scope:` line `--explain-scope` and `mur doctor` print, without indentation or a
/// trailing newline, so the two cannot word one answer differently.
#[must_use]
pub fn render_cgroup_scope(report: &CgroupScopeReport) -> String {
    let status = match report.status {
        CgroupScopeStatus::Delegated => "delegated",
        CgroupScopeStatus::Unavailable => "unavailable",
        CgroupScopeStatus::NotRequired => "not-required",
        CgroupScopeStatus::NotProbed => "not-probed",
    };
    match (&report.errno, &report.reason) {
        (Some(errno), Some(reason)) => {
            format!("cgroup scope: {status} ({errno}) \u{2014} {reason}")
        }
        (Some(errno), None) => format!("cgroup scope: {status} ({errno})"),
        (None, Some(reason)) => format!("cgroup scope: {status} \u{2014} {reason}"),
        (None, None) => format!("cgroup scope: {status}"),
    }
}

/// Why a cgroup operation failed: the message an operator reads inside `E-RUN-012`, and the errno
/// of the call that failed when it left one.
///
/// Displays as [`Self::message`] alone, so carrying the errno out changes no refusal's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CgroupError {
    /// The reason, verbatim as `E-RUN-012` prints it.
    pub(crate) message: String,
    /// `raw_os_error()` of the failing call, `None` where the failure was no system call.
    pub(crate) errno: Option<i32>,
}

impl CgroupError {
    /// `message`, caused by `error`.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn io(message: String, error: &std::io::Error) -> Self {
        Self {
            message,
            errno: error.raw_os_error(),
        }
    }
}

impl std::fmt::Display for CgroupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<String> for CgroupError {
    fn from(message: String) -> Self {
        Self {
            message,
            errno: None,
        }
    }
}

impl From<CgroupError> for String {
    fn from(error: CgroupError) -> Self {
        error.message
    }
}

/// [`CgroupScopeReport::reason`] for the two `not-required` causes, worded for the scope rather
/// than for the I/O ceiling [`NO_SCOPE_REASON`] speaks of.
const NO_CGROUP_SCOPE_REASON: &str = "this capsule declares no way to run a subprocess, so \
     a launch creates no cgroup scope for it";
const NOT_LINUX_CGROUP_REASON: &str =
    "cgroups are a Linux mechanism and this host has none, so a launch creates no cgroup scope";

/// Reason text for the two [`IoMaxStatus::NotRequired`] causes, in one place so `prepare_scope`
/// and [`probe_scope`] cannot word the same finding differently.
const NO_SCOPE_REASON: &str = "this capsule declares no way to run a subprocess, so it is \
     given no cgroup scope and there is no process tree for an I/O ceiling to apply to";
/// Why an unconfined session that can start a subprocess has no scope, as `cgroup_scope` and as
/// `io_max` say it.
const UNCONFINED_NO_CGROUP_SCOPE_REASON: &str = "this session runs unconfined and \
     capabilities.resources declares no cgroup field, so a launch creates no cgroup scope for it";
const UNCONFINED_NO_SCOPE_REASON: &str = "this session runs unconfined and \
     capabilities.resources declares no cgroup field, so it is given no cgroup scope and no \
     I/O ceiling applies";

/// Why an unconfined session's scope carries no `io.max`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const UNCONFINED_IO_UNDECLARED_REASON: &str = "this session runs unconfined and \
     capabilities.resources declares no cgroup_io_bytes_per_sec, so its cgroup scope writes no \
     io.max";
#[cfg_attr(target_os = "linux", allow(dead_code))]
const NOT_LINUX_REASON: &str =
    "cgroups are a Linux mechanism and this host has none, so no io.max ceiling can exist here";

/// The message `W-SEC-021` carries, minus the limits still enforced and the reason the host gave.
const IO_MAX_UNAVAILABLE_WARNING: &str = "the declared \
capabilities.resources.cgroup_io_bytes_per_sec ceiling did not apply to this session's cgroup \
scope, so this capsule's subprocess tree has no I/O bandwidth bound";

/// Pure decision for the unenforced-`io.max` warning, split out of
/// [`warn_for_unenforced_io_max`] the same way `sandbox::aggregate_bounding_warning` is split out
/// of its emitter, so a test can assert it without capturing stderr.
///
/// Fires on [`IoMaxStatus::Unavailable`] alone. `NotRequired` is not a shortfall and `NotProbed`
/// is not a finding, so neither warns. `cpu_capped` is whether the scope carries a `cpu.max`
/// write ([`HostResourceLimits::cgroup_cpu_percent`] is set), so the message names only the
/// limits that are in force.
pub(crate) fn io_max_warning(
    report: &IoMaxReport,
    cpu_capped: bool,
) -> Option<(&'static str, String)> {
    if report.status != IoMaxStatus::Unavailable {
        return None;
    }
    let declared = report.declared_bytes_per_sec;
    let reason = report.reason.as_deref().unwrap_or("no reason reported");
    let enforced = if cpu_capped {
        "memory.max, pids.max and cpu.max"
    } else {
        "memory.max and pids.max"
    };
    Some((
        murmur_artifact::W_SEC_021,
        format!(
            "{IO_MAX_UNAVAILABLE_WARNING}; {enforced} are still enforced on the scope \
             (declared {declared} bytes/s): {reason}"
        ),
    ))
}

/// Fires at every launch, not just once.
pub(crate) fn warn_for_unenforced_io_max(
    workdir: &crate::workdir_fs::WorkdirRoot,
    report: &IoMaxReport,
    cpu_capped: bool,
) {
    if let Some((code, message)) = io_max_warning(report, cpu_capped) {
        let link = murmur_artifact::security_warning_link(code);
        crate::runtime_err!("[capsule-runtime] warning[{code}]: {message} ({link})");
        crate::agent::append_bootstrap_log(
            workdir,
            &format!("[capability-policy] warning[{code}]: {message} ({link})"),
        );
    }
}

/// What [`prepare_scope`] establishes: the scope, and what became of its I/O ceiling.
///
/// A struct rather than a tuple so the two values cannot be swapped at a call site, and so a
/// caller cannot take the scope without also being handed the ceiling's outcome.
#[derive(Debug)]
pub(crate) struct PreparedScope {
    /// The scope, or `None` where none was required or none can exist.
    pub(crate) scope: Option<Arc<CgroupScope>>,
    /// Whether the declared `io.max` ceiling applied, established by performing the write rather
    /// than by inferring it.
    pub(crate) io_max: IoMaxReport,
    /// What [`Self::scope`] is, as `session_start.effective_grants.cgroup_scope` records it.
    pub(crate) cgroup_scope: CgroupScopeReport,
}

/// Decide-and-create entry point, called once per launch before any WASM is instantiated.
///
/// * `required == false` (the capsule declares no way to spawn a subprocess) → `Ok(None)`
///   on every platform. There is no process tree to bound, so demanding host configuration here
///   would be a regression for WASM-only capsules with nothing to show for it.
/// * non-Linux → `Ok(None)` always. Never an error: cgroups are structurally impossible there,
///   not a host misconfiguration.
/// * Linux and required → probe delegation and create the scope; `Err(reason)` if the host
///   cannot delegate one, which the caller turns into
///   [`crate::errors::RuntimeError::CgroupDelegationUnavailable`].
///
/// The returned [`PreparedScope`] always carries an [`IoMaxReport`], on every one of those paths:
/// the declared I/O ceiling is reported as applying, as not applying, or as not required, and
/// never left silent.
///
/// `declares_io_limit` is whether the capsule declares `cgroup_io_bytes_per_sec`, which
/// [`delegated_base`] reads if this is the process's first resolution.
pub(crate) fn prepare_scope(
    required: bool,
    limits: &HostResourceLimits,
    declares_io_limit: bool,
    session_id: &str,
    workdir: &Path,
) -> Result<PreparedScope, String> {
    if !required {
        return Ok(PreparedScope {
            scope: None,
            io_max: IoMaxReport::no_scope_required(limits.cgroup_io_bytes_per_sec),
            cgroup_scope: CgroupScopeReport::of_prepared(None, false),
        });
    }
    #[cfg(target_os = "linux")]
    {
        #[cfg(test)]
        if FORCE_DELEGATION_FAILURE.with(std::cell::Cell::get) {
            return Err("forced: delegation refused by the test seam".to_string());
        }
        let (scope, io_max) = CgroupScope::create(
            &scope_limits(limits),
            IoMaxWrite::Declared(limits.cgroup_io_bytes_per_sec),
            declares_io_limit,
            &scope_dir_name(session_id),
            workdir,
        )?;
        let scope = Arc::new(scope);
        Ok(PreparedScope {
            cgroup_scope: CgroupScopeReport::of_prepared(Some(&scope), true),
            scope: Some(scope),
            io_max,
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (declares_io_limit, session_id, workdir);
        Ok(PreparedScope {
            scope: None,
            io_max: IoMaxReport::not_required(limits.cgroup_io_bytes_per_sec, NOT_LINUX_REASON),
            cgroup_scope: CgroupScopeReport::of_prepared(None, true),
        })
    }
}

/// The session's or a plan's scope for `policy`: [`prepare_scope`] with the resolved limits on a
/// contained session, and on an unconfined one (a `containment_floor` of
/// [`murmur_artifact::ContainmentClass::Unconfined`]) a scope that writes only the `cgroup_*`
/// fields `capabilities.resources` declares. [`requires_process_bounding`] decides whether one is
/// required either way.
pub(crate) fn prepare_policy_scope(
    policy: &crate::types::CapabilityPolicy,
    session_id: &str,
    workdir: &Path,
) -> Result<PreparedScope, String> {
    let required = requires_process_bounding(policy);
    let declares_io_limit = declares_io_limit(policy);
    if policy.containment_floor != murmur_artifact::ContainmentClass::Unconfined {
        return prepare_scope(
            required,
            &policy.resources,
            declares_io_limit,
            session_id,
            workdir,
        );
    }
    let reported_bytes_per_sec = policy.resources.cgroup_io_bytes_per_sec;
    if !required {
        let (io_max, cgroup_scope) = unrequired_scope_reports(policy);
        return Ok(PreparedScope {
            scope: None,
            io_max,
            cgroup_scope,
        });
    }
    #[cfg(target_os = "linux")]
    {
        #[cfg(test)]
        if FORCE_DELEGATION_FAILURE.with(std::cell::Cell::get) {
            return Err("forced: delegation refused by the test seam".to_string());
        }
        let declared = &policy.declared_resources;
        let io = match declared.cgroup_io_bytes_per_sec {
            Some(bytes_per_sec) => IoMaxWrite::Declared(bytes_per_sec),
            None => IoMaxWrite::Undeclared(reported_bytes_per_sec),
        };
        let (scope, io_max) = CgroupScope::create(
            &declared_scope_limits(declared),
            io,
            declares_io_limit,
            &scope_dir_name(session_id),
            workdir,
        )?;
        let scope = Arc::new(scope);
        Ok(PreparedScope {
            cgroup_scope: CgroupScopeReport::of_prepared(Some(&scope), true),
            scope: Some(scope),
            io_max,
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (session_id, workdir);
        Ok(PreparedScope {
            scope: None,
            io_max: IoMaxReport::not_required(reported_bytes_per_sec, NOT_LINUX_REASON),
            cgroup_scope: CgroupScopeReport::of_prepared(None, true),
        })
    }
}

/// The guest-worker cgroup for `policy`'s session: `murmur-<session>-workers-<pid>-<n>` beside
/// the session cgroup, holding the session's guest workers and their relays and nothing else.
///
/// Created with the session cgroup's limit writes: on a contained session [`scope_limits`] of the
/// resolved limits (`memory.max`, `memory.swap.max`, `pids.max`, `cpu.max` when
/// `cgroup_cpu_percent` is set), on an unconfined one [`declared_scope_limits`]. Never `io.max`
/// ([`IoMaxWrite::Omitted`]). Every write is fatal as for the session cgroup, and the refusal names
/// the directory.
///
/// `Ok(None)` when [`requires_process_bounding`] does not hold and off Linux. Staging calls it once
/// per session, after [`await_delegated_base`] and before any guest worker is forked, only when
/// the session has guest workers.
pub(crate) fn prepare_worker_scope(
    policy: &crate::types::CapabilityPolicy,
    session_id: &str,
) -> Result<Option<Arc<CgroupScope>>, String> {
    if !requires_process_bounding(policy) {
        return Ok(None);
    }
    #[cfg(target_os = "linux")]
    {
        #[cfg(test)]
        if FORCE_DELEGATION_FAILURE.with(std::cell::Cell::get) {
            return Err("forced: delegation refused by the test seam".to_string());
        }
        let limits = if policy.containment_floor == murmur_artifact::ContainmentClass::Unconfined {
            declared_scope_limits(&policy.declared_resources)
        } else {
            scope_limits(&policy.resources)
        };
        let path =
            delegated_base(declares_io_limit(policy))?.join(worker_scope_dir_name(session_id));
        let (scope, _) = CgroupScope::create_at(path.clone(), &limits, IoMaxWrite::Omitted, &path)
            .map_err(|reason| {
                format!(
                    "the guest-worker cgroup {} could not be set up: {reason}",
                    path.display()
                )
            })?;
        Ok(Some(Arc::new(scope)))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = session_id;
        Ok(None)
    }
}

/// The `io.max` and `cgroup_scope` reports of a session given no scope: the no-scope-required
/// pair, or for an unconfined session that can start a subprocess and declares no `cgroup_*`
/// field, the reason that is.
fn unrequired_scope_reports(
    policy: &crate::types::CapabilityPolicy,
) -> (IoMaxReport, CgroupScopeReport) {
    let reported_bytes_per_sec = policy.resources.cgroup_io_bytes_per_sec;
    let has_route = crate::runtime::has_subprocess_route_at_staging(policy);
    if policy.containment_floor == murmur_artifact::ContainmentClass::Unconfined && has_route {
        return (
            IoMaxReport::not_required(reported_bytes_per_sec, UNCONFINED_NO_SCOPE_REASON),
            CgroupScopeReport::not_required(UNCONFINED_NO_CGROUP_SCOPE_REASON),
        );
    }
    (
        IoMaxReport::no_scope_required(reported_bytes_per_sec),
        CgroupScopeReport::no_scope_required(),
    )
}

/// Whether a scope writes `io.max`, and the ceiling it writes or reports.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Clone, Copy)]
enum IoMaxWrite {
    /// Write this ceiling.
    Declared(u64),
    /// An unconfined session declared no `cgroup_io_bytes_per_sec`: write nothing, and report the
    /// resolved value as not required.
    Undeclared(u64),
    /// The guest-worker cgroup: write nothing and report nothing. The session cgroup's
    /// [`IoMaxReport`] is the only `io.max` outcome a session records.
    Omitted,
}

/// What [`probe_scope`] found: whether a launch would get its cgroup scope here, and whether the
/// declared `io.max` ceiling would apply on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeProbe {
    /// Whether a child cgroup could be created under the delegated base.
    pub cgroup_scope: CgroupScopeReport,
    /// Whether the `io.max` write succeeded on it.
    pub io_max: IoMaxReport,
}

/// Answers "would a launch get its cgroup scope here, and would the declared `io.max` ceiling
/// apply on it?" by doing what a launch does, against a throwaway cgroup created and removed
/// inside this call: [`delegated_base`], then the scope directory through the same
/// [`create_scope_dir`] [`prepare_scope`] calls, then the `io.max` write.
///
/// The diagnostic half of [`prepare_scope`], for `mur run --explain-scope` and `mur doctor`, which
/// run before any workdir exists and before any session is staged. `required` is
/// [`requires_process_bounding`] for the capsule: without it nothing is attempted and both answers
/// are `not-required`, the reports a launch writes for such a capsule. A failure carries the
/// reason `E-RUN-012` prints, so `--explain-scope` and the refusal word it identically.
///
/// Inferring the `io.max` answer from "is the `io` controller delegated" is wrong: the write can
/// fail for a device the block layer will not accept (tmpfs, overlayfs, a device-mapper stack) on
/// a host whose `io` controller is delegated perfectly well. Only performing the write answers it.
///
/// `workdir` need not exist. The device is resolved from its nearest existing ancestor, so the
/// probe names the device a launch would use without creating anything.
///
/// Off Linux both answers are `not-required`. Whatever the outcome, the throwaway directory does
/// not survive the call. Never run at launch: a launch learns the same answer from
/// [`prepare_scope`].
#[must_use]
pub fn probe_scope(
    required: bool,
    limits: &HostResourceLimits,
    declares_io_limit: bool,
    workdir: &Path,
) -> ScopeProbe {
    let declared = limits.cgroup_io_bytes_per_sec;
    if !required {
        return ScopeProbe {
            cgroup_scope: CgroupScopeReport::no_scope_required(),
            io_max: IoMaxReport::no_scope_required(declared),
        };
    }
    #[cfg(target_os = "linux")]
    {
        let base = match delegated_base(declares_io_limit) {
            Ok(base) => base,
            Err(error) => {
                return ScopeProbe {
                    cgroup_scope: CgroupScopeReport::unavailable(&error),
                    io_max: IoMaxReport::unavailable(
                        declared,
                        format!("no delegated cgroup base to write io.max into: {error}"),
                    ),
                }
            }
        };
        let path = base.join(scope_dir_name("explain-scope"));
        if let Err(error) = create_scope_dir(&path) {
            return ScopeProbe {
                cgroup_scope: CgroupScopeReport::unavailable(&scope_dir_refusal(&path, &error)),
                io_max: IoMaxReport::unavailable(
                    declared,
                    format!(
                        "could not create a throwaway cgroup at {}: {error}",
                        path.display()
                    ),
                ),
            };
        }
        let io_max = write_io_max(&path, declared, workdir);
        // Best-effort by necessity and not by preference: the scope holds no tasks, so the only
        // way this fails is a host that took the directory away underneath us.
        let _ = std::fs::remove_dir(&path);
        ScopeProbe {
            cgroup_scope: CgroupScopeReport::delegated(),
            io_max,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (declares_io_limit, workdir);
        ScopeProbe {
            cgroup_scope: CgroupScopeReport::not_required(NOT_LINUX_CGROUP_REASON),
            io_max: IoMaxReport::not_required(declared, NOT_LINUX_REASON),
        }
    }
}

/// `mkdir` of a scope directory, an existing one accepted: the one call [`prepare_scope`] and
/// [`probe_scope`] both make to learn whether a child cgroup can be created.
#[cfg(target_os = "linux")]
fn create_scope_dir(path: &Path) -> std::io::Result<()> {
    match std::fs::create_dir(path) {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => Err(error),
        _ => Ok(()),
    }
}

/// The `E-RUN-012` reason for a scope directory [`create_scope_dir`] could not create.
#[cfg(target_os = "linux")]
fn scope_dir_refusal(path: &Path, error: &std::io::Error) -> CgroupError {
    CgroupError::io(
        format!(
            "could not create cgroup scope at {}: {error}",
            path.display()
        ),
        error,
    )
}

/// What `mur run --explain-scope` reports for `policy`'s cgroup scope and `io.max`, on the terms
/// a launch reports them: [`probe_scope`] for a contained session, and for an unconfined one the
/// no-scope reports when it declares no `cgroup_*` field, else the probe with `io.max` written
/// only when `cgroup_io_bytes_per_sec` is declared.
#[must_use]
pub fn explain_scope_probe(policy: &crate::types::CapabilityPolicy, workdir: &Path) -> ScopeProbe {
    let required = requires_process_bounding(policy);
    if policy.containment_floor != murmur_artifact::ContainmentClass::Unconfined {
        return probe_scope(
            required,
            &policy.resources,
            declares_io_limit(policy),
            workdir,
        );
    }
    if !required {
        let (io_max, cgroup_scope) = unrequired_scope_reports(policy);
        return ScopeProbe {
            cgroup_scope,
            io_max,
        };
    }
    let declared_io = policy.declared_resources.cgroup_io_bytes_per_sec;
    let mut probe = probe_scope(
        true,
        &HostResourceLimits {
            cgroup_io_bytes_per_sec: declared_io
                .unwrap_or(policy.resources.cgroup_io_bytes_per_sec),
            ..policy.resources
        },
        declares_io_limit(policy),
        workdir,
    );
    if cfg!(target_os = "linux") && declared_io.is_none() {
        probe.io_max = IoMaxReport::not_required(
            policy.resources.cgroup_io_bytes_per_sec,
            UNCONFINED_IO_UNDECLARED_REASON,
        );
    }
    probe
}

/// Whether `policy`'s manifest declares `capabilities.resources.cgroup_io_bytes_per_sec`, which
/// makes `io` a controller a delegated parent must enable before it is adopted. The resolved
/// limit carries a default whether or not one was declared, so only the declaration counts.
#[must_use]
pub fn declares_io_limit(policy: &crate::types::CapabilityPolicy) -> bool {
    policy.declared_resources.cgroup_io_bytes_per_sec.is_some()
}

/// Does this policy give the capsule any way to run a subprocess at all?
///
/// The exact condition the Linux fail-closed launch refusal keys on: every route
/// [`crate::runtime::has_subprocess_route_at_staging`] counts. The same routes the `E-CAP-005`
/// egress refusal counts, from the same function.
///
/// An unconfined session (a `containment_floor` of
/// [`murmur_artifact::ContainmentClass::Unconfined`]) additionally requires a `cgroup_*` field
/// in `capabilities.resources`: it bounds only what the manifest declares.
pub fn requires_process_bounding(policy: &crate::types::CapabilityPolicy) -> bool {
    let has_route = crate::runtime::has_subprocess_route_at_staging(policy);
    if policy.containment_floor == murmur_artifact::ContainmentClass::Unconfined {
        return has_route && crate::resources::declares_cgroup_limit(&policy.declared_resources);
    }
    has_route
}

impl CgroupScope {
    /// Absolute path of this scope's directory.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Move the **calling** process into this scope.
    ///
    /// Called from inside the forked child's `pre_exec` closure: it writes the child's own pid
    /// to the parent-opened `cgroup.procs` descriptor with a single `write(2)`, formatting the
    /// pid into a stack buffer so the whole path stays allocation-free and async-signal-safe.
    /// Every process the child subsequently forks inherits the scope, which is what makes the
    /// bound apply to the *tree* rather than to one process.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    #[allow(unsafe_code)]
    pub(crate) fn join_current_process(&self) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;

        let Some(fd) = self.procs_fd.as_ref() else {
            return Ok(());
        };

        // SAFETY: `getpid` takes no arguments and cannot fail.
        let pid = unsafe { libc::getpid() };
        let mut buf = [0u8; 24];
        let written = format_pid(pid, &mut buf);

        let mut offset = 0;
        while offset < written {
            // SAFETY: `fd` is an open write-only descriptor owned by `self`, and the slice
            // passed is a live sub-range of the stack buffer above.
            let rc = unsafe {
                libc::write(
                    fd.as_raw_fd(),
                    buf[offset..written].as_ptr().cast::<libc::c_void>(),
                    written - offset,
                )
            };
            if rc < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            offset += rc as usize;
        }
        Ok(())
    }

    /// Mark one spawn as inside this scope until the returned guard drops. Taken before the
    /// counter snapshot a call's attribution is read against.
    pub(crate) fn enter(&self) -> ScopeOccupancy {
        self.occupancy.enter()
    }

    /// Whether [`Self::join_current_process`] moves the caller into this scope, which it does
    /// exactly when the `cgroup.procs` descriptor is open; without it a join returns `Ok(())` and
    /// moves nothing. Every scope [`prepare_scope`] hands out has one. The `RLIMIT_NPROC` decision
    /// keys on this, not on the scope's presence, so a join that places nothing never leaves a
    /// spawn without its process bound.
    pub(crate) fn places_subprocesses(&self) -> bool {
        self.procs_fd.is_some()
    }

    /// Current `memory.events`/`pids.events` counters.
    ///
    /// Must be read while the scope directory still exists — the files vanish with it, which is
    /// why cleanup happens in `Drop` at session end and never right after a child is reaped.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn event_counters(&self) -> CgroupEventCounters {
        CgroupEventCounters {
            oom_kill: read_event_counter(&self.path.join("memory.events"), "oom_kill"),
            pids_max: read_event_counter(&self.path.join("pids.events"), "max"),
        }
    }

    /// The scope's own totals and high-water marks so far. Like [`Self::event_counters`], readable
    /// only while the scope directory exists, which it does after [`Self::kill_all`].
    pub(crate) fn peaks(&self) -> CgroupPeaks {
        if self.path.as_os_str().is_empty() {
            return CgroupPeaks::default();
        }
        CgroupPeaks::read(&self.path)
    }

    /// The declared limit this scope's kernel counters say was reached since it was created, with
    /// the value its interface file holds: `("cgroup_memory_bytes", <memory.max>)` once
    /// `memory.events` counts an `oom_kill`, else `("cgroup_pids_max", <pids.max>)` once
    /// `pids.events` counts a refused fork, else `None`.
    ///
    /// Evidence about whoever lives in the scope, so only a scope with one kind of occupant can
    /// pin it on that occupant: the guest-worker cgroup, which holds workers only, is read this
    /// way. The session cgroup goes through [`ScopeOccupancy`] instead.
    pub(crate) fn reached_limit(&self) -> Option<(&'static str, String)> {
        let field = self
            .event_counters()
            .attribution_since(CgroupEventCounters::default())?;
        let file = match field {
            "cgroup_memory_bytes" => "memory.max",
            _ => "pids.max",
        };
        let value = std::fs::read_to_string(self.path.join(file))
            .map(|value| value.trim().to_string())
            .unwrap_or_else(|_| "unknown".to_string());
        Some((field, value))
    }
}

impl CgroupScope {
    /// Kill every process in this scope, whatever session or process group it put itself in.
    ///
    /// Writes `1` to `cgroup.kill` (Linux 5.14+), which `SIGKILL`s the whole scope in one kernel
    /// operation that races no fork. Where that file does not exist, falls back to freezing the
    /// scope, `SIGKILL`ing every pid `cgroup.procs` lists and thawing it, repeated until the scope
    /// is empty or [`KILL_FALLBACK_DEADLINE`] has passed. Returns as soon as the signals are sent;
    /// [`Self::wait_until_empty`] waits for the processes to be gone.
    ///
    /// The scope is a child of the delegated base, never the runtime's own cgroup, so the runtime
    /// is never in what this kills.
    pub(crate) fn kill_all(&self) -> std::io::Result<()> {
        if self.path.as_os_str().is_empty() {
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        {
            #[cfg(test)]
            let forced = FORCE_KILL_FALLBACK.with(std::cell::Cell::get);
            #[cfg(not(test))]
            let forced = false;
            if !forced {
                match write_existing(&self.path.join("cgroup.kill"), "1") {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    written => return written,
                }
            }
            self.kill_by_freezing()
        }
        #[cfg(not(target_os = "linux"))]
        Ok(())
    }

    /// Whether `cgroup.procs` lists no process, polled until it does or `timeout` passes.
    ///
    /// An exited process leaves `cgroup.procs` when it exits, not when its parent reaps it, so
    /// a killed command the runtime has not yet waited for does not hold this up.
    pub(crate) fn wait_until_empty(&self, timeout: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if self.member_pids().is_empty() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(KILL_POLL_INTERVAL);
        }
    }

    /// Every pid `cgroup.procs` lists now. Empty when the file cannot be read, which is a scope
    /// whose directory is already gone.
    pub(crate) fn member_pids(&self) -> Vec<i32> {
        if self.path.as_os_str().is_empty() {
            return Vec::new();
        }
        member_pids_of(&self.path)
    }

    /// `cgroup.kill` for a kernel that has none: [`kill_cgroup_by_freezing`] on this scope.
    #[cfg(target_os = "linux")]
    fn kill_by_freezing(&self) -> std::io::Result<()> {
        kill_cgroup_by_freezing(&self.path)
    }
}

/// Every pid the `cgroup.procs` of the cgroup at `path` lists now. Empty when the file cannot be
/// read, which is a cgroup whose directory is already gone.
fn member_pids_of(path: &Path) -> Vec<i32> {
    std::fs::read_to_string(path.join("cgroup.procs"))
        .map(|procs| {
            procs
                .lines()
                .filter_map(|line| line.trim().parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// `cgroup.kill` for a kernel that has none, on the cgroup at `path`: freeze, `SIGKILL` each
/// listed pid, thaw, repeated until it lists none or [`KILL_FALLBACK_DEADLINE`] has passed.
///
/// Freezing first stops a listed process from forking a child the loop has not seen, and
/// keeps a pid from being reused between reading it and signalling it. A frozen task still
/// takes `SIGKILL`; it dies once thawed. Only the processes of `path` itself are listed, not
/// those of its descendants.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn kill_cgroup_by_freezing(path: &Path) -> std::io::Result<()> {
    let freeze = path.join("cgroup.freeze");
    let deadline = std::time::Instant::now() + KILL_FALLBACK_DEADLINE;
    loop {
        let pids = member_pids_of(path);
        if pids.is_empty() {
            return Ok(());
        }
        // Best-effort: a kernel without the freezer still gets every listed pid killed.
        let _ = write_existing(&freeze, "1");
        for pid in pids {
            // SAFETY: `kill` takes two integers and dereferences nothing.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        let _ = write_existing(&freeze, "0");
        if std::time::Instant::now() >= deadline {
            return Err(std::io::Error::other(format!(
                "processes were still in {} after {} ms of SIGKILL",
                path.display(),
                KILL_FALLBACK_DEADLINE.as_millis()
            )));
        }
        std::thread::sleep(KILL_POLL_INTERVAL);
    }
}

/// How long [`CgroupScope::kill_all`]'s fallback keeps signalling a scope that is not yet empty.
const KILL_FALLBACK_DEADLINE: std::time::Duration = std::time::Duration::from_secs(2);

/// How often a kill or an emptiness wait re-reads `cgroup.procs`.
const KILL_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(10);

/// Writes `value` to a control file that must already exist, so an absent file reads as
/// `NotFound` rather than as a refused create.
#[cfg(target_os = "linux")]
fn write_existing(path: &Path, value: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let file = std::fs::OpenOptions::new().write(true).open(path)?;
    (&file).write_all(value.as_bytes())
}

// Forces `CgroupScope::kill_all` onto its freeze-and-signal fallback, as on a kernel with no
// `cgroup.kill`. Read on the calling thread, so it reaches a `kill_all` the test calls itself.
#[cfg(all(test, target_os = "linux"))]
thread_local! {
    pub(crate) static FORCE_KILL_FALLBACK: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

// Makes a required `prepare_scope` fail as on a host that cannot delegate a scope. Read on the
// calling thread, so it reaches a `prepare_scope` the test calls itself.
#[cfg(all(test, target_os = "linux"))]
thread_local! {
    pub(crate) static FORCE_DELEGATION_FAILURE: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

impl Drop for CgroupScope {
    /// Kills whatever is still in the scope, then removes the scope directory, best-effort.
    ///
    /// The backstop for a session that never reached `ShellEnforcement::end_session`, which has
    /// already killed the scope on every ordinary path. A cgroup directory can only be removed
    /// once empty, so the removal waits, bounded, for the kill to land; a scope still occupied
    /// after that is logged and moved past rather than retried, because blocking teardown on a
    /// process that will not die would turn a leaked directory into a hung exit.
    fn drop(&mut self) {
        if self.path.as_os_str().is_empty() {
            return;
        }
        if !self.member_pids().is_empty() {
            let _ = self.kill_all();
            self.wait_until_empty(KILL_FALLBACK_DEADLINE);
        }
        // Drop the descriptor before the rmdir so nothing holds the directory open, and reap the
        // watcher, which holds its own descriptors on the scope's files until it exits.
        self.procs_fd = None;
        #[cfg(target_os = "linux")]
        {
            self.watcher = None;
        }
        if let Err(error) = std::fs::remove_dir(&self.path) {
            crate::runtime_err!(
                "[capsule-runtime] note: could not remove cgroup scope {} ({error}); \
                 it will be reclaimed once its last task exits",
                self.path.display()
            );
        }
    }
}

/// The process that kills one scope once nothing holds its lifeline's write end open.
///
/// [`Self::spawn`] forks it from the runtime; dropping this closes the write end and reaps it.
/// See the module documentation, "A scope outlives no runtime".
#[cfg(target_os = "linux")]
#[derive(Debug)]
struct ScopeWatcher {
    /// The lifeline's write end. Opened `O_CLOEXEC`, so no program the runtime execs holds a copy,
    /// and the watcher closes the copy it inherited: its read sees end-of-file exactly when this
    /// is closed or the runtime is gone.
    lifeline: std::sync::Mutex<Option<std::os::fd::OwnedFd>>,
    pid: libc::pid_t,
}

/// The descriptors a watcher kills its scope through, opened by the runtime before the fork:
/// `cgroup.kill` where the kernel has it, else `cgroup.freeze` (when present) and `cgroup.procs`
/// for the freeze-and-signal loop [`CgroupScope::kill_all`] falls back to.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
struct WatcherKill {
    kill: libc::c_int,
    freeze: libc::c_int,
    procs: libc::c_int,
}

#[cfg(target_os = "linux")]
impl ScopeWatcher {
    /// Fork the watcher of the scope at `scope`. Everything it needs is opened here, in the
    /// runtime, so the forked child — one thread of a multithreaded process — runs only
    /// async-signal-safe syscalls on descriptors and stack buffers that already exist.
    #[allow(unsafe_code)]
    fn spawn(scope: &Path) -> std::io::Result<Self> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

        #[cfg(test)]
        let forced = FORCE_KILL_FALLBACK.with(std::cell::Cell::get);
        #[cfg(not(test))]
        let forced = false;
        let kill = if forced {
            None
        } else {
            open_if_present(&scope.join("cgroup.kill"), libc::O_WRONLY)?
        };
        let (freeze, procs) = match kill {
            Some(_) => (None, None),
            None => (
                open_if_present(&scope.join("cgroup.freeze"), libc::O_WRONLY)?,
                Some(open_with(&scope.join("cgroup.procs"), libc::O_RDONLY)?),
            ),
        };
        let devnull = open_with(Path::new("/dev/null"), libc::O_RDWR)?;

        let mut ends = [0 as libc::c_int; 2];
        // SAFETY: `ends` is a two-element array, the size `pipe2` writes into.
        if unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: both descriptors were just returned by the successful `pipe2` above and nothing
        // else owns them.
        let (read_end, write_end) =
            unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) };

        let raw = |fd: &Option<OwnedFd>| fd.as_ref().map_or(-1, AsRawFd::as_raw_fd);
        let plan = WatcherKill {
            kill: raw(&kill),
            freeze: raw(&freeze),
            procs: raw(&procs),
        };
        // Sorted here, before the fork: the child keeps exactly these. The entries are distinct:
        // Rust's startup opens 0-2 when they are closed, so every descriptor opened above is 3 or
        // higher, and the child's `dup2` onto 0-2 replaces none of them.
        let mut keep = [-1 as libc::c_int; 7];
        let mut kept = 0;
        for fd in [
            0,
            1,
            2,
            read_end.as_raw_fd(),
            plan.kill,
            plan.freeze,
            plan.procs,
        ] {
            if fd >= 0 {
                keep[kept] = fd;
                kept += 1;
            }
        }
        keep[..kept].sort_unstable();
        let devnull_fd = devnull.as_raw_fd();
        let read_fd = read_end.as_raw_fd();
        let deadline_ns = KILL_FALLBACK_DEADLINE.as_nanos() as i64;

        // SAFETY: `fork()` from a possibly-multithreaded process is sound as long as the child
        // touches nothing but async-signal-safe primitives. The child runs only `dup2`,
        // `close_range`/`close`, `setpgid`, `sigaction`, `read`, `lseek`, `write`, `kill`,
        // `clock_gettime` and `nanosleep` on descriptors and stack values prepared above, then
        // `_exit`: no allocation, no locks, no stdio, no destructor.
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if pid == 0 {
            // SAFETY: forked-child context; `watch` ends in `_exit` and never returns.
            unsafe { watch(devnull_fd, &keep[..kept], read_fd, plan, deadline_ns) }
        }
        Ok(Self {
            lifeline: std::sync::Mutex::new(Some(write_end)),
            pid,
        })
    }

    /// Close the lifeline's write end, as the runtime's death would, without reaping.
    #[cfg(test)]
    fn cut_lifeline(&self) {
        self.lifeline
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

#[cfg(target_os = "linux")]
impl Drop for ScopeWatcher {
    /// Closes the lifeline, so the watcher kills the scope (by now empty, on every path through
    /// [`CgroupScope`]'s `Drop`) and exits, then reaps it.
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        self.lifeline
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let mut status = 0;
        loop {
            // SAFETY: `self.pid` is the watcher this value forked; `status` is a live local.
            let waited = unsafe { libc::waitpid(self.pid, &mut status, 0) };
            if waited >= 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                return;
            }
        }
    }
}

/// `path` opened with `flags | O_CLOEXEC`.
#[cfg(target_os = "linux")]
fn open_with(path: &Path, flags: libc::c_int) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::unix::fs::OpenOptionsExt;

    std::fs::OpenOptions::new()
        .read(flags & libc::O_ACCMODE != libc::O_WRONLY)
        .write(flags & libc::O_ACCMODE != libc::O_RDONLY)
        .custom_flags(libc::O_CLOEXEC)
        .open(path)
        .map(std::os::fd::OwnedFd::from)
}

/// [`open_with`], or `None` for a control file this kernel does not expose.
#[cfg(target_os = "linux")]
fn open_if_present(
    path: &Path,
    flags: libc::c_int,
) -> std::io::Result<Option<std::os::fd::OwnedFd>> {
    match open_with(path, flags) {
        Ok(fd) => Ok(Some(fd)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The watcher's whole life, in the forked child: hold no descriptor but `keep`, leave the
/// runtime's process group, ignore the signals a terminal or launcher sends a group, block until
/// the lifeline reads end-of-file, kill the scope, exit.
///
/// # Safety
///
/// Called only in a child just forked by [`ScopeWatcher::spawn`], with `keep` sorted and holding
/// 0, 1, 2, `read_fd` and every descriptor `plan` names. Never returns.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
unsafe fn watch(
    devnull: libc::c_int,
    keep: &[libc::c_int],
    read_fd: libc::c_int,
    plan: WatcherKill,
    deadline_ns: i64,
) -> ! {
    // SAFETY (whole body): every call is an async-signal-safe syscall on descriptors the parent
    // opened before the fork or on stack values; nothing allocates or takes a lock.
    unsafe {
        // Standard streams onto /dev/null, so no pipe of the runtime's stays open through them.
        for target in 0..3 {
            libc::dup2(devnull, target);
        }
        let mut low: libc::c_uint = 0;
        for &fd in keep {
            let fd = fd as libc::c_uint;
            if fd > low {
                close_range(low, fd - 1);
            }
            low = fd + 1;
        }
        close_range(low, libc::c_uint::MAX);

        libc::setpgid(0, 0);
        let mut ignore: libc::sigaction = std::mem::zeroed();
        ignore.sa_sigaction = libc::SIG_IGN;
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGPIPE] {
            libc::sigaction(signal, &ignore, std::ptr::null_mut());
        }

        let mut byte = [0u8; 1];
        loop {
            let read = libc::read(read_fd, byte.as_mut_ptr().cast(), 1);
            if read == 0 {
                break;
            }
            if read < 0 && *libc::__errno_location() != libc::EINTR {
                break;
            }
        }

        kill_scope(plan, deadline_ns);
        libc::_exit(0)
    }
}

/// Close every descriptor in `low..=high`: `close_range(2)`, else one `close` per descriptor up to
/// the open-files limit, for a kernel older than 5.9 or a seccomp profile that refuses the call.
///
/// The watcher, the session PID namespace's holder and a command's relay each rely on holding
/// no descriptor they were not meant to keep, so none of them may skip the fallback.
///
/// # Safety
///
/// Closes descriptors other code may own: post-`fork()` child context only, in a process that
/// uses none of them again. Async-signal-safe and allocation-free.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub(crate) unsafe fn close_range(low: libc::c_uint, high: libc::c_uint) {
    // SAFETY: integer arguments only.
    unsafe {
        if libc::syscall(libc::SYS_close_range, low, high, 0 as libc::c_uint) == 0 {
            return;
        }
        let mut limit: libc::rlimit = std::mem::zeroed();
        let ceiling = if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 {
            limit.rlim_cur.min(libc::c_uint::MAX as libc::rlim_t) as libc::c_uint
        } else {
            1 << 20
        };
        let mut fd = low;
        while fd <= high && fd < ceiling {
            libc::close(fd as libc::c_int);
            fd += 1;
        }
    }
}

/// [`CgroupScope::kill_all`] for the watcher: one write to `cgroup.kill`, else freeze, `SIGKILL`
/// every pid `cgroup.procs` lists, thaw, until none is listed or `deadline_ns` has passed.
///
/// # Safety
///
/// Async-signal-safe; called only from [`watch`].
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
unsafe fn kill_scope(plan: WatcherKill, deadline_ns: i64) {
    // SAFETY: syscalls on the descriptors `plan` names and on stack values.
    unsafe {
        if plan.kill >= 0 {
            write_control(plan.kill, b"1");
            return;
        }
        let start = monotonic_ns();
        loop {
            if plan.freeze >= 0 {
                write_control(plan.freeze, b"1");
            }
            let signalled = signal_listed(plan.procs);
            if plan.freeze >= 0 {
                write_control(plan.freeze, b"0");
            }
            if signalled == 0 || monotonic_ns() - start >= deadline_ns {
                return;
            }
            let pause = libc::timespec {
                tv_sec: 0,
                tv_nsec: KILL_POLL_INTERVAL.as_nanos() as libc::c_long,
            };
            libc::nanosleep(&pause, std::ptr::null_mut());
        }
    }
}

/// Write `value` at the start of the control file `fd`.
///
/// # Safety
///
/// Async-signal-safe.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
unsafe fn write_control(fd: libc::c_int, value: &[u8]) {
    // SAFETY: `value` is a live slice for the duration of the call.
    unsafe {
        libc::lseek(fd, 0, libc::SEEK_SET);
        libc::write(fd, value.as_ptr().cast(), value.len());
    }
}

/// `SIGKILL` every pid the `cgroup.procs` descriptor `procs` lists now, read from its start into a
/// stack buffer and parsed as it arrives. Returns how many were signalled.
///
/// # Safety
///
/// Async-signal-safe.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
unsafe fn signal_listed(procs: libc::c_int) -> usize {
    // SAFETY: reads into a stack buffer of the length passed; `kill` takes integers.
    unsafe {
        if procs < 0 || libc::lseek(procs, 0, libc::SEEK_SET) < 0 {
            return 0;
        }
        let mut buf = [0u8; 512];
        let mut pid: libc::pid_t = 0;
        let mut digits = false;
        let mut signalled = 0;
        loop {
            let read = libc::read(procs, buf.as_mut_ptr().cast(), buf.len());
            if read < 0 && *libc::__errno_location() == libc::EINTR {
                continue;
            }
            if read <= 0 {
                break;
            }
            for &byte in &buf[..read as usize] {
                if byte.is_ascii_digit() {
                    pid = pid
                        .saturating_mul(10)
                        .saturating_add(libc::pid_t::from(byte - b'0'));
                    digits = true;
                } else {
                    if digits && pid > 0 {
                        libc::kill(pid, libc::SIGKILL);
                        signalled += 1;
                    }
                    pid = 0;
                    digits = false;
                }
            }
        }
        if digits && pid > 0 {
            libc::kill(pid, libc::SIGKILL);
            signalled += 1;
        }
        signalled
    }
}

/// `CLOCK_MONOTONIC` in nanoseconds.
///
/// # Safety
///
/// Async-signal-safe.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
unsafe fn monotonic_ns() -> i64 {
    // SAFETY: `now` is a live local `clock_gettime` writes into.
    unsafe {
        let mut now: libc::timespec = std::mem::zeroed();
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now);
        now.tv_sec as i64 * 1_000_000_000 + now.tv_nsec as i64
    }
}

/// Format `pid` into `buf` as decimal ASCII followed by a newline, returning the byte count.
///
/// Hand-rolled because [`CgroupScope::join_current_process`] runs between `fork` and `execve`,
/// where `format!` (and the allocator lock behind it) is not async-signal-safe.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn format_pid(pid: i32, buf: &mut [u8; 24]) -> usize {
    let mut digits = [0u8; 20];
    let mut count = 0;
    let mut value = pid.unsigned_abs() as u64;
    if value == 0 {
        digits[0] = b'0';
        count = 1;
    }
    while value > 0 {
        digits[count] = b'0' + (value % 10) as u8;
        value /= 10;
        count += 1;
    }

    let mut written = 0;
    for index in (0..count).rev() {
        buf[written] = digits[index];
        written += 1;
    }
    buf[written] = b'\n';
    written + 1
}

/// What a cgroup has used, each `None` when the kernel did not say.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CgroupPeaks {
    /// `memory.peak`, in Linux 5.19 and later.
    pub(crate) memory_bytes: Option<u64>,
    /// `pids.peak`, in Linux 6.1 and later.
    pub(crate) pids: Option<u64>,
    /// `usage_usec` of `cpu.stat`: a total over the cgroup's life.
    pub(crate) cpu_usec: Option<u64>,
}

impl CgroupPeaks {
    /// The counters of the cgroup directory `dir`. A file that is missing or does not parse gives
    /// `None`, where [`read_event_counter`] would give 0.
    pub(crate) fn read(dir: &Path) -> Self {
        let read = |file: &str| std::fs::read_to_string(dir.join(file)).ok();
        let single = |file: &str| read(file)?.trim().parse().ok();
        Self {
            memory_bytes: single("memory.peak"),
            pids: single("pids.peak"),
            cpu_usec: read("cpu.stat").and_then(|stat| {
                stat.lines()
                    .find_map(|line| line.strip_prefix("usage_usec "))
                    .and_then(|value| value.trim().parse().ok())
            }),
        }
    }
}

/// Read one `<key> <value>` counter out of a cgroup `*.events` file, or `0` if the file or key
/// is absent. Absence is not an error: `memory.events` only exists once the memory controller is
/// enabled, and treating a missing counter as zero means attribution simply declines to name a
/// limit rather than inventing one.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn read_event_counter(path: &Path, key: &str) -> u64 {
    let Ok(contents) = std::fs::read_to_string(path) else {
        return 0;
    };
    parse_event_counter(&contents, key)
}

/// Pure parse half of [`read_event_counter`] — no syscalls, so it is unit-testable on macOS.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_event_counter(contents: &str, key: &str) -> u64 {
    for line in contents.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() == Some(key) {
            return parts
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
        }
    }
    0
}

/// Turn a session id into a directory name safe to create under the delegated base: everything
/// outside `[A-Za-z0-9._-]` becomes `_`.
///
/// The name is also made unique per scope, with the pid and a per-process serial. The id alone
/// cannot carry that: `plan::execute` passes the plan's *authored* id, so two plans running
/// concurrently in one process would otherwise land on the same directory — and because
/// [`CgroupScope`]'s `Drop` removes the scope by path, the first to finish would delete a cgroup
/// the other is still bounded by, leaving that subprocess tree unbounded. Sanitizing stays a
/// belt-and-braces guard against a hostile id rather than a live escape vector.
///
/// Operators still find scopes by the documented `murmur-*` glob.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn scope_dir_name(session_id: &str) -> String {
    named_scope_dir(session_id, "")
}

/// The guest-worker cgroup's directory name, `murmur-<session>-workers-<pid>-<serial>`: the
/// session cgroup's name with `-workers` after the id, from the same serial, so the two never
/// collide and a `murmur-*` glob finds both.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn worker_scope_dir_name(session_id: &str) -> String {
    named_scope_dir(session_id, "-workers")
}

/// `murmur-<sanitized id><suffix>-<pid>-<serial>`, or `murmur<suffix>-<pid>-<serial>` for an id
/// that sanitizes to nothing.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn named_scope_dir(session_id: &str, suffix: &str) -> String {
    static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    let sanitized: String = session_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let pid = std::process::id();
    if sanitized.is_empty() {
        format!("murmur{suffix}-{pid}-{serial}")
    } else {
        format!("murmur-{sanitized}{suffix}-{pid}-{serial}")
    }
}

/// Extract the unified-hierarchy path from `/proc/self/cgroup` contents.
///
/// A cgroup v2 host writes exactly one line whose hierarchy id is `0` and whose controller list
/// is empty: `0::/user.slice/...`. Returning `None` for anything else is what makes a v1-only
/// (or hybrid, v2-less) host a clean "cannot delegate" rather than a wrong path.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_unified_cgroup_path(contents: &str) -> Option<String> {
    for line in contents.lines() {
        let mut parts = line.splitn(3, ':');
        let (Some("0"), Some(""), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        if path.starts_with('/') {
            return Some(path.to_string());
        }
    }
    None
}

/// Find the `cgroup2` mount point in `/proc/mounts` contents, falling back to the conventional
/// `/sys/fs/cgroup`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_cgroup2_mount(contents: &str) -> String {
    for line in contents.lines() {
        let mut parts = line.split_whitespace();
        let (Some(_source), Some(target), Some(fstype)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if fstype == "cgroup2" {
            return target.to_string();
        }
    }
    DEFAULT_CGROUP2_MOUNT.to_string()
}

/// Which of `wanted` are missing from a `cgroup.subtree_control` file's contents.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn missing_controllers(subtree_control: &str, wanted: &[&str]) -> Vec<String> {
    let enabled: Vec<&str> = subtree_control.split_whitespace().collect();
    wanted
        .iter()
        .filter(|controller| !enabled.contains(*controller))
        .map(|controller| (*controller).to_string())
        .collect()
}

/// Encode a `st_dev` value as the `MAJ:MIN` string `io.max` expects, using glibc's device-number
/// layout (12+20 bit split, not the legacy 8+8).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn device_major_minor(dev: u64) -> (u64, u64) {
    let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
    let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
    (major, minor)
}

#[cfg(target_os = "linux")]
impl CgroupScope {
    /// Probe delegation, enable the controllers, create the scope directory, and write its
    /// limits from [`scope_limits`]. Any failure to establish `memory.max`, `memory.swap.max`,
    /// `pids.max` or `cpu.max` is fatal — they are settable on any cgroup v2 host once the
    /// controllers are delegated, so a failure there means the bound genuinely does not exist and
    /// the launch must not proceed. The one exception is a kernel that exposes no
    /// `memory.swap.max` at all (see [`ScopeLimit::absent_ok`]).
    ///
    /// `declares_io_limit` is [`delegated_base`]'s, for a process whose first resolution this is.
    /// `name` is the directory created under the base: [`scope_dir_name`] for the session cgroup,
    /// [`worker_scope_dir_name`] for the guest-worker cgroup.
    fn create(
        limits: &[ScopeLimit],
        io: IoMaxWrite,
        declares_io_limit: bool,
        name: &str,
        workdir: &Path,
    ) -> Result<(Self, IoMaxReport), String> {
        let base = delegated_base(declares_io_limit)?;
        Self::create_at(base.join(name), limits, io, workdir)
    }

    /// [`Self::create`] at `path`, once the base is known.
    fn create_at(
        path: PathBuf,
        limits: &[ScopeLimit],
        io: IoMaxWrite,
        workdir: &Path,
    ) -> Result<(Self, IoMaxReport), String> {
        create_scope_dir(&path).map_err(|error| scope_dir_refusal(&path, &error))?;

        let scope = Self {
            path,
            procs_fd: None,
            occupancy: Arc::default(),
            watcher: None,
        };

        for limit in limits {
            scope.write_limit(limit)?;
        }
        let io_max = match io {
            IoMaxWrite::Declared(bytes_per_sec) => scope.apply_io_max(bytes_per_sec, workdir),
            IoMaxWrite::Undeclared(bytes_per_sec) => {
                IoMaxReport::not_required(bytes_per_sec, UNCONFINED_IO_UNDECLARED_REASON)
            }
            IoMaxWrite::Omitted => IoMaxReport::default(),
        };

        // Opened last, so a scope that failed any of the fatal writes above is never handed out
        // with a usable join descriptor.
        let procs_fd = open_write_only(&scope.path.join("cgroup.procs")).map_err(|error| {
            format!(
                "could not open {}/cgroup.procs for subprocess placement: {error}",
                scope.path.display()
            )
        })?;

        let watcher = ScopeWatcher::spawn(&scope.path).map_err(|error| {
            format!(
                "could not start the watcher that kills {} if the runtime dies: {error}",
                scope.path.display()
            )
        })?;

        Ok((
            Self {
                path: scope.take_path(),
                procs_fd: Some(procs_fd),
                occupancy: Arc::default(),
                watcher: Some(watcher),
            },
            io_max,
        ))
    }

    /// Move the path out of a scope that must not run its `Drop` (which would `rmdir` the
    /// directory the returned value is about to take ownership of).
    fn take_path(mut self) -> PathBuf {
        let path = std::mem::take(&mut self.path);
        // `self.path` is now empty, which `Drop` treats as "nothing to remove".
        path
    }

    /// Opened without `O_CREAT`, so a file this kernel does not expose reads as `NotFound`
    /// rather than as a refused create.
    fn write_limit(&self, limit: &ScopeLimit) -> Result<(), String> {
        let path = self.path.join(limit.file);
        let value = &limit.value;
        match write_existing(&path, &format!("{value}\n")) {
            Err(error) if limit.absent_ok && error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            written => written
                .map_err(|error| format!("could not write {value} to {}: {error}", path.display())),
        }
    }

    /// Best-effort `io.max` on the workdir's backing block device, reported rather than printed.
    ///
    /// Non-fatal by design, and the only one of the four controllers treated that way: the
    /// backing device of a path cannot always be resolved to a real `MAJ:MIN` the block layer
    /// accepts (overlayfs, tmpfs, btrfs subvolumes and device-mapper stacks all break the
    /// assumption), and I/O throughput is the least safety-critical of the four — a capsule that
    /// saturates disk bandwidth is slow, where one that exhausts memory or pids is fatal.
    ///
    /// Non-fatal is not the same as unreported: the returned [`IoMaxReport`] travels into
    /// `--explain-scope`, into `session_start.effective_grants.io_max` and into `W-SEC-021`, so
    /// the manifest's declared ceiling and what the kernel accepted cannot disagree in silence.
    fn apply_io_max(&self, bytes_per_sec: u64, workdir: &Path) -> IoMaxReport {
        write_io_max(&self.path, bytes_per_sec, workdir)
    }
}

/// Writes `io.max` into `scope_path` for the device behind `workdir`, and says what happened.
///
/// The one place the `io.max` line is composed, shared by [`CgroupScope::apply_io_max`] at launch
/// and by [`probe_scope`] under `--explain-scope`, so the diagnostic exercises the identical
/// write the launch performs rather than a paraphrase of it.
///
/// The device comes from [`io_max_device`], which resolves it from the nearest *existing*
/// ancestor of `workdir`: `--explain-scope` runs before the workdir is created, and a launch's
/// workdir sits on the same filesystem as the project directory it is created under.
#[cfg(target_os = "linux")]
fn write_io_max(scope_path: &Path, bytes_per_sec: u64, workdir: &Path) -> IoMaxReport {
    let (major, minor) = match io_max_device(workdir) {
        Ok(device) => device,
        Err(reason) => return IoMaxReport::unavailable(bytes_per_sec, reason),
    };
    let value = format!("{major}:{minor} rbps={bytes_per_sec} wbps={bytes_per_sec}");
    match std::fs::write(scope_path.join("io.max"), format!("{value}\n")) {
        Ok(()) => IoMaxReport::enforced(bytes_per_sec),
        // The scope directory is deliberately not named: `--explain-scope` writes into a throwaway
        // cgroup and a launch writes into the session's, so including it would make the two
        // reports differ for no reason a reader could act on — and
        // `session_start.effective_grants` has to be the byte-for-byte object `--explain-scope`
        // prints. The `MAJ:MIN` and the errno are what identify the failure.
        Err(error) => IoMaxReport::unavailable(
            bytes_per_sec,
            format!("writing `{value}` to the scope's io.max: {error}"),
        ),
    }
}

/// The `MAJ:MIN` an `io.max` line has to name for the filesystem behind `path`, or why that
/// filesystem has no device a ceiling can name.
///
/// `st_dev` is not the answer on its own. Two things stand between a path and a device the block
/// layer accepts:
///
/// * A filesystem the kernel gives an anonymous `dev_t` — btrfs, overlayfs, tmpfs, every FUSE
///   mount — has major `0`, which names no device. `/proc/self/mountinfo` records what the
///   covering mount was mounted from, and where that source is a block device node its `st_rdev`
///   is the device the filesystem's I/O actually reaches.
/// * `blkcg` binds a limit to a request queue and only a whole disk carries one, so the block
///   layer answers `ENODEV` for a partition — which is what `st_dev` reports for the common case
///   of a filesystem on `/dev/sda1` or `/dev/nvme0n1p7`. [`whole_disk_device`] takes the last hop.
///
/// A filesystem with no block device behind it at all carries no I/O ceiling, and the `Err` says
/// which mount and what it is backed by. That is a measurement of the resolution, not a guess
/// about the write: there is no device for a write to name.
#[cfg(target_os = "linux")]
fn io_max_device(path: &Path) -> Result<(u64, u64), String> {
    use std::os::linux::fs::MetadataExt;

    let Some(existing) = nearest_existing_ancestor(path) else {
        return Err(format!(
            "could not stat {} or any ancestor of it to find its backing device",
            path.display()
        ));
    };
    let metadata = existing.metadata().map_err(|error| {
        format!(
            "could not stat {} to find its backing device: {error}",
            existing.display()
        )
    })?;
    let (major, minor) = device_major_minor(metadata.st_dev());
    let (major, minor) = if major == 0 {
        mount_source_device(existing)?
    } else {
        (major, minor)
    };
    Ok(whole_disk_device(major, minor))
}

/// The block device the mount covering `path` was mounted from.
///
/// Reached only for a filesystem whose `st_dev` is anonymous. `path` must exist, so that
/// canonicalizing it yields the path the kernel's own mount lookup would take — a mount point
/// reached through a symlink matches nothing in `mountinfo`.
#[cfg(target_os = "linux")]
fn mount_source_device(path: &Path) -> Result<(u64, u64), String> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").map_err(|error| {
        format!(
            "reading /proc/self/mountinfo to find the device behind {}: {error}",
            resolved.display()
        )
    })?;
    let Some(mount) = mount_covering(&mountinfo, &resolved) else {
        return Err(format!(
            "no mount in /proc/self/mountinfo covers {}, so its backing device is unknown",
            resolved.display()
        ));
    };
    match std::fs::metadata(&mount.source) {
        Ok(metadata) if metadata.file_type().is_block_device() => {
            Ok(device_major_minor(metadata.rdev()))
        }
        _ => Err(format!(
            "the filesystem mounted at {} is backed by `{}`, which is not a block device, so no \
             io.max ceiling can name one",
            mount.mount_point.display(),
            mount.source.display()
        )),
    }
}

/// `major:minor` of the whole disk carrying `major:minor`, which is itself where it is not a
/// partition.
///
/// A partition has a `partition` attribute in sysfs and sits inside its disk's directory, so the
/// parent's `dev` is the disk. Every failure to read sysfs answers with the device as given: the
/// write that follows is what decides, and reporting a device the block layer then refuses is a
/// better outcome than reporting a device nothing was tried against.
#[cfg(target_os = "linux")]
fn whole_disk_device(major: u64, minor: u64) -> (u64, u64) {
    let device = PathBuf::from(format!("/sys/dev/block/{major}:{minor}"));
    if !device.join("partition").exists() {
        return (major, minor);
    }
    std::fs::read_to_string(device.join("../dev"))
        .ok()
        .and_then(|contents| parse_dev_line(&contents))
        .unwrap_or((major, minor))
}

/// The `MAJ:MIN` on a sysfs `dev` attribute.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_dev_line(contents: &str) -> Option<(u64, u64)> {
    let (major, minor) = contents.trim().split_once(':')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// One `/proc/self/mountinfo` line, reduced to the two fields that identify a filesystem's
/// backing device.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
struct MountEntry {
    /// Where the filesystem is mounted, as the kernel spells it.
    mount_point: PathBuf,
    /// What it was mounted from: a block device node for an ordinary disk filesystem, and a bare
    /// name such as `tmpfs` for one with nothing behind it.
    source: PathBuf,
}

/// The mount `path` lands in: the entry whose mount point is the longest prefix of it.
///
/// Later lines win a tie. `mountinfo` is in mount order, so a filesystem mounted over an earlier
/// one at the same point is the one a lookup reaches.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn mount_covering(mountinfo: &str, path: &Path) -> Option<MountEntry> {
    let mut best: Option<(usize, MountEntry)> = None;
    for line in mountinfo.lines() {
        let Some(entry) = parse_mount_entry(line) else {
            continue;
        };
        if !path.starts_with(&entry.mount_point) {
            continue;
        }
        let depth = entry.mount_point.components().count();
        if best.as_ref().is_none_or(|(best, _)| depth >= *best) {
            best = Some((depth, entry));
        }
    }
    best.map(|(_, entry)| entry)
}

/// Mount point and source out of one `mountinfo` line.
///
/// The optional-fields run is terminated by a lone `-`, which no field can contain: `mountinfo`
/// escapes space, tab, newline and backslash as octal, so splitting on `" - "` is unambiguous.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_mount_entry(line: &str) -> Option<MountEntry> {
    let (mounted, backing) = line.split_once(" - ")?;
    let mount_point = mounted.split_whitespace().nth(4)?;
    let source = backing.split_whitespace().nth(1)?;
    Some(MountEntry {
        mount_point: unescape_octal(mount_point),
        source: unescape_octal(source),
    })
}

/// Decode `mountinfo`'s `\NNN` octal escapes, byte-wise, so a mount point containing a space or a
/// non-ASCII byte compares equal to the path the kernel reports for it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn unescape_octal(field: &str) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;

    let bytes = field.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let escape = bytes[index] == b'\\'
            && index + 3 < bytes.len()
            && bytes[index + 1..index + 4]
                .iter()
                .all(|byte| (b'0'..=b'7').contains(byte));
        if escape {
            let digits = &field[index + 1..index + 4];
            out.push(u8::from_str_radix(digits, 8).expect("three octal digits"));
            index += 4;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    PathBuf::from(std::ffi::OsString::from_vec(out))
}

/// The closest ancestor of `path` that exists, which is `path` itself where it does.
///
/// The backing device is a property of the filesystem, not of the leaf, so an ancestor's answer
/// is the answer for a path that has not been created yet — the state `--explain-scope` finds the
/// would-be workdir in.
#[cfg(target_os = "linux")]
fn nearest_existing_ancestor(path: &Path) -> Option<&Path> {
    let mut candidate = Some(path);
    while let Some(current) = candidate {
        if current.exists() {
            return Some(current);
        }
        candidate = current.parent();
    }
    None
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) static DELEGATED_BASE_RESOLUTION_SPAWNS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Resolves [`delegated_base`] on a `murmur-cgroup-base` thread of its own, so the systemd
/// `StartTransientUnit` request, the wait for the kernel to move this process, the delegation
/// probe and the controller enable overlap the rest of staging instead of delaying
/// [`prepare_scope`]. A [`prepare_scope`] call that arrives mid-resolution blocks on the same lock
/// and finds the base cached. A failed resolution caches nothing, so [`prepare_scope`] resolves
/// again and reports the same reason; either way systemd is asked at most once per process. A
/// failed spawn leaves the whole resolution to [`prepare_scope`]. Off Linux nothing is spawned.
///
/// Callers start it after the last fork they make before [`prepare_scope`]. Unless a delegated
/// parent is adopted, the resolution moves this process into its own scope and possibly into
/// `<base>/murmur-supervisor`, and a child forked meanwhile stays in the cgroup the process held at
/// the fork, where it can occupy the base whose `cgroup.subtree_control` the resolution writes.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn resolve_delegated_base_in_background() {
    resolve_delegated_base_in_background_with(&[], false);
}

/// The guest-worker processes that move with this process: into its transient scope and into
/// `<base>/murmur-supervisor`. Under an adopted parent nothing moves. Registered before the
/// resolution starts and removed once it has run.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
static COMPANION_PIDS: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn companion_pids() -> Vec<u32> {
    COMPANION_PIDS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Waits for the delegated-base resolution [`resolve_delegated_base_in_background_with`] started,
/// or runs it here, and returns its refusal: the reason [`prepare_scope`] would refuse the
/// session's scope with, for `E-RUN-012`. Once this returns `Ok`, this process is in the cgroup it
/// will stay in (its launcher's cgroup under an adopted parent, or a supervisor leaf), so a child
/// forked after it is created there. Staging calls it for a capsule that needs a scope before it
/// creates any session folder or forks a guest worker, whose spawn also forks the session
/// namespace's holder processes. Off Linux there is nothing to wait for.
///
/// `declares_io_limit` is [`delegated_base`]'s: whether the capsule declares
/// `capabilities.resources.cgroup_io_bytes_per_sec`.
pub(crate) fn await_delegated_base(declares_io_limit: bool) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        #[cfg(test)]
        if FORCE_DELEGATION_FAILURE.with(std::cell::Cell::get) {
            return Err("forced: delegation refused by the test seam".to_string());
        }
        delegated_base(declares_io_limit)?;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = declares_io_limit;
    Ok(())
}

/// The delegated-base resolution described above, with `companions` (this session's guest-worker
/// pids, children of this process forked before this call) moving wherever this process moves,
/// and `declares_io_limit` passed to [`delegated_base`].
pub(crate) fn resolve_delegated_base_in_background_with(
    companions: &[u32],
    declares_io_limit: bool,
) {
    {
        let mut registered = COMPANION_PIDS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for pid in companions {
            if !registered.contains(pid) {
                registered.push(*pid);
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        #[cfg(test)]
        DELEGATED_BASE_RESOLUTION_SPAWNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let companions = companions.to_vec();
        let _ = std::thread::Builder::new()
            .name("murmur-cgroup-base".to_string())
            .spawn(move || {
                let _ = delegated_base(declares_io_limit);
                // This session's workers have moved, or never will: a later session's
                // resolution must not find their pids, which the kernel may hand to an unrelated
                // process once they exit.
                COMPANION_PIDS
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .retain(|pid| !companions.contains(pid));
            });
    }
    #[cfg(not(target_os = "linux"))]
    let _ = declares_io_limit;
}

/// The delegated cgroup root this process creates its scopes under, resolved once.
///
/// [`probe_delegation`] derives the root from `/proc/self/cgroup`, but establishing the first
/// scope may move this process into `<root>/murmur-supervisor` to vacate the root — cgroup v2
/// forbids a cgroup from both holding processes and enabling controllers for its children. Once
/// that move has happened the process's own cgroup is no longer the delegated root, so
/// re-deriving it per call mistakes the leaf for the root and nests one level deeper every time,
/// until the nested leaf has no delegated controllers at all and every further session is
/// refused. Any process that opens a second session — concurrently or in sequence — hits this.
///
/// Resolving once, under a lock, keeps every scope a sibling directly under the real root, and
/// makes concurrent first-callers agree on that root instead of racing to relocate each other.
/// Only success is cached: a host that is not delegated must keep reporting so on every attempt.
///
/// Before systemd is asked for a scope, [`adopt_delegated_parent`] takes the delegated parent
/// cgroup this process may already sit in, or its own cgroup when that is a delegated scope of this
/// user's systemd user manager; either way the systemd request is never made. An adopted parent's
/// `<parent>/murmur-<pid>-p` is the base as created: this process is never inside it, so it is
/// checked ([`check_delegated_base`]) and its controllers enabled at once
/// ([`enable_controllers_unoccupied`]), with no probe of this process's own cgroup. The own scope
/// is found by the probe, as a joined transient scope is. `declares_io_limit` (whether the capsule
/// declares `capabilities.resources.cgroup_io_bytes_per_sec`) makes `io` one of the controllers
/// they must provide; only the first resolution in a process reads it. A refusal after nothing was
/// adopted carries the decline reason, appended as `; no delegated parent was adopted: <reason>`,
/// then `; <hint>` when [`host_setup::scope_hint`] applies; a refusal after the own scope was
/// adopted names it, appended as `; mur's own cgroup <path> was adopted as its delegated scope`.
#[cfg(target_os = "linux")]
fn delegated_base(declares_io_limit: bool) -> Result<PathBuf, CgroupError> {
    static BASE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

    // A poisoned lock guards no invariant worth honouring here: the cache is either populated or
    // it is not, and a caller that panicked cannot have left it half-written.
    let mut cached = BASE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(base) = cached.as_ref() {
        return Ok(base.clone());
    }

    let (declined, own_scope) = match adopt_delegated_parent(declares_io_limit) {
        parent::ParentAdoption::Adopted(own) => {
            check_delegated_base(own).and_then(|()| enable_controllers_unoccupied(own))?;
            *cached = Some(own.clone());
            return Ok(own.clone());
        }
        parent::ParentAdoption::OwnScope(scope) => (None, Some(scope)),
        parent::ParentAdoption::Declined(reason) => {
            let hint = host_setup::scope_hint(
                launch_host_facts(),
                declares_io_limit,
                std::process::id(),
                &companion_pids(),
            );
            let mut declined = match hint {
                Some(hint) => format!("{reason}; {hint}"),
                None => reason.clone(),
            };
            if let Some((unit, why)) = USER_SCOPE_NOT_USED.get() {
                declined.push_str(&format!("; cgroup.user_scope {unit} was not used: {why}"));
            }
            (Some(declined), None)
        }
    };
    let give_up = match declined.as_deref() {
        None => None,
        Some(declined) => match after_decline(
            scope_route(launch_host_facts()),
            move_self_into_own_systemd_scope,
        ) {
            BaseDecision::Refuse(reason) => {
                return Err(with_decline(CgroupError::from(reason), Some(declined)))
            }
            BaseDecision::Probe { give_up } => give_up,
        },
    };
    let base = probe_delegation()
        .and_then(|base| enable_controllers(&base).map(|()| base))
        .map_err(|error| {
            let error = with_decline(with_give_up(error, give_up), declined.as_deref());
            match &own_scope {
                Some(scope) => CgroupError {
                    message: format!(
                        "{}; mur's own cgroup {} was adopted as its delegated scope",
                        error.message,
                        scope.display()
                    ),
                    errno: error.errno,
                },
                None => error,
            }
        })?;
    *cached = Some(base.clone());
    Ok(base)
}

/// Where a launch that adopted nothing may still look for a scope of its own.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScopeRoute {
    /// `mur`'s cgroup is a system unit ([`parent::in_system_unit`]), such as the service
    /// `mur deploy run` starts it in. It stays in the unit: it is neither attached to
    /// `cgroup.user_scope` nor asks a systemd user manager for a transient scope, either of which
    /// would move it under `user@<uid>.service`, whose lifetime is a login's. A decline goes to the
    /// probe of its own cgroup or to `E-RUN-012`.
    StayInSystemUnit,
    /// Any other cgroup: the persistent user scope and then a transient scope of the systemd user
    /// manager may be asked for, as before.
    MayAskUserManager,
}

/// The [`ScopeRoute`] for a launch whose host facts are `facts`, whatever the system manager
/// answered about its unit.
#[cfg(target_os = "linux")]
fn scope_route(facts: &host_setup::HostFacts) -> ScopeRoute {
    if parent::in_system_unit(&facts.parent) {
        ScopeRoute::StayInSystemUnit
    } else {
        ScopeRoute::MayAskUserManager
    }
}

/// [`delegated_base`]'s decision once nothing was adopted: in a system unit, probe the cgroup the
/// process is in without calling `ask_for_scope`; elsewhere, [`base_decision`] on the transient
/// scope `ask_for_scope` asks the systemd user manager for.
#[cfg(target_os = "linux")]
fn after_decline(
    route: ScopeRoute,
    ask_for_scope: impl FnOnce() -> &'static ScopeAttempt,
) -> BaseDecision {
    match route {
        ScopeRoute::StayInSystemUnit => BaseDecision::Probe { give_up: None },
        ScopeRoute::MayAskUserManager => base_decision(ask_for_scope()),
    }
}

/// `error` with `declined`, the reason no delegated parent was adopted, appended to its message
/// as `; no delegated parent was adopted: <reason>`, its errno kept.
#[cfg(target_os = "linux")]
fn with_decline(error: CgroupError, declined: Option<&str>) -> CgroupError {
    match declined {
        Some(reason) => CgroupError {
            message: format!(
                "{}; no delegated parent was adopted: {reason}",
                error.message
            ),
            errno: error.errno,
        },
        None => error,
    }
}

/// `cgroup.user_scope` as the operator configured it ([`configure_user_scope`]); unset is off.
static USER_SCOPE_SETTING: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

/// Names the persistent user scope a launch that would ask the systemd user manager for a scope of
/// its own is attached to instead: `cgroup.user_scope` from `~/.murmur/config.yaml`, `None` when it
/// is not set. The first call in a process wins; a process that never calls this has the setting
/// off. Call it before anything resolves a cgroup scope: the host facts read it once
/// ([`launch_host_report`], a launch's delegated base). Off Linux it is recorded and nothing reads
/// it.
pub fn configure_user_scope(unit: Option<String>) {
    let _ = USER_SCOPE_SETTING.set(unit);
}

/// The configured `cgroup.user_scope`, `None` when it is not set or was never configured.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn user_scope_setting() -> Option<String> {
    USER_SCOPE_SETTING.get().cloned().flatten()
}

/// Why the configured persistent user scope was not used by this process's launch: the unit and the
/// reason, set once by [`adopt_delegated_parent`] when it tried the unit and did not use it.
#[cfg(target_os = "linux")]
static USER_SCOPE_NOT_USED: std::sync::OnceLock<(String, String)> = std::sync::OnceLock::new();

/// What [`adopt_delegated_parent`] decided, with the `declares_io_limit` it decided for.
#[cfg(target_os = "linux")]
static ADOPTION: std::sync::OnceLock<(parent::ParentAdoption, bool)> = std::sync::OnceLock::new();

/// Adopt the delegated parent cgroup this process sits in, or its own cgroup as a delegated scope
/// ([`parent::adopt`]), or, when both decline and `cgroup.user_scope` names a unit, attach this
/// process to that persistent user scope and adopt the unit's cgroup ([`user_scope::join`]), or
/// decline with the reason why. Runs at most once per process, beside
/// [`move_self_into_own_systemd_scope`]'s own guard and for the same reason: where the process
/// lives is a property of the process, and [`delegated_base`] caches only success. The first
/// caller's `declares_io_limit` decides.
///
/// A joined unit is recorded as [`parent::ParentAdoption::Adopted`], so [`delegated_base`] builds
/// under it as under any adopted parent. A unit that is not used leaves the decline as it was and
/// records why in [`USER_SCOPE_NOT_USED`], for [`user_scope_warning`] and the refusal.
#[cfg(target_os = "linux")]
fn adopt_delegated_parent(declares_io_limit: bool) -> &'static parent::ParentAdoption {
    &ADOPTION
        .get_or_init(|| {
            let facts = launch_host_facts();
            let (adoption, not_used) = adopt_or_join(
                facts,
                || parent::adopt(&facts.parent, declares_io_limit, &companion_pids()),
                |user_scope| {
                    let host = user_scope::SystemdHost {
                        deadline: std::time::Instant::now()
                            + user_scope::USER_SCOPE_ATTACH_DEADLINE,
                    };
                    user_scope::join(
                        user_scope,
                        facts.parent.euid,
                        &facts.parent.mount,
                        declares_io_limit,
                        &scope_pids(),
                        &host,
                        host.deadline,
                    )
                },
            );
            if let Some(not_used) = not_used {
                let _ = USER_SCOPE_NOT_USED.set(not_used);
            }
            (adoption, declares_io_limit)
        })
        .0
}

/// [`adopt_delegated_parent`]'s route: `adopt` first; only when it declines, `facts` hold a
/// configured `cgroup.user_scope` and the process is not in a system unit ([`scope_route`]), `join`.
/// A joined unit becomes [`parent::ParentAdoption::Adopted`]; a unit that is not used leaves
/// `adopt`'s decline as it was and comes back beside it as `(unit, why)`.
#[cfg(target_os = "linux")]
fn adopt_or_join(
    facts: &host_setup::HostFacts,
    adopt: impl FnOnce() -> parent::ParentAdoption,
    join: impl FnOnce(&user_scope::UserScopeFacts) -> user_scope::JoinOutcome,
) -> (parent::ParentAdoption, Option<(String, String)>) {
    let adoption = adopt();
    if !matches!(adoption, parent::ParentAdoption::Declined(_))
        || facts.user_scope.setting.is_none()
        || scope_route(facts) == ScopeRoute::StayInSystemUnit
    {
        return (adoption, None);
    }
    match join(&facts.user_scope) {
        user_scope::JoinOutcome::Joined(own) => (parent::ParentAdoption::Adopted(own), None),
        user_scope::JoinOutcome::NotUsed { unit, reason, .. } => (adoption, Some((unit, reason))),
    }
}

/// The launch warning for a configured `cgroup.user_scope` this launch is not attached to, without
/// its `[capsule-runtime] warning: ` prefix: `cgroup.user_scope names <unit>, but this launch is
/// not attached to it (<why>), so it asks the systemd user manager for a scope of its own — see
/// <docs>`. `None` off Linux, when the setting is off, when the unit is used, when another route
/// adopted a cgroup first, and after the first call in a process that returned one. Staging prints
/// it once [`await_delegated_base`] has returned `Ok`.
pub(crate) fn user_scope_warning() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let (unit, why) = USER_SCOPE_NOT_USED.get()?;
        if WARNED.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        Some(user_scope_warning_text(unit, why))
    }
    #[cfg(not(target_os = "linux"))]
    None
}

/// [`user_scope_warning`]'s text for `unit`, not used because of `why`.
#[cfg(target_os = "linux")]
fn user_scope_warning_text(unit: &str, why: &str) -> String {
    format!(
        "cgroup.user_scope names {unit}, but this launch is not attached to it ({why}), so it asks \
         the systemd user manager for a scope of its own \u{2014} see {}",
        host_setup::URL_USER_SCOPE
    )
}

/// The launch warning for a delegated cgroup the systemd user manager confirms but this process
/// did not adopt, without its `[capsule-runtime] warning: ` prefix; `None` when nothing was
/// declined, when the user manager confirmed neither the parent nor the own cgroup, and after the
/// first call in a process that returned one.
///
/// `the systemd user manager confirms <unit> has Delegate=yes, but this launch did not adopt it
/// (<reason>), so it asks the user manager for a scope of its own — see <docs>`. The parent's unit
/// is named when both were confirmed; `<reason>` is the whole decline. Staging prints it once
/// [`await_delegated_base`] has returned `Ok`.
pub(crate) fn declined_delegation_warning() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let (parent::ParentAdoption::Declined(reason), declares_io_limit) = ADOPTION.get()? else {
            return None;
        };
        let facts = &launch_host_facts().parent;
        let unit = parent::parent_confirmed_unit(facts, *declares_io_limit)
            .or_else(|| parent::own_confirmed_unit(facts, *declares_io_limit))?;
        if WARNED.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        Some(format!(
            "the systemd user manager confirms {unit} has Delegate=yes, but this launch did not \
             adopt it ({reason}), so it asks the user manager for a scope of its own \u{2014} see \
             {}",
            host_setup::URL_SCOPE
        ))
    }
    #[cfg(not(target_os = "linux"))]
    None
}

/// What a launch's cgroup scope depends on here ([`host_setup::read_host_facts`]), read once per
/// process by whoever asks first: [`adopt_delegated_parent`], `mur doctor` through
/// [`launch_host_report`], or a refusal through [`delegation_unavailable`]. Adoption is the first
/// thing in a process that can move it, and it reads these facts before it does, so every caller
/// sees the cgroup the process started in.
#[cfg(target_os = "linux")]
fn launch_host_facts() -> &'static host_setup::HostFacts {
    static FACTS: std::sync::OnceLock<host_setup::HostFacts> = std::sync::OnceLock::new();
    FACTS.get_or_init(host_setup::read_host_facts)
}

/// Which host setup this process is in and how a launch here would get its cgroup scope, for a
/// capsule that does or does not declare `capabilities.resources.cgroup_io_bytes_per_sec`: the
/// `host setup:` lines of `mur doctor`'s `Cgroup scope` block and its `cgroup_host` JSON key.
/// Reads the process's facts without privilege and writes nothing; the facts include the systemd
/// user manager's read-only answers about the candidate cgroups, asked once per process.
/// The delegated parent's directory is listed once, for its stale `murmur-<pid>-p` cgroups; the
/// launch path never lists it. Off Linux the setup is `not-linux` and the report is ready.
#[must_use]
pub fn launch_host_report(declares_io_limit: bool) -> LaunchHostReport {
    #[cfg(target_os = "linux")]
    {
        let mut report = host_setup::diagnose(launch_host_facts(), declares_io_limit);
        if let Some(parent) = report.delegated_parent.as_mut() {
            if let Some(path) = parent.path.as_deref() {
                parent.stale_cgroups = parent::stale_launch_cgroups(Path::new(path))
                    .iter()
                    .map(|stale| stale.to_string_lossy().into_owned())
                    .collect();
            }
        }
        report
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = declares_io_limit;
        LaunchHostReport::not_linux()
    }
}

/// What [`sweep_delegated_parent`] did under a parent cgroup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentSweep {
    /// The parent swept.
    pub parent: PathBuf,
    /// The `murmur-<pid>-p` directories of gone launches removed, sorted.
    pub removed: Vec<PathBuf>,
    /// How many `murmur-<pid>-p` directories are named for a live process and were skipped.
    pub running: usize,
    /// The `murmur-<pid>-p` directories of gone launches `rmdir` refused, sorted, with its error.
    pub left: Vec<(PathBuf, String)>,
}

/// Why [`sweep_delegated_parent`] swept nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SweepRefusal {
    /// The target does not exist or is not a directory.
    Missing(PathBuf),
    /// The target is owned by another uid, or its owner could not be read.
    NotOwned {
        /// The target.
        path: PathBuf,
        /// Its owner; `None` when it could not be read.
        owner: Option<u32>,
    },
    /// No target was given and this process's cgroup has no parent, for this reason.
    NoParent(String),
    /// This host is not Linux.
    NotLinux,
}

impl std::fmt::Display for SweepRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(path) => {
                write!(f, "{} does not exist or is not a directory", path.display())
            }
            Self::NotOwned { path, owner } => {
                write!(f, "{} is not owned by this uid (owner ", path.display())?;
                match owner {
                    Some(uid) => write!(f, "{uid})"),
                    None => f.write_str("unknown)"),
                }
            }
            Self::NoParent(reason) => {
                write!(f, "this process's cgroup has no parent to sweep: {reason}")
            }
            Self::NotLinux => f.write_str("cgroups exist only on Linux"),
        }
    }
}

impl std::error::Error for SweepRefusal {}

/// Removes, with `rmdir` only, every `murmur-<pid>-p` directly under `parent` whose pid has no
/// process: the cgroups launches killed before their exit hook ran left behind. `None` sweeps the
/// parent of this process's cgroup. The target must be a directory this process's euid owns.
///
/// A directory named for a live process is counted and skipped, and a populated cgroup refuses
/// `rmdir` with `EBUSY` and is reported as left: no control file is written and no process is
/// killed or moved. Off Linux, [`SweepRefusal::NotLinux`].
pub fn sweep_delegated_parent(parent: Option<&Path>) -> Result<ParentSweep, SweepRefusal> {
    #[cfg(target_os = "linux")]
    {
        let facts = &launch_host_facts().parent;
        let target = match parent {
            Some(path) => path.to_path_buf(),
            None => {
                let unified_path = facts.unified_path.as_deref().ok_or_else(|| {
                    SweepRefusal::NoParent("no cgroup v2 unified hierarchy".to_string())
                })?;
                let relative = parent::parent_of(unified_path).ok_or_else(|| {
                    SweepRefusal::NoParent(format!(
                        "{unified_path} is the root of the visible cgroup hierarchy"
                    ))
                })?;
                // The visible root is the mount itself, named without a trailing slash.
                match relative.trim_start_matches('/') {
                    "" => facts.mount.clone(),
                    relative => facts.mount.join(relative),
                }
            }
        };
        if !std::fs::symlink_metadata(&target).is_ok_and(|metadata| metadata.is_dir()) {
            return Err(SweepRefusal::Missing(target));
        }
        let owner = parent::directory_owner(&target);
        if owner != Some(facts.euid) {
            return Err(SweepRefusal::NotOwned {
                path: target,
                owner,
            });
        }
        let report = parent::sweep_stale(&target, None);
        Ok(ParentSweep {
            parent: target,
            removed: report.removed,
            running: report.running.len(),
            left: report.left,
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = parent;
        Err(SweepRefusal::NotLinux)
    }
}

/// The cause and fix `E-RUN-012` carries for a launch refused here, for a capsule that does or
/// does not declare `capabilities.resources.cgroup_io_bytes_per_sec`: the host's facts diagnosed
/// as [`launch_host_report`] does, read again with the session bus unreachable when this process
/// asked the systemd user manager for a scope and could not connect to its bus. Makes no request
/// of its own: a process that made none is diagnosed as `mur doctor` diagnoses it. Off Linux, a
/// cause saying no scope is needed and the setup-neutral fix.
#[must_use]
pub fn launch_refusal_cause_and_fix(declares_io_limit: bool) -> (String, String) {
    #[cfg(target_os = "linux")]
    {
        let request = match SCOPE_ATTEMPT.get() {
            None => host_setup::UserManagerRequest::NotMade,
            Some(ScopeAttempt::NotCreated(reason)) => reason
                .strip_prefix(NO_SESSION_BUS)
                .map_or(host_setup::UserManagerRequest::Made, |error| {
                    host_setup::UserManagerRequest::NoBus(error.to_string())
                }),
            Some(_) => host_setup::UserManagerRequest::Made,
        };
        host_setup::refusal_cause_and_fix(launch_host_facts(), declares_io_limit, &request)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = declares_io_limit;
        (
            "this host is not Linux, where no cgroup scope is needed".to_string(),
            host_setup::FIX_ANY.to_string(),
        )
    }
}

/// `E-RUN-012` for a launch refused with `reason`: the cause found on this host and its fix
/// beside it, from [`launch_refusal_cause_and_fix`] for the capsule's own `declares_io_limit`.
pub(crate) fn delegation_unavailable(
    reason: String,
    declares_io_limit: bool,
) -> crate::errors::RuntimeError {
    let (cause, fix) = launch_refusal_cause_and_fix(declares_io_limit);
    crate::errors::RuntimeError::CgroupDelegationUnavailable { reason, cause, fix }
}

/// How long a launch waits for systemd to move it into the transient scope it asked for, from
/// just before `StartTransientUnit` is sent until `/proc/<pid>/cgroup` names the unit.
///
/// The move normally lands a millisecond or two after the request, but systemd's user manager
/// works through its job queue on one thread: with hundreds of launches asking at once, the last
/// move in the queue lands seconds after its request. A launch that gives up too early is refused
/// or runs in the cgroup it inherited, so the bound is generous; reaching it means systemd is
/// stuck, not busy.
#[cfg(target_os = "linux")]
const SCOPE_MOVE_DEADLINE: Duration = Duration::from_secs(30);

/// How long a launch waits for systemd to answer `StopUnit` for a unit it gave up on.
#[cfg(target_os = "linux")]
const SCOPE_STOP_DEADLINE: Duration = Duration::from_secs(5);

/// What this process's one request for its own transient scope came to
/// ([`move_self_into_own_systemd_scope`]); unset until the request is made. A refusal reads it
/// without making one ([`launch_refusal_cause_and_fix`]).
#[cfg(target_os = "linux")]
static SCOPE_ATTEMPT: std::sync::OnceLock<ScopeAttempt> = std::sync::OnceLock::new();

/// How a [`ScopeAttempt::NotCreated`] reason starts when the request could not connect to the
/// session bus; the connection's error follows it.
#[cfg(target_os = "linux")]
const NO_SESSION_BUS: &str = "no systemd session bus: ";

/// What asking systemd for this process's own transient scope came to.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq)]
enum ScopeAttempt {
    /// The process is in the unit it asked for.
    Joined,
    /// No unit can exist: there is no session bus, the D-Bus thread could not be spawned, or
    /// systemd answered the request with an error. Nothing was stopped, because nothing was
    /// created; the process is where it was.
    NotCreated(String),
    /// systemd accepted the request but did not move the process within the bound; the unit was
    /// stopped, and the process was confirmed outside it after the stop was answered. The process
    /// is where it was.
    GaveUp(String),
    /// A move into the unit may still land, or landed after the launch gave up on it: systemd did
    /// not answer the request in time, stopping the unit could not be confirmed, or the process
    /// was found in the unit only after the stop was answered. Where the process will live is
    /// unknown, so the launch is refused.
    Unsettled(String),
}

/// How the `StartTransientUnit` request ended, before any stop: the input [`classify`] decides
/// a [`ScopeAttempt`] from.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq)]
enum StartReply {
    /// systemd answered with a job and the process moved into the unit by the deadline.
    Joined,
    /// No unit can exist; the reason why.
    Refused(String),
    /// systemd answered with a job, but the process was not in the unit by the deadline.
    NotJoined(String),
    /// systemd did not answer by the deadline, so whether a unit exists is unknown.
    Unanswered(String),
}

/// What [`delegated_base`] does with a [`ScopeAttempt`].
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq)]
enum BaseDecision {
    /// Refuse with this reason, without probing.
    Refuse(String),
    /// Probe the cgroup the process is in; a refusal from the probe carries `give_up`, the reason
    /// the launch is not in a scope of its own, appended.
    Probe { give_up: Option<String> },
}

/// The [`ScopeAttempt`] a request ended in. `stop` is called only for a unit systemd may have
/// created and the process is not in: it sends `StopUnit` and returns whether the process is in
/// the unit once the stop was answered, or why the stop could not be confirmed.
#[cfg(target_os = "linux")]
fn classify(reply: StartReply, stop: impl FnOnce() -> Result<bool, String>) -> ScopeAttempt {
    match reply {
        StartReply::Joined => ScopeAttempt::Joined,
        StartReply::Refused(reason) => ScopeAttempt::NotCreated(reason),
        StartReply::Unanswered(reason) => {
            // Best-effort: whatever the stop answers, the request itself may still be in flight.
            let _ = stop();
            ScopeAttempt::Unsettled(format!(
                "{reason}; the unit was asked to stop, but a move into it may still land"
            ))
        }
        StartReply::NotJoined(reason) => match stop() {
            Ok(false) => ScopeAttempt::GaveUp(format!("{reason}, so the unit was stopped")),
            Ok(true) => ScopeAttempt::Unsettled(format!(
                "{reason}; the move landed while the unit was being stopped"
            )),
            Err(error) => ScopeAttempt::Unsettled(format!(
                "{reason}, and stopping the unit could not be confirmed ({error}), so a move \
                 into it may still land"
            )),
        },
    }
}

/// [`delegated_base`]'s decision for `attempt`: an unsettled move refuses outright, a joined or
/// never-created unit probes the cgroup the process is in, and a stopped unit probes with its
/// reason kept for the refusal.
#[cfg(target_os = "linux")]
fn base_decision(attempt: &ScopeAttempt) -> BaseDecision {
    match attempt {
        ScopeAttempt::Unsettled(reason) => BaseDecision::Refuse(reason.clone()),
        ScopeAttempt::GaveUp(reason) => BaseDecision::Probe {
            give_up: Some(reason.clone()),
        },
        ScopeAttempt::Joined | ScopeAttempt::NotCreated(_) => BaseDecision::Probe { give_up: None },
    }
}

/// `error` with `give_up` appended to its message, its errno kept.
#[cfg(target_os = "linux")]
fn with_give_up(error: CgroupError, give_up: Option<String>) -> CgroupError {
    match give_up {
        Some(give_up) => CgroupError {
            message: format!("{}; {give_up}", error.message),
            errno: error.errno,
        },
        None => error,
    }
}

/// Ask the systemd user manager for a freshly created, delegated transient scope holding this
/// process, so the cgroup this runtime builds under is one it is the only occupant of.
///
/// A unit that cannot be created ([`ScopeAttempt::NotCreated`]: no systemd, no session bus, a
/// refused request) and a unit given up on and stopped ([`ScopeAttempt::GaveUp`]) leave the
/// process where it was, the state [`probe_delegation`] handles. A move that may still land
/// ([`ScopeAttempt::Unsettled`]) refuses the launch: probing a cgroup the process may be moved out
/// of at any moment would build the session's scope in the wrong place.
///
/// Runs at most once per process, and every caller sees the same outcome: a scope is a property
/// of the process, not the session, and [`delegated_base`] retries on failure but caches only
/// success, so the guard has to live here.
#[cfg(target_os = "linux")]
fn move_self_into_own_systemd_scope() -> &'static ScopeAttempt {
    SCOPE_ATTEMPT.get_or_init(|| {
        request_transient_scope(
            &transient_scope_unit_name(),
            &scope_pids(),
            std::process::id(),
            SCOPE_MOVE_DEADLINE,
        )
    })
}

/// Name of the transient scope unit to ask systemd for.
///
/// `murmur-` keeps the operator-facing convention the scope *directories* already use
/// ([`scope_dir_name`]), so `systemctl --user list-units 'murmur-*.scope'` finds the runtime's
/// units the same way a `murmur-*` glob finds its cgroup directories. The pid and a per-process
/// serial keep it unique against a recycled pid whose earlier unit systemd has not yet collected.
#[cfg(target_os = "linux")]
fn transient_scope_unit_name() -> String {
    static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("murmur-{}-{serial}.scope", std::process::id())
}

/// Starts `unit` holding `pids` and waits, up to `deadline` from just before the request is sent,
/// for `member` to be in it; gives up on a unit systemd accepted by stopping it.
///
/// Production passes this process as `member` and as the first of `pids`.
#[cfg(target_os = "linux")]
fn request_transient_scope(
    unit: &str,
    pids: &[u32],
    member: u32,
    deadline: Duration,
) -> ScopeAttempt {
    let bound = std::time::Instant::now() + deadline;
    let reply = {
        let (owned_unit, owned_pids) = (unit.to_string(), pids.to_vec());
        match on_bus_thread(bound, move || {
            start_transient_scope(&owned_unit, &owned_pids)
        }) {
            Ok(Ok(())) => match await_scope_membership(unit, member, bound) {
                Ok(()) => StartReply::Joined,
                Err(reason) => {
                    StartReply::NotJoined(format!("{reason} within {}", display_bound(deadline)))
                }
            },
            Ok(Err(StartFailure::NoUnit(reason))) => StartReply::Refused(reason),
            Ok(Err(StartFailure::AnswerLost(reason))) => StartReply::Unanswered(reason),
            Err(BusWait::NotSpawned(reason)) => StartReply::Refused(reason),
            Err(BusWait::Unanswered) => StartReply::Unanswered(format!(
                "systemd did not answer the request for {unit} within {}",
                display_bound(deadline)
            )),
        }
    };
    classify(reply, || {
        stop_transient_scope(unit, SCOPE_STOP_DEADLINE)?;
        Ok(in_unit(unit, member))
    })
}

/// `deadline` as a reason prints it: whole seconds as `30 s`, anything else in milliseconds.
#[cfg(target_os = "linux")]
fn display_bound(deadline: Duration) -> String {
    if deadline.subsec_millis() == 0 {
        format!("{} s", deadline.as_secs())
    } else {
        format!("{} ms", deadline.as_millis())
    }
}

/// Why [`on_bus_thread`] has no answer.
#[cfg(target_os = "linux")]
enum BusWait {
    /// The thread could not be started, so nothing was sent.
    NotSpawned(String),
    /// No answer by the deadline, or the thread died without one: a call may have been sent.
    Unanswered,
}

/// Runs `call` on a `murmur-cgroup-scope` thread and waits for its result until `deadline`.
///
/// `zbus::block_on` drives the connection on the calling thread and panics or deadlocks inside
/// another runtime's task, so the D-Bus call needs a thread of its own; waiting on a channel
/// rather than joining keeps the wait bounded when systemd is slow to answer. A thread whose answer
/// comes too late finishes on its own and its result is dropped.
#[cfg(target_os = "linux")]
fn on_bus_thread<T: Send + 'static>(
    deadline: std::time::Instant,
    call: impl FnOnce() -> T + Send + 'static,
) -> Result<T, BusWait> {
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("murmur-cgroup-scope".to_string())
        .spawn(move || {
            let _ = sender.send(call());
        })
        .map_err(|error| {
            BusWait::NotSpawned(format!("could not spawn the D-Bus thread: {error}"))
        })?;
    receiver
        .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
        .map_err(|_| BusWait::Unanswered)
}

/// This process, then every companion still alive: what the transient scope is started with.
#[cfg(target_os = "linux")]
fn scope_pids() -> Vec<u32> {
    let mut pids = vec![std::process::id()];
    pids.extend(
        companion_pids()
            .into_iter()
            .filter(|pid| Path::new(&format!("/proc/{pid}")).exists()),
    );
    pids
}

/// Why [`start_transient_scope`] did not get a job back.
#[cfg(target_os = "linux")]
enum StartFailure {
    /// No unit can exist: there is no session bus, or systemd answered with an error.
    NoUnit(String),
    /// The request was sent but its answer was lost to a bus or connection failure, so systemd
    /// may have queued the job.
    AnswerLost(String),
}

/// `StartTransientUnit` on the systemd user manager: create `unit` as a scope containing `pids`,
/// with its cgroup subtree delegated to us.
///
/// The call is
/// `org.freedesktop.systemd1.Manager.StartTransientUnit(in s name, in s mode, in a(sv) properties,
/// in a(sa(sv)) aux)` on `/org/freedesktop/systemd1` at the well-known name
/// `org.freedesktop.systemd1`, over the **session** bus (`$DBUS_SESSION_BUS_ADDRESS`, falling back
/// to `$XDG_RUNTIME_DIR/bus`) so the unit lands in this user's manager and needs no privilege.
/// The properties are the same set `systemd-run --user --scope -p Delegate=yes` sends:
///
/// * `PIDs` (`au`) — this process, which is what makes systemd *move* it rather than fork a new one,
///   then its guest workers ([`scope_pids`]).
/// * `Delegate` (`b`) — hand the scope's subtree to us, controllers and all, and stop managing it.
/// * `CollectMode` (`s`) — `inactive-or-failed`, so the unit is garbage-collected when this
///   process exits rather than lingering as a failed unit an operator has to reset.
/// * `Description` (`s`) — what `systemctl --user list-units` shows beside the unit.
///
/// `Ok` means systemd answered with a job, which it does once the job is *enqueued*; the move
/// itself lands later ([`await_scope_membership`]). The success path sends this one call and
/// nothing else.
#[cfg(target_os = "linux")]
fn start_transient_scope(unit: &str, pids: &[u32]) -> Result<(), StartFailure> {
    use zbus::Variant;

    let properties: Vec<(&str, Variant<'_>)> = vec![
        (
            "Description",
            Variant::from("Murmur capsule subprocess scope"),
        ),
        ("PIDs", Variant::from(pids.to_vec())),
        ("Delegate", Variant::from(true)),
        ("CollectMode", Variant::from("inactive-or-failed")),
    ];
    // No auxiliary units: a scope has none.
    let aux: Vec<(&str, Vec<(&str, Variant<'_>)>)> = Vec::new();

    zbus::block_on(async {
        let connection = zbus::Connection::session()
            .await
            .map_err(|error| StartFailure::NoUnit(format!("{NO_SESSION_BUS}{error}")))?;
        connection
            .call_method(
                Some("org.freedesktop.systemd1"),
                "/org/freedesktop/systemd1",
                Some("org.freedesktop.systemd1.Manager"),
                "StartTransientUnit",
                // "fail" rather than "replace": a name collision means something is wrong with
                // our assumption of uniqueness, and displacing an unrelated unit is never the fix.
                &(unit, "fail", properties, aux),
            )
            .await
            .map(|_| ())
            .map_err(|error| match error {
                // An error reply: systemd answered and created nothing.
                zbus::Error::MethodError(..) | zbus::Error::FDO(_) => {
                    StartFailure::NoUnit(format!("systemd refused to start {unit}: {error}"))
                }
                error => StartFailure::AnswerLost(format!(
                    "the answer to the request for {unit} was lost: {error}"
                )),
            })
    })
}

/// `StopUnit(unit, "replace")` on the systemd user manager, waiting up to `deadline` for the
/// answer. A unit systemd does not know (`org.freedesktop.systemd1.NoSuchUnit`) is `Ok`: nothing
/// is left to stop.
///
/// Sent only for a unit this launch asked for and gave up on. `"replace"` cancels a start job that
/// is still queued, and the manager handles jobs and bus messages on one thread, so once the stop
/// is answered the move into `unit` has either happened already or never will.
///
/// Stopping a scope signals every process in it. If the move landed after the last membership
/// read, the stop signals this process and the `pids` it was started with; never send it for a
/// unit this process may still need.
#[cfg(target_os = "linux")]
fn stop_transient_scope(unit: &str, deadline: Duration) -> Result<(), String> {
    let owned_unit = unit.to_string();
    let call = move || {
        zbus::block_on(async {
            let connection = zbus::Connection::session()
                .await
                .map_err(|error| format!("{NO_SESSION_BUS}{error}"))?;
            match connection
                .call_method(
                    Some("org.freedesktop.systemd1"),
                    "/org/freedesktop/systemd1",
                    Some("org.freedesktop.systemd1.Manager"),
                    "StopUnit",
                    &(owned_unit.as_str(), "replace"),
                )
                .await
            {
                Ok(_) => Ok(()),
                Err(zbus::Error::MethodError(name, _, _))
                    if name.as_str() == "org.freedesktop.systemd1.NoSuchUnit" =>
                {
                    Ok(())
                }
                Err(error) => Err(format!("systemd refused to stop {owned_unit}: {error}")),
            }
        })
    };
    match on_bus_thread(std::time::Instant::now() + deadline, call) {
        Ok(result) => result,
        Err(BusWait::NotSpawned(reason)) => Err(reason),
        Err(BusWait::Unanswered) => Err(format!(
            "systemd did not answer the stop of {unit} within {}",
            display_bound(deadline)
        )),
    }
}

/// Whether `/proc/<member>/cgroup` names `unit` as the cgroup `member` is in.
#[cfg(target_os = "linux")]
fn in_unit(unit: &str, member: u32) -> bool {
    let current = std::fs::read_to_string(format!("/proc/{member}/cgroup")).unwrap_or_default();
    parse_unified_cgroup_path(&current).is_some_and(|path| path.rsplit('/').next() == Some(unit))
}

/// The sleep after membership poll number `poll` (counting from 0): 1 ms for the first 20 polls,
/// then doubling from 2 ms, capped at 25 ms.
///
/// The move lands a millisecond or two after `StartTransientUnit` returns on a quiet host, and this
/// wait sits on the launch path of every capsule that needs a scope, so the first polls are 1 ms
/// apart. A move that has not landed after 20 ms is queued behind other launches' jobs, and the
/// backoff keeps hundreds of waiting launches from reading `/proc/<pid>/cgroup` in a tight loop.
#[cfg(target_os = "linux")]
fn membership_poll_interval(poll: u32) -> Duration {
    const FAST_POLLS: u32 = 20;
    const CAP_MS: u64 = 25;
    if poll < FAST_POLLS {
        return Duration::from_millis(1);
    }
    let doubled = 1_u64.checked_shl(poll - FAST_POLLS + 1).unwrap_or(u64::MAX);
    Duration::from_millis(doubled.min(CAP_MS))
}

/// What the wait sleeps after poll `poll` at `now`: [`membership_poll_interval`], cut short at
/// `deadline`.
#[cfg(target_os = "linux")]
fn membership_sleep(poll: u32, now: std::time::Instant, deadline: std::time::Instant) -> Duration {
    membership_poll_interval(poll).min(deadline.saturating_duration_since(now))
}

/// Waits until `/proc/<member>/cgroup` reports `member` inside `unit`'s cgroup, or `deadline`
/// passes.
///
/// `StartTransientUnit` returns once the job is *enqueued*, not once the move has happened, and
/// every later step (the delegation probe, the controller enable, the scope directory) depends on
/// where this process actually lives — so migration is confirmed from the same `cgroup` file the
/// rest of this module reads, rather than inferred from a job object path.
///
/// The deadline is [`SCOPE_MOVE_DEADLINE`] from the request in production: with hundreds of
/// launches in flight the user manager works through their move jobs one after another, and a
/// launch late in that queue is moved seconds after it asked. Polls back off
/// ([`membership_poll_interval`]) because reading `/proc/<pid>/cgroup` takes the kernel's
/// `cgroup_mutex`, which systemd's migrations and every capsule's cgroup `mkdir` also need: hundreds
/// of launches polling every millisecond hold up the very moves they wait for. The last read is
/// at the deadline, never later.
#[cfg(target_os = "linux")]
fn await_scope_membership(
    unit: &str,
    member: u32,
    deadline: std::time::Instant,
) -> Result<(), String> {
    let mut poll = 0_u32;
    loop {
        if in_unit(unit, member) {
            return Ok(());
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return Err(format!(
                "systemd accepted the request for {unit} but did not move process {member} into it"
            ));
        }
        std::thread::sleep(membership_sleep(poll, now, deadline));
        poll = poll.saturating_add(1);
    }
}

/// Locate the delegated cgroup v2 directory this process may create children under, confirming
/// the controllers this runtime needs are actually available there.
///
/// Returns the base directory on success, or a message naming what is missing — that message is
/// what reaches the operator inside
/// [`crate::errors::RuntimeError::CgroupDelegationUnavailable`], so it names the delegation
/// requirement rather than only the failed syscall.
#[cfg(target_os = "linux")]
fn probe_delegation() -> Result<PathBuf, CgroupError> {
    let base = ascend_out_of_supervisor_leaves(own_cgroup_dir()?);
    check_delegated_base(&base)?;
    Ok(base)
}

/// This process's cgroup directory: the `0::` path of `/proc/self/cgroup` under the cgroup2 mount.
#[cfg(target_os = "linux")]
fn own_cgroup_dir() -> Result<PathBuf, CgroupError> {
    let self_cgroup = std::fs::read_to_string("/proc/self/cgroup").map_err(|error| {
        CgroupError::io(format!("could not read /proc/self/cgroup: {error}"), &error)
    })?;
    let relative = parse_unified_cgroup_path(&self_cgroup).ok_or_else(|| {
        "this host has no cgroup v2 unified hierarchy (no `0::` line in /proc/self/cgroup); \
         cgroup v1-only and hybrid hosts cannot be delegated a v2 scope"
            .to_string()
    })?;

    let mount = std::fs::read_to_string("/proc/mounts")
        .map(|contents| parse_cgroup2_mount(&contents))
        .unwrap_or_else(|_| DEFAULT_CGROUP2_MOUNT.to_string());

    Ok(PathBuf::from(mount).join(relative.trim_start_matches('/')))
}

/// Whether `base` can hold the runtime's cgroups: it exists, its `cgroup.controllers` lists memory,
/// pids and cpu, and this process may create a child under it ([`check_child_creatable`]). Asked
/// of the cgroup this process is in ([`probe_delegation`]) and of a `murmur-<pid>-p` it created and
/// is not in ([`delegated_base`]).
#[cfg(target_os = "linux")]
fn check_delegated_base(base: &Path) -> Result<(), CgroupError> {
    if !base.is_dir() {
        return Err(format!(
            "delegated cgroup directory {} does not exist",
            base.display()
        )
        .into());
    }

    let controllers =
        std::fs::read_to_string(base.join("cgroup.controllers")).map_err(|error| {
            CgroupError::io(
                format!(
                    "could not read {}/cgroup.controllers: {error}",
                    base.display()
                ),
                &error,
            )
        })?;
    let unavailable = missing_controllers(&controllers, REQUIRED_CONTROLLERS);
    if !unavailable.is_empty() {
        return Err(format!(
            "cgroup controllers [{}] are not delegated to {}; the unit `mur` runs under needs \
             `Delegate=yes` (or `Delegate=memory pids cpu io`)",
            unavailable.join(", "),
            base.display()
        )
        .into());
    }

    // A readable cgroup with no write permission is the exact shape of an undelegated host.
    check_child_creatable(base)
}

/// Whether this process may create a child cgroup under `base`, asked without creating one.
///
/// `accessat(base, W_OK | X_OK, AT_EACCESS)` makes the checks the kernel's `mkdir` makes on the
/// parent directory: write and search permission for the effective ids, and `EROFS` on a read-only
/// mount. A refusal keeps that errno. A `mkdir` that would fail for any other reason, such as
/// `cgroup.max.descendants` or `ENOMEM`, passes this check and is refused one step later, with
/// `E-RUN-012` as well, by the session scope's own `mkdir` in [`create_scope_dir`].
#[cfg(target_os = "linux")]
fn check_child_creatable(base: &Path) -> Result<(), CgroupError> {
    use rustix::fs::{Access, AtFlags, CWD};
    rustix::fs::accessat(
        CWD,
        base,
        Access::WRITE_OK | Access::EXEC_OK,
        AtFlags::EACCESS,
    )
    .map_err(|errno| {
        let error = std::io::Error::from(errno);
        CgroupError::io(
            format!(
                "cannot create a child cgroup under {} ({error}); the unit `mur` runs under needs \
                 `Delegate=yes` for memory, pids, cpu and io",
                base.display()
            ),
            &error,
        )
    })
}

/// The `+controller` directive `base`'s `cgroup.subtree_control` still needs: memory, pids and cpu,
/// plus io when `base` lists it, less what is already enabled. `None` when nothing is missing;
/// otherwise the directive, the missing controllers and every wanted one.
#[cfg(target_os = "linux")]
fn controller_directive(base: &Path) -> Option<(String, Vec<String>, Vec<&'static str>)> {
    let current = std::fs::read_to_string(base.join("cgroup.subtree_control")).unwrap_or_default();

    // `io` is requested opportunistically: a host that delegates only the three required
    // controllers still gets a fully-enforced scope, just without `io.max`.
    let available = std::fs::read_to_string(base.join("cgroup.controllers")).unwrap_or_default();
    let mut wanted: Vec<&'static str> = REQUIRED_CONTROLLERS.to_vec();
    if available.split_whitespace().any(|c| c == "io") {
        wanted.push("io");
    }

    let missing = missing_controllers(&current, &wanted);
    if missing.is_empty() {
        return None;
    }
    let directive = missing
        .iter()
        .map(|controller| format!("+{controller}"))
        .collect::<Vec<_>>()
        .join(" ");
    Some((format!("{directive}\n"), missing, wanted))
}

/// The refusal for controllers that could not be enabled in `subtree_control`.
#[cfg(target_os = "linux")]
fn enable_refusal(
    missing: &[String],
    subtree_control: &Path,
    last_error: Option<std::io::Error>,
) -> CgroupError {
    CgroupError {
        errno: last_error.as_ref().and_then(std::io::Error::raw_os_error),
        message: format!(
            "could not enable controllers [{}] in {} ({}); the unit `mur` runs under needs \
             `Delegate=yes` for memory, pids, cpu and io",
            missing.join(", "),
            subtree_control.display(),
            last_error.map_or_else(|| "still occupied".to_string(), |error| error.to_string()),
        ),
    }
}

/// Enable `memory`, `pids`, `cpu` (and `io`, best-effort) in the `cgroup.subtree_control` of a
/// base no process is in, the `murmur-<pid>-p` an adopted parent's launch just created: one write,
/// and never a step aside, so this process never enters the cgroup.
#[cfg(target_os = "linux")]
fn enable_controllers_unoccupied(base: &Path) -> Result<(), CgroupError> {
    let Some((directive, missing, _)) = controller_directive(base) else {
        return Ok(());
    };
    let subtree_control = base.join("cgroup.subtree_control");
    std::fs::write(&subtree_control, directive)
        .map_err(|error| enable_refusal(&missing, &subtree_control, Some(error)))
}

/// Enable `memory`, `pids`, `cpu` (and `io`, best-effort) in the delegated base's
/// `cgroup.subtree_control` so a child cgroup can carry their limit files.
///
/// If the base still holds this process directly, the write is refused (`EBUSY`) by cgroup v2's
/// "no internal processes" rule; the recovery is to move this process into its own leaf and try
/// once more. That relocation stays entirely inside the delegated subtree.
#[cfg(target_os = "linux")]
fn enable_controllers(base: &Path) -> Result<(), CgroupError> {
    let Some((directive, missing, wanted)) = controller_directive(base) else {
        return Ok(());
    };
    let subtree_control = base.join("cgroup.subtree_control");

    if std::fs::write(&subtree_control, &directive).is_ok() {
        return Ok(());
    }

    move_self_to_supervisor_leaf(base)?;

    // Stepping aside vacates *this* process, and cgroup v2 refuses the write while the base holds
    // any task at all. When several murmur processes share a base — a test binary and the `mur`
    // children it spawns, or two capsules launched together — each is independently discovering
    // it must step aside, so the first write after our own move can still hit `EBUSY` on peers
    // that have not moved yet. Retrying briefly lets the group finish draining; a peer that wins
    // the race and enables the controllers first is just as good, which is why the loop re-reads
    // `subtree_control` rather than only retrying the write.
    //
    // Bounded, because a task that never leaves is a genuine misconfiguration and has to surface
    // as one rather than hang the launch.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    // Left uninitialised: every path that reaches the deadline check has just gone through the
    // write's `Err` arm, so the fallback below only ever describes a real failure.
    let mut last_error;
    loop {
        let current = std::fs::read_to_string(&subtree_control).unwrap_or_default();
        if missing_controllers(&current, &wanted).is_empty() {
            return Ok(());
        }
        match std::fs::write(&subtree_control, &directive) {
            Ok(()) => return Ok(()),
            Err(error) => last_error = Some(error),
        }
        if std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    Err(enable_refusal(&missing, &subtree_control, last_error))
}

/// Walk up out of any `murmur-supervisor` leaves the path ends in.
///
/// The leaf is where a murmur process steps aside so controllers can be enabled on the delegated
/// base. Every process it then spawns *inherits that leaf as its own cgroup* — so a `mur`
/// subprocess reading `/proc/self/cgroup` would take the leaf for its delegated base and step
/// aside again inside it, one level deeper per generation, until the innermost leaf has no
/// controllers delegated to it at all and every launch below that point is refused.
///
/// Ascending here makes every generation agree on the same real base, which is also what lets
/// them share one scope parent rather than fragmenting the delegation.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn ascend_out_of_supervisor_leaves(mut base: PathBuf) -> PathBuf {
    while base.file_name().and_then(|name| name.to_str()) == Some(SUPERVISOR_LEAF) {
        base.pop();
    }
    base
}

/// Move this process into `<base>/murmur-supervisor`, creating it if needed.
#[cfg(target_os = "linux")]
fn move_self_to_supervisor_leaf(base: &Path) -> Result<(), CgroupError> {
    let leaf = base.join(SUPERVISOR_LEAF);
    if let Err(error) = std::fs::create_dir(&leaf) {
        if error.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(CgroupError::io(
                format!(
                    "could not create {} to vacate the delegated cgroup: {error}",
                    leaf.display()
                ),
                &error,
            ));
        }
    }
    std::fs::write(
        leaf.join("cgroup.procs"),
        format!("{}\n", std::process::id()),
    )
    .map_err(|error| {
        CgroupError::io(
            format!(
                "could not move this process into {} to vacate the delegated cgroup: {error}",
                leaf.display()
            ),
            &error,
        )
    })?;
    // The guest workers vacate the base with this process. A worker that already exited has
    // nothing to move.
    for pid in companion_pids() {
        let _ = std::fs::write(leaf.join("cgroup.procs"), format!("{pid}\n"));
    }
    Ok(())
}

/// `open(path, O_WRONLY | O_CLOEXEC)`.
///
/// `CLOEXEC` matters twice over: the descriptor is written from `pre_exec` (still open at that
/// point) and must not survive into the exec'd binary, where it would hand a capsule the ability
/// to move arbitrary pids into its own cgroup.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn open_write_only(path: &Path) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::unix::fs::OpenOptionsExt;

    std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_CLOEXEC)
        .open(path)
        .map(std::os::fd::OwnedFd::from)
}

/// Whether this host can hand the runtime a delegated cgroup v2 scope — the precondition
/// [`prepare_scope`] fails closed on.
///
/// Test support, not a runtime code path: `mur` never asks this question, it asks systemd for a
/// scope and reports [`crate::errors::RuntimeError::CgroupDelegationUnavailable`] when it cannot
/// get one. Tests that launch a capsule tripping [`requires_process_bounding`] call this to skip
/// visibly instead, because a containerised runner has no delegable subtree to give and the
/// refusal there says nothing about the code under test. What CI therefore cannot cover is
/// covered by hand: `docs/content/reference/resource-limits-manual-verification.md`.
///
/// Probed by actually creating a transient `--user` scope with `Delegate=yes`, since a
/// `systemd-run` binary on `PATH` says nothing about a reachable user manager — and the user
/// manager is the half a runner is missing. Off Linux there are no cgroups, this module is inert
/// and nothing is ever refused, so the answer is `true`.
pub fn cgroup_delegation_available() -> bool {
    #[cfg(not(target_os = "linux"))]
    {
        true
    }

    #[cfg(target_os = "linux")]
    {
        // Answered through `delegated_base`, the same call `prepare_scope` makes, so the answer
        // cannot disagree with what a launch does on this host. A separate `systemd-run` probe
        // answers a different question and is wrong in both directions: a user manager hands out
        // a scope on a host whose controllers `enable_controllers` cannot delegate, and the
        // inherited cgroup carries delegated controllers on a host with no reachable session bus.
        delegated_base(false).is_ok()
    }
}

/// Whether the filesystem behind `path` has a block device an `io.max` ceiling can name.
///
/// Test support beside [`cgroup_delegation_available`], for the half of the `io.max` scenario
/// that needs a ceiling to actually apply: a checkout on tmpfs, on overlayfs or on a FUSE mount
/// has no device for the block layer to bind a limit to, and `enforced` is unreachable there
/// however well the host delegates cgroups. Answered through [`io_max_device`], the same
/// resolution a launch performs, so a test cannot stand down on a host the launch would have
/// satisfied. Off Linux there is no `io.max` at all.
#[must_use]
pub fn io_max_device_available(path: &Path) -> bool {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        false
    }

    #[cfg(target_os = "linux")]
    {
        io_max_device(path).is_ok()
    }
}

/// Whether a test that launches a subprocess-capable capsule must stand down on this host,
/// printing the blocker when it must.
///
/// Both blockers are asked through the same calls a launch makes -- `delegated_base` for the
/// cgroup scope, a fresh `HostProbe`'s network attempt for the network namespace -- so the gate and
/// the launch cannot reach different conclusions about the host. A containerised CI runner
/// typically clears the first and fails the second.
pub fn skip_without_host_support(test_name: &str) -> bool {
    if crate::network_namespace::skip_without_egress_namespace(test_name) {
        return true;
    }
    if !cgroup_delegation_available() {
        crate::runtime_err!(
            "[SKIP-HOST] {test_name}: this host cannot delegate a cgroup v2 scope, so a capsule \
             that can spawn subprocesses refuses to launch with E-RUN-012 before anything \
             this test observes happens -- see {}",
            murmur_artifact::docs_reference_url!("resource-limits/#platform-behavior")
        );
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::CapabilityPolicy;

    /// The wire spelling every consumer reads: `--explain-scope --json`, `mur doctor` and
    /// `session_start.effective_grants.io_max` in `trace.jsonl`. Kebab-case, not the `Debug`
    /// rendering, which is free to change.
    #[test]
    fn io_max_status_wire_names_are_kebab_case() {
        let spellings: Vec<String> = [
            IoMaxStatus::Enforced,
            IoMaxStatus::Unavailable,
            IoMaxStatus::NotRequired,
            IoMaxStatus::NotProbed,
        ]
        .into_iter()
        .map(|status| {
            serde_json::to_value(status)
                .unwrap()
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
        assert_eq!(
            spellings,
            vec!["enforced", "unavailable", "not-required", "not-probed"]
        );
    }

    /// A report nobody filled in must claim nothing, which is what makes it safe to construct one
    /// at stage time and overwrite it once the scope exists.
    #[test]
    fn an_unfilled_report_claims_nothing() {
        let report = IoMaxReport::default();
        assert_eq!(report.status, IoMaxStatus::NotProbed);
        assert_eq!(report.declared_bytes_per_sec, 0);
        assert_eq!(report.reason, None);
        assert_eq!(io_max_warning(&report, false), None);
    }

    /// `reason` is the only optional key, and it is present for every status but `Enforced`.
    #[test]
    fn only_a_failed_write_omits_nothing_and_a_successful_one_explains_nothing() {
        let enforced = serde_json::to_value(IoMaxReport::enforced(1_000)).unwrap();
        assert_eq!(enforced["status"], "enforced");
        assert_eq!(enforced["declared_bytes_per_sec"], 1_000);
        assert!(
            enforced.get("reason").is_none(),
            "an applied ceiling has nothing to explain: {enforced}"
        );

        let unavailable =
            serde_json::to_value(IoMaxReport::unavailable(1_000, "no io controller")).unwrap();
        assert_eq!(unavailable["status"], "unavailable");
        assert_eq!(unavailable["reason"], "no io controller");
    }

    /// `W-SEC-021` fires on the one status that is a shortfall, and its message names the
    /// declared ceiling, the host's reason, and the limits that *are* still enforced —
    /// without which "io.max did not apply" reads as "this session is unbounded".
    #[test]
    fn the_warning_fires_only_where_a_declared_ceiling_did_not_apply() {
        assert_eq!(io_max_warning(&IoMaxReport::enforced(4_096), true), None);
        assert_eq!(
            io_max_warning(&IoMaxReport::not_required(4_096, NO_SCOPE_REASON), true),
            None
        );

        let unavailable = IoMaxReport::unavailable(4_096, "device 0:24 is not a block device");
        let (code, message) =
            io_max_warning(&unavailable, true).expect("an unapplied ceiling must be reported");
        assert_eq!(code, murmur_artifact::W_SEC_021);
        assert!(message.contains("4096 bytes/s"), "message was: {message}");
        assert!(
            message.contains("device 0:24 is not a block device"),
            "message was: {message}"
        );
        assert!(
            message.contains("memory.max, pids.max and cpu.max are still enforced on the scope"),
            "message was: {message}"
        );
    }

    /// With no `cgroup_cpu_percent` the scope has no `cpu.max` write, so the warning does not
    /// claim one.
    #[test]
    fn the_warning_names_cpu_max_only_when_a_cpu_cap_is_set() {
        let unavailable = IoMaxReport::unavailable(4_096, "no io controller");
        let (_, message) =
            io_max_warning(&unavailable, false).expect("an unapplied ceiling must be reported");
        assert!(
            message.contains("memory.max and pids.max are still enforced on the scope"),
            "message was: {message}"
        );
        assert!(!message.contains("cpu.max"), "message was: {message}");
    }

    /// `--explain-scope` runs before the workdir exists, so the probe has to name the device a
    /// launch would use without creating anything.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_device_is_resolved_from_the_nearest_existing_ancestor() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp
            .path()
            .join("workdir")
            .join("does")
            .join("not")
            .join("exist");
        assert_eq!(
            nearest_existing_ancestor(&missing),
            Some(temp.path()),
            "an ancestor of a tempdir always exists"
        );
        assert_eq!(
            io_max_device(&missing).ok(),
            io_max_device(temp.path()).ok(),
            "a path that does not exist yet must resolve to its filesystem's device"
        );
        assert!(!missing.exists(), "resolving a device must create nothing");
    }

    /// The mount a path lands in is the deepest one covering it, not the first line that matches
    /// — `/` covers every path, and a nested mount is what a lookup actually reaches.
    #[test]
    fn the_covering_mount_is_the_deepest_one() {
        let mountinfo = "\
25 30 0:29 / / rw,relatime shared:1 - btrfs /dev/nvme0n1p5 rw,subvol=/
26 25 0:31 / /dev/shm rw,nosuid shared:2 - tmpfs tmpfs rw,inode64
27 25 0:41 / /space rw,relatime shared:3 - btrfs /dev/nvme0n1p7 rw,subvol=/
";
        let covering = |path: &str| mount_covering(mountinfo, Path::new(path)).unwrap();

        assert_eq!(
            covering("/space/project/workdir").source,
            PathBuf::from("/dev/nvme0n1p7")
        );
        assert_eq!(covering("/dev/shm/project").source, PathBuf::from("tmpfs"));
        assert_eq!(
            covering("/home/someone").source,
            PathBuf::from("/dev/nvme0n1p5"),
            "a path under no nested mount belongs to the root filesystem"
        );
        assert_eq!(
            covering("/spaceship").source,
            PathBuf::from("/dev/nvme0n1p5"),
            "mount points match whole path components, not string prefixes"
        );
    }

    /// A filesystem mounted over another at the same point is the one a lookup reaches, so the
    /// later line wins.
    #[test]
    fn a_mount_over_another_at_the_same_point_wins() {
        let mountinfo = "\
25 30 0:29 / / rw shared:1 - ext4 /dev/sda1 rw
26 25 0:31 / /mnt rw shared:2 - ext4 /dev/sdb1 rw
27 25 0:32 / /mnt rw shared:3 - ext4 /dev/sdc1 rw
";
        assert_eq!(
            mount_covering(mountinfo, Path::new("/mnt/data"))
                .unwrap()
                .source,
            PathBuf::from("/dev/sdc1")
        );
    }

    /// `mountinfo` escapes the four characters that would break its own field separation, and a
    /// mount point that does not decode compares equal to nothing.
    #[test]
    fn mount_point_escapes_are_decoded() {
        let mountinfo = "\
25 30 0:29 / /media/a\\040disk rw shared:1 - ext4 /dev/sdb1 rw
";
        let entry = mount_covering(mountinfo, Path::new("/media/a disk/project")).unwrap();
        assert_eq!(entry.mount_point, PathBuf::from("/media/a disk"));
        assert_eq!(entry.source, PathBuf::from("/dev/sdb1"));
        assert_eq!(unescape_octal("no\\134escape"), PathBuf::from("no\\escape"));
        assert_eq!(
            unescape_octal("\\04"),
            PathBuf::from("\\04"),
            "a truncated escape is not an escape"
        );
    }

    /// A sysfs `dev` attribute is the only place the parent disk's number comes from.
    #[test]
    fn sysfs_dev_attributes_are_read_as_major_minor() {
        assert_eq!(parse_dev_line("259:0\n"), Some((259, 0)));
        assert_eq!(parse_dev_line(""), None);
        assert_eq!(parse_dev_line("259"), None);
    }

    /// The block layer binds an `io.max` entry to a request queue, and only a whole disk carries
    /// one — so whatever device this checkout sits on, the resolved one must not be a partition.
    /// Naming a partition is the failure that makes `enforced` unreachable on an ordinary host.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_resolved_device_is_never_a_partition() {
        let Ok((major, minor)) = io_max_device(Path::new(".")) else {
            // A checkout on a filesystem with no block device behind it has no device to check,
            // and `write_io_max` reports that rather than naming one.
            return;
        };
        let sysfs = PathBuf::from(format!("/sys/dev/block/{major}:{minor}"));
        assert!(
            !sysfs.join("partition").exists(),
            "io.max was given the partition {major}:{minor}, which the block layer refuses"
        );
    }

    /// The diagnostic answers the question by exercising it, and leaves nothing behind whichever
    /// way it answers.
    #[cfg(target_os = "linux")]
    #[test]
    fn probing_io_max_creates_nothing_that_survives_the_call() {
        if skip_without_host_support("probing_io_max_creates_nothing_that_survives_the_call") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let probe = probe_scope(
            true,
            &HostResourceLimits::default(),
            false,
            &temp.path().join("workdir"),
        );
        assert_eq!(probe.cgroup_scope, CgroupScopeReport::delegated());
        let report = probe.io_max;
        assert!(
            matches!(
                report.status,
                IoMaxStatus::Enforced | IoMaxStatus::Unavailable
            ),
            "a performed probe must report what it performed, got {report:?}"
        );

        // Counted by name rather than by directory count: this binary's other tests create and
        // remove scopes under the same base concurrently, and only `probe_scope` names one
        // `explain-scope`.
        let leftovers: Vec<String> =
            std::fs::read_dir(delegated_base(false).expect("a delegated base"))
                .unwrap()
                .filter_map(|entry| Some(entry.ok()?.file_name().to_string_lossy().into_owned()))
                .filter(|name| name.contains("explain-scope"))
                .collect();
        assert!(
            leftovers.is_empty(),
            "the throwaway cgroup outlived the probe: {leftovers:?}"
        );
    }

    /// A probe for a capsule that needs no scope attempts nothing and reports the `not-required`
    /// answers a launch writes for it, byte for byte.
    #[test]
    fn a_probe_that_is_not_required_reports_what_a_launch_writes() {
        let limits = HostResourceLimits::default();
        let probe = probe_scope(false, &limits, false, Path::new("/nonexistent/workdir"));
        let prepared = prepare_scope(
            false,
            &limits,
            false,
            "s",
            Path::new("/nonexistent/workdir"),
        )
        .expect("no scope is required");
        assert_eq!(probe.cgroup_scope, prepared.cgroup_scope);
        assert_eq!(probe.io_max, prepared.io_max);
        assert_eq!(probe.cgroup_scope.status, CgroupScopeStatus::NotRequired);
        assert_eq!(
            serde_json::to_value(&probe.cgroup_scope).unwrap(),
            serde_json::json!({"status": "not-required", "reason": NO_CGROUP_SCOPE_REASON})
        );
    }

    /// `unavailable` carries the failing call's errno by name and the reason verbatim; `delegated`
    /// carries neither key; the error displays as its message alone, so `E-RUN-012`'s text does
    /// not change with the errno carried beside it.
    #[test]
    fn the_cgroup_scope_report_serializes_each_status() {
        let error = CgroupError::io(
            "cannot create a child cgroup under /sys/fs/cgroup/x (Read-only file system (os \
             error 30))"
                .to_string(),
            &std::io::Error::from_raw_os_error(libc::EROFS),
        );
        assert_eq!(error.to_string(), error.message);
        assert_eq!(String::from(error.clone()), error.message);
        let unavailable = CgroupScopeReport::unavailable(&error);
        assert_eq!(
            serde_json::to_value(&unavailable).unwrap(),
            serde_json::json!({
                "status": "unavailable",
                "errno": "EROFS",
                "reason": error.message,
            })
        );
        assert_eq!(
            render_cgroup_scope(&unavailable),
            format!(
                "cgroup scope: unavailable (EROFS) \u{2014} {}",
                error.message
            )
        );
        let delegated = CgroupScopeReport::delegated();
        assert_eq!(
            serde_json::to_value(&delegated).unwrap(),
            serde_json::json!({"status": "delegated"})
        );
        assert_eq!(render_cgroup_scope(&delegated), "cgroup scope: delegated");
        assert_eq!(
            serde_json::to_value(CgroupScopeReport::default()).unwrap(),
            serde_json::json!({"status": "not-probed"})
        );
        let no_errno = CgroupScopeReport::unavailable(&CgroupError::from("no v2".to_string()));
        assert_eq!(no_errno.errno, None);
    }

    /// A launch that created its scope records `delegated`; one that needed none records
    /// `not-required`.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_prepared_scope_reports_delegated() {
        if skip_without_host_support("a_prepared_scope_reports_delegated") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let prepared = prepare_scope(
            true,
            &HostResourceLimits::default(),
            false,
            "cgroup-scope-report",
            &temp.path().join("workdir"),
        )
        .expect("a delegated host creates the scope");
        assert!(prepared.scope.is_some());
        assert_eq!(prepared.cgroup_scope, CgroupScopeReport::delegated());
    }

    #[test]
    fn scope_is_required_by_any_route_to_a_subprocess() {
        let shell = CapabilityPolicy {
            shell_allow: vec!["bash".to_string()],
            ..CapabilityPolicy::default()
        };
        let spawn = CapabilityPolicy {
            spawn_allow: vec!["child".to_string()],
            ..CapabilityPolicy::default()
        };
        let install_tool = CapabilityPolicy {
            install_tool: vec!["local/tool-*".to_string()],
            ..CapabilityPolicy::default()
        };
        let install_skill = CapabilityPolicy {
            install_skill: vec!["local/skill-*".to_string()],
            ..CapabilityPolicy::default()
        };
        let bare = CapabilityPolicy::default();

        assert!(requires_process_bounding(&shell));
        assert!(requires_process_bounding(&spawn));
        assert!(
            !requires_process_bounding(&install_tool),
            "a pulled tool runs a program only through murmur:process, which obeys shell.allow"
        );
        assert!(
            !requires_process_bounding(&install_skill),
            "a pulled skill gains no grant and runs no subprocess"
        );
        for policy in [&shell, &spawn, &install_tool, &install_skill, &bare] {
            assert_eq!(
                requires_process_bounding(policy),
                crate::runtime::has_subprocess_route_at_staging(policy),
                "{policy:?}"
            );
        }
        assert!(
            !requires_process_bounding(&bare),
            "a WASM-only capsule has no process tree to bound and must not be blocked"
        );
    }

    /// An unconfined session requires a scope only when it can start a subprocess and declares a
    /// `cgroup_*` field; a contained one requires one for any subprocess route.
    #[test]
    fn an_unconfined_session_requires_a_scope_only_for_a_declared_cgroup_field() {
        use murmur_artifact::{ContainmentClass, ResourceCapabilities};
        let shell = |containment_floor, declared_resources| crate::types::CapabilityPolicy {
            shell_allow: vec!["bash".to_string()],
            containment_floor,
            declared_resources,
            ..Default::default()
        };
        assert!(requires_process_bounding(&shell(
            ContainmentClass::Advisory,
            ResourceCapabilities::default()
        )));
        assert!(!requires_process_bounding(&shell(
            ContainmentClass::Unconfined,
            ResourceCapabilities::default()
        )));
        assert!(!requires_process_bounding(&shell(
            ContainmentClass::Unconfined,
            ResourceCapabilities {
                max_open_files: Some(256),
                workdir_max_bytes: Some(1 << 20),
                ..Default::default()
            }
        )));
        for declared in [
            ResourceCapabilities {
                cgroup_memory_bytes: Some(1 << 30),
                ..Default::default()
            },
            ResourceCapabilities {
                cgroup_pids_max: Some(64),
                ..Default::default()
            },
            ResourceCapabilities {
                cgroup_cpu_percent: Some(50),
                ..Default::default()
            },
            ResourceCapabilities {
                cgroup_io_bytes_per_sec: Some(1 << 20),
                ..Default::default()
            },
        ] {
            assert!(
                requires_process_bounding(&shell(ContainmentClass::Unconfined, declared)),
                "{declared:?}"
            );
            let bare = crate::types::CapabilityPolicy {
                containment_floor: ContainmentClass::Unconfined,
                declared_resources: declared,
                ..Default::default()
            };
            assert!(
                !requires_process_bounding(&bare),
                "no subprocess route, no scope"
            );
        }

        // An unconfined session with no scope says why, without claiming it starts nothing.
        let temp = tempfile::tempdir().unwrap();
        let prepared = prepare_policy_scope(
            &shell(
                ContainmentClass::Unconfined,
                ResourceCapabilities::default(),
            ),
            "ses_unconfined",
            temp.path(),
        )
        .expect("an unconfined session with no cgroup field is never refused");
        assert!(prepared.scope.is_none());
        assert_eq!(prepared.io_max.status, IoMaxStatus::NotRequired);
        assert_eq!(
            prepared.io_max.reason.as_deref(),
            Some(UNCONFINED_NO_SCOPE_REASON)
        );
    }

    /// An unconfined scope writes exactly the `cgroup_*` fields declared, and no swap bound.
    #[test]
    fn an_unconfined_scope_writes_only_the_declared_fields() {
        use murmur_artifact::ResourceCapabilities;
        assert!(declared_scope_limits(&ResourceCapabilities::default()).is_empty());
        let files = |declared: ResourceCapabilities| -> Vec<(&str, String)> {
            declared_scope_limits(&declared)
                .into_iter()
                .map(|limit| (limit.file, limit.value))
                .collect()
        };
        assert_eq!(
            files(ResourceCapabilities {
                cgroup_pids_max: Some(64),
                max_open_files: Some(256),
                ..Default::default()
            }),
            vec![("pids.max", "64".to_string())]
        );
        assert_eq!(
            files(ResourceCapabilities {
                cgroup_memory_bytes: Some(1024),
                cgroup_cpu_percent: Some(50),
                ..Default::default()
            }),
            vec![
                ("memory.max", "1024".to_string()),
                ("cpu.max", format!("50000 {CPU_MAX_PERIOD_US}")),
            ]
        );
    }

    /// A capsule with no subprocess capability never needs delegation — on any platform, and
    /// notably including Linux, where a blanket requirement would be a disproportionate
    /// regression for WASM-only capsules.
    #[test]
    fn prepare_scope_returns_none_when_bounding_is_not_required() {
        let temp = tempfile::tempdir().unwrap();
        let scope = prepare_scope(
            false,
            &HostResourceLimits::default(),
            false,
            "ses_test",
            temp.path(),
        )
        .expect("a capsule with no subprocess capability must never be refused");
        assert!(scope.scope.is_none());
        // Not a shortfall and never a warning: there is no process tree for a ceiling to apply to.
        assert_eq!(scope.io_max.status, IoMaxStatus::NotRequired);
        assert!(
            scope.io_max.reason.is_some(),
            "not-required must say which cause"
        );
        assert_eq!(io_max_warning(&scope.io_max, false), None);
    }

    /// macOS can never have a cgroup, so a required scope there must be a silent `None` rather
    /// than a launch-blocking error.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn prepare_scope_is_never_an_error_off_linux() {
        let temp = tempfile::tempdir().unwrap();
        let scope = prepare_scope(
            true,
            &HostResourceLimits::default(),
            false,
            "ses_test",
            temp.path(),
        )
        .expect("a non-Linux host must not refuse to launch for a missing cgroup");
        assert!(scope.scope.is_none());
        assert_eq!(scope.io_max.status, IoMaxStatus::NotRequired);
        assert!(scope
            .io_max
            .reason
            .as_deref()
            .expect("not-required off Linux must say cgroups cannot exist here")
            .contains("Linux"));
    }

    /// The point of asking systemd for a scope: a Linux host with a working user session hands
    /// out a bounded scope no matter what this process's *inherited* cgroup looked like — an
    /// interactive shell's cgroup full of co-resident processes, or the one `cargo test` keeps
    /// itself resident in while running this very binary.
    #[cfg(target_os = "linux")]
    #[test]
    #[allow(clippy::print_stdout)]
    fn a_required_scope_is_created_whatever_cgroup_this_process_inherited() {
        if skip_without_host_support(
            "a_required_scope_is_created_whatever_cgroup_this_process_inherited",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let prepared = prepare_scope(
            true,
            &HostResourceLimits::default(),
            false,
            "ses_selftest",
            temp.path(),
        )
        .expect("a Linux host with a systemd user session must be able to bound a subprocess tree");
        let io_max = prepared.io_max.clone();
        let scope = prepared
            .scope
            .expect("a required scope on Linux is never `None`");

        for file in ["memory.max", "pids.max"] {
            let contents = std::fs::read_to_string(scope.path().join(file))
                .unwrap_or_else(|error| panic!("{file} unreadable in the scope: {error}"));
            assert!(!contents.trim().is_empty(), "{file} was left unset");
            assert_ne!(contents.trim(), "max", "{file} carries no ceiling");
        }
        // No `cgroup_cpu_percent`, no `cpu.max` write: the scope keeps the kernel's own value.
        let cpu_max = std::fs::read_to_string(scope.path().join("cpu.max"))
            .unwrap_or_else(|error| panic!("cpu.max unreadable in the scope: {error}"));
        assert_eq!(cpu_max.trim(), "max 100000");
        match std::fs::read_to_string(scope.path().join("memory.swap.max")) {
            Ok(contents) => {
                assert_eq!(
                    contents.trim(),
                    SCOPE_SWAP_MAX,
                    "memory.swap.max was not bounded"
                );
                assert_eq!(contents.trim(), "0");
                println!(
                    "memory.swap.max in the created scope reads {}",
                    contents.trim()
                );
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                assert_eq!(probe_swap_control(), SwapControl::Absent);
                println!("this kernel exposes no memory.swap.max; swap is not bounded here");
            }
            Err(error) => panic!("memory.swap.max unreadable in the scope: {error}"),
        }

        // Whatever the host did with `io.max`, the scope says which of the two it was, and never
        // `NotProbed`: a scope that exists has had the write attempted against it.
        assert!(
            matches!(
                io_max.status,
                IoMaxStatus::Enforced | IoMaxStatus::Unavailable
            ),
            "a created scope must report a performed io.max write, got {io_max:?}"
        );
        assert_eq!(
            io_max.declared_bytes_per_sec,
            HostResourceLimits::default().cgroup_io_bytes_per_sec
        );
        if io_max.status == IoMaxStatus::Unavailable {
            assert!(io_max.reason.is_some(), "unavailable must carry a reason");
            assert!(io_max_warning(&io_max, false).is_some());
        } else {
            assert_eq!(io_max.reason, None);
            assert_eq!(io_max_warning(&io_max, false), None);
        }
    }

    /// A declared `cgroup_cpu_percent` reaches the kernel as the quota it names.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_declared_cpu_cap_is_written_to_the_scope() {
        if skip_without_host_support("a_declared_cpu_cap_is_written_to_the_scope") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let limits = HostResourceLimits {
            cgroup_cpu_percent: Some(50),
            ..HostResourceLimits::default()
        };
        let scope = prepare_scope(true, &limits, false, "ses_cpucap", temp.path())
            .expect(
                "a Linux host with a systemd user session must be able to bound a subprocess tree",
            )
            .scope
            .expect("a required scope on Linux is never `None`");
        let cpu_max = std::fs::read_to_string(scope.path().join("cpu.max"))
            .unwrap_or_else(|error| panic!("cpu.max unreadable in the scope: {error}"));
        assert_eq!(cpu_max.trim(), "50000 100000");
    }

    /// On a kernel with no `cgroup.kill`, killing a scope freezes it, signals every member and
    /// thaws it until it is empty — reaching a `setsid` process and a grandchild as surely as the
    /// one-write kill does.
    #[cfg(target_os = "linux")]
    #[test]
    #[allow(clippy::print_stdout)]
    fn killing_a_scope_without_cgroup_kill_empties_it() {
        if skip_without_host_support("killing_a_scope_without_cgroup_kill_empties_it") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let scope = prepare_scope(
            true,
            &HostResourceLimits::default(),
            false,
            "ses_kill_fallback",
            temp.path(),
        )
        .expect("a delegated scope")
        .scope
        .expect("a required scope on Linux is never None");
        let enforcement = crate::sandbox::ShellEnforcement {
            cgroup_scope: Some(Arc::clone(&scope)),
            ..crate::sandbox::ShellEnforcement::environment_only().with_test_session_dirs()
        };
        let mut command = std::process::Command::new("bash");
        command
            .args([
                "-c",
                "setsid sleep 300 >/dev/null 2>&1 & sleep 300 >/dev/null 2>&1 & wait",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        crate::sandbox::attach_process_limits(&mut command, &enforcement);
        let mut child = command.spawn().expect("bash spawns into the scope");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while scope.member_pids().len() < 3 {
            assert!(
                std::time::Instant::now() < deadline,
                "the scope never held bash and both sleepers: {:?}",
                scope.member_pids()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let members = scope.member_pids();

        FORCE_KILL_FALLBACK.with(|flag| flag.set(true));
        let killed = scope.kill_all();
        FORCE_KILL_FALLBACK.with(|flag| flag.set(false));
        let emptied = scope.wait_until_empty(std::time::Duration::from_secs(2));
        let status = child.wait().expect("bash is reaped");
        println!(
            "members before: {members:?}; fallback kill: {killed:?}; empty: {emptied}; \
             cgroup.procs after: {:?}; bash: {status}",
            scope.member_pids()
        );
        killed.expect("the fallback kill succeeds");
        assert!(emptied, "the scope still holds {:?}", scope.member_pids());
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&status),
            Some(libc::SIGKILL)
        );
    }

    /// A required scope holding a `bash` that started a `setsid` sleeper and a plain one, once all
    /// three are in it. `fallback` makes the scope's watcher use the freeze-and-signal loop.
    #[cfg(target_os = "linux")]
    fn scope_with_sleepers(
        session: &str,
        fallback: bool,
    ) -> (Arc<CgroupScope>, std::process::Child) {
        let temp = tempfile::tempdir().unwrap();
        FORCE_KILL_FALLBACK.with(|flag| flag.set(fallback));
        let scope = prepare_scope(
            true,
            &HostResourceLimits::default(),
            false,
            session,
            temp.path(),
        );
        FORCE_KILL_FALLBACK.with(|flag| flag.set(false));
        let scope = scope
            .expect("a delegated scope")
            .scope
            .expect("a required scope on Linux is never None");
        let enforcement = crate::sandbox::ShellEnforcement {
            cgroup_scope: Some(Arc::clone(&scope)),
            ..crate::sandbox::ShellEnforcement::environment_only().with_test_session_dirs()
        };
        let mut command = std::process::Command::new("bash");
        command
            .args([
                "-c",
                "setsid sleep 300 >/dev/null 2>&1 & sleep 300 >/dev/null 2>&1 & wait",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        crate::sandbox::attach_process_limits(&mut command, &enforcement);
        let child = command.spawn().expect("bash spawns into the scope");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while scope.member_pids().len() < 3 {
            assert!(
                std::time::Instant::now() < deadline,
                "the scope never held bash and both sleepers: {:?}",
                scope.member_pids()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        (scope, child)
    }

    #[cfg(target_os = "linux")]
    fn watcher_of(scope: &CgroupScope) -> &ScopeWatcher {
        scope
            .watcher
            .as_ref()
            .expect("a scope on Linux has a watcher")
    }

    /// Closing the lifeline is what the kernel does when the runtime dies: the watcher empties the
    /// scope with no `Drop`, no `kill_all` and no call from the runtime.
    #[cfg(target_os = "linux")]
    fn assert_a_cut_lifeline_empties_the_scope(test_name: &str, fallback: bool) {
        if skip_without_host_support(test_name) {
            return;
        }
        let (scope, mut child) = scope_with_sleepers(test_name, fallback);
        let members = scope.member_pids();
        watcher_of(&scope).cut_lifeline();
        assert!(
            scope.wait_until_empty(std::time::Duration::from_secs(5)),
            "the watcher left {:?} of {members:?} in the scope",
            scope.member_pids()
        );
        // `cgroup.procs` can drop an exiting process before its state turns to zombie.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        for pid in members {
            while std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .is_ok_and(|stat| !stat.contains(") Z "))
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "{pid} is still running"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        let status = child.wait().expect("bash is reaped");
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&status),
            Some(libc::SIGKILL)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scope_watcher_kills_the_scope_through_cgroup_kill_when_the_lifeline_closes() {
        assert_a_cut_lifeline_empties_the_scope(
            "scope_watcher_kills_the_scope_through_cgroup_kill_when_the_lifeline_closes",
            false,
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scope_watcher_kills_the_scope_by_freezing_when_the_lifeline_closes() {
        assert_a_cut_lifeline_empties_the_scope(
            "scope_watcher_kills_the_scope_by_freezing_when_the_lifeline_closes",
            true,
        );
    }

    /// The watcher sits outside the scope it kills, in a process group of its own, holding
    /// `/dev/null` on 0–2, its lifeline's read end and the scope's control files — none of this
    /// process's descriptors.
    #[cfg(target_os = "linux")]
    #[test]
    #[allow(unsafe_code)]
    fn scope_watcher_holds_only_its_own_descriptors_outside_the_scope() {
        if skip_without_host_support(
            "scope_watcher_holds_only_its_own_descriptors_outside_the_scope",
        ) {
            return;
        }
        // A descriptor of this process's own that the watcher must not hold.
        let own = tempfile::tempfile().unwrap();
        let own_target = std::fs::read_link(format!(
            "/proc/self/fd/{}",
            std::os::fd::AsRawFd::as_raw_fd(&own)
        ))
        .unwrap();
        let (scope, mut child) = scope_with_sleepers("ses_watcher_fds", false);
        let pid = watcher_of(&scope).pid;

        let fd_dir = format!("/proc/{pid}/fd");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let targets = loop {
            let targets: Vec<(String, PathBuf)> = std::fs::read_dir(&fd_dir)
                .unwrap()
                .filter_map(Result::ok)
                .filter_map(|entry| {
                    let target = std::fs::read_link(entry.path()).ok()?;
                    Some((entry.file_name().to_string_lossy().into_owned(), target))
                })
                .collect();
            let settled = targets.iter().all(|(_, target)| {
                target == Path::new("/dev/null")
                    || target.to_string_lossy().starts_with("pipe:")
                    || target.starts_with(scope.path())
            });
            if settled || std::time::Instant::now() >= deadline {
                break targets;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        let mut numbers: Vec<u32> = targets
            .iter()
            .map(|(name, _)| name.parse().unwrap())
            .collect();
        numbers.sort_unstable();
        assert!(numbers.starts_with(&[0, 1, 2]), "{targets:?}");
        for (name, target) in &targets {
            assert_ne!(target, &own_target, "fd {name}");
            if ["0", "1", "2"].contains(&name.as_str()) {
                assert_eq!(target, Path::new("/dev/null"), "fd {name}");
            } else {
                assert!(
                    target.to_string_lossy().starts_with("pipe:")
                        || target.starts_with(scope.path()),
                    "fd {name} -> {}",
                    target.display()
                );
            }
        }
        let pipes = targets
            .iter()
            .filter(|(_, target)| target.to_string_lossy().starts_with("pipe:"))
            .count();
        assert_eq!(pipes, 1, "the lifeline is its only pipe: {targets:?}");

        assert!(!scope.member_pids().contains(&pid));
        // SAFETY: `getpgid` takes an integer and dereferences nothing.
        assert_eq!(
            unsafe { libc::getpgid(pid) },
            pid,
            "a process group of its own"
        );

        scope.kill_all().unwrap();
        child.wait().unwrap();
    }

    /// Dropping the scope reaps its watcher: a second wait finds no such child.
    #[cfg(target_os = "linux")]
    #[test]
    #[allow(unsafe_code)]
    fn scope_watcher_is_reaped_when_the_scope_drops() {
        if skip_without_host_support("scope_watcher_is_reaped_when_the_scope_drops") {
            return;
        }
        let (scope, mut child) = scope_with_sleepers("ses_watcher_reaped", false);
        let pid = watcher_of(&scope).pid;
        let path = scope.path().to_path_buf();
        drop(Arc::try_unwrap(scope).expect("the test holds the only reference"));
        child.wait().unwrap();
        let mut status = 0;
        // SAFETY: `pid` is an integer and `status` a live local.
        let waited = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        assert_eq!(waited, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
        assert!(!path.exists(), "the scope directory is removed");
    }

    /// Swap is bounded at zero whatever the manifest declares, beside a `memory.max` that is the
    /// declared ceiling itself.
    #[test]
    fn the_scope_limits_bound_swap_at_zero() {
        let declared = HostResourceLimits {
            cgroup_memory_bytes: 268_435_456,
            cgroup_cpu_percent: Some(50),
            ..HostResourceLimits::default()
        };
        for limits in [HostResourceLimits::default(), declared] {
            let writes: Vec<(&str, String)> = scope_limits(&limits)
                .into_iter()
                .map(|limit| (limit.file, limit.value))
                .collect();
            assert!(
                writes.contains(&("memory.swap.max", "0".to_string())),
                "writes were {writes:?}"
            );
            assert!(writes.contains(&("memory.max", limits.cgroup_memory_bytes.to_string())));
            assert_eq!(
                &writes.iter().map(|(file, _)| *file).collect::<Vec<_>>()[..3],
                ["memory.max", "memory.swap.max", "pids.max"]
            );
        }
        let absent_ok: Vec<&str> = scope_limits(&HostResourceLimits::default())
            .into_iter()
            .filter(|limit| limit.absent_ok)
            .map(|limit| limit.file)
            .collect();
        assert_eq!(absent_ok, ["memory.swap.max"]);
    }

    /// A silent manifest writes no `cpu.max`; a declared `cgroup_cpu_percent` writes it last, as a
    /// quota against the kernel's 100 000 µs period.
    #[test]
    fn the_scope_limits_write_cpu_max_only_for_a_declared_cap() {
        let files: Vec<&str> = scope_limits(&HostResourceLimits::resolve(None))
            .into_iter()
            .map(|limit| limit.file)
            .collect();
        assert_eq!(files, ["memory.max", "memory.swap.max", "pids.max"]);

        let capped = HostResourceLimits {
            cgroup_cpu_percent: Some(50),
            ..HostResourceLimits::default()
        };
        let writes = scope_limits(&capped);
        assert_eq!(writes.len(), 4);
        assert_eq!(writes[3].file, "cpu.max");
        assert_eq!(writes[3].value, "50000 100000");
        assert!(!writes[3].absent_ok);
    }

    #[test]
    fn active_swap_areas_are_the_lines_below_the_header() {
        let header = "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n";
        assert_eq!(count_swap_areas(header), 0);
        assert_eq!(count_swap_areas(""), 0);
        assert_eq!(
            count_swap_areas(&format!(
                "{header}/swapfile                               file\t\t33554428\t\t0\t\t-2\n"
            )),
            1
        );
    }

    /// The unit name systemd is asked for stays inside the `murmur-*` convention operators
    /// already use to find this runtime's cgroup directories, and stays unique per request.
    #[cfg(target_os = "linux")]
    #[test]
    fn transient_scope_unit_names_are_murmur_prefixed_and_unique() {
        let first = transient_scope_unit_name();
        let second = transient_scope_unit_name();
        assert!(first.starts_with(&format!("murmur-{}-", std::process::id())));
        assert!(first.ends_with(".scope"));
        assert_ne!(first, second);
    }

    /// A reason as [`request_transient_scope`] words a move that did not land by the deadline.
    #[cfg(target_os = "linux")]
    fn not_joined_reply(unit: &str) -> StartReply {
        let reason = await_scope_membership(unit, std::process::id(), std::time::Instant::now())
            .expect_err("this process is not in a unit that was never started");
        StartReply::NotJoined(format!(
            "{reason} within {}",
            display_bound(SCOPE_MOVE_DEADLINE)
        ))
    }

    /// A unit that cannot exist is never stopped: whatever answered, this launch created nothing.
    #[cfg(target_os = "linux")]
    #[test]
    fn scope_attempt_refusals_are_not_created_and_send_no_stop() {
        for reason in [
            "systemd refused to start murmur-1-0.scope: org.freedesktop.DBus.Error.AccessDenied: \
             denied",
            "systemd refused to start murmur-1-0.scope: org.freedesktop.systemd1.UnitExists: Unit \
             murmur-1-0.scope already exists.",
            "no systemd session bus: I/O error: No such file or directory (os error 2)",
            "could not spawn the D-Bus thread: Resource temporarily unavailable (os error 11)",
        ] {
            let attempt = classify(StartReply::Refused(reason.to_string()), || {
                panic!("a unit this launch did not create was stopped")
            });
            assert_eq!(attempt, ScopeAttempt::NotCreated(reason.to_string()));
            assert_eq!(
                base_decision(&attempt),
                BaseDecision::Probe { give_up: None },
                "a host with no unit to give up on probes as it always did"
            );
        }
    }

    /// An accepted request whose move did not land is stopped, confirmed outside the unit, and
    /// probed; a probe refusal then carries the give-up after its own reason.
    #[cfg(target_os = "linux")]
    #[test]
    fn scope_attempt_given_up_on_is_stopped_and_its_reason_ends_a_probe_refusal() {
        let unit = "murmur-1-0.scope";
        let stops = std::cell::Cell::new(0);
        let attempt = classify(not_joined_reply(unit), || {
            stops.set(stops.get() + 1);
            Ok(false)
        });
        assert_eq!(stops.get(), 1, "a unit given up on is stopped once");
        let ScopeAttempt::GaveUp(give_up) = &attempt else {
            panic!("expected GaveUp, got {attempt:?}");
        };
        for part in [unit, "30 s", "stopped"] {
            assert!(give_up.contains(part), "{give_up:?} does not name {part:?}");
        }

        let BaseDecision::Probe {
            give_up: Some(carried),
        } = base_decision(&attempt)
        else {
            panic!("a unit given up on and stopped must still be probed");
        };
        let probe_refusal = CgroupError {
            message: "delegated cgroup directory /sys/fs/cgroup/x does not exist".to_string(),
            errno: Some(2),
        };
        let refusal = with_give_up(probe_refusal, Some(carried));
        assert!(
            refusal.message.starts_with("delegated cgroup directory"),
            "{refusal:?}"
        );
        assert!(
            refusal.message.ends_with(&format!("; {give_up}")),
            "{refusal:?}"
        );
        assert_eq!(refusal.errno, Some(2), "the probe's errno is kept");
    }

    /// No answer to the request by the deadline: the stop is sent anyway, and the launch refuses
    /// without probing, since the request may still be acted on.
    #[cfg(target_os = "linux")]
    #[test]
    fn scope_attempt_unanswered_request_is_unsettled_and_refuses_without_probing() {
        for stop_answer in [Ok(false), Err("no answer".to_string())] {
            let stops = std::cell::Cell::new(0);
            let attempt = classify(
                StartReply::Unanswered(
                    "systemd did not answer the request for murmur-1-0.scope within 30 s"
                        .to_string(),
                ),
                || {
                    stops.set(stops.get() + 1);
                    stop_answer.clone()
                },
            );
            assert_eq!(stops.get(), 1, "the stop is sent even with no answer");
            let ScopeAttempt::Unsettled(reason) = &attempt else {
                panic!("expected Unsettled, got {attempt:?}");
            };
            assert!(reason.contains("murmur-1-0.scope"), "{reason}");
            assert_eq!(
                base_decision(&attempt),
                BaseDecision::Refuse(reason.clone())
            );
        }
    }

    /// A stop that errored or timed out, or a move found only after the stop was answered, leaves
    /// where this process lives unknown: the launch refuses without probing.
    #[cfg(target_os = "linux")]
    #[test]
    fn scope_attempt_unconfirmed_stop_or_late_move_is_unsettled() {
        let unit = "murmur-1-0.scope";
        for (stop_answer, expected) in [
            (
                Err("systemd did not answer the stop of murmur-1-0.scope within 5 s".to_string()),
                "stopping the unit could not be confirmed (systemd did not answer the stop",
            ),
            (
                Err(
                    "systemd refused to stop murmur-1-0.scope: org.freedesktop.DBus.Error.\
                     AccessDenied: denied"
                        .to_string(),
                ),
                "stopping the unit could not be confirmed (systemd refused to stop",
            ),
            (Ok(true), "the move landed while the unit was being stopped"),
        ] {
            let attempt = classify(not_joined_reply(unit), || stop_answer);
            let ScopeAttempt::Unsettled(reason) = &attempt else {
                panic!("expected Unsettled, got {attempt:?}");
            };
            assert!(reason.contains(expected), "{reason:?}");
            assert!(reason.contains(unit), "{reason:?}");
            assert_eq!(
                base_decision(&attempt),
                BaseDecision::Refuse(reason.clone())
            );
        }
    }

    /// A joined unit is probed with nothing to stop, and a refusal carries nothing extra.
    #[cfg(target_os = "linux")]
    #[test]
    fn scope_attempt_joined_probes_unchanged() {
        let attempt = classify(StartReply::Joined, || panic!("a joined unit was stopped"));
        assert_eq!(attempt, ScopeAttempt::Joined);
        assert_eq!(
            base_decision(&attempt),
            BaseDecision::Probe { give_up: None }
        );
        let refusal = CgroupError {
            message: "controllers missing".to_string(),
            errno: Some(16),
        };
        assert_eq!(with_give_up(refusal.clone(), None), refusal);
    }

    /// 1 ms for the first 20 polls, so a quiet host's move is seen as soon as it lands, then
    /// doubling to a 25 ms cap; the whole bound is 30 s.
    #[cfg(target_os = "linux")]
    #[test]
    fn membership_polls_back_off_from_one_millisecond_to_a_25_ms_cap() {
        for poll in 0..20 {
            assert_eq!(membership_poll_interval(poll), Duration::from_millis(1));
        }
        let backoff: Vec<u128> = (20..26)
            .map(|poll| membership_poll_interval(poll).as_millis())
            .collect();
        assert_eq!(backoff, [2, 4, 8, 16, 25, 25]);
        for poll in [100, 1_000, u32::MAX] {
            assert_eq!(membership_poll_interval(poll), Duration::from_millis(25));
        }
        assert_eq!(SCOPE_MOVE_DEADLINE, Duration::from_secs(30));
        assert_eq!(SCOPE_STOP_DEADLINE, Duration::from_secs(5));
    }

    /// The wait never sleeps past its deadline, and returns once it is reached.
    #[cfg(target_os = "linux")]
    #[test]
    fn membership_polls_never_sleep_past_the_deadline() {
        let now = std::time::Instant::now();
        assert_eq!(
            membership_sleep(30, now, now + Duration::from_millis(3)),
            Duration::from_millis(3)
        );
        assert_eq!(
            membership_sleep(30, now + Duration::from_secs(1), now),
            Duration::ZERO
        );
        assert_eq!(
            membership_sleep(0, now, now + Duration::from_secs(1)),
            Duration::from_millis(1)
        );

        let started = std::time::Instant::now();
        let deadline = started + Duration::from_millis(300);
        let waited =
            await_scope_membership("murmur-never-started.scope", std::process::id(), deadline);
        let returned = std::time::Instant::now();
        assert!(waited.is_err());
        assert!(returned >= deadline, "the wait gave up before its deadline");
        assert!(
            returned < deadline + Duration::from_secs(1),
            "the wait overslept its deadline by {:?}",
            returned - deadline
        );
    }

    /// Asks the session bus whether systemd still knows `unit`.
    #[cfg(target_os = "linux")]
    fn systemd_knows_unit(unit: &str) -> bool {
        zbus::block_on(async {
            let connection = zbus::Connection::session().await.expect("session bus");
            match connection
                .call_method(
                    Some("org.freedesktop.systemd1"),
                    "/org/freedesktop/systemd1",
                    Some("org.freedesktop.systemd1.Manager"),
                    "GetUnit",
                    &(unit,),
                )
                .await
            {
                Ok(_) => true,
                Err(zbus::Error::MethodError(name, _, _))
                    if name.as_str() == "org.freedesktop.systemd1.NoSuchUnit" =>
                {
                    false
                }
                Err(error) => panic!("GetUnit {unit}: {error}"),
            }
        })
    }

    /// The production request against the real user manager, forced to give up: the scope is
    /// started with one child while the wait watches another that is never moved, so the wait
    /// reaches its real deadline. The unit is stopped and gone afterwards, and this test process,
    /// which is never in `PIDs`, is never moved.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_scope_given_up_on_is_stopped_and_leaves_no_unit() {
        const NAME: &str = "a_scope_given_up_on_is_stopped_and_leaves_no_unit";
        if zbus::block_on(zbus::Connection::session()).is_err() {
            crate::runtime_err!("[SKIP-HOST] {NAME}: no systemd user manager on the session bus");
            return;
        }
        static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let unit = format!(
            "murmur-test-{}-{}.scope",
            std::process::id(),
            SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let spawn_sleeper = || {
            std::process::Command::new("sleep")
                .arg("60")
                .spawn()
                .expect("spawn sleep")
        };
        let mut moved = spawn_sleeper();
        let mut watched = spawn_sleeper();

        let attempt = request_transient_scope(
            &unit,
            &[moved.id()],
            watched.id(),
            Duration::from_millis(300),
        );
        let own_cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        let gone_by = std::time::Instant::now() + Duration::from_secs(10);
        let mut known = systemd_knows_unit(&unit);
        while known && std::time::Instant::now() < gone_by {
            std::thread::sleep(Duration::from_millis(50));
            known = systemd_knows_unit(&unit);
        }

        for child in [&mut moved, &mut watched] {
            let _ = child.kill();
            let _ = child.wait();
        }

        let ScopeAttempt::GaveUp(reason) = &attempt else {
            panic!("expected GaveUp, got {attempt:?}");
        };
        for part in [unit.as_str(), "300 ms", "stopped"] {
            assert!(reason.contains(part), "{reason:?} does not name {part:?}");
        }
        assert!(
            !known,
            "{unit} is still known to systemd 10 s after it was stopped"
        );
        assert!(
            !own_cgroup.contains(&unit),
            "the test process was moved into {unit}: {own_cgroup}"
        );
        assert!(!std::fs::read_to_string("/proc/self/cgroup")
            .unwrap_or_default()
            .contains(&unit));
    }

    #[test]
    fn unified_cgroup_path_is_read_from_the_zero_hierarchy_line() {
        let v2_only = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/mur.scope\n";
        assert_eq!(
            parse_unified_cgroup_path(v2_only).as_deref(),
            Some("/user.slice/user-1000.slice/user@1000.service/app.slice/mur.scope")
        );

        let hybrid = "12:pids:/user.slice\n11:memory:/user.slice\n0::/user.slice/session.scope\n";
        assert_eq!(
            parse_unified_cgroup_path(hybrid).as_deref(),
            Some("/user.slice/session.scope")
        );

        let v1_only = "12:pids:/user.slice\n11:memory:/user.slice\n";
        assert_eq!(parse_unified_cgroup_path(v1_only), None);
    }

    #[test]
    fn cgroup2_mount_falls_back_to_the_conventional_path() {
        let mounts = "cgroup2 /custom/cgroup cgroup2 rw,nsdelegate 0 0\n";
        assert_eq!(parse_cgroup2_mount(mounts), "/custom/cgroup");
        assert_eq!(
            parse_cgroup2_mount("proc /proc proc rw 0 0\n"),
            "/sys/fs/cgroup"
        );
    }

    #[test]
    fn missing_controllers_reports_only_what_is_absent() {
        assert_eq!(
            missing_controllers("cpu memory", REQUIRED_CONTROLLERS),
            vec!["pids".to_string()]
        );
        assert!(missing_controllers("cpu io memory pids", REQUIRED_CONTROLLERS).is_empty());
        assert_eq!(
            missing_controllers("", REQUIRED_CONTROLLERS),
            vec!["memory".to_string(), "pids".to_string(), "cpu".to_string()]
        );
    }

    #[test]
    fn event_counters_parse_the_named_key_only() {
        let memory_events = "low 0\nhigh 0\nmax 12\noom 3\noom_kill 2\n";
        assert_eq!(parse_event_counter(memory_events, "oom_kill"), 2);
        assert_eq!(parse_event_counter(memory_events, "max"), 12);
        assert_eq!(parse_event_counter("max 7\n", "max"), 7);
        assert_eq!(parse_event_counter("", "oom_kill"), 0);
        assert_eq!(parse_event_counter("oom_kill\n", "oom_kill"), 0);
    }

    /// Attribution keys on the delta, not the absolute counter: a session-cumulative total would
    /// mis-attribute every later call once any earlier one had been OOM-killed.
    #[test]
    fn attribution_uses_the_delta_across_one_call() {
        let before = CgroupEventCounters {
            oom_kill: 1,
            pids_max: 4,
        };
        assert_eq!(before.attribution_since(before), None);
        assert_eq!(
            CgroupEventCounters {
                oom_kill: 2,
                pids_max: 4
            }
            .attribution_since(before),
            Some("cgroup_memory_bytes")
        );
        assert_eq!(
            CgroupEventCounters {
                oom_kill: 1,
                pids_max: 5
            }
            .attribution_since(before),
            Some("cgroup_pids_max")
        );
    }

    /// A scope with no directory behind it: occupancy needs no kernel, and `Drop` skips the
    /// `rmdir` for an empty path.
    fn scope_without_kernel() -> CgroupScope {
        CgroupScope {
            path: PathBuf::new(),
            procs_fd: None,
            occupancy: Arc::default(),
            #[cfg(target_os = "linux")]
            watcher: None,
        }
    }

    #[test]
    fn occupancy_alone_is_exclusive() {
        let scope = scope_without_kernel();
        let call = scope.enter();
        assert!(call.exclusive());
    }

    #[test]
    fn occupancy_entering_beside_another_is_not_exclusive() {
        let scope = scope_without_kernel();
        let first = scope.enter();
        let second = scope.enter();
        assert!(!second.exclusive(), "someone was already inside");
        drop(first);
        assert!(
            !second.exclusive(),
            "the sibling leaving does not clean the window it shared"
        );
    }

    #[test]
    fn occupancy_someone_entering_during_the_window_makes_it_shared() {
        let scope = scope_without_kernel();
        let first = scope.enter();
        assert!(first.exclusive());
        drop(scope.enter());
        assert!(
            !first.exclusive(),
            "a call that entered and left inside this window could have moved the counters"
        );
    }

    #[test]
    fn occupancy_drop_releases_the_scope() {
        let scope = scope_without_kernel();
        drop(scope.enter());
        let next = scope.enter();
        assert!(
            next.exclusive(),
            "an earlier call that has left does not share this window"
        );
    }

    /// The guard is owned: it moves to a demoted command's thread and keeps the scope occupied
    /// there after the scope's borrow has ended.
    #[test]
    fn occupancy_guard_outlives_its_borrow_on_another_thread() {
        let scope = scope_without_kernel();
        let demoted = scope.enter();
        let held = std::thread::spawn(move || demoted);
        let demoted = held.join().unwrap();
        let foreground = scope.enter();
        assert!(!foreground.exclusive());
        assert!(!demoted.exclusive());
    }

    /// A contained shell-granted policy declaring the cgroup fields.
    fn worker_scope_policy(cpu: Option<u32>) -> CapabilityPolicy {
        CapabilityPolicy {
            shell_allow: vec!["bash".to_string()],
            resources: HostResourceLimits {
                cgroup_memory_bytes: 268_435_456,
                cgroup_pids_max: 64,
                cgroup_cpu_percent: cpu,
                ..HostResourceLimits::default()
            },
            ..CapabilityPolicy::default()
        }
    }

    #[cfg(target_os = "linux")]
    fn read_scope_file(scope: &CgroupScope, file: &str) -> String {
        std::fs::read_to_string(scope.path().join(file))
            .unwrap_or_else(|error| {
                panic!("{file} unreadable in {}: {error}", scope.path().display())
            })
            .trim()
            .to_string()
    }

    /// The guest-worker cgroup is `murmur-<session>-workers-<pid>-<n>` directly under the base the
    /// session cgroup goes under, with the session cgroup's `memory.max`, `memory.swap.max`,
    /// `pids.max` and `cpu.max` and no `io.max`; dropping it removes the directory.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_contained_worker_scope_carries_the_session_cgroup_writes() {
        let test = "a_contained_worker_scope_carries_the_session_cgroup_writes";
        if skip_without_host_support(test) {
            return;
        }
        let scope = prepare_worker_scope(&worker_scope_policy(None), "ses_workers")
            .expect("this host delegates a scope")
            .expect("a shell grant requires the guest-worker cgroup");
        let base = delegated_base(false).expect("a delegated base");
        assert_eq!(scope.path().parent(), Some(base.as_path()));
        let name = scope
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let prefix = format!("murmur-ses_workers-workers-{}-", std::process::id());
        assert!(
            name.strip_prefix(&prefix)
                .is_some_and(|serial| serial.parse::<u64>().is_ok()),
            "{name}"
        );
        assert_eq!(read_scope_file(&scope, "memory.max"), "268435456");
        assert_eq!(read_scope_file(&scope, "pids.max"), "64");
        assert_eq!(read_scope_file(&scope, "cpu.max"), "max 100000");
        match std::fs::read_to_string(scope.path().join("memory.swap.max")) {
            Ok(swap) => assert_eq!(swap.trim(), SCOPE_SWAP_MAX),
            Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::NotFound),
        }
        if let Ok(io_max) = std::fs::read_to_string(scope.path().join("io.max")) {
            assert_eq!(io_max.trim(), "", "no io.max on the guest-worker cgroup");
        }
        assert!(scope.places_subprocesses());
        assert_eq!(scope.reached_limit(), None);
        let path = scope.path().to_path_buf();
        drop(scope);
        assert!(!path.exists(), "{} survived its drop", path.display());

        let capped = prepare_worker_scope(&worker_scope_policy(Some(25)), "ses_workers_cpu")
            .expect("this host delegates a scope")
            .expect("a shell grant requires the guest-worker cgroup");
        assert_eq!(read_scope_file(&capped, "cpu.max"), "25000 100000");
    }

    /// An unconfined session's guest-worker cgroup writes only the declared `cgroup_*` fields.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_unconfined_worker_scope_writes_only_the_declared_fields() {
        let test = "an_unconfined_worker_scope_writes_only_the_declared_fields";
        if skip_without_host_support(test) {
            return;
        }
        let policy = CapabilityPolicy {
            shell_allow: vec!["bash".to_string()],
            containment_floor: murmur_artifact::ContainmentClass::Unconfined,
            declared_resources: murmur_artifact::ResourceCapabilities {
                cgroup_pids_max: Some(64),
                ..Default::default()
            },
            ..CapabilityPolicy::default()
        };
        let scope = prepare_worker_scope(&policy, "ses_workers_unconfined")
            .expect("this host delegates a scope")
            .expect("a declared cgroup field requires the guest-worker cgroup");
        assert_eq!(read_scope_file(&scope, "pids.max"), "64");
        assert_eq!(read_scope_file(&scope, "memory.max"), "max");
    }

    /// No subprocess route, or an unconfined session declaring no `cgroup_*` field: no
    /// guest-worker cgroup, on every platform.
    #[test]
    fn no_worker_scope_where_no_bounding_is_required() {
        let unconfined = CapabilityPolicy {
            shell_allow: vec!["bash".to_string()],
            containment_floor: murmur_artifact::ContainmentClass::Unconfined,
            ..CapabilityPolicy::default()
        };
        for policy in [CapabilityPolicy::default(), unconfined] {
            assert!(
                prepare_worker_scope(&policy, "ses_workers_none")
                    .expect("no scope required is never an error")
                    .is_none(),
                "{policy:?}"
            );
        }
    }

    /// A host that cannot delegate refuses the guest-worker cgroup as it refuses the session's.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_refused_delegation_refuses_the_worker_scope() {
        FORCE_DELEGATION_FAILURE.with(|flag| flag.set(true));
        let refused = prepare_worker_scope(&worker_scope_policy(None), "ses_workers_refused");
        FORCE_DELEGATION_FAILURE.with(|flag| flag.set(false));
        assert!(refused.is_err(), "{refused:?}");
    }

    /// Off Linux a required guest-worker cgroup is `None`, never an error.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn a_required_worker_scope_is_none_off_linux() {
        assert!(
            prepare_worker_scope(&worker_scope_policy(None), "ses_workers")
                .expect("never an error off Linux")
                .is_none()
        );
    }

    /// The guest-worker cgroup's name is the session cgroup's with `-workers` after the id.
    #[test]
    fn worker_scope_dir_name_marks_the_workers() {
        let pid = std::process::id();
        assert!(
            worker_scope_dir_name("ses_abc").starts_with(&format!("murmur-ses_abc-workers-{pid}-"))
        );
        assert!(worker_scope_dir_name("").starts_with(&format!("murmur-workers-{pid}-")));
        assert!(!worker_scope_dir_name("../x").contains('/'));
    }

    #[test]
    fn scope_dir_name_is_sanitized_and_never_empty() {
        assert!(scope_dir_name("ses_abc123").starts_with("murmur-ses_abc123-"));
        assert!(scope_dir_name("../escape").starts_with("murmur-.._escape-"));
        assert!(!scope_dir_name("../escape").contains('/'));
        assert!(scope_dir_name("").starts_with("murmur-"));
    }

    /// A subprocess inherits its parent's cgroup, so a `mur` spawned by a runtime that already
    /// stepped aside starts life *inside* the supervisor leaf. Reading that as its delegated base
    /// would nest another leaf inside it, one per generation, until nothing is delegated.
    #[test]
    fn delegated_base_ascends_out_of_inherited_supervisor_leaves() {
        let base = PathBuf::from("/sys/fs/cgroup/user.slice/app.slice/mur.scope");

        assert_eq!(ascend_out_of_supervisor_leaves(base.clone()), base);
        assert_eq!(
            ascend_out_of_supervisor_leaves(base.join(SUPERVISOR_LEAF)),
            base
        );
        assert_eq!(
            ascend_out_of_supervisor_leaves(base.join(SUPERVISOR_LEAF).join(SUPERVISOR_LEAF)),
            base,
            "a base already nested by an earlier build must still resolve to the real root"
        );
    }

    /// A background resolution racing direct callers leaves them agreeing, whichever reaches the
    /// lock first, on a delegated host and on one that is not: every caller gets the one base, or
    /// each fails afresh with the same reason rather than inheriting a cached error or a half-made
    /// base.
    #[cfg(target_os = "linux")]
    #[test]
    fn background_resolution_agrees_with_a_direct_one() {
        resolve_delegated_base_in_background();
        let first = delegated_base(false);
        let second = delegated_base(false);
        assert_eq!(first, second);
    }

    /// Two scopes must never share a directory even when handed the same id: `Drop` removes the
    /// scope by path, so a collision would have one session delete the cgroup still bounding
    /// another's subprocess tree.
    #[test]
    fn scope_dir_name_is_unique_per_call_for_one_id() {
        let first = scope_dir_name("p");
        let second = scope_dir_name("p");
        assert_ne!(
            first, second,
            "same plan id must not reuse a scope directory"
        );
    }

    #[test]
    fn pid_is_formatted_without_allocating() {
        let mut buf = [0u8; 24];
        let len = format_pid(4321, &mut buf);
        assert_eq!(&buf[..len], b"4321\n");

        let len = format_pid(7, &mut buf);
        assert_eq!(&buf[..len], b"7\n");
    }

    #[test]
    fn device_numbers_use_the_wide_glibc_encoding() {
        // 8:0 (`/dev/sda`) encodes as 0x800 under the 12+20 bit layout.
        assert_eq!(device_major_minor(0x800), (8, 0));
        // 259:3 (`nvme0n1p3`) needs the wide major field, which the legacy 8+8 layout truncates.
        assert_eq!(device_major_minor((259 << 8) | 3), (259, 3));
    }

    /// The names `watch` reports created or deleted since it was last drained, in order.
    #[cfg(target_os = "linux")]
    fn drain_created_and_deleted(watch: &std::os::fd::OwnedFd) -> Vec<String> {
        let mut buffer = [std::mem::MaybeUninit::<u8>::uninit(); 4096];
        let mut reader = rustix::fs::inotify::Reader::new(watch, &mut buffer);
        let mut names = Vec::new();
        loop {
            match reader.next() {
                Ok(event) => {
                    if let Some(name) = event.file_name() {
                        names.push(name.to_string_lossy().into_owned());
                    }
                }
                Err(rustix::io::Errno::AGAIN) => return names,
                Err(error) => panic!("reading the inotify watch failed: {error}"),
            }
        }
    }

    /// Resolving the delegation on a delegated host creates and removes no cgroup under the base:
    /// the check is a permission question, so no `murmur-delegation-probe-<pid>` appears there.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_delegation_check_creates_no_cgroup() {
        use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
        if skip_without_host_support("the_delegation_check_creates_no_cgroup") {
            return;
        }
        let base = delegated_base(false).expect("a delegated base");
        let watch = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).unwrap();
        inotify::add_watch(&watch, &base, WatchFlags::CREATE | WatchFlags::DELETE).unwrap();

        // cgroupfs must report a `mkdir` and an `rmdir` here, or an empty drain below proves
        // nothing.
        let sanity = format!("murmur-inotify-sanity-{}", std::process::id());
        std::fs::create_dir(base.join(&sanity)).unwrap();
        std::fs::remove_dir(base.join(&sanity)).unwrap();
        let seen = drain_created_and_deleted(&watch);
        assert_eq!(
            seen.iter().filter(|name| **name == sanity).count(),
            2,
            "inotify did not report the sanity directory's mkdir and rmdir under {}: {seen:?}",
            base.display()
        );

        assert_eq!(
            probe_delegation().expect("the delegation check passes"),
            base
        );
        // Other tests in this binary create and remove scopes under the same base concurrently,
        // so only the probe's own name counts.
        let probes: Vec<String> = drain_created_and_deleted(&watch)
            .into_iter()
            .filter(|name| name.starts_with("murmur-delegation-probe-"))
            .collect();
        assert!(
            probes.is_empty(),
            "the delegation check created a cgroup under {}: {probes:?}",
            base.display()
        );
    }

    /// A directory this uid may not write is refused with `EACCES` and the delegation message a
    /// launch's `E-RUN-012` carries.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_write_check_refuses_a_directory_this_uid_cannot_write() {
        use std::os::unix::fs::PermissionsExt;
        if rustix::process::geteuid().is_root() {
            crate::runtime_err!(
                "[SKIP-HOST] the_write_check_refuses_a_directory_this_uid_cannot_write: root \
                 bypasses directory permissions"
            );
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let undelegated = temp.path().join("undelegated");
        std::fs::create_dir(&undelegated).unwrap();
        std::fs::set_permissions(&undelegated, std::fs::Permissions::from_mode(0o555)).unwrap();

        let refusal = check_child_creatable(&undelegated).expect_err("a 0555 directory is refused");
        assert_eq!(refusal.errno, Some(libc::EACCES));
        assert_eq!(
            refusal.message,
            format!(
                "cannot create a child cgroup under {} (Permission denied (os error 13)); the \
                 unit `mur` runs under needs `Delegate=yes` for memory, pids, cpu and io",
                undelegated.display()
            )
        );
    }

    /// A writable directory passes the check and is left exactly as it was: same entries, same
    /// modification time.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_write_check_leaves_a_writable_directory_untouched() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("present"), b"").unwrap();
        let state = || {
            let mut names: Vec<std::ffi::OsString> = std::fs::read_dir(temp.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            names.sort();
            let modified = std::fs::metadata(temp.path()).unwrap().modified().unwrap();
            (names, modified)
        };
        let before = state();
        check_child_creatable(temp.path()).expect("a writable directory passes");
        assert_eq!(state(), before);
    }

    #[cfg(target_os = "linux")]
    fn route_facts(setting: Option<&str>) -> host_setup::HostFacts {
        let mut facts = host_setup::read_host_facts_at(
            Some("0::/user.slice/user-1000.slice/session-3.scope\n"),
            PathBuf::from("/nonexistent-cgroup-mount"),
            1000,
            host_setup::SessionBus {
                reachable: true,
                detail: String::new(),
            },
            OpenFiles::default(),
        );
        facts.user_scope.setting = setting.map(str::to_string);
        facts
    }

    /// With the setting off, or with a route that adopted, the unit is never joined: the decision
    /// is `adopt`'s alone.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_user_scope_is_joined_only_after_a_decline_with_the_setting_on() {
        let declined = || parent::ParentAdoption::Declined("parent is the root cgroup".to_string());
        let never =
            |_: &user_scope::UserScopeFacts| -> user_scope::JoinOutcome { panic!("joined") };
        assert_eq!(
            adopt_or_join(&route_facts(None), declined, never),
            (declined(), None)
        );
        for adopted in [
            parent::ParentAdoption::Adopted(PathBuf::from("/p/murmur-1-p")),
            parent::ParentAdoption::OwnScope(PathBuf::from("/own")),
        ] {
            assert_eq!(
                adopt_or_join(
                    &route_facts(Some("capsules.service")),
                    || adopted.clone(),
                    never
                ),
                (adopted.clone(), None)
            );
        }
        let joined = PathBuf::from("/u/capsules.service/murmur-1-p");
        let calls = std::cell::Cell::new(0);
        assert_eq!(
            adopt_or_join(&route_facts(Some("capsules.service")), declined, |facts| {
                calls.set(calls.get() + 1);
                assert_eq!(facts.setting.as_deref(), Some("capsules.service"));
                user_scope::JoinOutcome::Joined(joined.clone())
            }),
            (parent::ParentAdoption::Adopted(joined.clone()), None)
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(
            adopt_or_join(&route_facts(Some("murmur-x.scope")), declined, |_| {
                user_scope::JoinOutcome::NotUsed {
                    unit: "murmur-x.scope".to_string(),
                    check: user_scope::UserScopeCheck::MurmurName,
                    reason: "why".to_string(),
                }
            }),
            (
                declined(),
                Some(("murmur-x.scope".to_string(), "why".to_string()))
            )
        );
    }

    /// A `mur` in a system unit never asks a systemd user manager for a scope or joins
    /// `cgroup.user_scope`, whether the system manager confirmed the unit or not; a login
    /// session's `mur` still may.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_mur_in_a_system_unit_never_asks_a_user_manager_for_a_scope() {
        static NOT_CREATED: std::sync::OnceLock<ScopeAttempt> = std::sync::OnceLock::new();
        let asked = || NOT_CREATED.get_or_init(|| ScopeAttempt::NotCreated("no bus".to_string()));
        let in_unit = |answer: Option<unit_delegation::UnitAnswer>| {
            let mut facts = route_facts(Some("capsules.service"));
            facts.parent.unified_path = Some("/system.slice/mur-dep_x.service".to_string());
            facts.parent.own_system_unit = answer;
            facts
        };
        let confirmed = unit_delegation::UnitAnswer::Unit(unit_delegation::UnitFacts {
            name: "mur-dep_x.service".to_string(),
            control_group: Some("/system.slice/mur-dep_x.service".to_string()),
            delegate: Some(true),
            delegate_controllers: Some(vec!["cpu".into(), "memory".into(), "pids".into()]),
        });
        let declined = || parent::ParentAdoption::Declined("parent is the root cgroup".to_string());
        for facts in [
            in_unit(Some(confirmed)),
            in_unit(Some(unit_delegation::UnitAnswer::NoUnit)),
            in_unit(None),
        ] {
            assert_eq!(scope_route(&facts), ScopeRoute::StayInSystemUnit);
            assert_eq!(
                after_decline(scope_route(&facts), || panic!("asked the user manager")),
                BaseDecision::Probe { give_up: None }
            );
            assert_eq!(
                adopt_or_join(&facts, declined, |_| panic!("joined the user scope")),
                (declined(), None)
            );
        }
        let session = route_facts(None);
        assert_eq!(scope_route(&session), ScopeRoute::MayAskUserManager);
        let calls = std::cell::Cell::new(0);
        assert_eq!(
            after_decline(scope_route(&session), || {
                calls.set(calls.get() + 1);
                asked()
            }),
            BaseDecision::Probe { give_up: None }
        );
        assert_eq!(calls.get(), 1, "a login session's mur asks for its scope");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_user_scope_launch_warning_names_the_unit_why_and_the_docs() {
        assert_eq!(
            user_scope_warning_text(
                "capsules.service",
                "unit capsules.service does not have Delegate=yes"
            ),
            "cgroup.user_scope names capsules.service, but this launch is not attached to it \
             (unit capsules.service does not have Delegate=yes), so it asks the systemd user \
             manager for a scope of its own \u{2014} see \
             https://docs.murmur.nexus/reference/resource-limits/#persistent-user-scope"
        );
    }

    /// Never configured, the setting reads as off.
    #[test]
    fn an_unconfigured_user_scope_is_off() {
        // Nothing in this test binary configures it.
        assert_eq!(user_scope_setting(), None);
        assert_eq!(user_scope_warning(), None);
    }
}
