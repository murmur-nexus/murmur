//! `logs/bootstrap.log`, the records directory's log of what the runtime could not say anywhere
//! else, and the held form it takes under `trace.records: on_failure`.
//!
//! [`append_bootstrap_log`] is the one writer of the file. A session whose record may be removed
//! once it succeeds holds its lines in memory instead, through a [`HeldBootstrapLog`]: they reach
//! the file in one append when the record is kept, and never when it is removed. The held lines
//! are kept in a process-wide registry keyed by the records directory's path, so every caller of
//! [`append_bootstrap_log`] holds without being told.
//!
//! Locking: [`HELD`] is the only lock this module takes, and settling an entry writes the held
//! bytes while still holding it. An unheld append releases it before touching the file, so it
//! cannot land between held lines and the file that settles them. Nothing here may run
//! `runtime_err!` with [`HELD`] held: a closed standard error falls back to
//! [`append_bootstrap_log`], which takes [`HELD`] again.

use std::collections::HashMap;
use std::fmt;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use crate::workdir_fs::{WorkdirRoot, DEFAULT_FILE_MODE};

/// What has become of one held bootstrap log.
enum Held {
    /// Lines appended since the log was held, each ending in `\n`, waiting for a decision.
    Holding {
        records_root: WorkdirRoot,
        bytes: Vec<u8>,
    },
    /// The record is being removed: every later line is dropped. Kept for the life of the
    /// process, so a late append cannot recreate the records directory through its root.
    Discarded,
}

/// Held bootstrap logs, by their records directory's path.
static HELD: LazyLock<Mutex<HashMap<PathBuf, Held>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn held() -> MutexGuard<'static, HashMap<PathBuf, Held>> {
    HELD.lock().unwrap_or_else(|p| p.into_inner())
}

/// Append `message` and a newline to `logs/bootstrap.log` beneath `records_root`. Never fails: a
/// refused append is on the root's refusal latch, which fails the task at its next checkpoint.
///
/// While the log is held the line is kept in memory, in order, instead; once it is discarded the
/// line is dropped.
///
/// Every registered credential value in `message` is masked first.
pub fn append_bootstrap_log(records_root: &WorkdirRoot, message: &str) {
    let message = crate::secret_mask::mask_text(message);
    let message = message.as_ref();
    {
        let mut held = held();
        match held.get_mut(records_root.path()) {
            Some(Held::Holding { bytes, .. }) => {
                bytes.extend_from_slice(message.as_bytes());
                bytes.push(b'\n');
                return;
            }
            Some(Held::Discarded) => return,
            None => {}
        }
    }
    if let Ok(mut file) = records_root.open_append("logs/bootstrap.log", DEFAULT_FILE_MODE) {
        let _ = file.write_all(message.as_bytes());
        let _ = file.write_all(b"\n");
    }
}

/// A session's held bootstrap log: the decision whether its lines reach `logs/bootstrap.log`.
///
/// Clones share one decision. The first of [`Self::write`] and [`Self::discard`] settles it and
/// makes the other a no-op. When the last clone drops with neither called, the lines are written,
/// so only an explicit [`Self::discard`] loses them. The lines are also lost when the process
/// ends without running destructors (`SIGKILL`, an abort), except at the runtime's own forced
/// exits, which write every held log first.
///
/// Two handles are equal when they hold the same records directory.
#[derive(Clone)]
pub struct HeldBootstrapLog(Arc<Inner>);

/// The registry key one [`HeldBootstrapLog`] and its clones settle.
struct Inner {
    records_dir: PathBuf,
}

impl HeldBootstrapLog {
    /// Start holding the bootstrap log beneath `records_root`: from here on every
    /// [`append_bootstrap_log`] to it is kept in memory until the returned handle is settled.
    /// Holding a log already held starts it over empty.
    pub fn hold(records_root: &WorkdirRoot) -> Self {
        let records_dir = records_root.path().to_path_buf();
        held().insert(
            records_dir.clone(),
            Held::Holding {
                records_root: records_root.clone(),
                bytes: Vec::new(),
            },
        );
        Self(Arc::new(Inner { records_dir }))
    }

    /// Write the held lines to `logs/bootstrap.log` in one append and stop holding: every later
    /// line is appended to the file as it happens. A no-op once the log is written or
    /// discarded. A refused write prints one line naming the file to standard error.
    pub fn write(&self) {
        self.0.write();
    }

    /// Drop the held lines and every later one, for a record that is being removed. A no-op once
    /// the log is written.
    pub fn discard(&self) {
        let mut held = held();
        if let Some(entry @ Held::Holding { .. }) = held.get_mut(&self.0.records_dir) {
            *entry = Held::Discarded;
        }
    }
}

impl Inner {
    fn write(&self) {
        let failure = {
            let mut held = held();
            match held.remove(&self.records_dir) {
                Some(Held::Holding {
                    records_root,
                    bytes,
                }) => write_held(&records_root, &bytes),
                Some(Held::Discarded) => {
                    held.insert(self.records_dir.clone(), Held::Discarded);
                    None
                }
                None => None,
            }
        };
        report_failure(failure);
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.write();
    }
}

impl fmt::Debug for HeldBootstrapLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("HeldBootstrapLog")
            .field(&self.0.records_dir)
            .finish()
    }
}

impl PartialEq for HeldBootstrapLog {
    fn eq(&self, other: &Self) -> bool {
        self.0.records_dir == other.0.records_dir
    }
}

impl Eq for HeldBootstrapLog {}

