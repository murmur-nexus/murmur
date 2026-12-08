//! Watching a running shell command for progress, so a hung command can be told from a slow one.
//!
//! With `lifecycle.shell_stall_secs` set, [`crate::shell`] starts one [`StallWatch`] per command
//! it spawns. The watch is a plain OS thread that samples the command's processes from `/proc`
//! every [`StallWatchConfig::sample_interval`] and decides, per interval, whether the command made
//! progress ([`interval_progressed`]):
//!
//! - its pipes delivered at least one byte;
//! - its processes' summed CPU time grew by more than [`STALL_CPU_SHARE`] of the interval;
//! - the set of its processes, keyed by pid and start time, changed.
//!
//! A busy build uses a core and starts processes; a hung one uses almost no CPU and starts
//! nothing. A command that goes `shell_stall_secs` with no progress gets a `shell_stalled` line
//! with `action: "noted"`, naming each of its processes, its state and the kernel function it
//! waits in. Progress after that writes `action: "resumed"`. With `lifecycle.shell_stall_stop_secs`
//! set, a command still quiet that long is killed with its processes and `action: "stopped"` is
//! written.
//!
//! The command's processes are its leader (the pid `mur` spawned, which leads its own process
//! group), every process in that group, and every descendant of the leader by parent pid. Test
//! runners put each test in a process group of its own, which is why the descendant walk is
//! needed; a process that leaves both the group and the tree (a double fork) is not followed.
//!
//! The thread ends once whoever observes the leader's exit drops the [`StallWatch`] handle, and
//! never scans after that. The leader is only ever signalled by its waiter, which holds it
//! unreaped, or through [`crate::detached::DetachedRegistry`] under its lock; a descendant is
//! signalled through a pidfd opened for it after its start time is checked against the sample,
//! so a reused pid is never signalled.
//!
//! A `stopped` line is in the trace before the [`StallWatch`] handle's drop returns, so it comes
//! before the stopped command's own `shell` or `shell_completed` line. The drop waits for the
//! thread only when the thread had decided on a stop while the leader was still running.
//!
//! `/proc` exists only on Linux. Elsewhere [`StallWatch::start`] starts nothing and the settings
//! have no effect, which the launch reports once ([`PLATFORM_WARNING`]).
// Off Linux only the configuration and the handle are used.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

/// The share of one CPU, over a sample interval, above which a command's CPU use counts as
/// progress.
pub(crate) const STALL_CPU_SHARE: f64 = 0.01;

/// The most processes one `shell_stalled` line lists; the rest are counted in
/// `processes_omitted`.
pub(crate) const MAX_REPORTED_PROCESSES: usize = 32;

/// The shortest sample interval, whatever `lifecycle.shell_stall_secs` says.
pub(crate) const MIN_SAMPLE_INTERVAL: Duration = Duration::from_millis(250);

/// The longest sample interval, whatever `lifecycle.shell_stall_secs` says.
pub(crate) const MAX_SAMPLE_INTERVAL: Duration = Duration::from_secs(5);

/// What a launch that sets `lifecycle.shell_stall_secs` on a host without `/proc` says once.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) const PLATFORM_WARNING: &str = "lifecycle.shell_stall_secs has no effect on this \
     platform: watching a shell command for progress reads /proc, which only Linux has";

/// A session's `lifecycle.shell_stall_secs` and `lifecycle.shell_stall_stop_secs`, with where a
/// watch writes its lines and reads the task in scope from.
///
/// Held on [`crate::sandbox::ShellEnforcement::stall_watch`], so every command the session's
/// enforcement spawns through [`crate::shell`] is watched.
#[derive(Clone)]
pub(crate) struct StallWatchConfig {
    /// `lifecycle.shell_stall_secs`: how long a command may go without progress before it is
    /// noted. At least 1; the manifest refuses `0`.
    pub(crate) stall_secs: u64,
    /// `lifecycle.shell_stall_stop_secs`: how long it may go without progress before it is killed.
    /// Greater than `stall_secs` when set.
    pub(crate) stop_secs: Option<u64>,
    /// The session's concurrent trace appender. `None` with no records directory: the stop still
    /// works and no line is written.
    trace: Option<Arc<crate::trace::ResourceTraceAppender>>,
    /// Where the task in scope at a command's spawn is read from.
    session_status: Option<Arc<crate::session_status::SessionStatus>>,
}

