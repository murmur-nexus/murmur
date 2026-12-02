//! The session's records directory: every record the runtime writes about a session, outside the
//! workdir the capsule's commands can write, and kept after the session ends — except under
//! `trace.records: on_failure`, where `mur run` removes it after a session that succeeds.
//!
//! ```text
//! ~/.murmur/records/                              0700
//! └── <workdir root without its leading />/       0700, each component
//!     └── <session-id>/                           0700, created at staging, kept after the session
//!                                                 unless `on_failure` and the run succeeded
//!         ├── trace.jsonl
//!         ├── blobs/<sha256>
//!         ├── logs/bootstrap.log | otel.log | hook-<name>.log
//!         ├── logs/shell-<ms>.log | <work-id>.log
//!         │                                       a shell command's full output
//!         ├── completion.json                     a delegated child's outcome
//!         ├── hooks/                              `.` of every hook declared
//!         │                                       `capabilities.filesystem.records: true`
//!         ├── out/result.txt | result_<task-id>.txt | compaction-summaries.jsonl
//!         │                                       an agent's answers and compaction summaries
//!         ├── tmp/                                `$TMPDIR` of every command
//!         ├── home/                               `$HOME` of every command, created at staging
//!         └── children/<capsule>-<16 hex>/        0700, a delegated child's `--workdir`
//! ```
//!
//! The group a session's directory sits in is its **workdir root**: the directory passed to
//! `mur run --workdir`, otherwise the directory holding the accessible workdir
//! (`<manifest-dir>/workdir`). Neither is beneath the accessible workdir, so no capsule command
//! can rename or replace it, and every reader given the same directory computes the same group.
//!
//! The Landlock rule and sealed bind that keep it read-only to commands are the runtime
//! directory's ([`crate::runtime_dir`]). `tmp/` and `home/` are the two exceptions, granted the
//! work folder's rights by their own rule and bind; [`crate::containment::records_dir_report`] says per tier
//! what holds. Unlike the runtime directory it is not removed when the session ends;
//! `trace.retain` ([`crate::retention::prune_sessions`]) prunes it. Under `trace.records: light`
//! [`RemoveEmptyScratchOnDrop`] removes `tmp/` and `home/` at session end when they are empty.
//!
//! Under `trace.records: on_failure` the session writes this directory exactly as under `full`:
//! commands need `home/` and `tmp/`, hooks write `hooks/` and a delegated child's work folder is
//! in `children/` while it runs. The runtime only decides, by [`discards_records_on_success`],
//! whether the launcher may remove it, and says so on
//! [`crate::LaunchResult::discard_records_on_success`]; `mur run` removes it after a run that ends
//! `status: ok` and has delivered its `--output`, then removes every directory above it that is
//! left empty ([`remove_empty_group_chain`]), up to but not including `~/.murmur/records`.
//!
//! That climb and [`sweep_empty_records_dirs`] (`mur trace sweep`) remove a directory only with
//! `rmdir`, which the kernel refuses on one holding anything, and never one named `ses_…`: a
//! sibling launch's session directory, once created, keeps every directory above it. A sibling
//! creating its session directory while the chain it walks is removed meets `ENOENT` and walks
//! again from `~/.murmur/records` ([`RecordsDir::create`]).

use std::path::{Component, Path, PathBuf};

use crate::murmur_home::HomeUnusable;
use crate::protected_paths::canonicalize_existing_prefix;
use crate::workdir_fs::{EntryKind, WorkdirError, WorkdirRoot};

/// `~/.murmur/records`, relative to the murmur home.
pub const RECORDS_DIR_NAME: &str = "records";

/// The variable naming the records directory in every shell command's, plan shell step's,
/// `murmur:process` program's and `transport: process` harness's environment. Runtime-owned like
/// [`crate::runtime_dir::RUNTIME_DIR_ENV`]: no manifest, override or host value can set it.
pub const RECORDS_DIR_ENV: &str = "MURMUR_RECORDS_DIR";

/// The directory beneath `<session-id>/` a hook declared `capabilities.filesystem.records: true`
/// is preopened at as `"."`, read-write.
pub const HOOKS_SUBDIR: &str = "hooks";

