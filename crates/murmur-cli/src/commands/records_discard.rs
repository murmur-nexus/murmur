//! `trace.records: on_failure` after a `mur run` that succeeded: removing the session's records
//! directory and, for a launch without `--workdir`, the work folder the runtime created for it.
//!
//! The runtime decides whether a session may lose its record
//! ([`capsule_runtime::LaunchResult::discard_records_on_success`]); `mur run` decides whether the
//! run succeeded, and calls [`discard_records`] only after it has, and after `--output` is
//! delivered from the records directory.
//!
//! The removal deletes, in order, so that a kill part way leaves a trace that says
//! `trace_records: "on_failure"` and ends `exit_status: "ok"` for as long as anything is left:
//!
//! | Step | What goes |
//! |---|---|
//! | 1 | the created work folder `<manifest-dir>/workdir/<session-id>` |
//! | 2 | every entry of the records directory except `trace.jsonl` and `trace.jsonl.seal` |
//! | 3 | `trace.jsonl.seal` |
//! | 4 | `trace.jsonl` |
//! | 5 | the records directory itself |
//!
//! The work folder goes first, as under `mur trace rm`: retention never considers a work folder
//! without a records directory, so a kill between the steps leaves nothing `trace.retain` cannot
//! prune. The records group directory stays: a sibling launch may have created it and not yet its
//! own session directory. Everything goes by descriptor; no link is followed.

use std::path::{Path, PathBuf};

use capsule_runtime::{EntryKind, LaunchResult, WorkdirError, WorkdirRoot};

/// The trace file every records directory holds.
const TRACE_FILE: &str = "trace.jsonl";

/// The seal written beside [`TRACE_FILE`].
const SEAL_FILE: &str = "trace.jsonl.seal";

/// What [`discard_records`] removed. A path is `None` when there was nothing there to remove: no
/// created work folder (`--workdir`), or a directory a sibling's retention already pruned.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Discarded {
    pub(crate) work_folder: Option<PathBuf>,
    pub(crate) records_dir: Option<PathBuf>,
}

/// A removal that stopped part way: `left` is the path still on disk and `error` why.
#[derive(Debug)]
pub(crate) struct DiscardError {
    pub(crate) left: PathBuf,
    pub(crate) error: WorkdirError,
}

impl std::fmt::Display for DiscardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} is left behind: {}", self.left.display(), self.error)
    }
}

/// Removes the record of a session that succeeded, when `launched` says the session may lose it;
/// otherwise removes nothing and returns `Ok(None)`.
///
/// `created_workdirs` is `<manifest-dir>/workdir` for a launch without `--workdir` and `None`
/// under `--workdir`, whose folder is the operator's and is never touched. A path already gone is
/// not an error, so a second call, or one racing a sibling's `trace.retain`, is `Ok`.
pub(crate) fn discard_records(
    launched: &LaunchResult,
    created_workdirs: Option<&Path>,
) -> Result<Option<Discarded>, DiscardError> {
    if !launched.discard_records_on_success {
        return Ok(None);
    }
    discard_session(
        &launched.records_dir,
        &launched.session_id,
        created_workdirs,
    )
    .map(Some)
}

/// [`discard_records`] for the session `session_id` whose records directory is `records_dir`.
fn discard_session(
    records_dir: &Path,
    session_id: &str,
    created_workdirs: Option<&Path>,
) -> Result<Discarded, DiscardError> {
    let mut discarded = Discarded::default();
    if let Some(workdirs) = created_workdirs {
        let work_folder = workdirs.join(session_id);
        let left = |error| DiscardError {
            left: work_folder.clone(),
            error,
        };
        match WorkdirRoot::open(workdirs) {
            Ok(base) => match base.remove_dir_all(session_id) {
                Ok(()) => discarded.work_folder = Some(work_folder.clone()),
                Err(error) if error.is_not_found() => {}
                Err(error) => return Err(left(error)),
            },
            Err(error) if error.is_not_found() => {}
            Err(error) => return Err(left(error)),
        }
    }

    let left = |error| DiscardError {
        left: records_dir.to_path_buf(),
        error,
    };
    let Some(group) = records_dir.parent() else {
        return Ok(discarded);
    };
    let Some(name) = records_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
    else {
        return Ok(discarded);
    };
    let group = match WorkdirRoot::open(group) {
        Ok(group) => group,
        Err(error) if error.is_not_found() => return Ok(discarded),
        Err(error) => return Err(left(error)),
    };
    let Some(session) = group.open_beneath(&name).map_err(left)? else {
        return Ok(discarded);
    };
    remove_all_but_trace(&session).map_err(left)?;
    remove_trace(&session).map_err(left)?;
    group.remove_empty_dir(&name).map_err(left)?;
    discarded.records_dir = Some(records_dir.to_path_buf());
    Ok(discarded)
}

/// Step 2: removes every entry of `session` except [`TRACE_FILE`] and [`SEAL_FILE`] — a directory
/// with everything in it, anything else (a link included, never followed) by one unlink.
fn remove_all_but_trace(session: &WorkdirRoot) -> Result<(), WorkdirError> {
    let Some(entries) = session.list_dir("")? else {
        return Ok(());
    };
    for (name, kind) in entries {
        if name == TRACE_FILE || name == SEAL_FILE {
            continue;
        }
        let removed = match kind {
            EntryKind::Directory => session.remove_dir_all(&name),
            EntryKind::File | EntryKind::Symlink | EntryKind::Other => session.unlink(&name),
        };
        ignore_not_found(removed)?;
    }
    Ok(())
}