impl std::fmt::Debug for StallWatchConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StallWatchConfig")
            .field("stall_secs", &self.stall_secs)
            .field("stop_secs", &self.stop_secs)
            .field("trace", &self.trace.is_some())
            .finish_non_exhaustive()
    }
}

impl StallWatchConfig {
    pub(crate) fn new(stall_secs: u64, stop_secs: Option<u64>) -> Self {
        Self {
            stall_secs,
            stop_secs,
            trace: None,
            session_status: None,
        }
    }

    /// The watch a capsule's `lifecycle` asks for, or `None` when it sets no
    /// `lifecycle.shell_stall_secs`.
    pub(crate) fn from_lifecycle(lifecycle: &murmur_artifact::LifecycleConfig) -> Option<Self> {
        lifecycle
            .shell_stall_secs
            .map(|stall_secs| Self::new(stall_secs, lifecycle.shell_stall_stop_secs))
    }

    pub(crate) fn with_trace(
        mut self,
        trace: Option<Arc<crate::trace::ResourceTraceAppender>>,
    ) -> Self {
        self.trace = trace;
        self
    }

    pub(crate) fn with_session_status(
        mut self,
        session_status: Arc<crate::session_status::SessionStatus>,
    ) -> Self {
        self.session_status = Some(session_status);
        self
    }

    /// How often a command is sampled: a fifth of `stall_secs`, between [`MIN_SAMPLE_INTERVAL`]
    /// and [`MAX_SAMPLE_INTERVAL`].
    pub(crate) fn sample_interval(&self) -> Duration {
        (Duration::from_secs(self.stall_secs) / 5).clamp(MIN_SAMPLE_INTERVAL, MAX_SAMPLE_INTERVAL)
    }
}

/// The line the model and a background completion are told when the runtime stopped a command
/// as stalled. Its only variable part is the setting's value.
pub(crate) fn stall_stop_line(stop_secs: u64) -> String {
    format!(
        "The runtime stopped this command because it made no progress (no output, almost no \
         CPU, no process started or ended) for {stop_secs} s, lifecycle.shell_stall_stop_secs."
    )
}

/// What a watch knows about the command it watches.
pub(crate) struct WatchedCommand {
    /// The pid `mur` spawned, which leads the command's process group.
    pub(crate) pid: i32,
    pub(crate) started: Instant,
    /// Bytes read from the command's stdout and stderr since its spawn.
    pub(crate) output_bytes: Arc<AtomicU64>,
    /// As on the `shell` line: the resolved path.
    pub(crate) binary: String,
    /// As on the `shell` line.
    pub(crate) command: String,
    /// The leader is the runtime's relay into the session's PID namespace, not a process of the
    /// command: a fork of `mur` that never execs and only waits for the command it forked.
    pub(crate) leader_is_relay: bool,
}

/// Where a stop the watch decided on stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopState {
    /// The watch asked the foreground waiter to kill the command.
    Requested,
    /// The command's process group was sent `SIGKILL`.
    Killed,
    /// The stop reached a command whose leader had already exited.
    Refused,
}

#[derive(Default)]
struct WatchState {
    leader_exited: bool,
    /// The watch decided to stop the command while its leader was running. Set and read under
    /// the same lock as `leader_exited`, so a drop that sees it unset knows no stop can follow.
    stopping: bool,
    /// The command's work id and registry once it was moved to the background.
    demoted: Option<(String, Arc<crate::detached::DetachedRegistry>)>,
    stop: Option<StopState>,
}

struct Shared {
    state: Mutex<WatchState>,
    changed: Condvar,
    /// `lifecycle.shell_stall_stop_secs`, for a registry stop.
    stop_secs: Option<u64>,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, WatchState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn set_stop(&self, stop: StopState) {
        self.lock().stop = Some(stop);
        self.changed.notify_all();
    }
}

