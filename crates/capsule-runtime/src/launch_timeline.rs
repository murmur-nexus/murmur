//! `~/.murmur/records/timeline.jsonl`: one line of timestamps per ended session of a capsule that
//! sets `trace.timeline: true`.
//!
//! Under `trace.records: on_failure` a successful `mur run` removes its whole record, so a burst
//! of launches keeps no timing unless it pays for full records. The timeline keeps exactly the
//! timestamps — start, first task start, answer — and the exit status, and nothing from the
//! session's data: no task text, model output, tool input or output, and no path.
//!
//! # Concurrency
//!
//! Many `mur` processes append to one file. Each line is serialized whole and written by exactly
//! one `write(2)` of at most [`TIMELINE_MAX_LINE_BYTES`] on a descriptor opened `O_APPEND`, so the
//! kernel places every line whole at the end of the file and no two interleave. A short write is
//! an error and is never retried, which would split a line into two writes. There is no lock and
//! no `fsync`: a line is a measurement, and losing the last few to a host crash costs nothing a
//! lock on every launch would be worth.
//!
//! # Bound
//!
//! A writer that finds the file at [`TIMELINE_MAX_BYTES`] or more when it opens it rotates it:
//! when the name still names the file it opened, it renames it no-replace to
//! `timeline.jsonl.<inode>` and removes every older `timeline.jsonl.<number>`, then appends to a
//! fresh `timeline.jsonl`. Concurrent writers that saw the same full file name the same target, so
//! one rename succeeds and the others fail `EEXIST` (or `ENOENT`) and append to the new file. At
//! most the active file and one previous generation remain.

use std::fmt;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::workdir_fs::{fd_identity, EntryKind, WorkdirError, WorkdirRoot};

/// The timeline's file name, directly under `~/.murmur/records`.
pub const TIMELINE_FILE: &str = "timeline.jsonl";

/// The size at or above which the writer that opens the file rotates it.
pub const TIMELINE_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// The longest line, newline included, that is written; a longer one is refused unwritten. Well
/// under the 4,096-byte `PIPE_BUF`, so one `write(2)` always carries a whole line.
pub const TIMELINE_MAX_LINE_BYTES: usize = 1024;

/// One session's line. Field order is the wire order; every key is always written, and
/// `task_started_ms` is `null` when no task started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineLine {
    pub session_id: String,
    /// As `session_start.capsule_name` records it.
    pub capsule_name: String,
    /// As `session_start.capsule_version` records it.
    pub capsule_version: String,
    /// The first `session_start` line's `timestamp`, Unix milliseconds.
    pub started_ms: u64,
    /// The first `task_start` line's `timestamp`, or `None` when no task started.
    pub task_started_ms: Option<u64>,
    /// The last `task_end` line's `timestamp` (the answer), or the `session_end` line's when no
    /// task ended.
    pub ended_ms: u64,
    /// `session_end.exit_status`: `ok`, `failed`, `deadline_reached`, …
    pub exit_status: String,
}

/// Why a line was not appended: the timeline's path and the cause.
#[derive(Debug)]
pub struct TimelineError {
    path: PathBuf,
    cause: String,
}

impl TimelineError {
    fn new(path: &Path, cause: impl fmt::Display) -> Self {
        Self {
            path: path.to_path_buf(),
            cause: cause.to_string(),
        }
    }

    /// The timeline file the line was meant for.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl fmt::Display for TimelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.cause)
    }
}

impl std::error::Error for TimelineError {}

/// Appends `line` to `<records_root>/timeline.jsonl`, rotating the file first when it has reached
/// [`TIMELINE_MAX_BYTES`]. Creates the file `0600` when absent and nothing else; `records_root`
/// itself must exist.
pub fn append_timeline_line(records_root: &Path, line: &TimelineLine) -> Result<(), TimelineError> {
    append_capped(records_root, line, TIMELINE_MAX_BYTES)
}