/// Steps 3 and 4: the seal, then the trace it seals.
fn remove_trace(session: &WorkdirRoot) -> Result<(), WorkdirError> {
    ignore_not_found(session.unlink(SEAL_FILE))?;
    ignore_not_found(session.unlink(TRACE_FILE))
}

fn ignore_not_found(result: Result<(), WorkdirError>) -> Result<(), WorkdirError> {
    match result {
        Err(error) if error.is_not_found() => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A records group holding one session directory shaped like a real one, and an outside
    /// directory its `home/` links to.
    struct Layout {
        _temp: tempfile::TempDir,
        group: PathBuf,
        session: PathBuf,
        outside: PathBuf,
    }

    const SESSION_ID: &str = "ses_0000000000000000";

    fn layout() -> Layout {
        let temp = tempfile::tempdir().unwrap();
        let group = temp.path().join("records/proj/workdir");
        let session = group.join(SESSION_ID);
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), "keep").unwrap();
        for dir in ["out", "logs", "tmp/deep", "blobs", "hooks"] {
            std::fs::create_dir_all(session.join(dir)).unwrap();
        }
        std::fs::write(session.join(TRACE_FILE), "{}\n").unwrap();
        std::fs::write(session.join(SEAL_FILE), "seal").unwrap();
        std::fs::write(session.join("out/result.txt"), "reply 0").unwrap();
        std::fs::write(session.join("tmp/deep/x"), "x").unwrap();
        std::fs::write(session.join("completion.json"), "{}").unwrap();
        std::os::unix::fs::symlink(&outside, session.join("home")).unwrap();
        std::os::unix::fs::symlink(outside.join("keep.txt"), session.join("logs/link")).unwrap();
        Layout {
            _temp: temp,
            group,
            session,
            outside,
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn launched(records_dir: &Path, discard: bool) -> LaunchResult {
        LaunchResult {
            session_id: SESSION_ID.to_string(),
            workdir: PathBuf::from("/nonexistent"),
            records_dir: records_dir.to_path_buf(),
            ending: capsule_runtime::LaunchEnding::Completed,
            discard_records_on_success: discard,
        }
    }

    /// Step 2 alone leaves exactly the trace and its seal, and unlinks the `home/` link without
    /// touching what it points at.
    #[test]
    fn records_discard_first_phase_leaves_only_the_trace_and_its_seal() {
        let layout = layout();
        let session = WorkdirRoot::open(&layout.session).unwrap();
        remove_all_but_trace(&session).unwrap();
        assert_eq!(names(&layout.session), [TRACE_FILE, SEAL_FILE]);
        assert_eq!(names(&layout.outside), ["keep.txt"]);
        remove_trace(&session).unwrap();
        assert!(names(&layout.session).is_empty());
    }

    /// The whole discard removes the session directory, keeps the group, leaves the directory
    /// behind a `home/` link untouched, and a repeat is `Ok` with nothing removed.
    #[test]
    fn records_discard_removes_the_session_and_keeps_the_group() {
        let layout = layout();
        let discarded = discard_records(&launched(&layout.session, true), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            discarded.records_dir.as_deref(),
            Some(layout.session.as_path())
        );
        assert_eq!(discarded.work_folder, None);
        assert!(!layout.session.exists());
        assert!(layout.group.is_dir());
        assert_eq!(names(&layout.outside), ["keep.txt"]);

        let again = discard_records(&launched(&layout.session, true), None)
            .unwrap()
            .unwrap();
        assert_eq!(again, Discarded::default());
        assert!(layout.group.is_dir());
    }

    /// Without the runtime's go-ahead nothing is removed.
    #[test]
    fn records_discard_removes_nothing_when_the_session_keeps_its_record() {
        let layout = layout();
        assert_eq!(
            discard_records(&launched(&layout.session, false), None).unwrap(),
            None
        );
        assert!(layout.session.join(TRACE_FILE).is_file());
    }

    /// A created work folder goes, the folder holding it stays, and a sibling's work folder is
    /// not touched.
    #[test]
    fn records_discard_removes_the_created_work_folder_and_keeps_its_parent() {
        let layout = layout();
        let workdirs = layout.group.parent().unwrap().join("manifest/workdir");
        std::fs::create_dir_all(workdirs.join(SESSION_ID).join("src")).unwrap();
        std::fs::write(workdirs.join(SESSION_ID).join("src/a.txt"), "a").unwrap();
        std::fs::create_dir_all(workdirs.join("ses_1111111111111111")).unwrap();
        let discarded = discard_records(&launched(&layout.session, true), Some(&workdirs))
            .unwrap()
            .unwrap();
        assert_eq!(discarded.work_folder, Some(workdirs.join(SESSION_ID)));
        assert_eq!(names(&workdirs), ["ses_1111111111111111"]);
        assert!(!layout.session.exists());
    }

    /// A session directory that is itself a link is refused and named, never followed.
    #[test]
    fn records_discard_refuses_a_linked_session_directory() {
        let layout = layout();
        let linked = layout.group.join("ses_2222222222222222");
        std::os::unix::fs::symlink(&layout.outside, &linked).unwrap();
        let error = discard_session(&linked, "ses_2222222222222222", None).unwrap_err();
        assert_eq!(error.left, linked);
        assert!(error.to_string().contains("is left behind"), "{error}");
        assert_eq!(names(&layout.outside), ["keep.txt"]);
    }
}