/// The handle to one command's watch, held by whoever waits for the command: the foreground
/// waiter, then the demotion thread if the command is moved to the background.
///
/// Dropping it, once the command's leader has exited, ends the watch. When the watch had decided
/// on a stop, the drop also joins its thread, so the `stopped` line is written before the drop
/// returns; otherwise the drop does not wait.
pub(crate) struct StallWatch {
    shared: Arc<Shared>,
    /// The watch thread, joined by the drop when a stop was decided.
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(test)]
thread_local! {
    /// Watches [`StallWatch::start`] started on this thread.
    static WATCHES_STARTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Watches [`StallWatch::start`] has started on the calling thread.
#[cfg(test)]
pub(crate) fn watches_started_on_this_thread() -> usize {
    WATCHES_STARTED.with(std::cell::Cell::get)
}

impl StallWatch {
    /// Starts watching `command` on a thread of its own. `None` off Linux, and when the thread
    /// cannot be started: the command then runs unwatched.
    #[cfg(target_os = "linux")]
    pub(crate) fn start(config: &StallWatchConfig, command: WatchedCommand) -> Option<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(WatchState::default()),
            changed: Condvar::new(),
            stop_secs: config.stop_secs,
        });
        let task_id = config
            .session_status
            .as_ref()
            .and_then(|status| status.task_id());
        let watcher = linux::Watcher {
            shared: Arc::clone(&shared),
            config: config.clone(),
            command,
            task_id,
            proc: linux::ProcRoot::host(),
        };
        let thread = std::thread::Builder::new()
            .name("mur-stall-watch".to_string())
            .spawn(move || watcher.run())
            .ok()?;
        #[cfg(test)]
        WATCHES_STARTED.with(|count| count.set(count.get() + 1));
        Some(Self {
            shared,
            thread: Some(thread),
        })
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn start(_config: &StallWatchConfig, _command: WatchedCommand) -> Option<Self> {
        None
    }

    /// Whether the session sets `lifecycle.shell_stall_stop_secs`, so the foreground waiter must
    /// poll for [`Self::stop_requested`].
    pub(crate) fn stops(&self) -> bool {
        self.shared.stop_secs.is_some()
    }

    /// Whether the watch asked the foreground waiter to kill the command.
    pub(crate) fn stop_requested(&self) -> bool {
        self.shared.lock().stop == Some(StopState::Requested)
    }

    /// The foreground waiter sent the command's process group `SIGKILL` for a stop this watch
    /// requested, while its leader was unreaped.
    pub(crate) fn stall_kill_sent(&self) {
        self.shared.set_stop(StopState::Killed);
    }

    /// The command was moved to the background as `work_id` and is registered in `registry`. A
    /// stop decided from here on goes through the registry; one already requested of the
    /// foreground waiter, which demoted the command instead of seeing it, is carried out now.
    pub(crate) fn demoted(&self, work_id: &str, registry: &Arc<crate::detached::DetachedRegistry>) {
        let pending = {
            let mut state = self.shared.lock();
            state.demoted = Some((work_id.to_string(), Arc::clone(registry)));
            state.stop == Some(StopState::Requested)
        };
        if pending {
            let stop_secs = self.shared.stop_secs.unwrap_or_default();
            let outcome = if registry.stop_stalled(work_id, stop_secs) {
                StopState::Killed
            } else {
                StopState::Refused
            };
            self.shared.set_stop(outcome);
        }
    }
}

impl Drop for StallWatch {
    /// Marks the leader exited, so the watch scans nothing from here on and ends, and when it had
    /// decided on a stop, waits for its thread. By then the thread has at most its pidfd kills and
    /// the `stopped` line left: its wait for the kill ends on `leader_exited` too.
    fn drop(&mut self) {
        let stopping = {
            let mut state = self.shared.lock();
            state.leader_exited = true;
            state.stopping
        };
        self.shared.changed.notify_all();
        if stopping {
            if let Some(thread) = self.thread.take() {
                // A panic on the watch thread loses its line and nothing else.
                let _ = thread.join();
            }
        }
    }
}

