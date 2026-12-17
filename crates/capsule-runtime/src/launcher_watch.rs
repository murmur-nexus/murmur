//! The launcher watch: how a session started with `mur run --parent-pid <PID>` learns that the
//! process it was tied to has ended.
//!
//! The process is named by its pid and its start time ([`ProcessIdentity`]), pinned once before
//! the session is staged, so a pid the kernel hands to another process later never reads as the
//! launcher. A watcher thread reads [`running::identity_state`] every [`POLL_INTERVAL`] — the
//! check `mur stop` signals through, zombies and recycled pids included — on every platform:
//!
//! | Reading | Read as |
//! |---|---|
//! | `Alive` | the launcher is running |
//! | `Unverified` (the pid is held, its start time unreadable) | the launcher is running: a reading that failed never ends a session |
//! | `Gone` (nothing holds the pid, the holder is a zombie, or it started at another time) | the launcher has ended |
//!
//! The watch only notices. The session ends through its own termination routine, which the
//! callback handed to [`LauncherWatch::watch`] begins.

use crate::errors::RuntimeError;
use crate::running::{self, ProcessIdentity, ProcessState};
use std::time::Duration;

/// How often the watcher reads the launcher's state: the longest a launcher's end goes unseen.
pub const POLL_INTERVAL: Duration = Duration::from_millis(500);

/// The process a session ends with, pinned by pid and start time.
#[derive(Debug)]
pub struct LauncherWatch {
    identity: ProcessIdentity,
}

impl LauncherWatch {
    /// Pin the process `pid` names now: its start time is read, and the pid must be held by that
    /// process and not by a zombie.
    ///
    /// Refused with [`RuntimeError::LauncherUnwatchable`] when nothing holds the pid, its holder is
    /// a zombie, or its start time cannot be read: none of those can be watched.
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
            ProcessState::Alive => Ok(Self { identity }),
            ProcessState::Unverified(reason) | ProcessState::Gone(reason) => Err(refused(reason)),
        }
    }

    /// The process this watch was pinned to.
    pub fn identity(&self) -> &ProcessIdentity {
        &self.identity
    }

    /// Hand the watch to a detached `launcher-watch` thread that reads the launcher's state every
    /// [`POLL_INTERVAL`] and calls `on_ended` once, the first time it reads `Gone`. A launcher
    /// that ended before this call is seen on the first reading.
    ///
    /// Errors only when the thread cannot be started.
    pub fn watch(self, on_ended: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name("launcher-watch".to_string())
            .spawn(move || {
                while !matches!(
                    running::identity_state(&self.identity),
                    ProcessState::Gone(_)
                ) {
                    std::thread::sleep(POLL_INTERVAL);
                }
                on_ended();
            })
            .map(|_| ())
    }

    #[cfg(test)]
    fn with_identity(identity: ProcessIdentity) -> Self {
        Self { identity }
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
        let watch = LauncherWatch::with_identity(ProcessIdentity {
            pid,
            process_start: format!("{real}0"),
        });
        let (ended, on_ended) = std::sync::mpsc::channel();
        watch
            .watch(move || {
                let _ = ended.send(());
            })
            .expect("the watcher thread starts");
        on_ended
            .recv_timeout(Duration::from_secs(2))
            .expect("a pid held by another process reads as the launcher's end");
    }
}