/// [`append_timeline_line`] with the rotation size as a parameter, so a test can reach it.
pub(crate) fn append_capped(
    records_root: &Path,
    line: &TimelineLine,
    cap: u64,
) -> Result<(), TimelineError> {
    let path = records_root.join(TIMELINE_FILE);
    let mut bytes = serde_json::to_vec(line).map_err(|error| TimelineError::new(&path, error))?;
    bytes.push(b'\n');
    if bytes.len() > TIMELINE_MAX_LINE_BYTES {
        return Err(TimelineError::new(
            &path,
            format!(
                "the line is {} bytes, longer than the {TIMELINE_MAX_LINE_BYTES}-byte limit; \
                 nothing was written",
                bytes.len()
            ),
        ));
    }
    let timeline_root =
        WorkdirRoot::open(records_root).map_err(|error| TimelineError::new(&path, error))?;
    let mut file = timeline_root
        .open_append(TIMELINE_FILE, 0o600)
        .map_err(|error| TimelineError::new(&path, error))?;
    let len = rustix::fs::fstat(&file)
        .map_err(|errno| TimelineError::new(&path, std::io::Error::from(errno)))?
        .st_size as u64;
    let mut rotation_error = None;
    if len >= cap {
        rotation_error = rotate(&timeline_root, &file).err();
        file = match timeline_root.open_append(TIMELINE_FILE, 0o600) {
            Ok(file) => file,
            Err(error) => return Err(with_rotation_error(&path, error, rotation_error)),
        };
    }
    match file.write(&bytes) {
        Ok(written) if written == bytes.len() => Ok(()),
        Ok(written) => Err(with_rotation_error(
            &path,
            format!(
                "short write: {written} of {} bytes; the partial line was not completed",
                bytes.len()
            ),
            rotation_error,
        )),
        Err(error) => Err(with_rotation_error(&path, error, rotation_error)),
    }
}

/// An error that stopped the line, naming the rotation failure before it when there was one.
fn with_rotation_error(
    path: &Path,
    cause: impl fmt::Display,
    rotation_error: Option<WorkdirError>,
) -> TimelineError {
    match rotation_error {
        Some(rotation) => TimelineError::new(
            path,
            format!("{cause} (after a failed rotation: {rotation})"),
        ),
        None => TimelineError::new(path, cause),
    }
}

/// Moves the full file `opened` aside as `timeline.jsonl.<inode>` and removes every older
/// generation. Does nothing when `timeline.jsonl` no longer names `opened`: another writer
/// rotated it first. A no-replace rename that fails `AlreadyExists` or `NotFound` lost the same
/// race and is no error either.
fn rotate(timeline_root: &WorkdirRoot, opened: &File) -> Result<(), WorkdirError> {
    let identity = fd_identity(opened).map_err(|errno| WorkdirError::Io {
        path: TIMELINE_FILE.to_string(),
        source: errno.into(),
    })?;
    if timeline_root.entry_identity(TIMELINE_FILE)? != Some(identity) {
        return Ok(());
    }
    let rotated = format!("{TIMELINE_FILE}.{}", identity.1);
    match timeline_root.rename_noreplace(TIMELINE_FILE, &rotated) {
        Ok(()) => {}
        Err(WorkdirError::Io { source, .. })
            if matches!(
                source.kind(),
                std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::NotFound
            ) =>
        {
            return Ok(());
        }
        Err(error) => return Err(error),
    }
    prune_generations(timeline_root, &rotated)
}