/// One `shell_stalled` line, without the fields every trace line carries.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ShellStalledLine {
    /// `"noted"`, `"resumed"` or `"stopped"`.
    pub(crate) action: &'static str,
    /// The task in scope when the command started.
    pub(crate) task_id: Option<String>,
    /// Present once the command was moved to the background.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) work_id: Option<String>,
    pub(crate) binary: String,
    pub(crate) command: String,
    pub(crate) pid: u32,
    pub(crate) age_ms: u64,
    pub(crate) quiet_ms: u64,
    pub(crate) cpu_ms: u64,
    pub(crate) output_bytes: u64,
    pub(crate) stall_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) stop_secs: Option<u64>,
    /// On `noted` and `stopped`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) processes: Option<Vec<StalledProcess>>,
    #[serde(skip_serializing_if = "is_zero")]
    pub(crate) processes_omitted: u32,
    /// Names the listed processes of the command whose wait channel should have been readable
    /// and was not. Never names the runtime's relay, whose wait is not read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) wait_unavailable: Option<String>,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// One process of a stalled command, as a `shell_stalled` line lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct StalledProcess {
    pub(crate) pid: u32,
    pub(crate) ppid: u32,
    pub(crate) name: String,
    /// [`state_name`] of the kernel's state letter.
    pub(crate) state: String,
    /// The `/proc/<pid>/wchan` symbol of a process that is not running; `None` for a running
    /// process, for the runtime's relay, and when the host did not expose it.
    pub(crate) wait: Option<String>,
    /// [`RELAY_NOTE`] on the runtime's relay; absent on every process of the command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) note: Option<&'static str>,
}

/// The `note` of the runtime's relay on a `shell_stalled` line. Its wait is not read: the relay
/// only waits for the command, and under the `mur` binary it inherits `mur`'s non-dumpable flag,
/// so the kernel shows other processes `0` for its wait channel.
pub(crate) const RELAY_NOTE: &str = "Murmur's own process, which runs the command inside the \
                                     session's PID namespace; its wait is not shown";

/// The word a `shell_stalled` line uses for a `/proc/<pid>/stat` state letter, or the letter
/// itself for one it has no word for.
pub(crate) fn state_name(state: char) -> String {
    match state {
        'R' => "running",
        'S' => "sleeping",
        'D' => "disk_wait",
        'T' => "stopped",
        't' => "tracing_stop",
        'Z' => "zombie",
        'I' => "idle",
        'X' => "dead",
        other => return other.to_string(),
    }
    .to_string()
}

/// One process as one `/proc/<pid>/stat` read shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProcStat {
    pub(crate) pid: i32,
    pub(crate) name: String,
    pub(crate) state: char,
    pub(crate) ppid: i32,
    pub(crate) pgrp: i32,
    /// `utime + stime + cutime + cstime`, in clock ticks.
    pub(crate) cpu_ticks: u64,
    /// Clock ticks after boot at which the process started: with the pid, its identity.
    pub(crate) start_time: u64,
}

/// Parses one `/proc/<pid>/stat` line. The name is everything between the first `(` and the last
/// `)`, so a name holding spaces or parentheses parses; the fields after it are counted from the
/// last `)`.
pub(crate) fn parse_stat(stat: &str) -> Option<ProcStat> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let pid = stat.get(..open)?.trim().parse().ok()?;
    let name = stat.get(open + 1..close)?.to_string();
    let rest: Vec<&str> = stat.get(close + 1..)?.split_whitespace().collect();
    // After the name: state(3) ppid(4) pgrp(5) … utime(14) stime(15) cutime(16) cstime(17) …
    // starttime(22), so field n is `rest[n - 3]`.
    let field = |n: usize| rest.get(n - 3).copied();
    let number = |n: usize| field(n)?.parse::<u64>().ok();
    // `cutime` and `cstime` are signed in the kernel's format; a negative value never occurs for
    // a live process and is read as nothing.
    let signed = |n: usize| {
        field(n)?
            .parse::<i64>()
            .ok()
            .map(|v| v.max(0).unsigned_abs())
    };
    Some(ProcStat {
        pid,
        name,
        state: field(3)?.chars().next()?,
        ppid: field(4)?.parse().ok()?,
        pgrp: field(5)?.parse().ok()?,
        cpu_ticks: number(14)?
            .saturating_add(number(15)?)
            .saturating_add(signed(16)?)
            .saturating_add(signed(17)?),
        start_time: number(22)?,
    })
}

