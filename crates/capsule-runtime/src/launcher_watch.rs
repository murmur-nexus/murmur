//! The launcher watch: how a session started with `mur run --parent-pid <PID>` learns that the
//! process it was tied to has ended.
//!
//! The process is named by its pid and its start time ([`ProcessIdentity`]), so a pid the kernel
//! hands to another process later never reads as the launcher. A watcher thread, started by the
//! pin, reads [`running::identity_state`] every [`POLL_INTERVAL`] — the check `mur stop` signals
//! through, zombies and recycled pids included — on every platform:
//!
//! | Reading | Read as |
//! |---|---|
//! | `Alive` | the launcher is running |
//! | `Unverified` (the pid is held, its start time unreadable) | the launcher is running: a reading that failed never ends a session |
//! | `Gone` (nothing holds the pid, the holder is a zombie, or it started at another time) | the launcher has ended |
//!
//! What the launcher's end does follows what a `SIGTERM` would do at the same moment: until a
//! launch takes the watch over with [`LauncherWatch::watch`], the process exits with status 143;
//! afterwards the launch's callback runs.

use crate::errors::RuntimeError;
use crate::running::{self, ProcessIdentity, ProcessState};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How often the watcher reads the launcher's state: the longest a launcher's end goes unseen.
pub const POLL_INTERVAL: Duration = Duration::from_millis(500);

/// What the watcher does when the launcher ends.
enum OnEnded {
    /// No launch has taken the watch over: staging can outlast the launcher by far longer than a
    /// poll, so the process exits from the watcher thread.
    ExitProcess,
    Call(Box<dyn FnOnce() + Send>),
    /// The watch was dropped untaken, or the callback has run.
    Nothing,
}

fn lock(on_ended: &Mutex<OnEnded>) -> MutexGuard<'_, OnEnded> {
    on_ended.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a session says, on standard error, when its launcher has ended, ahead of what it does.
pub(crate) fn ended_line(pid: u32) -> String {
    format!("[capsule-runtime] launcher {pid} has ended")
}

/// The process a session ends with, pinned by pid and start time.
pub struct LauncherWatch {
    identity: ProcessIdentity,
    on_ended: Arc<Mutex<OnEnded>>,
}

impl LauncherWatch {
    /// Pin the process `pid` names now and start watching it: its start time is read, and the pid
    /// must be held by that process and not by a zombie.
    ///
    /// From here on the launcher's end **exits this process** with status 143, until
    /// [`Self::watch`] replaces that with a callback or the watch is dropped.
    ///
    /// Refused with [`RuntimeError::LauncherUnwatchable`] when nothing holds the pid, its holder is
    /// a zombie, its start time cannot be read, or the watcher thread cannot be started.
    pub fn pin(pid: u32) -> Result<Self, RuntimeError> {
        let refused = |reason: String| RuntimeError::LauncherUnwatchable { pid, reason };
        let Some(process_start) = running::process_start_token(pid) else {
            return Err(refused(if running::pid_is_alive(pid) {
                format!("pid {pid}'s start time could not be read")
            } else {
                format!("no process holds pid {pid}")
            }));
        };
        let identity = ProcessIdentity { pid, process_start };
        match running::identity_state(&identity) {
            ProcessState::Alive => Self::start(identity).map_err(|error| {
                refused(format!("its watcher thread could not be started: {error}"))
            }),
            ProcessState::Unverified(reason) | ProcessState::Gone(reason) => Err(refused(reason)),
        }
    }

    /// Start the detached `launcher-watch` thread over an identity already read.
    fn start(identity: ProcessIdentity) -> std::io::Result<Self> {
        let on_ended = Arc::new(Mutex::new(OnEnded::ExitProcess));
        let (watched, shared) = (identity.clone(), Arc::clone(&on_ended));
        std::thread::Builder::new()
            .name("launcher-watch".to_string())
            .spawn(move || {
                while !matches!(running::identity_state(&watched), ProcessState::Gone(_)) {
                    if matches!(*lock(&shared), OnEnded::Nothing) {
                        return;
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
                let mut state = lock(&shared);
                match std::mem::replace(&mut *state, OnEnded::Nothing) {
                    // The lock stays held, so a launch cannot take the watch over mid-exit.
                    OnEnded::ExitProcess => {
                        crate::runtime_err!("{} — ending the launch", ended_line(watched.pid));
                        crate::bootstrap_log::write_every_held();
                        std::process::exit(143);
                    }
                    OnEnded::Call(call) => {
                        drop(state);
                        call();
                    }
                    OnEnded::Nothing => {}
                }
            })?;
        Ok(Self { identity, on_ended })
    }

    /// The process this watch was pinned to.
    pub fn identity(&self) -> &ProcessIdentity {
        &self.identity
    }

    /// Take the watch over: `on_ended` runs once, on the watcher thread, when the launcher ends,
    /// in place of the process exiting.
    pub fn watch(self, on_ended: impl FnOnce() + Send + 'static) {
        *lock(&self.on_ended) = OnEnded::Call(Box::new(on_ended));
    }
}

impl Drop for LauncherWatch {
    fn drop(&mut self) {
        let mut state = lock(&self.on_ended);
        if matches!(*state, OnEnded::ExitProcess) {
            *state = OnEnded::Nothing;
        }
    }
}

impl std::fmt::Debug for LauncherWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LauncherWatch")
            .field("identity", &self.identity)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pid still held, but by a process that started at another time than the pinned one, is a
    /// launcher that has ended and whose pid was handed on.
    #[test]
    fn a_recycled_pid_reads_as_ended() {
        let pid = std::process::id();
        let real = running::process_start_token(pid).expect("this process's start time");
        let watch = LauncherWatch::start(ProcessIdentity {
            pid,
            process_start: format!("{real}0"),
        })
        .expect("the watcher thread starts");
        let (ended, on_ended) = std::sync::mpsc::channel();
        watch.watch(move || {
            let _ = ended.send(());
        });
        on_ended
            .recv_timeout(Duration::from_secs(2))
            .expect("a pid held by another process reads as the launcher's end");
    }
}