/// Unlinks every regular file named `timeline.jsonl.<ASCII digits>` except `keep`. A directory, a
/// link and any other suffix are left alone; an entry another writer removed first is no error.
fn prune_generations(timeline_root: &WorkdirRoot, keep: &str) -> Result<(), WorkdirError> {
    let entries = timeline_root.list_dir("")?.unwrap_or_default();
    for (name, kind) in entries {
        if kind != EntryKind::File || name == keep || !is_generation(&name) {
            continue;
        }
        match timeline_root.unlink(&name) {
            Ok(()) => {}
            Err(error) if error.is_not_found() => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Whether `name` is `timeline.jsonl.` followed by one or more ASCII digits.
fn is_generation(name: &str) -> bool {
    name.strip_prefix(TIMELINE_FILE)
        .and_then(|rest| rest.strip_prefix('.'))
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    const KEYS: [&str; 7] = [
        "session_id",
        "capsule_name",
        "capsule_version",
        "started_ms",
        "task_started_ms",
        "ended_ms",
        "exit_status",
    ];

    fn line(session_id: &str) -> TimelineLine {
        TimelineLine {
            session_id: session_id.to_string(),
            capsule_name: "retention-capsule".to_string(),
            capsule_version: "0.1.0".to_string(),
            started_ms: 1_764_590_000_123,
            task_started_ms: Some(1_764_590_000_456),
            ended_ms: 1_764_590_001_789,
            exit_status: "ok".to_string(),
        }
    }

    fn lines_of(path: &Path) -> Vec<TimelineLine> {
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.is_empty() || text.ends_with('\n'), "{text:?}");
        text.lines()
            .map(|raw| serde_json::from_str(raw).unwrap_or_else(|e| panic!("{raw:?}: {e}")))
            .collect()
    }

    /// The `timeline.jsonl.<digits>` files under `root`, by name.
    fn generations(root: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| is_generation(name))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn launch_timeline_one_call_writes_one_private_line_with_the_seven_keys_in_order() {
        let temp = tempfile::tempdir().unwrap();
        let mut no_task = line("ses_b");
        no_task.task_started_ms = None;
        append_timeline_line(temp.path(), &line("ses_a")).unwrap();
        append_timeline_line(temp.path(), &no_task).unwrap();

        let path = temp.path().join(TIMELINE_FILE);
        let meta = std::fs::metadata(&path).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        let text = std::fs::read_to_string(&path).unwrap();
        let raw: Vec<&str> = text.lines().collect();
        assert_eq!(raw.len(), 2, "{text:?}");
        assert_eq!(
            raw[0],
            "{\"session_id\":\"ses_a\",\"capsule_name\":\"retention-capsule\",\
             \"capsule_version\":\"0.1.0\",\"started_ms\":1764590000123,\
             \"task_started_ms\":1764590000456,\"ended_ms\":1764590001789,\"exit_status\":\"ok\"}"
        );
        for raw in &raw {
            // Key order is the wire order: each key's position follows the previous one's.
            let positions: Vec<usize> = KEYS
                .iter()
                .map(|key| raw.find(&format!("\"{key}\":")).expect(key))
                .collect();
            assert!(positions.windows(2).all(|w| w[0] < w[1]), "{raw}");
            let object: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(raw).unwrap();
            assert_eq!(object.len(), KEYS.len(), "{raw}");
        }
        assert!(raw[1].contains("\"task_started_ms\":null"), "{}", raw[1]);
        assert_eq!(lines_of(&path), vec![line("ses_a"), no_task]);
    }

    #[test]
    fn launch_timeline_an_overlong_line_is_refused_unwritten() {
        let temp = tempfile::tempdir().unwrap();
        let mut long = line("ses_long");
        long.capsule_name = "c".repeat(2_000);
        let error = append_timeline_line(temp.path(), &long).unwrap_err();
        assert!(error.to_string().contains("1024-byte limit"), "{error}");
        assert_eq!(error.path(), temp.path().join(TIMELINE_FILE));
        assert!(!temp.path().join(TIMELINE_FILE).exists());

        append_timeline_line(temp.path(), &line("ses_a")).unwrap();
        let before = std::fs::read(temp.path().join(TIMELINE_FILE)).unwrap();
        append_timeline_line(temp.path(), &long).unwrap_err();
        assert_eq!(
            std::fs::read(temp.path().join(TIMELINE_FILE)).unwrap(),
            before
        );
    }

    #[test]
    fn launch_timeline_a_link_at_the_file_is_refused_and_its_target_untouched() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("operator.txt");
        std::fs::write(&target, b"operator data").unwrap();
        let root = temp.path().join("records");
        std::fs::create_dir(&root).unwrap();
        std::os::unix::fs::symlink(&target, root.join(TIMELINE_FILE)).unwrap();
        let error = append_timeline_line(&root, &line("ses_a")).unwrap_err();
        assert!(error.to_string().contains(TIMELINE_FILE), "{error}");
        assert_eq!(std::fs::read(&target).unwrap(), b"operator data");
        assert!(std::fs::symlink_metadata(root.join(TIMELINE_FILE))
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[test]
    fn launch_timeline_an_absent_root_is_an_error_and_creates_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("records");
        let error = append_timeline_line(&root, &line("ses_a")).unwrap_err();
        assert_eq!(error.path(), root.join(TIMELINE_FILE));
        assert!(!root.exists());
    }

    #[test]
    fn launch_timeline_rotation_keeps_exactly_one_previous_generation() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let path = root.join(TIMELINE_FILE);
        let one_line = serde_json::to_vec(&line("ses_00")).unwrap().len() as u64 + 1;
        // Three lines fill the file: the fourth writer rotates it.
        let cap = one_line * 3;
        for index in 0..3 {
            append_capped(root, &line(&format!("ses_{index:02}")), cap).unwrap();
        }
        let first_inode = std::fs::metadata(&path).unwrap().ino();
        append_capped(root, &line("ses_03"), cap).unwrap();
        let first = format!("{TIMELINE_FILE}.{first_inode}");
        assert_eq!(generations(root), vec![first.clone()]);
        let rotated: Vec<String> = lines_of(&root.join(&first))
            .into_iter()
            .map(|l| l.session_id)
            .collect();
        assert_eq!(rotated, ["ses_00", "ses_01", "ses_02"]);
        assert_eq!(lines_of(&path), vec![line("ses_03")]);

        // Neither a directory nor another suffix is a generation, so pruning leaves both.
        std::fs::create_dir(root.join(format!("{TIMELINE_FILE}.5"))).unwrap();
        std::fs::write(root.join(format!("{TIMELINE_FILE}.bak")), b"keep").unwrap();

        for index in 4..6 {
            append_capped(root, &line(&format!("ses_{index:02}")), cap).unwrap();
        }
        let second_inode = std::fs::metadata(&path).unwrap().ino();
        append_capped(root, &line("ses_06"), cap).unwrap();
        let second = format!("{TIMELINE_FILE}.{second_inode}");
        let files: Vec<String> = generations(root)
            .into_iter()
            .filter(|name| root.join(name).is_file())
            .collect();
        assert_eq!(
            files,
            vec![second.clone()],
            "the older generation is removed"
        );
        let rotated: Vec<String> = lines_of(&root.join(&second))
            .into_iter()
            .map(|l| l.session_id)
            .collect();
        assert_eq!(rotated, ["ses_03", "ses_04", "ses_05"]);
        assert_eq!(lines_of(&path), vec![line("ses_06")]);
        assert!(root.join(format!("{TIMELINE_FILE}.5")).is_dir());
        assert_eq!(
            std::fs::read(root.join(format!("{TIMELINE_FILE}.bak"))).unwrap(),
            b"keep"
        );
    }

    #[test]
    fn launch_timeline_generation_names_are_digits_only() {
        assert!(is_generation("timeline.jsonl.1"));
        assert!(is_generation("timeline.jsonl.18446744073709551615"));
        for name in [
            "timeline.jsonl",
            "timeline.jsonl.",
            "timeline.jsonl.bak",
            "timeline.jsonl.12a",
            "timeline.jsonl.-1",
            "timeline.jsonl1",
            "xtimeline.jsonl.1",
        ] {
            assert!(!is_generation(name), "{name}");
        }
    }

    const THREADS: usize = 32;
    const LINES_PER_THREAD: usize = 200;

    fn concurrent_appends(root: &Path, cap: u64) {
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..THREADS)
                .map(|thread| {
                    scope.spawn(move || {
                        for index in 0..LINES_PER_THREAD {
                            append_capped(root, &line(&format!("ses_{thread:03}_{index:04}")), cap)
                                .unwrap_or_else(|e| panic!("thread {thread} line {index}: {e}"));
                        }
                    })
                })
                .collect();
            for handle in handles {
                handle.join().expect("writer panicked");
            }
        });
    }

    #[test]
    fn launch_timeline_concurrent_writers_never_split_or_lose_a_line() {
        let temp = tempfile::tempdir().unwrap();
        concurrent_appends(temp.path(), TIMELINE_MAX_BYTES);
        let lines = lines_of(&temp.path().join(TIMELINE_FILE));
        assert_eq!(lines.len(), THREADS * LINES_PER_THREAD);
        let ids: HashSet<String> = lines.iter().map(|l| l.session_id.clone()).collect();
        assert_eq!(ids.len(), THREADS * LINES_PER_THREAD, "a line repeated");
        for thread in 0..THREADS {
            for index in 0..LINES_PER_THREAD {
                assert!(ids.contains(&format!("ses_{thread:03}_{index:04}")));
            }
        }
        assert!(generations(temp.path()).is_empty());
    }

    #[test]
    fn launch_timeline_concurrent_writers_racing_rotation_keep_every_file_whole() {
        let temp = tempfile::tempdir().unwrap();
        let one_line = serde_json::to_vec(&line("ses_000_0000")).unwrap().len() as u64 + 1;
        // About 50 lines per generation: thousands of rotations race across the writers.
        concurrent_appends(temp.path(), one_line * 50);
        let rotated = generations(temp.path());
        assert!(rotated.len() <= 1, "{rotated:?}");
        let mut seen = 0usize;
        for name in rotated.iter().map(String::as_str).chain([TIMELINE_FILE]) {
            let path = temp.path().join(name);
            if path.exists() {
                // Parses every line, and checks the file ends in a newline.
                seen += lines_of(&path).len();
            }
        }
        assert!(seen > 0);
        let leftovers: Vec<String> = std::fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != TIMELINE_FILE && !is_generation(name))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }
}