/// A command's processes at one moment, sorted by pid.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Sample {
    pub(crate) processes: Vec<ProcStat>,
}

impl Sample {
    pub(crate) fn cpu_ticks(&self) -> u64 {
        self.processes
            .iter()
            .fold(0u64, |sum, process| sum.saturating_add(process.cpu_ticks))
    }

    fn identities(&self) -> impl Iterator<Item = (i32, u64)> + '_ {
        self.processes
            .iter()
            .map(|process| (process.pid, process.start_time))
    }
}

/// CPU time in milliseconds for `ticks` clock ticks at `ticks_per_sec`.
pub(crate) fn ticks_to_ms(ticks: u64, ticks_per_sec: u64) -> u64 {
    let per_sec = u128::from(ticks_per_sec.max(1));
    (u128::from(ticks) * 1000 / per_sec)
        .try_into()
        .unwrap_or(u64::MAX)
}

/// Whether a command made progress between two samples `interval` apart, during which its pipes
/// delivered `new_bytes`: any output, CPU growth above [`STALL_CPU_SHARE`] of the interval, or a
/// process started or ended (the set of `(pid, start time)` pairs changed).
pub(crate) fn interval_progressed(
    previous: &Sample,
    next: &Sample,
    new_bytes: u64,
    interval: Duration,
    ticks_per_sec: u64,
) -> bool {
    if new_bytes > 0 {
        return true;
    }
    let grown_ms = ticks_to_ms(
        next.cpu_ticks().saturating_sub(previous.cpu_ticks()),
        ticks_per_sec,
    );
    // Lossless enough: both sides are milliseconds well inside f64's exact integer range.
    #[allow(clippy::cast_precision_loss)]
    if grown_ms as f64 > interval.as_millis() as f64 * STALL_CPU_SHARE {
        return true;
    }
    !previous.identities().eq(next.identities())
}

#[cfg(target_os = "linux")]
pub(crate) mod linux {
    //! The `/proc` reading and the watch thread, Linux only.

    use std::path::PathBuf;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::{
        interval_progressed, state_name, ticks_to_ms, ProcStat, Sample, Shared, ShellStalledLine,
        StallWatchConfig, StalledProcess, StopState, WatchedCommand, MAX_REPORTED_PROCESSES,
        RELAY_NOTE,
    };

    /// Where `/proc` is read from: the host's, or a constructed tree in a test.
    pub(crate) struct ProcRoot {
        root: PathBuf,
    }

    impl ProcRoot {
        pub(crate) fn host() -> Self {
            Self {
                root: PathBuf::from("/proc"),
            }
        }

        #[cfg(test)]
        pub(crate) fn at(root: &std::path::Path) -> Self {
            Self {
                root: root.to_path_buf(),
            }
        }

        pub(crate) fn stat(&self, pid: i32) -> Option<ProcStat> {
            std::fs::read_to_string(self.root.join(pid.to_string()).join("stat"))
                .ok()
                .as_deref()
                .and_then(super::parse_stat)
        }