/// Write every log still held in this process, for an exit that runs no destructors. Discarded
/// logs stay discarded.
pub(crate) fn write_every_held() {
    let failures: Vec<String> = {
        let mut held = held();
        let holding: Vec<PathBuf> = held
            .iter()
            .filter(|(_, entry)| matches!(entry, Held::Holding { .. }))
            .map(|(path, _)| path.clone())
            .collect();
        holding
            .into_iter()
            .filter_map(|path| match held.remove(&path) {
                Some(Held::Holding {
                    records_root,
                    bytes,
                }) => write_held(&records_root, &bytes),
                _ => None,
            })
            .collect()
    };
    for failure in failures {
        report_failure(Some(failure));
    }
}

/// Append `bytes` to the bootstrap log beneath `records_root`. Called with [`HELD`] held; returns the
/// line to report once it is released.
fn write_held(records_root: &WorkdirRoot, bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    let written = records_root
        .open_append("logs/bootstrap.log", DEFAULT_FILE_MODE)
        .map_err(|error| error.to_string())
        .and_then(|mut file| file.write_all(bytes).map_err(|error| error.to_string()));
    written.err().map(|error| {
        format!(
            "[capsule-runtime] could not write the held bootstrap log {}: {error}",
            records_root.host_path("logs/bootstrap.log").display()
        )
    })
}

fn report_failure(failure: Option<String>) {
    if let Some(line) = failure {
        crate::runtime_err!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_appended_line_is_masked() {
        let value = crate::secret_mask::registered_test_value("bootlog");
        let (dir, root) = records();
        append_bootstrap_log(&root, &format!("warning: {value}"));
        assert_eq!(log_of(&dir).unwrap(), "warning: [redacted]\n");
    }

    fn records() -> (tempfile::TempDir, WorkdirRoot) {
        let dir = tempfile::tempdir().unwrap();
        let root = WorkdirRoot::open(dir.path()).unwrap();
        (dir, root)
    }

    fn log_of(dir: &tempfile::TempDir) -> Option<String> {
        std::fs::read_to_string(dir.path().join("logs/bootstrap.log")).ok()
    }

    #[test]
    fn held_lines_create_no_file_until_written() {
        let (dir, root) = records();
        let held = HeldBootstrapLog::hold(&root);
        append_bootstrap_log(&root, "first");
        append_bootstrap_log(&root, "second");
        assert!(!dir.path().join("logs").exists());
        held.write();
        assert_eq!(log_of(&dir).as_deref(), Some("first\nsecond\n"));
    }

    #[test]
    fn written_held_log_equals_direct_appends() {
        let (direct, direct_root) = records();
        let (heldd, held_root) = records();
        let lines = [
            "Installed tools (JSON):",
            "[{\"name\":\"bash\"}]",
            "",
            "W-RUN-001 multi\nline",
        ];
        let handle = HeldBootstrapLog::hold(&held_root);
        for (i, line) in lines.iter().enumerate() {
            append_bootstrap_log(&direct_root, line);
            append_bootstrap_log(&held_root, line);
            if i == 1 {
                // Written mid-run: the remaining lines are appended directly, after the held ones.
                handle.write();
            }
        }
        assert!(log_of(&direct).is_some());
        assert_eq!(log_of(&heldd), log_of(&direct));
        handle.write();
        assert_eq!(log_of(&heldd), log_of(&direct));
    }

    #[test]
    fn discarded_log_writes_nothing_and_drops_later_lines() {
        let (dir, root) = records();
        let held = HeldBootstrapLog::hold(&root);
        let clone = held.clone();
        append_bootstrap_log(&root, "before");
        held.discard();
        append_bootstrap_log(&root, "after");
        held.write();
        drop(held);
        drop(clone);
        append_bootstrap_log(&root, "after the last handle");
        assert!(!dir.path().join("logs").exists());
        assert!(log_of(&dir).is_none());
    }

    #[test]
    fn dropping_the_last_handle_writes_the_lines() {
        let (dir, root) = records();
        let held = HeldBootstrapLog::hold(&root);
        let clone = held.clone();
        assert_eq!(held, clone);
        assert!(format!("{held:?}").contains(&dir.path().display().to_string()));
        append_bootstrap_log(&root, "kept");
        drop(held);
        assert!(log_of(&dir).is_none());
        append_bootstrap_log(&root, "still held");
        drop(clone);
        assert_eq!(log_of(&dir).as_deref(), Some("kept\nstill held\n"));
        append_bootstrap_log(&root, "direct");
        assert_eq!(log_of(&dir).as_deref(), Some("kept\nstill held\ndirect\n"));
    }

    #[test]
    fn write_every_held_writes_each_holding_log() {
        let (first, first_root) = records();
        let (second, second_root) = records();
        let (gone, gone_root) = records();
        let first_held = HeldBootstrapLog::hold(&first_root);
        let second_held = HeldBootstrapLog::hold(&second_root);
        let gone_held = HeldBootstrapLog::hold(&gone_root);
        append_bootstrap_log(&first_root, "one");
        append_bootstrap_log(&second_root, "two");
        append_bootstrap_log(&gone_root, "three");
        gone_held.discard();
        write_every_held();
        assert_eq!(log_of(&first).as_deref(), Some("one\n"));
        assert_eq!(log_of(&second).as_deref(), Some("two\n"));
        assert!(log_of(&gone).is_none());
        // Already written: dropping the handles writes nothing twice.
        drop((first_held, second_held, gone_held));
        assert_eq!(log_of(&first).as_deref(), Some("one\n"));
        assert_eq!(log_of(&second).as_deref(), Some("two\n"));
        assert!(log_of(&gone).is_none());
    }

    #[test]
    fn unheld_root_appends_at_once() {
        let (dir, root) = records();
        append_bootstrap_log(&root, "now");
        assert_eq!(log_of(&dir).as_deref(), Some("now\n"));
    }
}