/// The directory beneath `<session-id>/` that is `$HOME` for every shell command, plan shell step
/// and `murmur:process` program, created at staging and granted the work folder's rights.
pub const HOME_SUBDIR: &str = "home";

/// The directory beneath `<session-id>/` an agent's `result.txt`, `result_<task-id>.txt` and
/// `compaction-summaries.jsonl` are written to, by the runtime alone.
pub const RESULTS_SUBDIR: &str = "out";

/// [`RESULTS_SUBDIR`]'s `result.txt`, relative to `<session-id>/`.
pub const RESULT_FILE: &str = "out/result.txt";

/// The mode every directory beneath `~/.murmur/records` is created at.
const PRIVATE_DIR_MODE: u32 = crate::murmur_home::MURMUR_HOME_DIR_MODE;

/// The name prefix of a session's records directory. Beneath `~/.murmur/records` it also names
/// mirrored path components — a delegated child's workdir root is `<parent records
/// dir>/children/<capsule>-<16 hex>` — so a directory with it is never removed as an empty parent.
const SESSION_PREFIX: &str = "ses_";

/// How many times [`RecordsDir::create`] walks from `~/.murmur/records` to the session directory
/// when a concurrent [`remove_empty_group_chain`] keeps removing a directory it walks through.
const CREATE_ATTEMPTS: usize = 8;

/// Walks [`RecordsDir::create`] repeated after a concurrent removal, for a race test to report.
#[cfg(test)]
static CREATE_RETRIES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Whether a top-level launcher may remove this session's records directory once the run has
/// succeeded: `trace.records: on_failure` on a session that is neither a delegated child, whose
/// parent reads its answer and `completion.json` from the directory after it exits, nor a
/// formation member, whose records the formation's trace view joins. Every other level keeps the
/// record.
pub(crate) fn discards_records_on_success(
    records: murmur_artifact::TraceRecords,
    delegated: bool,
    formation_member: bool,
) -> bool {
    records.is_on_failure() && !delegated && !formation_member
}

/// `~/.murmur/records`, decided without creating anything.
pub fn records_dir_root() -> Result<PathBuf, HomeUnusable> {
    Ok(crate::murmur_home::usable_murmur_home()?.join(RECORDS_DIR_NAME))
}

/// The directory every session of `workdir_root` keeps its records in:
/// `~/.murmur/records/<workdir_root, absolute and canonical, without its leading />`. Creates
/// nothing.
///
/// `workdir_root` is made absolute against the current directory and canonicalized through its
/// nearest existing ancestor, the rest appended, so the runtime at staging and a reader given the
/// same directory compute the same group whether or not it exists yet.
pub fn records_group(workdir_root: &Path) -> Result<PathBuf, HomeUnusable> {
    Ok(records_group_under(
        &crate::murmur_home::usable_murmur_home()?,
        workdir_root,
    ))
}

/// [`records_group`] beneath `murmur_home` instead of the process's `~/.murmur`, for a caller
/// that knows the home a session ran under without it being this process's `HOME`.
pub fn records_group_under(murmur_home: &Path, workdir_root: &Path) -> PathBuf {
    murmur_home
        .join(RECORDS_DIR_NAME)
        .join(mirrored(workdir_root))
}