        /// The processes of the command led by `leader`: the leader, every process in its process
        /// group, and every descendant of it by parent pid, sorted by pid. `None` when the leader
        /// is gone, or when `leader_start` is given and the pid now names a process that started
        /// at another time.
        pub(crate) fn sample(&self, leader: i32, leader_start: Option<u64>) -> Option<Sample> {
            let all: Vec<ProcStat> = std::fs::read_dir(&self.root)
                .ok()?
                .filter_map(Result::ok)
                .filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok())
                .filter_map(|pid| self.stat(pid))
                .collect();
            let leader_stat = all.iter().find(|process| process.pid == leader)?;
            if leader_start.is_some_and(|start| start != leader_stat.start_time) {
                return None;
            }
            let mut members = std::collections::BTreeSet::from([leader]);
            members.extend(
                all.iter()
                    .filter(|process| process.pgrp == leader)
                    .map(|process| process.pid),
            );
            // Descendants of the leader by parent pid.
            let mut visited = std::collections::BTreeSet::new();
            let mut frontier = vec![leader];
            while let Some(parent) = frontier.pop() {
                if !visited.insert(parent) {
                    continue;
                }
                for child in all.iter().filter(|process| process.ppid == parent) {
                    members.insert(child.pid);
                    frontier.push(child.pid);
                }
            }
            let mut processes: Vec<ProcStat> = all
                .into_iter()
                .filter(|process| members.contains(&process.pid))
                .collect();
            processes.sort_by_key(|process| process.pid);
            Some(Sample { processes })
        }

        /// `pid`'s wait channel: the symbol, or why it is not known (`Err(None)` when the host
        /// exposed nothing, `Err(Some(error))` when the read failed).
        fn wchan(&self, pid: i32) -> Result<String, Option<String>> {
            match std::fs::read_to_string(self.root.join(pid.to_string()).join("wchan")) {
                Ok(symbol) => {
                    let symbol = symbol.trim();
                    if symbol.is_empty() || symbol == "0" {
                        Err(None)
                    } else {
                        Ok(symbol.to_string())
                    }
                }
                Err(error) => Err(Some(error.to_string())),
            }
        }

        /// `processes` as a line lists them: the leader first, then by pid, at most
        /// [`MAX_REPORTED_PROCESSES`], each non-running process with its wait channel. Returns the
        /// list, how many the cap left out, and the `wait_unavailable` text when a wait channel
        /// that should have been there was not.
        ///
        /// With `leader_is_relay` the leader is listed with [`RELAY_NOTE`] and no wait: its wait
        /// channel is not read, so it is never named in `wait_unavailable`.
        pub(crate) fn describe(
            &self,
            leader: i32,
            leader_is_relay: bool,
            processes: &[ProcStat],
        ) -> (Vec<StalledProcess>, u32, Option<String>) {
            let mut ordered: Vec<&ProcStat> = processes.iter().collect();
            ordered.sort_by_key(|process| (process.pid != leader, process.pid));
            let omitted = ordered.len().saturating_sub(MAX_REPORTED_PROCESSES);
            let mut hidden: Vec<i32> = Vec::new();
            let mut read_error: Option<String> = None;
            let listed = ordered
                .into_iter()
                .take(MAX_REPORTED_PROCESSES)
                .map(|process| {
                    let is_relay = leader_is_relay && process.pid == leader;
                    // A running process waits on nothing; a zombie or dead one has no wait left.
                    let wait = if is_relay || matches!(process.state, 'R' | 'Z' | 'X') {
                        None
                    } else {
                        match self.wchan(process.pid) {
                            Ok(symbol) => Some(symbol),
                            Err(error) => {
                                hidden.push(process.pid);
                                if read_error.is_none() {
                                    read_error = error;
                                }
                                None
                            }
                        }
                    };
                    StalledProcess {
                        pid: u32::try_from(process.pid).unwrap_or_default(),
                        ppid: u32::try_from(process.ppid).unwrap_or_default(),
                        name: process.name.clone(),
                        state: state_name(process.state),
                        wait,
                        note: is_relay.then_some(RELAY_NOTE),
                    }
                })
                .collect();
            let unavailable = (!hidden.is_empty()).then(|| {
                let pids = hidden
                    .iter()
                    .map(i32::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut text = format!(
                    "the host did not expose /proc/<pid>/wchan to mur for pid {pids}, so what \
                     those processes wait on is not known"
                );
                if let Some(error) = read_error {
                    text.push_str(&format!(" (reading it failed: {error})"));
                }
                text
            });
            (
                listed,
                u32::try_from(omitted).unwrap_or(u32::MAX),
                unavailable,
            )
        }

        /// `SIGKILL` to `process` through a pidfd, sent only when the pid still names the process
        /// the sample saw: the pidfd pins one process, and its start time is checked after the
        /// pidfd is open, so a pid reused before the open is left alone.
        fn kill_verified(&self, process: &ProcStat) {
            use rustix::process::{pidfd_open, pidfd_send_signal, Pid, PidfdFlags, Signal};

            let Some(pid) = Pid::from_raw(process.pid) else {
                return;
            };
            let Ok(pidfd) = pidfd_open(pid, PidfdFlags::empty()) else {
                return;
            };
            if self.stat(process.pid).map(|stat| stat.start_time) == Some(process.start_time) {
                let _ = pidfd_send_signal(&pidfd, Signal::KILL);
            }
        }
    }

    /// `/proc`'s clock ticks per second, which every `stat` time is counted in.
    pub(crate) fn clock_ticks_per_second() -> u64 {
        rustix::param::clock_ticks_per_second().max(1)
    }

    /// One command's watch thread.
    pub(super) struct Watcher {
        pub(super) shared: Arc<Shared>,
        pub(super) config: StallWatchConfig,
        pub(super) command: WatchedCommand,
        pub(super) task_id: Option<String>,
        pub(super) proc: ProcRoot,
    }

    /// The quiet stretch the watch is in.
    struct Quiet {
        since: Instant,
        cpu_ticks: u64,
        noted: bool,
    }

    impl Watcher {
        /// Waits up to `timeout` for the leader's exit. `true` once it has exited.
        fn wait_for_exit(&self, timeout: Duration) -> bool {
            let state = self.shared.lock();
            let (state, _) = self
                .shared
                .changed
                .wait_timeout_while(state, timeout, |state| !state.leader_exited)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.leader_exited
        }

        pub(super) fn run(self) {
            let interval = self.config.sample_interval();
            let ticks_per_sec = clock_ticks_per_second();
            let stall = Duration::from_secs(self.config.stall_secs);
            let stop = self.config.stop_secs.map(Duration::from_secs);

            if self.shared.lock().leader_exited {
                return;
            }
            let Some(mut previous) = self.proc.sample(self.command.pid, None) else {
                return;
            };
            let leader_start = previous
                .processes
                .iter()
                .find(|process| process.pid == self.command.pid)
                .map(|process| process.start_time);
            let mut previous_bytes = self.command.output_bytes.load(Ordering::Relaxed);
            let mut previous_at = Instant::now();
            let mut quiet = Quiet {
                since: previous_at,
                cpu_ticks: 0,
                noted: false,
            };

            loop {
                if self.wait_for_exit(interval) {
                    return;
                }
                let Some(next) = self.proc.sample(self.command.pid, leader_start) else {
                    return;
                };
                let now = Instant::now();
                let bytes = self.command.output_bytes.load(Ordering::Relaxed);
                let grown = next.cpu_ticks().saturating_sub(previous.cpu_ticks());
                if interval_progressed(
                    &previous,
                    &next,
                    bytes.saturating_sub(previous_bytes),
                    now.duration_since(previous_at),
                    ticks_per_sec,
                ) {
                    if quiet.noted {
                        self.write(&self.line(
                            "resumed",
                            now.duration_since(quiet.since),
                            ticks_to_ms(quiet.cpu_ticks, ticks_per_sec),
                            None,
                        ));
                    }
                    quiet = Quiet {
                        since: now,
                        cpu_ticks: 0,
                        noted: false,
                    };
                } else {
                    quiet.cpu_ticks = quiet.cpu_ticks.saturating_add(grown);
                    let quiet_for = now.duration_since(quiet.since);
                    let cpu_ms = ticks_to_ms(quiet.cpu_ticks, ticks_per_sec);
                    if !quiet.noted && quiet_for >= stall {
                        self.write(&self.line("noted", quiet_for, cpu_ms, Some(&next)));
                        quiet.noted = true;
                    }
                    if stop.is_some_and(|stop| quiet_for >= stop) {
                        let line = self.line("stopped", quiet_for, cpu_ms, Some(&next));
                        self.stop(&next, line);
                        return;
                    }
                }
                previous = next;
                previous_bytes = bytes;
                previous_at = now;
            }
        }