/// `workdir_root` as a relative path beneath `~/.murmur/records`: absolute, canonical through its
/// nearest existing ancestor, and with no `.` or `..` left in it, so the mirror never names a
/// directory outside the records root.
fn mirrored(workdir_root: &Path) -> PathBuf {
    let absolute = std::path::absolute(workdir_root).unwrap_or_else(|_| workdir_root.to_path_buf());
    let canonical = canonicalize_existing_prefix(&absolute);
    let mut mirror = PathBuf::new();
    for component in canonical.components() {
        match component {
            Component::Normal(name) => mirror.push(name),
            Component::ParentDir => {
                mirror.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    mirror
}

/// One session's records directory, created at staging and kept after the session.
#[derive(Debug, Clone)]
pub struct RecordsDir {
    /// `<group>/<session-id>`, absolute.
    path: PathBuf,
    /// [`Self::path`], held, sharing the accessible root's refusal latch.
    root: WorkdirRoot,
}

impl RecordsDir {
    /// Creates `<group>/<session_id>/` and every directory above it up to `~/.murmur/records` at
    /// `0700`, with no link followed beneath `~/.murmur/records`, and holds it. Every refusal
    /// beneath it lands on `latch_of`'s latch and names its path absolutely.
    ///
    /// `group` is [`records_group`]'s answer for the session's workdir root, the one the launch
    /// was judged against.
    pub fn create(group: &Path, session_id: &str, latch_of: &WorkdirRoot) -> Result<Self, String> {
        let located = |path: &Path, reason: String| format!("{}: {reason}", path.display());
        let home = crate::murmur_home::ensure_murmur_home()?;
        let records = home.join(RECORDS_DIR_NAME);
        let rel = group
            .strip_prefix(&records)
            .map_err(|_| located(group, format!("is not beneath {}", records.display())))?
            .join(session_id);
        crate::murmur_home::hold_private_dir(&records)
            .map_err(|reason| located(&records, reason))?;
        let records_tree = WorkdirRoot::open(&records).map_err(|error| error.to_string())?;
        let rel_text = rel.to_string_lossy();
        let path = records.join(&rel);
        // A sibling launch's `remove_empty_group_chain` may remove a directory of the chain
        // between this walk opening it and creating the next one in it (`ENOENT`), or the walked
        // chain before it is opened again. The session directory, once it exists, keeps every
        // directory above it, so the walk is repeated from the records root until it holds one.
        let mut last = String::new();
        let mut walked = None;
        for _ in 0..CREATE_ATTEMPTS {
            let attempt = records_tree
                .create_dir_all(&rel, PRIVATE_DIR_MODE)
                .and_then(|()| records_tree.open_beneath(&rel_text));
            match attempt {
                Ok(Some(opened)) => {
                    walked = Some(opened);
                    break;
                }
                Ok(None) => last = "vanished after its creation".to_string(),
                Err(error) if error.is_not_found() => last = error.to_string(),
                Err(error) => return Err(error.to_string()),
            }
            #[cfg(test)]
            CREATE_RETRIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let walked = walked.ok_or_else(|| {
            located(
                &path,
                format!(
                    "not created in {CREATE_ATTEMPTS} attempts: a concurrent removal of the \
                     empty directories above it kept emptying the chain ({last})"
                ),
            )
        })?;
        let root = WorkdirRoot::open_sharing_latch_absolute(&path, latch_of)
            .map_err(|error| error.to_string())?;
        // The held root was opened by path; it must be the directory the no-follow walk created.
        if root.identity().map_err(|error| error.to_string())?
            != walked.identity().map_err(|error| error.to_string())?
        {
            return Err(located(
                &path,
                "changed between its creation and its open".to_string(),
            ));
        }
        Ok(Self { path, root })
    }

    /// The records directory's absolute path, the value of [`RECORDS_DIR_ENV`].
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The held directory every runtime record of the session is written through.
    #[must_use]
    pub fn root(&self) -> &WorkdirRoot {
        &self.root
    }
}

/// Removes `group` and every directory above it that is empty, deepest first, up to but not
/// including `records_root`, each by one `rmdir` from `records_root`'s descriptor with no link
/// followed. Returns the directories this call removed, absolute, deepest first.
///
/// The climb stops, keeping the rest, at the first directory that holds anything (`ENOTEMPTY` or
/// `EEXIST`) and at one named `ses_…`. A directory already absent is climbed past. `group` not
/// strictly beneath `records_root`, or with a `..` component, removes nothing, and so does an
/// absent `records_root`. A link in the chain is never followed or removed: at the directory
/// being removed it is an `ENOTDIR` error, at a parent a refusal. Any error other than a
/// non-empty directory is returned, with what was removed before it left removed.
pub fn remove_empty_group_chain(
    records_root: &Path,
    group: &Path,
) -> Result<Vec<PathBuf>, WorkdirError> {
    let Ok(rel) = group.strip_prefix(records_root) else {
        return Ok(Vec::new());
    };
    let mut names = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(name) => names.push(name),
            _ => return Ok(Vec::new()),
        }
    }
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let root = match WorkdirRoot::open(records_root) {
        Ok(root) => root,
        Err(error) if error.is_not_found() => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut removed = Vec::new();
    for depth in (1..=names.len()).rev() {
        if names[depth - 1]
            .to_string_lossy()
            .starts_with(SESSION_PREFIX)
        {
            break;
        }
        let prefix: PathBuf = names[..depth].iter().collect();
        match root.remove_empty_dir_if_present(&prefix) {
            Ok(true) => removed.push(records_root.join(&prefix)),
            Ok(false) => {}
            Err(error) if holds_something(&error) => break,
            Err(error) => return Err(error),
        }
    }
    Ok(removed)
}

/// Whether `rmdir` failed because the directory holds an entry: `ENOTEMPTY`, or `EEXIST`, which
/// POSIX allows in its place.
fn holds_something(error: &WorkdirError) -> bool {
    let WorkdirError::Io { source, .. } = error else {
        return false;
    };
    [rustix::io::Errno::NOTEMPTY, rustix::io::Errno::EXIST]
        .iter()
        .any(|errno| source.raw_os_error() == Some(errno.raw_os_error()))
}

/// What [`sweep_empty_records_dirs`] did beneath `root`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RecordsSweep {
    /// `~/.murmur/records`, the directory swept.
    pub root: PathBuf,
    /// How many empty directories this sweep removed.
    pub removed: usize,
    /// Every directory that could not be listed, opened or removed for a reason other than
    /// holding something, absolute, with the reason.
    pub left: Vec<(PathBuf, String)>,
}

/// Removes every empty-removable directory beneath `records_root`, bottom-up, and never
/// `records_root` itself. A directory is empty-removable when its name does not start with
/// `ses_`, it is not a link, it holds no entry other than directories, and every directory in it
/// is empty-removable.
///
/// Everything goes by descriptor from `records_root`: a `ses_…` directory is never entered and a
/// link never followed. A directory that gains an entry before its `rmdir` is kept and not
/// reported; one already gone is not counted. Safe beside running launches: a session directory
/// is never empty-removable, so neither is any directory above it. An absent `records_root`
/// removes nothing; one that cannot be opened is the error.
pub fn sweep_empty_records_dirs(records_root: &Path) -> Result<RecordsSweep, WorkdirError> {
    let mut sweep = EmptyDirWalk::new(records_root, true);
    sweep.root_entries()?;
    Ok(RecordsSweep {
        root: records_root.to_path_buf(),
        removed: sweep.found,
        left: sweep.left,
    }
    .sorted())
}

/// How many directories beneath `records_root` [`sweep_empty_records_dirs`] would remove, found
/// by the same descriptor walk without removing anything. `0` when the root is absent or cannot
/// be read.
pub fn empty_records_dirs(records_root: &Path) -> usize {
    let mut count = EmptyDirWalk::new(records_root, false);
    match count.root_entries() {
        Ok(()) => count.found,
        Err(_) => 0,
    }
}

impl RecordsSweep {
    fn sorted(mut self) -> Self {
        self.left.sort();
        self
    }
}

/// The walk [`sweep_empty_records_dirs`] and [`empty_records_dirs`] share.
struct EmptyDirWalk<'a> {
    root_path: &'a Path,
    /// Whether an empty-removable directory is removed, or only counted.
    remove: bool,
    /// Directories removed, or counted when not removing.
    found: usize,
    left: Vec<(PathBuf, String)>,
}

/// What became of one directory beneath the records root.
#[derive(PartialEq, Eq)]
enum Visited {
    /// Empty-removable: removed when sweeping, counted when not.
    Empty,
    /// Gone before this walk reached or removed it.
    Gone,
    /// Holds something, is exempt, or could not be read or removed.
    Kept,
}

impl<'a> EmptyDirWalk<'a> {
    fn new(root_path: &'a Path, remove: bool) -> Self {
        Self {
            root_path,
            remove,
            found: 0,
            left: Vec::new(),
        }
    }

    /// Visits every directory directly beneath the records root; the root itself stays.
    fn root_entries(&mut self) -> Result<(), WorkdirError> {
        let root = match WorkdirRoot::open(self.root_path) {
            Ok(root) => root,
            Err(error) if error.is_not_found() => return Ok(()),
            Err(error) => return Err(error),
        };
        let Some(entries) = root.list_dir("")? else {
            return Ok(());
        };
        for (name, kind) in entries {
            if kind == EntryKind::Directory {
                self.visit(&root, &name, self.root_path.join(&name));
            }
        }
        Ok(())
    }

    /// Visits the directory `name` in `parent`, at `path`, and every directory beneath it.
    fn visit(&mut self, parent: &WorkdirRoot, name: &str, path: PathBuf) -> Visited {
        if name.starts_with(SESSION_PREFIX) {
            return Visited::Kept;
        }
        let dir = match parent.open_beneath(name) {
            Ok(Some(dir)) => dir,
            Ok(None) => return Visited::Gone,
            Err(error) if error.is_not_found() => return Visited::Gone,
            Err(error) => return self.leave(path, &error),
        };
        let entries = match dir.list_dir("") {
            Ok(Some(entries)) => entries,
            Ok(None) => return Visited::Gone,
            Err(error) if error.is_not_found() => return Visited::Gone,
            Err(error) => return self.leave(path, &error),
        };
        let mut empty = true;
        for (child, kind) in entries {
            if kind != EntryKind::Directory {
                empty = false;
                continue;
            }
            if self.visit(&dir, &child, path.join(&child)) == Visited::Kept {
                empty = false;
            }
        }
        if !empty {
            return Visited::Kept;
        }
        if !self.remove {
            self.found += 1;
            return Visited::Empty;
        }
        match parent.remove_empty_dir_if_present(name) {
            Ok(true) => {
                self.found += 1;
                Visited::Empty
            }
            Ok(false) => Visited::Gone,
            Err(error) if holds_something(&error) => Visited::Kept,
            Err(error) => self.leave(path, &error),
        }
    }

    fn leave(&mut self, path: PathBuf, error: &WorkdirError) -> Visited {
        if self.remove {
            let reason = match error {
                WorkdirError::Io { source, .. } => source.to_string(),
                WorkdirError::Refused(refusal) => refusal.to_string(),
            };
            self.left.push((path, reason));
        }
        Visited::Kept
    }
}

/// Under `trace.records: light`, removes the records directory's `home/` and `tmp/` when dropped,
/// each only if it is empty ([`WorkdirRoot::remove_empty_dir`]). Best effort: a non-empty or
/// missing folder, or any error, leaves things as they are and is reported nowhere.
///
/// Held by a launch for its whole length and dropped after the session's processes have been
/// killed, and by [`crate::CheckRunner::run`], which recreates both for an eval check after the
/// session has ended and drops it after the check's processes have been killed. A process that
/// exits without running destructors keeps both folders.
pub(crate) struct RemoveEmptyScratchOnDrop(Option<WorkdirRoot>);

impl RemoveEmptyScratchOnDrop {
    /// A guard that removes nothing unless `records` is
    /// [`murmur_artifact::TraceRecords::Light`].
    pub(crate) fn new(records: murmur_artifact::TraceRecords, records_root: &WorkdirRoot) -> Self {
        Self(records.is_light().then(|| records_root.clone()))
    }
}

impl Drop for RemoveEmptyScratchOnDrop {
    fn drop(&mut self) {
        if let Some(root) = self.0.take() {
            for sub in [HOME_SUBDIR, crate::temp_dir::SESSION_TEMP_DIR_NAME] {
                let _ = root.remove_empty_dir(sub);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only `on_failure` on a top-level session lets the launcher remove the record: a delegated
    /// child and a formation member keep it, and `full` and `light` always keep it.
    #[test]
    fn records_dir_discard_eligibility_is_on_failure_on_a_top_level_session_only() {
        use murmur_artifact::TraceRecords;
        for records in [
            TraceRecords::Full,
            TraceRecords::Light,
            TraceRecords::OnFailure,
        ] {
            for delegated in [false, true] {
                for member in [false, true] {
                    assert_eq!(
                        discards_records_on_success(records, delegated, member),
                        records == TraceRecords::OnFailure && !delegated && !member,
                        "{records:?} delegated={delegated} member={member}"
                    );
                }
            }
        }
    }

    #[test]
    fn records_dir_mirror_drops_the_root_and_every_dot_segment() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().canonicalize().unwrap();
        let mirror = mirrored(&real.join("proj/./workdir/../workdir"));
        assert_eq!(
            mirror,
            real.strip_prefix("/").unwrap().join("proj").join("workdir")
        );
        assert!(mirror.is_relative());
        assert_eq!(mirrored(Path::new("/../../etc")), PathBuf::from("etc"));
    }

    #[test]
    fn records_dir_mirror_resolves_a_link_above_the_workdir_root() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_eq!(
            mirrored(&link.join("workdir")),
            mirrored(&real.join("workdir"))
        );
    }

    /// The group is the workdir root mirrored under `~/.murmur/records`; creating a session's
    /// directory makes every level `0700`, and a link planted in the mirrored path is refused.
    #[test]
    fn records_dir_is_created_owner_only_beneath_the_murmur_home() {
        let home = tempfile::tempdir().unwrap();
        crate::murmur_home::run_with_home(
            "records_dir::tests::records_dir_create_inner",
            home.path(),
        );
    }

    #[test]
    #[ignore = "run by records_dir_is_created_owner_only_beneath_the_murmur_home"]
    fn records_dir_create_inner() {
        if !crate::murmur_home::in_scratch_home() {
            return;
        }
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let project = home.join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let group = records_group(&project.join("workdir")).unwrap();
        assert_eq!(
            group,
            home.join(".murmur/records")
                .join(mirrored(&project.join("workdir")))
        );
        let accessible = WorkdirRoot::open(&project).unwrap();
        let created = RecordsDir::create(&group, "ses_0001", &accessible).unwrap();
        assert_eq!(created.path(), group.join("ses_0001"));
        let mut level = created.path().to_path_buf();
        while level != home.join(".murmur") {
            assert_eq!(
                crate::murmur_home::mode_of(&level),
                0o700,
                "{}",
                level.display()
            );
            level.pop();
        }
        created
            .root()
            .write_file("trace.jsonl", b"{}\n", crate::workdir_fs::DEFAULT_FILE_MODE)
            .unwrap();

        let elsewhere = home.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let planted_group = records_group(&home.join("planted/workdir")).unwrap();
        std::fs::create_dir_all(planted_group.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &planted_group).unwrap();
        assert!(RecordsDir::create(&planted_group, "ses_0002", &accessible).is_err());
        assert!(!elsewhere.join("ses_0002").exists());
    }
    /// Every entry beneath `root`, relative, not following links.
    fn tree(root: &Path) -> Vec<String> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                out.push(path.strip_prefix(root).unwrap().display().to_string());
                if entry.file_type().unwrap().is_dir() {
                    walk(root, &path, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        out.sort();
        out
    }

    #[test]
    fn records_dir_chain_removes_every_empty_directory_and_keeps_the_root() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("records");
        std::fs::create_dir_all(root.join("a/b/c")).unwrap();
        let removed = remove_empty_group_chain(&root, &root.join("a/b/c")).unwrap();
        assert_eq!(
            removed,
            [root.join("a/b/c"), root.join("a/b"), root.join("a")]
        );
        assert!(root.is_dir());
        assert!(tree(&root).is_empty());
    }

    #[test]
    fn records_dir_chain_stops_at_a_directory_holding_a_file_or_a_directory() {
        for keep in ["evr_x.json", "sibling"] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("records");
            std::fs::create_dir_all(root.join("a/b/c")).unwrap();
            if keep.ends_with(".json") {
                std::fs::write(root.join("a/b").join(keep), "{}").unwrap();
            } else {
                std::fs::create_dir(root.join("a/b").join(keep)).unwrap();
            }
            let removed = remove_empty_group_chain(&root, &root.join("a/b/c")).unwrap();
            assert_eq!(removed, [root.join("a/b/c")], "{keep}");
            assert_eq!(tree(&root), ["a", "a/b", &format!("a/b/{keep}")], "{keep}");
        }
    }

    #[test]
    fn records_dir_chain_keeps_a_session_named_directory_and_everything_above_it() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("records");
        let ses = "ses_0192aaaa00007000800000000000cafe";
        std::fs::create_dir_all(root.join("a").join(ses).join("children/x")).unwrap();
        let removed =
            remove_empty_group_chain(&root, &root.join("a").join(ses).join("children/x")).unwrap();
        assert_eq!(
            removed,
            [
                root.join("a").join(ses).join("children/x"),
                root.join("a").join(ses).join("children")
            ]
        );
        assert_eq!(tree(&root), ["a".to_string(), format!("a/{ses}")]);
    }

    #[test]
    fn records_dir_chain_of_an_absent_group_removes_its_empty_ancestors() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("records");
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        let removed = remove_empty_group_chain(&root, &root.join("a/b/gone")).unwrap();
        assert_eq!(removed, [root.join("a/b"), root.join("a")]);
        assert!(root.is_dir());
        assert!(tree(&root).is_empty());
        // An absent root removes nothing and is not an error.
        let missing = temp.path().join("missing");
        assert!(remove_empty_group_chain(&missing, &missing.join("a"))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn records_dir_chain_never_follows_or_removes_a_link() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("records");
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(outside.join("c")).unwrap();
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("a/b")).unwrap();

        // The link is the directory being removed: ENOTDIR, nothing removed.
        assert!(remove_empty_group_chain(&root, &root.join("a/b")).is_err());
        // The link is a parent: refused, nothing removed through it.
        assert!(remove_empty_group_chain(&root, &root.join("a/b/c")).is_err());
        assert!(outside.join("c").is_dir());
        assert!(root.join("a/b").symlink_metadata().unwrap().is_symlink());
    }

    #[test]
    fn records_dir_chain_outside_or_at_the_root_removes_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("records");
        let other = temp.path().join("other/x");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        assert!(remove_empty_group_chain(&root, &root).unwrap().is_empty());
        assert!(remove_empty_group_chain(&root, &other).unwrap().is_empty());
        assert!(remove_empty_group_chain(&root, &root.join("../other/x"))
            .unwrap()
            .is_empty());
        assert!(root.is_dir());
        assert!(other.is_dir());
    }

    /// The launch timeline and its previous generation sit directly under the records root as
    /// regular files: the count ignores them and the sweep leaves them in place.
    #[test]
    fn records_dir_sweep_leaves_the_launch_timeline_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("records");
        std::fs::create_dir_all(root.join("group")).unwrap();
        std::fs::write(root.join("timeline.jsonl"), "{}\n").unwrap();
        std::fs::write(root.join("timeline.jsonl.123"), "{}\n").unwrap();

        assert_eq!(empty_records_dirs(&root), 1);
        let swept = sweep_empty_records_dirs(&root).unwrap();
        assert_eq!(swept.removed, 1);
        assert!(swept.left.is_empty(), "{:?}", swept.left);
        assert_eq!(tree(&root), ["timeline.jsonl", "timeline.jsonl.123"]);
        assert_eq!(std::fs::read(root.join("timeline.jsonl")).unwrap(), b"{}\n");
        assert_eq!(empty_records_dirs(&root), 0);
    }

    /// The sweep removes exactly the empty chains, keeps sessions, files and links with
    /// everything they reach, and the count agrees with it before and after.
    #[test]
    fn records_dir_sweep_removes_only_empty_directories() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("records");
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), "keep").unwrap();
        let ses = "ses_0192aaaa00007000800000000000cafe";
        for dir in ["x1/x2/x3", "y1", "z1", "e", "g", "v", "l", "mixed/empty"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::create_dir_all(root.join("g").join(ses)).unwrap();
        std::fs::write(root.join("g").join(ses).join("trace.jsonl"), "{}").unwrap();
        std::fs::create_dir_all(root.join("e").join(ses)).unwrap();
        std::fs::write(root.join("v/evr_0.json"), "{}").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("l/link")).unwrap();
        std::fs::write(root.join("mixed/file"), "").unwrap();

        assert_eq!(empty_records_dirs(&root), 6);
        let swept = sweep_empty_records_dirs(&root).unwrap();
        assert_eq!(
            swept,
            RecordsSweep {
                root: root.clone(),
                removed: 6,
                left: Vec::new()
            }
        );
        assert_eq!(
            tree(&root),
            [
                "e".to_string(),
                format!("e/{ses}"),
                "g".to_string(),
                format!("g/{ses}"),
                format!("g/{ses}/trace.jsonl"),
                "l".to_string(),
                "l/link".to_string(),
                "mixed".to_string(),
                "mixed/file".to_string(),
                "v".to_string(),
                "v/evr_0.json".to_string(),
            ]
        );
        assert!(outside.join("keep.txt").is_file());
        assert_eq!(empty_records_dirs(&root), 0);
        assert_eq!(sweep_empty_records_dirs(&root).unwrap().removed, 0);

        let missing = temp.path().join("missing");
        assert_eq!(empty_records_dirs(&missing), 0);
        assert_eq!(sweep_empty_records_dirs(&missing).unwrap().removed, 0);
    }

    /// A launch creating its records directory while a sibling discards its own in the same group
    /// and removes the emptied chain never fails, and the two leave nothing behind.
    #[test]
    fn records_dir_create_races_a_sibling_removing_the_chain() {
        let home = tempfile::tempdir().unwrap();
        crate::murmur_home::run_with_home(
            "records_dir::tests::records_dir_race_inner",
            home.path(),
        );
    }

    #[test]
    #[ignore = "run by records_dir_create_races_a_sibling_removing_the_chain"]
    #[allow(clippy::print_stdout)]
    fn records_dir_race_inner() {
        use std::sync::{Arc, Barrier};

        const ITERATIONS: usize = 300;
        if !crate::murmur_home::in_scratch_home() {
            return;
        }
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let project = home.join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let group = records_group(&project.join("w1/w2/w3/w4")).unwrap();
        let root = records_dir_root().unwrap();
        let barrier = Arc::new(Barrier::new(2));

        // Each iteration one thread is the remover, which creates its session first, and the
        // other the creator, whose `RecordsDir::create` starts as the remover removes its session
        // and climbs. The roles swap every iteration, and the creator writes a trace.
        let launch =
            |remover_on_even: bool, barrier: Arc<Barrier>, group: PathBuf, root: PathBuf| {
                let accessible = WorkdirRoot::open(&project).unwrap();
                move || {
                    for iteration in 0..ITERATIONS {
                        let remover = (iteration % 2 == 0) == remover_on_even;
                        barrier.wait();
                        let id = format!("ses_{}", uuid::Uuid::now_v7().simple());
                        let create = || {
                            let created = RecordsDir::create(&group, &id, &accessible)
                                .unwrap_or_else(|error| panic!("iteration {iteration}: {error}"));
                            assert!(created.path().is_dir(), "iteration {iteration}");
                            created
                        };
                        let created = if remover {
                            let created = create();
                            barrier.wait();
                            created
                        } else {
                            barrier.wait();
                            let created = create();
                            created
                                .root()
                                .write_file(
                                    "trace.jsonl",
                                    b"{}\n",
                                    crate::workdir_fs::DEFAULT_FILE_MODE,
                                )
                                .unwrap();
                            created
                        };
                        drop(created);
                        WorkdirRoot::open(&group)
                            .unwrap()
                            .remove_dir_all(&id)
                            .unwrap();
                        remove_empty_group_chain(&root, &group).unwrap();
                    }
                }
            };
        let a = std::thread::spawn(launch(true, barrier.clone(), group.clone(), root.clone()));
        let b = std::thread::spawn(launch(false, barrier, group.clone(), root.clone()));
        a.join().unwrap();
        b.join().unwrap();
        println!(
            "records_dir race: {ITERATIONS} iterations, {} creation walks repeated",
            CREATE_RETRIES.load(std::sync::atomic::Ordering::Relaxed)
        );
        assert!(root.is_dir());
        assert!(tree(&root).is_empty(), "{:?}", tree(&root));
    }
}