        /// Kills the command for staying stalled past the stop setting and writes `line` once the
        /// kill was sent. The leader's group is signalled by whoever holds the leader unreaped;
        /// every other process of the last sample outside that group through a verified pidfd.
        ///
        /// Marks the stop as decided in the same locked section that finds the leader running, so
        /// the [`super::StallWatch`] drop either sees the mark and waits for `line`, or marked the
        /// leader exited first and this returns without a stop.
        fn stop(&self, sample: &Sample, mut line: ShellStalledLine) {
            let demoted = {
                let mut state = self.shared.lock();
                if state.leader_exited {
                    return;
                }
                state.stopping = true;
                match &state.demoted {
                    Some((work_id, registry)) => Some((work_id.clone(), Arc::clone(registry))),
                    None => {
                        state.stop = Some(StopState::Requested);
                        None
                    }
                }
            };
            self.shared.changed.notify_all();
            if let Some((work_id, registry)) = demoted {
                let stop_secs = self.config.stop_secs.unwrap_or_default();
                self.shared
                    .set_stop(if registry.stop_stalled(&work_id, stop_secs) {
                        StopState::Killed
                    } else {
                        StopState::Refused
                    });
            }
            let killed = {
                let state = self.shared.lock();
                let state = self
                    .shared
                    .changed
                    .wait_while(state, |state| {
                        !matches!(state.stop, Some(StopState::Killed | StopState::Refused))
                            && !state.leader_exited
                    })
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if state.stop == Some(StopState::Killed) {
                    line.work_id = state.demoted.as_ref().map(|(id, _)| id.clone());
                    true
                } else {
                    false
                }
            };
            if !killed {
                return;
            }
            for process in sample
                .processes
                .iter()
                .filter(|process| process.pid != self.command.pid)
                .filter(|process| process.pgrp != self.command.pid)
            {
                self.proc.kill_verified(process);
            }
            crate::race::window_blocking(crate::race::point::STALL_STOP_WRITE);
            self.write(&line);
        }

        fn line(
            &self,
            action: &'static str,
            quiet: Duration,
            cpu_ms: u64,
            sample: Option<&Sample>,
        ) -> ShellStalledLine {
            let millis = |duration: Duration| duration.as_millis().try_into().unwrap_or(u64::MAX);
            let (processes, processes_omitted, wait_unavailable) = match sample {
                Some(sample) => {
                    let (listed, omitted, unavailable) = self.proc.describe(
                        self.command.pid,
                        self.command.leader_is_relay,
                        &sample.processes,
                    );
                    (Some(listed), omitted, unavailable)
                }
                None => (None, 0, None),
            };
            ShellStalledLine {
                action,
                task_id: self.task_id.clone(),
                work_id: self
                    .shared
                    .lock()
                    .demoted
                    .as_ref()
                    .map(|(work_id, _)| work_id.clone()),
                binary: self.command.binary.clone(),
                command: self.command.command.clone(),
                pid: u32::try_from(self.command.pid).unwrap_or_default(),
                age_ms: millis(self.command.started.elapsed()),
                quiet_ms: millis(quiet),
                cpu_ms,
                output_bytes: self.command.output_bytes.load(Ordering::Relaxed),
                stall_secs: self.config.stall_secs,
                stop_secs: self.config.stop_secs,
                processes,
                processes_omitted,
                wait_unavailable,
            }
        }

        fn write(&self, line: &ShellStalledLine) {
            if let Some(trace) = &self.config.trace {
                trace.write_shell_stalled(line);
            }
        }
    }
}

#[cfg(test)]
mod tests;
