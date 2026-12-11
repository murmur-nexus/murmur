//! The build cache store, `~/.murmur/build-cache/`: Cargo target folders an operator built on the
//! host and imported with `mur build-cache add`, and the private copy of one a session starts
//! with.
//!
//! ```text
//! ~/.murmur/build-cache/
//!   <sha256>/              keyed by the SHA-256 of the Cargo.lock the target was built from
//!     entry.json           EntryRecord
//!     target/              the imported target folder
//!   .partial-<random>/     an import in flight, or an entry being replaced; never read
//! ```
//!
//! Every directory is `0700`; every file `0700` when it is executable and `0600` otherwise. An
//! entry is assembled in a `.partial-*` folder and moved into place by one `rename`, so a reader
//! sees a whole entry or none.
//!
//! The store is written by `mur build-cache add` alone ([`add`]); nothing a capsule produced is
//! ever copied into it. Staging only reads it ([`seed_session`]): when the accessible work
//! folder's root holds a `Cargo.lock` whose bytes hash to an entry's key, the entry's `target/` is
//! copied — reflinked where the filesystem can — into the session's own home folder at
//! [`SEED_TARGET_REL`], and every command of the session gets [`CARGO_TARGET_DIR_ENV`] naming it.
//! Each session writes only its own copy, and the copy is removed when the session ends
//! ([`SeededTarget`]).

use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};

use crate::member_call::elapsed_ms;
use crate::murmur_home::PartialDir;
use crate::tree_copy::{CopyError, CopyOptions, Modes, Reflink, Unreadable};
use crate::workdir_fs::{EntryKind, WorkdirRoot};

/// The store's name under `~/.murmur`.
pub const BUILD_CACHE_DIR: &str = "build-cache";

/// An entry's record of what was imported.
pub const ENTRY_FILE: &str = "entry.json";

/// The folder of an entry holding the imported target folder.
pub const ENTRY_TARGET_DIR: &str = "target";

pub use crate::murmur_home::PARTIAL_PREFIX;

/// The file at a work folder's root whose bytes key the lookup.
pub const LOCKFILE_NAME: &str = "Cargo.lock";

/// The largest `Cargo.lock` the lookup reads; a larger one finds no entry.
pub const MAX_LOCKFILE_BYTES: u64 = 16 * 1024 * 1024;

/// Where in the session's home folder the seed is copied to.
pub const SEED_TARGET_REL: &str = ".cache/cargo-target";

/// The variable every command of a seeded session reads the seed's path from.
pub const CARGO_TARGET_DIR_ENV: &str = "CARGO_TARGET_DIR";

/// The files Cargo writes into every target folder it uses; `add` takes a source holding either.
pub const TARGET_MARKERS: [&str; 2] = ["CACHEDIR.TAG", ".rustc_info.json"];

/// The parent of the seed in the session's home folder.
pub(crate) const SEED_CACHE_DIR: &str = ".cache";

/// The seed's own name beneath [`SEED_CACHE_DIR`].
pub(crate) const SEED_TARGET_DIR: &str = "cargo-target";

/// The largest `.rustc_info.json` read for [`EntryRecord::rustc`].
const MAX_RUSTC_INFO_BYTES: u64 = 1024 * 1024;

/// The largest `entry.json` read.
const MAX_ENTRY_RECORD_BYTES: u64 = 1024 * 1024;

/// `~/.murmur/build-cache`, whether or not it exists. Creates nothing.
pub fn build_cache_store_root() -> Result<PathBuf, String> {
    Ok(crate::state_store::murmur_home_dir()?.join(BUILD_CACHE_DIR))
}

/// The key of a `Cargo.lock`: the lowercase hex SHA-256 of its bytes.
#[must_use]
pub fn lockfile_key(lockfile: &[u8]) -> String {
    murmur_artifact::sha256_hex(lockfile)
}

/// `entry.json`: where an entry was imported from and what it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryRecord {
    /// The SHA-256 of the `Cargo.lock` the entry is keyed by, its folder name.
    pub lockfile_sha256: String,
    /// When the entry was committed, RFC 3339 UTC.
    pub added_at: String,
    /// The target folder imported, as an absolute host path.
    pub source: String,
    /// Regular files under `target/`.
    pub files: u64,
    /// Bytes of regular-file content under `target/`.
    pub bytes: u64,
    /// The first line of the `rustc -vV` output Cargo recorded in the source's
    /// `.rustc_info.json`, or `None` when it recorded none.
    pub rustc: Option<String>,
    /// The folder holding the `Cargo.lock` the entry was added with, as an absolute host path;
    /// absent in an entry added before sources were recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The folders the target's dependency units were compiled from, sorted and distinct: each
    /// the parent of a dependency's package folder, as Cargo's dep-info files name it. Absent in
    /// an entry added before sources were recorded, which every check treats as unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency_sources: Option<Vec<String>>,
    /// How many of the target's compiled units belong to a package `Cargo.lock` lists from a
    /// registry or git source; absent with [`Self::dependency_sources`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency_units: Option<u64>,
}

/// Why `mur build-cache add` refused or failed. Nothing is left in the store on any of them.
#[derive(Debug, thiserror::Error)]
pub enum AddError {
    #[error("the lockfile {} does not exist", path.display())]
    LockfileMissing { path: PathBuf },
    #[error("the lockfile {} is not a regular file", path.display())]
    LockfileNotRegular { path: PathBuf },
    #[error("the target folder {} does not exist", path.display())]
    SourceMissing { path: PathBuf },
    #[error(
        "{} is not a Cargo target folder: it {reason}",
        path.display()
    )]
    SourceNotTarget { path: PathBuf, reason: String },
    #[error(
        "{} is inside {}, where every session's records and home folder live, so it is never \
         imported",
        path.display(),
        murmur_home.display()
    )]
    SourceInsideMurmurHome { path: PathBuf, murmur_home: PathBuf },
    #[error(
        "{} holds {bytes} bytes, more than the {max_bytes} bytes a capsule's work folder may \
         hold (capabilities.resources.workdir_max_bytes), so no session could be seeded with \
         it; pass --manifest <the capsule's murmur.yaml> or --workdir-max-bytes <BYTES> with \
         the value your capsules declare",
        path.display()
    )]
    SourceTooLarge {
        path: PathBuf,
        bytes: u64,
        max_bytes: u64,
    },
    /// A file of the source could not be read; an import is whole or nothing.
    #[error("cannot read {path}: {source}")]
    Unreadable {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

/// What [`add`] stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddedEntry {
    /// `<store_root>/<sha256>`.
    pub entry: PathBuf,
    pub record: EntryRecord,
    /// Files the import reflinked rather than copied.
    pub reflinked: u64,
    /// Where the lockfile's project reads its dependencies from.
    pub project_source: ProjectSource,
    /// Whether [`EntryRecord::dependency_sources`] are where the project reads from.
    pub fit: SourceFit,
}

/// Imports the Cargo target folder `source`, built from `lockfile`, as the store's entry for that
/// lockfile, replacing any entry it already has.
///
/// Refuses a `lockfile` that is missing or not a regular file, a `source` that is missing, is not
/// a directory, holds none of [`TARGET_MARKERS`], lies inside `murmur_home` or holds more than
/// `max_bytes` (a capsule's `capabilities.resources.workdir_max_bytes`), before anything is
/// written. The copy keeps every file's content and modification time, narrows modes to `0700`
/// and `0600`, follows no link inside `source` and fails on any file it cannot read.
///
/// The record names the folders the target's dependency units were compiled from, read from its
/// dep-info files, and [`AddedEntry::fit`] says whether the lockfile's project reads its
/// dependencies from there; a mismatch is stored all the same.
pub fn add(
    store_root: &Path,
    murmur_home: &Path,
    lockfile: &Path,
    source: &Path,
    max_bytes: u64,
) -> Result<AddedEntry, AddError> {
    let io = |path: &Path, source: std::io::Error| AddError::Io {
        path: path.display().to_string(),
        source,
    };
    let lockfile_bytes = match std::fs::metadata(lockfile) {
        Ok(metadata) if metadata.is_file() => {
            std::fs::read(lockfile).map_err(|e| io(lockfile, e))?
        }
        Ok(_) => {
            return Err(AddError::LockfileNotRegular {
                path: lockfile.to_path_buf(),
            })
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(AddError::LockfileMissing {
                path: lockfile.to_path_buf(),
            })
        }
        Err(error) => return Err(io(lockfile, error)),
    };
    let key = lockfile_key(&lockfile_bytes);

    let resolved = match std::fs::canonicalize(source) {
        Ok(resolved) => resolved,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(AddError::SourceMissing {
                path: source.to_path_buf(),
            })
        }
        Err(error) => return Err(io(source, error)),
    };
    let resolved_home = std::fs::canonicalize(murmur_home).unwrap_or(murmur_home.to_path_buf());
    if resolved.starts_with(&resolved_home) || source.starts_with(murmur_home) {
        return Err(AddError::SourceInsideMurmurHome {
            path: resolved,
            murmur_home: murmur_home.to_path_buf(),
        });
    }
    let metadata = std::fs::metadata(&resolved).map_err(|e| io(&resolved, e))?;
    if !metadata.is_dir() {
        return Err(AddError::SourceNotTarget {
            path: resolved,
            reason: "is not a directory".to_string(),
        });
    }
    let marked = TARGET_MARKERS.iter().any(|marker| {
        std::fs::symlink_metadata(resolved.join(marker)).is_ok_and(|meta| meta.is_file())
    });
    if !marked {
        return Err(AddError::SourceNotTarget {
            path: resolved,
            reason: "holds neither CACHEDIR.TAG nor .rustc_info.json, one of which Cargo writes \
                     into every target folder it uses"
                .to_string(),
        });
    }
    let bytes = crate::resources::directory_size_bytes(&resolved);
    if bytes > max_bytes {
        return Err(AddError::SourceTooLarge {
            path: resolved,
            bytes,
            max_bytes,
        });
    }
    let units = dependency_units(
        &host_dep_infos(&resolved),
        &String::from_utf8_lossy(&lockfile_bytes),
    );
    let folders = unit_folders(&units);
    let project_dir = std::fs::canonicalize(lockfile)
        .ok()
        .and_then(|lockfile| lockfile.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| lockfile.parent().unwrap_or(Path::new(".")).to_path_buf());
    let project_source = host_project_source(&project_dir);
    let fit = source_fit(Some(&folders), &project_source);

    crate::murmur_home::ensure_murmur_home_at(murmur_home)
        .map_err(|reason| io(murmur_home, std::io::Error::other(reason)))?;
    crate::murmur_home::hold_private_dir(store_root)
        .map_err(|reason| io(store_root, std::io::Error::other(reason)))?;

    let partial = PartialDir::create(store_root).map_err(|e| io(store_root, e))?;
    let target = partial.path().join(ENTRY_TARGET_DIR);
    crate::murmur_home::hold_private_dir(&target)
        .map_err(|reason| io(&target, std::io::Error::other(reason)))?;
    let held = |path: &Path| {
        WorkdirRoot::open(path).map_err(|error| io(path, std::io::Error::from(error)))
    };
    let copied = crate::tree_copy::copy_tree(
        &held(&resolved)?,
        &held(&target)?,
        &CopyOptions {
            max_bytes: u64::MAX,
            excluded: Vec::new(),
            skip_runtime_writes: false,
            unreadable: Unreadable::Fail,
            modes: Modes::Private,
            reflink: Reflink::Try,
        },
    )
    .map_err(|error| match error {
        CopyError::Unreadable { path, source } => AddError::Unreadable { path, source },
        CopyError::Io { path, source } => AddError::Io { path, source },
        CopyError::Ceiling { path, .. } => AddError::Io {
            path,
            source: std::io::Error::other("larger than any store entry can be"),
        },
    })?;

    let record = EntryRecord {
        lockfile_sha256: key.clone(),
        added_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        source: resolved.display().to_string(),
        files: copied.files,
        bytes: copied.bytes,
        rustc: rustc_of_target(&resolved),
        project: Some(project_dir.display().to_string()),
        dependency_units: Some(units.len() as u64),
        dependency_sources: Some(folders),
    };
    let record_path = partial.path().join(ENTRY_FILE);
    write_record(&record_path, &record).map_err(|e| io(&record_path, e))?;

    let entry = store_root.join(&key);
    commit(partial, store_root, &entry).map_err(|e| io(&entry, e))?;
    Ok(AddedEntry {
        entry,
        record,
        reflinked: copied.reflinked,
        project_source,
        fit,
    })
}

/// Moves the assembled `partial` to `entry`. An entry already there is first renamed to a
/// `.partial-*` name, then removed once the new one is in place, or put back if it is not.
fn commit(mut partial: PartialDir, store_root: &Path, entry: &Path) -> std::io::Result<()> {
    let replaced = match std::fs::symlink_metadata(entry) {
        Ok(_) => {
            let aside = crate::murmur_home::partial_name(store_root)?;
            std::fs::rename(entry, &aside)?;
            Some(aside)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if let Err(error) = std::fs::rename(partial.path(), entry) {
        if let Some(aside) = &replaced {
            let _ = std::fs::rename(aside, entry);
        }
        return Err(error);
    }
    partial.keep();
    if let Some(aside) = replaced {
        std::fs::remove_dir_all(&aside)?;
    }
    Ok(())
}

fn write_record(path: &Path, record: &EntryRecord) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(record).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(crate::murmur_home::PRIVATE_FILE_MODE)
        .open(path)?;
    file.write_all(&bytes)
}

/// The first line of the `rustc -vV` output Cargo recorded in `target/.rustc_info.json`, e.g.
/// `rustc 1.95.0 (59807616e 2026-04-14)`, or `None` when there is no such file or output.
pub fn rustc_of_target(target: &Path) -> Option<String> {
    let file = std::fs::File::open(target.join(".rustc_info.json")).ok()?;
    let mut text = String::new();
    file.take(MAX_RUSTC_INFO_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    let info: serde_json::Value = serde_json::from_str(&text).ok()?;
    let mut lines: Vec<String> = info
        .get("outputs")?
        .as_object()?
        .values()
        .filter_map(|output| output.get("stdout")?.as_str())
        .filter(|stdout| stdout.starts_with("rustc ") && stdout.contains("\nrelease: "))
        .filter_map(|stdout| stdout.lines().next().map(str::to_string))
        .collect();
    lines.sort();
    lines.into_iter().next()
}

/// One entry of the store as [`list`] found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedEntry {
    /// The entry's folder name, the lockfile SHA-256.
    pub key: String,
    pub entry: PathBuf,
    /// Its `entry.json`, or why it could not be read.
    pub record: Result<EntryRecord, String>,
}

/// Every entry in `store_root`, sorted by key; `[]` when the store does not exist. Folders being
/// assembled or replaced (`.partial-*`) are left out. Reads only.
pub fn list(store_root: &Path) -> std::io::Result<Vec<ListedEntry>> {
    let entries = match std::fs::read_dir(store_root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut listed = Vec::new();
    for dir_entry in entries {
        let dir_entry = dir_entry?;
        let key = dir_entry.file_name().to_string_lossy().into_owned();
        if key.starts_with('.')
            || !dir_entry
                .file_type()
                .is_ok_and(|file_type| file_type.is_dir())
        {
            continue;
        }
        let entry = dir_entry.path();
        let record = read_entry_record(&entry);
        listed.push(ListedEntry { key, entry, record });
    }
    listed.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(listed)
}

/// The `entry.json` of the entry folder `entry`.
pub fn read_entry_record(entry: &Path) -> Result<EntryRecord, String> {
    let path = entry.join(ENTRY_FILE);
    let file =
        std::fs::File::open(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut text = String::new();
    file.take(MAX_ENTRY_RECORD_BYTES)
        .read_to_string(&mut text)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))
}

/// Whether a session was given a seed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SeedOutcome {
    /// The entry was copied whole and `CARGO_TARGET_DIR` names the copy.
    Seeded,
    /// A matching entry could not be used (`W-RUN-014`); the session builds without it.
    Skipped,
}

/// `session_start.build_cache` when a store entry matched the work folder's `Cargo.lock`; the key
/// is `null` when none did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BuildCacheReport {
    pub outcome: SeedOutcome,
    /// Why a matching entry was not seeded; `None` when it was.
    pub reason: Option<String>,
    /// The SHA-256 of the work folder's `Cargo.lock`, the entry's key.
    pub lockfile_sha256: String,
    /// The entry folder, as a host path.
    pub entry: String,
    /// The seed, `<records_dir>/home/.cache/cargo-target`, and the value of `CARGO_TARGET_DIR`;
    /// `None` when nothing was seeded.
    pub target_dir: Option<String>,
    /// Regular files seeded, [`Self::reflinked`] plus [`Self::copied`]; `0` when skipped.
    pub files: u64,
    /// Bytes of regular-file content seeded; `0` when skipped.
    pub bytes: u64,
    /// Files whose extents the seed shares with the store.
    pub reflinked: u64,
    /// Files whose bytes were copied.
    pub copied: u64,
    /// From the start of the lookup to the end of the copy, or to the skip.
    pub duration_ms: u64,
    /// The entry's [`EntryRecord::rustc`], `None` when it names none or its record is unreadable.
    pub rustc: Option<String>,
}

/// A session's seed, removed when the value is dropped: at the end of `launch`, or with a staged
/// session that is never launched.
///
/// Held through its own descriptor of `home/.cache`, so the removal resolves nothing by path and
/// latches no refusal on the session: a seed a command replaced with a link is unlinked, and a
/// link inside it is unlinked, never followed.
pub struct SeededTarget {
    cache_root: WorkdirRoot,
    path: PathBuf,
}

impl std::fmt::Debug for SeededTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SeededTarget")
            .field("path", &self.path)
            .finish()
    }
}

impl SeededTarget {
    /// The seed's absolute path, the value of `CARGO_TARGET_DIR`.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Removes the seed now. Removing it again is a no-op.
    pub fn remove(&self) {
        let removed = match self.cache_root.entry_kind(SEED_TARGET_DIR) {
            Ok(None) => return,
            Ok(Some(EntryKind::Directory)) => self
                .cache_root
                .remove_dir_all(SEED_TARGET_DIR)
                .map_err(std::io::Error::from),
            Ok(Some(_)) => self
                .cache_root
                .dir_fd()
                .map_err(std::io::Error::from)
                .and_then(|dir| {
                    rustix::fs::unlinkat(&dir, SEED_TARGET_DIR, rustix::fs::AtFlags::empty())
                        .map_err(std::io::Error::from)
                }),
            Err(error) => Err(error.into()),
        };
        if let Err(error) = removed {
            crate::runtime_err!(
                "[capsule-runtime] warning: failed to remove the build cache seed {}: {error}",
                self.path.display()
            );
        }
    }
}

impl Drop for SeededTarget {
    fn drop(&mut self) {
        self.remove();
    }
}

/// What staging tells [`seed_session`] beyond the two roots.
#[derive(Debug, Clone)]
pub struct SeedLimits<'a> {
    /// The session's effective `capabilities.resources.workdir_max_bytes`.
    pub max_bytes: u64,
    /// The folders measured with the seed against `max_bytes`: the work folder and the session's
    /// `tmp/` and `home/`.
    pub measured: Vec<&'a Path>,
    /// Whether a file is offered to the filesystem as a reflink first.
    pub reflink: Reflink,
}

/// The seed staging made, or why it made none.
#[derive(Debug)]
pub struct SessionSeed {
    pub report: BuildCacheReport,
    /// The seed, `None` when [`BuildCacheReport::outcome`] is [`SeedOutcome::Skipped`].
    pub seeded: Option<SeededTarget>,
}

/// Looks up the store entry for the `Cargo.lock` at `workdir`'s root and copies its `target/`
/// into `session_home`'s [`SEED_TARGET_REL`].
///
/// `None` when nothing matches: no regular `Cargo.lock` at the root (a link is not followed), one
/// larger than [`MAX_LOCKFILE_BYTES`], or no entry for its key. Otherwise the copy is all or
/// nothing: any failure removes what was copied, and the report says why
/// ([`SeedOutcome::Skipped`]). Never fails the launch, and writes nothing in `workdir` or the
/// store.
///
/// Before the copy, an entry that would pass `limits.max_bytes` with what the measured folders
/// hold, or whose recorded dependency folders `workdir` does not read ([`SourceFit::Mismatch`]),
/// is skipped. After it, [`forget_target_paths`] drops the outputs of units that compiled in a
/// path inside the operator's target folder, and [`forget_local_units`] drops what Cargo knows of
/// the packages `Cargo.lock` lists without a registry or git source, and its copies of built
/// programs, so Cargo compiles the work folder's own crates from its sources. The report counts
/// what was copied.
pub fn seed_session(
    workdir: &WorkdirRoot,
    session_home_root: &WorkdirRoot,
    store_root: &Path,
    limits: &SeedLimits<'_>,
) -> Option<SessionSeed> {
    let lockfile = read_root_lockfile(workdir)?;
    let started = Instant::now();
    let key = lockfile_key(&lockfile);
    let entry = store_root.join(&key);
    std::fs::symlink_metadata(&entry).ok()?;

    let record = read_entry_record(&entry);
    let mut report = BuildCacheReport {
        outcome: SeedOutcome::Skipped,
        reason: None,
        lockfile_sha256: key,
        entry: entry.display().to_string(),
        target_dir: None,
        files: 0,
        bytes: 0,
        reflinked: 0,
        copied: 0,
        duration_ms: 0,
        rustc: record.as_ref().ok().and_then(|record| record.rustc.clone()),
    };
    let skipped = |mut report: BuildCacheReport, reason: String| {
        report.reason = Some(reason);
        report.duration_ms = elapsed_ms(started);
        Some(SessionSeed {
            report,
            seeded: None,
        })
    };
    let record = match record {
        Ok(record) => record,
        Err(reason) => return skipped(report, format!("its record cannot be read: {reason}")),
    };
    let used = limits.measured.iter().fold(0u64, |sum, dir| {
        sum.saturating_add(crate::resources::directory_size_bytes(dir))
    });
    if record.bytes.saturating_add(used) > limits.max_bytes {
        return skipped(
            report,
            format!(
                "its {} bytes and the {used} bytes the work folder and the session's tmp/ and \
                 home/ already hold pass capabilities.resources.workdir_max_bytes of {} bytes",
                record.bytes, limits.max_bytes
            ),
        );
    }
    if let Some(folders) = &record.dependency_sources {
        let project = workdir_project_source(workdir);
        if source_fit(Some(folders), &project) == SourceFit::Mismatch {
            return skipped(
                report,
                format!(
                    "{}, so Cargo would reuse none of its units",
                    source_mismatch(folders, "this work folder", &project)
                ),
            );
        }
    }
    let source_path = entry.join(ENTRY_TARGET_DIR);
    let source = match WorkdirRoot::open(&source_path) {
        Ok(source) => source,
        Err(error) => {
            return skipped(
                report,
                format!("cannot open {}: {error}", source_path.display()),
            )
        }
    };

    let seeded = match make_seed_folder(session_home_root) {
        Ok(seeded) => seeded,
        Err(reason) => return skipped(report, reason),
    };
    let destination = match seeded.cache_root.open_beneath(SEED_TARGET_DIR) {
        Ok(Some(destination)) => destination,
        Ok(None) => {
            drop(seeded);
            return skipped(
                report,
                "the seed folder vanished as it was created".to_string(),
            );
        }
        Err(error) => {
            drop(seeded);
            return skipped(report, format!("cannot open the seed folder: {error}"));
        }
    };
    let copied = crate::tree_copy::copy_tree(
        &source,
        &destination,
        &CopyOptions {
            max_bytes: limits.max_bytes.saturating_sub(used),
            excluded: Vec::new(),
            skip_runtime_writes: false,
            unreadable: Unreadable::Fail,
            modes: Modes::Keep,
            reflink: limits.reflink,
        },
    );
    match copied {
        Ok(copied) => {
            forget_target_paths(&destination, &record.source);
            forget_local_units(&destination, &String::from_utf8_lossy(&lockfile));
            report.outcome = SeedOutcome::Seeded;
            report.target_dir = Some(seeded.path.display().to_string());
            report.files = copied.files;
            report.bytes = copied.bytes;
            report.reflinked = copied.reflinked;
            report.copied = copied.copied;
            report.duration_ms = elapsed_ms(started);
            Some(SessionSeed {
                report,
                seeded: Some(seeded),
            })
        }
        Err(error) => {
            drop(seeded);
            // `home/.cache` was created for the seed alone: the home folder is new at staging.
            let _ = session_home_root.remove_dir_all(SEED_CACHE_DIR);
            let reason = match error {
                CopyError::Ceiling { max_bytes, path } => format!(
                    "the copy passes capabilities.resources.workdir_max_bytes of {} bytes at \
                     {path}, with {used} bytes already in the work folder and the session's \
                     tmp/ and home/",
                    max_bytes.saturating_add(used)
                ),
                CopyError::Unreadable { path, source } => format!("cannot read {path}: {source}"),
                CopyError::Io { path, source } => format!("copying into {path} failed: {source}"),
            };
            skipped(report, reason)
        }
    }
}

/// Creates `home/.cache/cargo-target` and holds `home/.cache` for the seed's removal.
fn make_seed_folder(session_home_root: &WorkdirRoot) -> Result<SeededTarget, String> {
    let mode = crate::murmur_home::MURMUR_HOME_DIR_MODE;
    session_home_root
        .create_dir_all(SEED_CACHE_DIR, mode)
        .map_err(|error| format!("cannot create the seed folder: {error}"))?;
    // A root of its own rather than one beneath the home root, so nothing it meets at removal
    // latches a refusal on the session. The home folder was created by this staging and no
    // command has run, so the path names the folder just created.
    let session_cache_root = WorkdirRoot::open(&session_home_root.host_path(SEED_CACHE_DIR))
        .map_err(|error| format!("cannot open the seed folder: {error}"))?;
    let seeded = SeededTarget {
        path: session_cache_root.host_path(SEED_TARGET_DIR),
        cache_root: session_cache_root.clone(),
    };
    session_cache_root
        .create_dir_all(SEED_TARGET_DIR, mode)
        .map_err(|error| format!("cannot create the seed folder: {error}"))?;
    Ok(seeded)
}

/// The bytes of the regular file `Cargo.lock` at `workdir`'s root, opened with no link followed,
/// or `None` when there is none, it is a link or something else, it is larger than
/// [`MAX_LOCKFILE_BYTES`], or it cannot be read. Through the root's own descriptor, so nothing
/// here latches a refusal on the session.
fn read_root_lockfile(workdir: &WorkdirRoot) -> Option<Vec<u8>> {
    let dir = workdir.dir_fd().ok()?;
    let fd = rustix::fs::openat(
        &dir,
        LOCKFILE_NAME,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let file = std::fs::File::from(fd);
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_LOCKFILE_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_LOCKFILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_LOCKFILE_BYTES).then_some(bytes)
}

// ── What a seed was built from, and what a work folder reads ─────────────────────────────────

/// The largest dep-info file read; a larger one is left out of the reading.
const MAX_DEP_INFO_BYTES: u64 = 4 * 1024 * 1024;

/// The largest Cargo configuration file read; a larger one makes the project's source unknown.
const MAX_CARGO_CONFIG_BYTES: u64 = 1024 * 1024;

/// The deepest directory a dep-info walk descends into below the target folder.
const MAX_DEP_INFO_DEPTH: usize = 12;

/// Cargo's configuration files in a `.cargo` folder; when both exist Cargo reads `config`.
const CARGO_CONFIG_FILES: [&str; 2] = ["config", "config.toml"];

/// The variables Cargo sets, while compiling a unit, to a path inside the target folder that the
/// unit's program uses when it runs: `env!("CARGO_BIN_EXE_<name>")` in an integration test, and
/// `env!("CARGO_TARGET_TMPDIR")`.
const TARGET_PATH_ENV_PREFIXES: [&str; 2] = ["CARGO_BIN_EXE_", "CARGO_TARGET_TMPDIR"];

/// The replacement chain a project's `[source]` tables are followed along before the source is
/// called unknown.
const MAX_REPLACEMENT_DEPTH: usize = 8;

/// Where a project's dependencies are read from, as its Cargo configuration names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectSource {
    /// `[source.crates-io] replace-with` names a `directory` source at this absolute path.
    Directory(String),
    /// No replacement: Cargo's registry, extracted under its home's `registry/src/` (and git
    /// packages under `git/checkouts/`).
    Registry,
    /// A form this check does not read, or a file it could not read; never refuses or warns.
    Unknown(String),
}

impl std::fmt::Display for ProjectSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Directory(path) => write!(f, "{path}"),
            Self::Registry => write!(f, "Cargo's registry (<CARGO_HOME>/registry/src)"),
            Self::Unknown(reason) => write!(f, "an unknown source ({reason})"),
        }
    }
}

/// Whether a seed's dependency folders are where a project reads its dependencies from: the one
/// decision `mur build-cache add`, `mur build-cache check` and staging share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceFit {
    /// At least one of the seed's folders is the project's: its units there can be reused.
    Fit,
    /// None is: Cargo compiles every dependency again and reuses no unit of the seed.
    Mismatch,
    /// The seed's folders or the project's source are not known; treated as [`Self::Fit`]
    /// everywhere, so a seed is never left out on a guess.
    Unknown(String),
}

/// Whether one seed `folder` fits `project`. A folder under a Cargo home's `registry/src/` or
/// `git/checkouts/` fits a project reading Cargo's registry; any other folder fits only a
/// `directory` source at the same path.
#[must_use]
pub fn folder_fit(folder: &str, project: &ProjectSource) -> SourceFit {
    match project {
        ProjectSource::Unknown(reason) => SourceFit::Unknown(reason.clone()),
        ProjectSource::Registry if is_registry_folder(folder) => SourceFit::Fit,
        ProjectSource::Directory(directory)
            if !is_registry_folder(folder) && normalize(folder) == normalize(directory) =>
        {
            SourceFit::Fit
        }
        ProjectSource::Registry | ProjectSource::Directory(_) => SourceFit::Mismatch,
    }
}

/// Whether a seed built from `folders` fits `project`: [`SourceFit::Mismatch`] only when every
/// folder mismatches. `None` (an entry added before sources were recorded) is unknown; a seed
/// with no dependency unit fits.
#[must_use]
pub fn source_fit(folders: Option<&[String]>, project: &ProjectSource) -> SourceFit {
    let Some(folders) = folders else {
        return SourceFit::Unknown(
            "the entry predates source recording; run mur build-cache add again".to_string(),
        );
    };
    if let ProjectSource::Unknown(reason) = project {
        return SourceFit::Unknown(reason.clone());
    }
    if folders.is_empty()
        || folders
            .iter()
            .any(|folder| folder_fit(folder, project) == SourceFit::Fit)
    {
        SourceFit::Fit
    } else {
        SourceFit::Mismatch
    }
}

/// `<the seed's folders> … <subject> reads its dependencies from <project>`, the clause every
/// mismatch message is built on.
#[must_use]
pub fn source_mismatch(folders: &[String], subject: &str, project: &ProjectSource) -> String {
    format!(
        "it was built from dependency sources in {} but {subject} reads its dependencies from {project}",
        folders.join(", ")
    )
}

/// Whether `folder` lies under a Cargo home's registry or git checkouts: a `registry/src/<index>`
/// or `git/checkouts/<repository>` run of components.
fn is_registry_folder(folder: &str) -> bool {
    let parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    parts.windows(3).any(|run| {
        (run[0] == "registry" && run[1] == "src") || (run[0] == "git" && run[1] == "checkouts")
    })
}

/// `path` with `.` and `..` components resolved by name and no trailing `/`. Cargo compares the
/// paths it was given as written, never through links, so neither does this.
fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    let joined = parts.join("/");
    if path.starts_with('/') {
        format!("/{joined}")
    } else {
        joined
    }
}

/// One dep-info (`*.d`) file Cargo had rustc write: the outputs of its rules, the sources they
/// depend on, in order and distinct, and its `# env-dep:` lines.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct DepInfo {
    outputs: Vec<String>,
    sources: Vec<String>,
    env: Vec<(String, String)>,
}

/// Parses the Makefile rules of a dep-info file: `<output>…: <source>…`, a `\ ` escaping a space
/// and a trailing `\` continuing the line. A rule with no source (`<source>:`) only declares a
/// source and adds nothing.
fn parse_dep_info(text: &str) -> DepInfo {
    let mut info = DepInfo::default();
    let mut logical = String::new();
    let mut lines = Vec::new();
    for line in text.lines() {
        let trailing = line.len() - line.trim_end_matches('\\').len();
        if trailing % 2 == 1 {
            logical.push_str(&line[..line.len() - 1]);
            logical.push(' ');
        } else {
            logical.push_str(line);
            lines.push(std::mem::take(&mut logical));
        }
    }
    if !logical.is_empty() {
        lines.push(logical);
    }
    for line in lines {
        if let Some(env) = line.trim_start().strip_prefix("# env-dep:") {
            if let Some((key, value)) = env.split_once('=') {
                info.env.push((key.to_string(), value.to_string()));
            }
            continue;
        }
        if line.trim_start().starts_with('#') {
            continue;
        }
        let mut words = Vec::new();
        let mut word = String::new();
        let mut targets_end = None;
        let mut chars = line.chars().peekable();
        while let Some(character) = chars.next() {
            match character {
                '\\' if chars.peek() == Some(&' ') => {
                    word.push(' ');
                    chars.next();
                }
                ' ' | '\t' => {
                    if !word.is_empty() {
                        words.push(std::mem::take(&mut word));
                    }
                }
                ':' if targets_end.is_none()
                    && matches!(chars.peek(), None | Some(' ') | Some('\t')) =>
                {
                    if !word.is_empty() {
                        words.push(std::mem::take(&mut word));
                    }
                    targets_end = Some(words.len());
                }
                character => word.push(character),
            }
        }
        if !word.is_empty() {
            words.push(word);
        }
        let Some(targets_end) = targets_end else {
            continue;
        };
        let (targets, sources) = words.split_at(targets_end);
        if sources.is_empty() {
            continue;
        }
        for target in targets {
            if !info.outputs.contains(target) {
                info.outputs.push(target.clone());
            }
        }
        for source in sources {
            if !info.sources.contains(source) {
                info.sources.push(source.clone());
            }
        }
    }
    info
}

/// The target folder a dep-info file at `rel` (relative to the folder walked) was written into,
/// as the file itself names it: the part of an output path before `/<rel>`, or before `rel`
/// without its `.d`. `None` when no output ends that way.
fn written_target_root(info: &DepInfo, rel: &str) -> Option<String> {
    let suffixes = [Some(rel), rel.strip_suffix(".d")];
    info.outputs.iter().find_map(|output| {
        suffixes.iter().flatten().find_map(|suffix| {
            output
                .strip_suffix(suffix)
                .and_then(|root| root.strip_suffix('/'))
                .filter(|root| !root.is_empty())
                .map(str::to_string)
        })
    })
}

/// A compiled unit of a seed that belongs to a package `Cargo.lock` lists from a registry or git
/// source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyUnit {
    /// The dep-info file's stem, `<crate>-<hash>`.
    pub unit: String,
    /// The parent of the package folder its crate root lies in.
    pub folder: String,
}

/// What `Cargo.lock` says of the packages a crate name can belong to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockedOrigin {
    /// Every package of that name has a `registry+`, `sparse+` or `git+` source.
    Remote,
    /// A workspace member or path dependency, or both kinds share the name.
    Local,
}

/// The crate names (`-` written as `_`) of every package in `lock`, with where they come from.
fn locked_origins(lock: &str) -> std::collections::BTreeMap<String, LockedOrigin> {
    let mut origins = std::collections::BTreeMap::new();
    let mut record = |name: Option<String>, remote: bool| {
        if let Some(name) = name {
            let origin = if remote {
                LockedOrigin::Remote
            } else {
                LockedOrigin::Local
            };
            origins
                .entry(name.replace('-', "_"))
                .and_modify(|seen: &mut LockedOrigin| {
                    if *seen != origin {
                        *seen = LockedOrigin::Local;
                    }
                })
                .or_insert(origin);
        }
    };
    let mut name = None;
    let mut remote = false;
    for line in lock.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            record(name.take(), remote);
            remote = false;
            continue;
        }
        let quoted = |key: &str| {
            line.strip_prefix(key)
                .map(str::trim_start)
                .and_then(|rest| rest.strip_prefix('='))
                .map(|value| value.trim().trim_matches('"').to_string())
        };
        if let Some(value) = quoted("name") {
            name = Some(value);
        } else if let Some(value) = quoted("source") {
            remote = ["registry+", "sparse+", "git+"]
                .iter()
                .any(|prefix| value.starts_with(prefix));
        }
    }
    record(name, remote);
    origins
}

/// The dependency units among `dep_infos` (each a path relative to the target folder and its
/// text), for the packages `lock` lists. A unit is named by its dep-info file's stem,
/// `<crate>-<hash>`; build scripts, stems without a hash, crates `lock` does not list from a
/// registry or git source, and units whose crate root cannot be told are left out.
fn dependency_units(dep_infos: &[(String, String)], lock: &str) -> Vec<DependencyUnit> {
    let origins = locked_origins(lock);
    let mut units: Vec<DependencyUnit> = Vec::new();
    for (rel, text) in dep_infos {
        let Some(stem) = Path::new(rel)
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".d"))
        else {
            continue;
        };
        let Some((crate_name, hash)) = stem.rsplit_once('-') else {
            continue;
        };
        if hash.is_empty()
            || !hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            || crate_name.starts_with("build_script_")
            || origins.get(crate_name) != Some(&LockedOrigin::Remote)
            || units.iter().any(|unit| unit.unit == stem)
        {
            continue;
        }
        let info = parse_dep_info(text);
        let root = written_target_root(&info, rel);
        let crate_root = info.sources.iter().find(|source| {
            source.starts_with('/')
                && !source.contains("/lib/rustlib/")
                && root
                    .as_ref()
                    .is_none_or(|root| !source.starts_with(&format!("{root}/")))
        });
        let Some(folder) = crate_root.and_then(|source| package_folder(source)) else {
            continue;
        };
        units.push(DependencyUnit {
            unit: stem.to_string(),
            folder,
        });
    }
    units.sort_by(|a, b| a.unit.cmp(&b.unit));
    units
}

/// The folder holding the package a crate root at `source` belongs to: the parent of its nearest
/// ancestor holding a `Cargo.toml` on this host, or of the folder above its last `src`.
fn package_folder(source: &str) -> Option<String> {
    let source = Path::new(source);
    let package = source
        .ancestors()
        .skip(1)
        .find(|ancestor| {
            std::fs::symlink_metadata(ancestor.join("Cargo.toml")).is_ok_and(|meta| meta.is_file())
        })
        .or_else(|| {
            source
                .ancestors()
                .find(|ancestor| ancestor.file_name().is_some_and(|name| name == "src"))
                .and_then(Path::parent)
        })?;
    package
        .parent()
        .map(|folder| normalize(&folder.display().to_string()))
}

/// The distinct, sorted folders `units` were compiled from.
fn unit_folders(units: &[DependencyUnit]) -> Vec<String> {
    let mut folders: Vec<String> = units.iter().map(|unit| unit.folder.clone()).collect();
    folders.sort();
    folders.dedup();
    folders
}

/// Every dep-info file under the host folder `target`, as its path relative to `target` and its
/// text. Follows no link, descends at most [`MAX_DEP_INFO_DEPTH`] folders and leaves out a file
/// larger than [`MAX_DEP_INFO_BYTES`] or one it cannot read.
fn host_dep_infos(target: &Path) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut stack = vec![(PathBuf::new(), 0usize)];
    while let Some((rel, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(target.join(&rel)) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let child = rel.join(entry.file_name());
            if file_type.is_dir() && depth < MAX_DEP_INFO_DEPTH {
                stack.push((child, depth + 1));
            } else if file_type.is_file() && child.extension().is_some_and(|ext| ext == "d") {
                let Ok(file) = std::fs::File::open(target.join(&child)) else {
                    continue;
                };
                let mut text = String::new();
                let read = file.take(MAX_DEP_INFO_BYTES + 1).read_to_string(&mut text);
                if read.is_ok() && text.len() as u64 <= MAX_DEP_INFO_BYTES {
                    found.push((child.display().to_string(), text));
                }
            }
        }
    }
    found.sort();
    found
}

/// Every dep-info file under the root `seed`, as for [`host_dep_infos`], through the root's own
/// descriptor: no link is followed, and a link met is left out.
fn seed_dep_infos(seed: &WorkdirRoot) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut stack = vec![(String::new(), 0usize)];
    while let Some((rel, depth)) = stack.pop() {
        let Ok(Some(entries)) = seed.list_dir(&rel) else {
            continue;
        };
        for (name, kind) in entries {
            let child = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            match kind {
                EntryKind::Directory if depth < MAX_DEP_INFO_DEPTH => {
                    stack.push((child, depth + 1));
                }
                EntryKind::File if name.ends_with(".d") => {
                    if let Ok(Some(bytes)) = seed.read_file(&child, MAX_DEP_INFO_BYTES) {
                        found.push((child, String::from_utf8_lossy(&bytes).into_owned()));
                    }
                }
                _ => {}
            }
        }
    }
    found.sort();
    found
}

/// Removes from the fresh seed `seed` the outputs of every unit that compiled in a path inside
/// the target folder it was built in (`source`, or the folder its dep-info file names), through
/// [`TARGET_PATH_ENV_PREFIXES`]. Cargo finds such a unit Fresh in the copy, and its program, run
/// in the session, starts or writes beneath the operator's folder, which the capsule was never
/// lent. With its output gone Cargo compiles that unit again against the seed's own path; every
/// other unit stays.
fn forget_target_paths(seed: &WorkdirRoot, source: &str) {
    for (rel, text) in seed_dep_infos(seed) {
        let info = parse_dep_info(&text);
        let roots: Vec<String> = written_target_root(&info, &rel)
            .into_iter()
            .chain(std::iter::once(source.to_string()))
            .collect();
        let inside = |value: &str| {
            roots
                .iter()
                .any(|root| value == root || value.starts_with(&format!("{root}/")))
        };
        let baked = info.env.iter().any(|(key, value)| {
            TARGET_PATH_ENV_PREFIXES
                .iter()
                .any(|prefix| key.starts_with(prefix))
                && inside(value)
        });
        if !baked {
            continue;
        }
        for output in &info.outputs {
            let within = roots.iter().find_map(|root| {
                output
                    .strip_prefix(root.as_str())
                    .and_then(|rest| rest.strip_prefix('/'))
            });
            if let Some(within) = within.filter(|within| !within.ends_with(".d")) {
                if matches!(seed.entry_kind(within), Ok(Some(EntryKind::File))) {
                    let _ = seed.remove_file(within);
                }
            }
        }
    }
}

/// The regular file Cargo keeps in every profile folder (`debug/`, `<triple>/release/`, …) it
/// builds into.
const PROFILE_MARKER: &str = ".cargo-lock";

/// The folders of a profile folder holding the copies of built programs Cargo makes at its top.
const UPLIFT_FOLDERS: [&str; 2] = ["", "examples"];

/// Whether `name` is a unit hash as Cargo writes it in a folder name: hexadecimal digits only.
fn is_unit_hash(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The profile folders of `seed`: its folders at depth 1 or 2 holding the regular file
/// [`PROFILE_MARKER`]. A link is neither followed nor taken for one.
fn seed_profile_folders(seed: &WorkdirRoot) -> Vec<String> {
    let folders_of = |rel: &str| -> Vec<String> {
        let Ok(Some(entries)) = seed.list_dir(rel) else {
            return Vec::new();
        };
        entries
            .into_iter()
            .filter(|(_, kind)| *kind == EntryKind::Directory)
            .map(|(name, _)| {
                if rel.is_empty() {
                    name
                } else {
                    format!("{rel}/{name}")
                }
            })
            .collect()
    };
    let is_profile = |rel: &str| {
        matches!(
            seed.entry_kind(format!("{rel}/{PROFILE_MARKER}")),
            Ok(Some(EntryKind::File))
        )
    };
    let mut profiles = Vec::new();
    for top in folders_of("") {
        if is_profile(&top) {
            profiles.push(top);
            continue;
        }
        profiles.extend(folders_of(&top).into_iter().filter(|rel| is_profile(rel)));
    }
    profiles
}

/// Removes the entry at `rel` of `seed`, of the `kind` it was listed as: a folder with all it
/// holds, a file or a link by itself, the link never followed. A failure is ignored.
fn remove_seed_entry(seed: &WorkdirRoot, rel: &str, kind: EntryKind) {
    let _ = match kind {
        EntryKind::Directory => seed.remove_dir_all(rel),
        EntryKind::File | EntryKind::Symlink | EntryKind::Other => seed.unlink(rel),
    };
}

/// Removes from the fresh seed `seed` what would let Cargo reuse a unit of a package `lock` does
/// not list solely from a registry or git source ([`LockedOrigin::Remote`]), or run a program
/// built in another checkout:
///
/// | In each profile folder `P` ([`seed_profile_folders`]) | Removed |
/// |---|---|
/// | `P/.fingerprint/<pkg>-<hash>/` (Cargo before 1.100) | unless `<pkg>` is `Remote` |
/// | `P/build/<pkg>/<hash>/fingerprint/` (Cargo 1.100 and later) | unless `<pkg>` is `Remote` |
/// | every `*.d` directly in `P` or `P/examples/` | always, with the regular files it names as outputs directly in those folders |
///
/// Cargo judges a workspace member or path dependency by file times and keys its unit by the
/// path relative to the workspace root, so another checkout's fingerprint makes a work folder
/// whose sources are older than the build find its own crates Fresh. Without the fingerprint
/// Cargo compiles the unit from the work folder. Fingerprint files cannot tell the two kinds
/// apart, since Cargo fingerprints registry units by modification time as well; `Cargo.lock`
/// can. Unit outputs, `incremental/` and the dep-info files inside unit folders stay. A link
/// where the walk would look inside is unlinked when what it stands for is removed, and a
/// `.fingerprint` or `build` that is a link is unlinked whole; none is followed. A failed removal
/// is ignored.
fn forget_local_units(seed: &WorkdirRoot, lock: &str) {
    let origins = locked_origins(lock);
    let kept =
        |package: &str| origins.get(&package.replace('-', "_")) == Some(&LockedOrigin::Remote);
    let list = |rel: &str| match seed.list_dir(rel) {
        Ok(Some(entries)) => entries,
        _ => Vec::new(),
    };
    for profile in seed_profile_folders(seed) {
        for (name, kind) in list(&profile) {
            let rel = format!("{profile}/{name}");
            match (name.as_str(), kind) {
                (".fingerprint" | "build", EntryKind::Symlink) => {
                    remove_seed_entry(seed, &rel, kind);
                }
                (".fingerprint", EntryKind::Directory) => {
                    for (unit, kind) in list(&rel) {
                        let Some((package, hash)) = unit.rsplit_once('-') else {
                            continue;
                        };
                        if is_unit_hash(hash) && !kept(package) {
                            remove_seed_entry(seed, &format!("{rel}/{unit}"), kind);
                        }
                    }
                }
                ("build", EntryKind::Directory) => {
                    for (package, kind) in list(&rel) {
                        if kept(&package) {
                            continue;
                        }
                        let package_rel = format!("{rel}/{package}");
                        if kind == EntryKind::Symlink {
                            remove_seed_entry(seed, &package_rel, kind);
                            continue;
                        }
                        if kind != EntryKind::Directory {
                            continue;
                        }
                        for (hash, kind) in list(&package_rel) {
                            if !is_unit_hash(&hash) {
                                continue;
                            }
                            let unit_rel = format!("{package_rel}/{hash}");
                            if kind == EntryKind::Symlink {
                                remove_seed_entry(seed, &unit_rel, kind);
                                continue;
                            }
                            if kind != EntryKind::Directory {
                                continue;
                            }
                            let fingerprint = format!("{unit_rel}/fingerprint");
                            if let Ok(Some(kind)) = seed.entry_kind(&fingerprint) {
                                remove_seed_entry(seed, &fingerprint, kind);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        forget_uplifted(seed, &profile);
    }
}

/// Removes every dep-info file directly in the profile folder `profile` of `seed` or in its
/// `examples/`, with each regular file it names as an output that lies directly in one of those
/// two folders: Cargo's copies of the programs it built, which name the checkout they were built
/// in. A dep-info file larger than [`MAX_DEP_INFO_BYTES`] or unreadable is removed alone.
fn forget_uplifted(seed: &WorkdirRoot, profile: &str) {
    let folders: Vec<String> = UPLIFT_FOLDERS
        .iter()
        .map(|folder| {
            if folder.is_empty() {
                profile.to_string()
            } else {
                format!("{profile}/{folder}")
            }
        })
        .collect();
    for folder in &folders {
        let Ok(Some(entries)) = seed.list_dir(folder) else {
            continue;
        };
        for (name, kind) in entries {
            if kind != EntryKind::File || !name.ends_with(".d") {
                continue;
            }
            let rel = format!("{folder}/{name}");
            if let Ok(Some(bytes)) = seed.read_file(&rel, MAX_DEP_INFO_BYTES) {
                let info = parse_dep_info(&String::from_utf8_lossy(&bytes));
                if let Some(root) = written_target_root(&info, &rel) {
                    for output in &info.outputs {
                        let Some(within) = output
                            .strip_prefix(root.as_str())
                            .and_then(|rest| rest.strip_prefix('/'))
                        else {
                            continue;
                        };
                        let uplifted = within.rsplit_once('/').is_some_and(|(parent, file)| {
                            !file.is_empty() && folders.iter().any(|folder| folder == parent)
                        });
                        if uplifted && matches!(seed.entry_kind(within), Ok(Some(EntryKind::File)))
                        {
                            let _ = seed.remove_file(within);
                        }
                    }
                }
            }
            let _ = seed.remove_file(&rel);
        }
    }
}

/// One `[source.<name>]` table, as far as this check reads it.
#[derive(Debug, Default, Clone)]
struct SourceTable {
    replace_with: Option<String>,
    /// The `directory` value and the folder holding the `.cargo` it was written in.
    directory: Option<(String, PathBuf)>,
    /// The kind of a non-directory source (`registry`, `local-registry`, `git`), if one is set.
    other_kind: Option<String>,
}

/// Cargo's `[source]` settings merged from every configuration file read, a deeper file's keys
/// replacing an ancestor's.
#[derive(Debug, Default)]
struct CargoSources {
    tables: std::collections::BTreeMap<String, SourceTable>,
    /// Why the settings cannot be told, when a file holds a form this reader does not take.
    unknown: Option<String>,
}

/// A TOML basic or literal string at the start of `value`, with nothing but a comment after it;
/// `None` for anything else.
fn toml_string(value: &str) -> Option<String> {
    let value = value.trim();
    let quote = value.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let body = &value[1..];
    let mut out = String::new();
    let mut chars = body.char_indices();
    while let Some((at, character)) = chars.next() {
        if character == quote {
            let rest = body[at + 1..].trim();
            return (rest.is_empty() || rest.starts_with('#')).then_some(out);
        }
        if character == '\\' && quote == '"' {
            match chars.next()?.1 {
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                _ => return None,
            }
        } else {
            out.push(character);
        }
    }
    None
}

/// The dotted parts of a table header or key, each bare or quoted.
fn dotted_parts(text: &str) -> Option<Vec<String>> {
    text.split('.')
        .map(|part| {
            let part = part.trim();
            if part.starts_with('"') || part.starts_with('\'') {
                toml_string(part)
            } else if !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                Some(part.to_string())
            } else {
                None
            }
        })
        .collect()
}

/// Reads the `[source.<name>]` tables of one Cargo configuration file written in `cargo_parent`
/// (the folder holding its `.cargo`) into `sources`. Takes `replace-with` and `directory` string
/// keys under a `[source.<name>]` header; a `registry`, `local-registry` or `git` key marks the
/// table as another kind. Any other way of writing a source table — an inline table, dotted
/// `source.` keys, a multi-line string — makes the result unknown.
fn read_cargo_sources(text: &str, cargo_parent: &Path, file: &str, sources: &mut CargoSources) {
    enum Section {
        None,
        Source(String),
        Other,
    }
    let mut section = Section::None;
    let unknown = |sources: &mut CargoSources, why: String| {
        sources.unknown.get_or_insert(format!("{file}: {why}"));
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with("[[") {
            section = Section::Other;
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            let Some((header, rest)) = header.split_once(']') else {
                unknown(sources, format!("cannot read the header {line}"));
                continue;
            };
            let rest = rest.trim();
            if !rest.is_empty() && !rest.starts_with('#') {
                unknown(sources, format!("cannot read the header {line}"));
                continue;
            }
            section = match dotted_parts(header).as_deref() {
                Some([first, name]) if first == "source" => Section::Source(name.clone()),
                Some([first, ..]) if first == "source" => {
                    unknown(sources, format!("the table [{header}] is not read"));
                    Section::Other
                }
                Some(_) => Section::Other,
                None if header.trim_start().starts_with("source") => {
                    unknown(sources, format!("cannot read the header {line}"));
                    Section::Other
                }
                None => Section::Other,
            };
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            if !matches!(section, Section::Other) {
                unknown(sources, format!("cannot read the line {line}"));
            }
            continue;
        };
        let key = key.trim();
        match &section {
            Section::Other => {}
            Section::None => {
                if key == "source" || key.starts_with("source.") {
                    unknown(sources, format!("the key {key} is not read"));
                }
            }
            Section::Source(name) => {
                let table = sources.tables.entry(name.clone()).or_default();
                match key {
                    "replace-with" | "directory" => {
                        let Some(value) = toml_string(value) else {
                            unknown(sources, format!("the value of {key} in [source.{name}]"));
                            continue;
                        };
                        if key == "replace-with" {
                            table.replace_with = Some(value);
                        } else {
                            table.directory = Some((value, cargo_parent.to_path_buf()));
                        }
                    }
                    "registry" | "local-registry" | "git" => {
                        table.other_kind = Some(key.to_string());
                    }
                    "branch" | "tag" | "rev" | "protocol" => {}
                    _ => unknown(sources, format!("the key {key} in [source.{name}]")),
                }
            }
        }
    }
}

/// Where the merged `sources` send crates-io: along `replace-with` to a `directory` source, or
/// Cargo's registry when nothing replaces it.
fn resolve_project_source(sources: &CargoSources) -> ProjectSource {
    if let Some(reason) = &sources.unknown {
        return ProjectSource::Unknown(reason.clone());
    }
    let mut name = "crates-io".to_string();
    for _ in 0..MAX_REPLACEMENT_DEPTH {
        let Some(table) = sources.tables.get(&name) else {
            return if name == "crates-io" {
                ProjectSource::Registry
            } else {
                ProjectSource::Unknown(format!(
                    "replace-with names the source {name}, which no configuration file defines"
                ))
            };
        };
        if let Some(kind) = &table.other_kind {
            return ProjectSource::Unknown(format!(
                "the source {name} is a {kind} source, which this check does not read"
            ));
        }
        if let Some(next) = &table.replace_with {
            if table.directory.is_some() {
                return ProjectSource::Unknown(format!(
                    "the source {name} sets both replace-with and directory"
                ));
            }
            name = next.clone();
            continue;
        }
        if let Some((directory, cargo_parent)) = &table.directory {
            let path = if directory.starts_with('/') {
                directory.clone()
            } else {
                cargo_parent.join(directory).display().to_string()
            };
            return ProjectSource::Directory(normalize(&path));
        }
        return if name == "crates-io" {
            ProjectSource::Registry
        } else {
            ProjectSource::Unknown(format!("the source {name} names no directory"))
        };
    }
    ProjectSource::Unknown("the replace-with chain does not end".to_string())
}

/// The Cargo configuration files of the host folder `dir`'s `.cargo`, read as Cargo reads them,
/// links followed: `(file, Ok(text))` for the one Cargo uses, or why it could not be read.
fn host_cargo_config(dir: &Path) -> Option<(PathBuf, Result<String, String>)> {
    CARGO_CONFIG_FILES.iter().find_map(|name| {
        let path = dir.join(".cargo").join(name);
        let meta = std::fs::metadata(&path).ok()?;
        if !meta.is_file() {
            return None;
        }
        let read = std::fs::File::open(&path).and_then(|file| {
            let mut text = String::new();
            file.take(MAX_CARGO_CONFIG_BYTES + 1)
                .read_to_string(&mut text)?;
            Ok(text)
        });
        let text = match read {
            Ok(text) if text.len() as u64 > MAX_CARGO_CONFIG_BYTES => {
                Err(format!("larger than {MAX_CARGO_CONFIG_BYTES} bytes"))
            }
            Ok(text) => Ok(text),
            Err(error) => Err(error.to_string()),
        };
        Some((path, text))
    })
}

/// Merges, shallowest first, the configuration files of `ancestors` (host folders, deepest
/// first) and `own` (the work folder's own file, read without following links), and resolves
/// where crates-io comes from.
fn project_source_from(
    ancestors: &[PathBuf],
    own: Option<(String, PathBuf, Result<String, String>)>,
) -> ProjectSource {
    let mut sources = CargoSources::default();
    let mut files: Vec<(String, PathBuf, Result<String, String>)> = ancestors
        .iter()
        .rev()
        .filter_map(|dir| {
            host_cargo_config(dir)
                .map(|(path, text)| (path.display().to_string(), dir.clone(), text))
        })
        .collect();
    files.extend(own);
    for (file, cargo_parent, text) in files {
        match text {
            Ok(text) => read_cargo_sources(&text, &cargo_parent, &file, &mut sources),
            Err(reason) => {
                sources
                    .unknown
                    .get_or_insert(format!("cannot read {file}: {reason}"));
            }
        }
    }
    resolve_project_source(&sources)
}

/// Where the host folder `dir`, and every project beneath it, reads its dependencies from,
/// after the Cargo configuration in it and each ancestor.
#[must_use]
pub fn host_project_source(dir: &Path) -> ProjectSource {
    let ancestors: Vec<PathBuf> = dir.ancestors().map(Path::to_path_buf).collect();
    project_source_from(&ancestors, None)
}

/// [`host_project_source`] for a work folder: its own `.cargo/config` or `.cargo/config.toml` is
/// read through the root's descriptor with no link followed — a `.cargo` or configuration file
/// that is a link makes the source unknown — and latches no refusal on the session; its
/// ancestors are host folders.
#[must_use]
pub fn workdir_project_source(workdir: &WorkdirRoot) -> ProjectSource {
    let ancestors: Vec<PathBuf> = workdir
        .path()
        .ancestors()
        .skip(1)
        .map(Path::to_path_buf)
        .collect();
    let own = match workdir_cargo_config(workdir) {
        Ok(own) => own,
        Err(reason) => return ProjectSource::Unknown(reason),
    };
    project_source_from(
        &ancestors,
        own.map(|(name, text)| {
            (
                workdir.display_path(format!(".cargo/{name}")),
                workdir.path().to_path_buf(),
                text,
            )
        }),
    )
}

/// The work folder's own Cargo configuration file, `(name, text)`, or `None` when it has none;
/// `Err` when `.cargo` or the file is a link or something other than a directory and a regular
/// file.
#[allow(clippy::type_complexity)]
fn workdir_cargo_config(
    workdir: &WorkdirRoot,
) -> Result<Option<(&'static str, Result<String, String>)>, String> {
    let shown = |rel: &str| workdir.display_path(rel);
    let dir = workdir
        .dir_fd()
        .map_err(|error| format!("cannot open {}: {error}", workdir.path().display()))?;
    let cargo = match rustix::fs::openat(
        &dir,
        ".cargo",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(cargo) => cargo,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => {
            return Err(format!("{} is a link or not a directory", shown(".cargo")))
        }
        Err(error) => return Err(format!("cannot open {}: {error}", shown(".cargo"))),
    };
    for name in CARGO_CONFIG_FILES {
        let rel = format!(".cargo/{name}");
        let fd = match rustix::fs::openat(
            &cargo,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::NOENT) => continue,
            Err(rustix::io::Errno::LOOP) => {
                return Err(format!("{} is a link", shown(&rel)));
            }
            Err(error) => return Ok(Some((name, Err(error.to_string())))),
        };
        let file = std::fs::File::from(fd);
        if !file.metadata().is_ok_and(|meta| meta.is_file()) {
            return Err(format!("{} is not a regular file", shown(&rel)));
        }
        let mut text = String::new();
        let read = file
            .take(MAX_CARGO_CONFIG_BYTES + 1)
            .read_to_string(&mut text);
        return Ok(Some((
            name,
            match read {
                Ok(_) if text.len() as u64 > MAX_CARGO_CONFIG_BYTES => {
                    Err(format!("larger than {MAX_CARGO_CONFIG_BYTES} bytes"))
                }
                Ok(_) => Ok(text),
                Err(error) => Err(error.to_string()),
            },
        )));
    }
    Ok(None)
}

// ── mur build-cache check ─────────────────────────────────────────────────────────────────────

/// How an entry's bytes and what the work folder holds compare with the ceiling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizeCheck {
    /// [`EntryRecord::bytes`].
    pub entry_bytes: u64,
    /// What the work folder holds now.
    pub workdir_bytes: u64,
    /// `capabilities.resources.workdir_max_bytes`.
    pub max_bytes: u64,
}

impl SizeCheck {
    /// Whether the seed fits beside what the work folder holds, as staging decides it.
    #[must_use]
    pub fn fits(&self) -> bool {
        self.entry_bytes.saturating_add(self.workdir_bytes) <= self.max_bytes
    }
}

/// The entry `check` found for the work folder's `Cargo.lock`.
#[derive(Debug, Clone)]
pub struct CheckedEntry {
    /// `<store_root>/<sha256>`.
    pub entry: PathBuf,
    /// Its `entry.json`, or why it could not be read.
    pub record: Result<EntryRecord, String>,
    /// `None` when the record cannot be read.
    pub size: Option<SizeCheck>,
    /// Where the work folder reads its dependencies from.
    pub project_source: ProjectSource,
    /// The recorded folders against [`Self::project_source`].
    pub fit: SourceFit,
    /// The dependency units of the stored target, read from its dep-info files.
    pub units: Vec<DependencyUnit>,
    /// How many of [`Self::units`] were compiled from a folder that fits (or cannot be told).
    pub reused: u64,
}

/// What `mur build-cache check` found for one work folder.
#[derive(Debug, Clone)]
pub struct CheckReport {
    /// The work folder, as a host path.
    pub workdir: PathBuf,
    /// The SHA-256 of its root's `Cargo.lock`; `None` when it has none it can read.
    pub lockfile_sha256: Option<String>,
    /// `None` when there is no `Cargo.lock` or the store has no entry for it.
    pub entry: Option<CheckedEntry>,
}

impl CheckReport {
    /// Why a session in this work folder would not be seeded; empty when it would.
    #[must_use]
    pub fn reasons(&self) -> Vec<String> {
        let Some(key) = &self.lockfile_sha256 else {
            return vec![format!(
                "{} has no Cargo.lock at its root",
                self.workdir.display()
            )];
        };
        let Some(checked) = &self.entry else {
            return vec![format!(
                "the store has no entry for this Cargo.lock ({key})"
            )];
        };
        let mut reasons = Vec::new();
        match &checked.record {
            Err(reason) => reasons.push(format!("its record cannot be read: {reason}")),
            Ok(record) => {
                if let Some(size) = checked.size.as_ref().filter(|size| !size.fits()) {
                    reasons.push(format!(
                        "its {} bytes and the {} bytes the work folder already holds pass \
                         capabilities.resources.workdir_max_bytes of {} bytes",
                        size.entry_bytes, size.workdir_bytes, size.max_bytes
                    ));
                }
                if checked.fit == SourceFit::Mismatch {
                    reasons.push(format!(
                        "{}, so a seed gives no reused units",
                        source_mismatch(
                            record.dependency_sources.as_deref().unwrap_or_default(),
                            "this work folder",
                            &checked.project_source
                        )
                    ));
                }
            }
        }
        reasons
    }

    /// Whether a session in this work folder would be seeded from the entry.
    #[must_use]
    pub fn applies(&self) -> bool {
        self.reasons().is_empty()
    }
}

/// Reports whether `workdir`'s `Cargo.lock` has an entry in `store_root` and whether staging
/// would seed a session with it under a `workdir_max_bytes` of `max_bytes`: the record readable,
/// its bytes fitting beside what the work folder holds, and its dependency folders where the work
/// folder reads its dependencies from. Reads only: builds nothing, runs no program, writes
/// nothing.
#[must_use]
pub fn check(workdir: &WorkdirRoot, store_root: &Path, max_bytes: u64) -> CheckReport {
    let mut report = CheckReport {
        workdir: workdir.path().to_path_buf(),
        lockfile_sha256: None,
        entry: None,
    };
    let Some(lockfile) = read_root_lockfile(workdir) else {
        return report;
    };
    let key = lockfile_key(&lockfile);
    report.lockfile_sha256 = Some(key.clone());
    let entry = store_root.join(&key);
    if std::fs::symlink_metadata(&entry).is_err() {
        return report;
    }
    let record = read_entry_record(&entry);
    let project_source = workdir_project_source(workdir);
    let size = record.as_ref().ok().map(|record| SizeCheck {
        entry_bytes: record.bytes,
        workdir_bytes: crate::resources::directory_size_bytes(workdir.path()),
        max_bytes,
    });
    let fit = match &record {
        Ok(record) => source_fit(record.dependency_sources.as_deref(), &project_source),
        Err(reason) => SourceFit::Unknown(reason.clone()),
    };
    let units = dependency_units(
        &host_dep_infos(&entry.join(ENTRY_TARGET_DIR)),
        &String::from_utf8_lossy(&lockfile),
    );
    let reused = units
        .iter()
        .filter(|unit| {
            matches!(fit, SourceFit::Unknown(_))
                || folder_fit(&unit.folder, &project_source) != SourceFit::Mismatch
        })
        .count() as u64;
    report.entry = Some(CheckedEntry {
        entry,
        record,
        size,
        project_source,
        fit,
        units,
        reused,
    });
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree_copy::tests::{reflinks_in, scratch};
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
    use std::time::{Duration, SystemTime};

    const LOCK: &[u8] = b"version = 4\n\n[[package]]\nname = \"dep-a\"\nversion = \"0.1.0\"\n";

    const RUSTC_INFO: &str = r#"{"rustc_fingerprint":1,"outputs":{"1":{"success":true,"status":"","code":0,"stdout":"___\nlib___.rlib\n","stderr":""},"2":{"success":true,"status":"","code":0,"stdout":"rustc 1.95.0 (59807616e 2026-04-14)\nbinary: rustc\ncommit-hash: x\nhost: x86_64-unknown-linux-gnu\nrelease: 1.95.0\n","stderr":""}},"successes":{}}"#;

    struct Fixture {
        _scratch: tempfile::TempDir,
        root: PathBuf,
        murmur_home: PathBuf,
        store: PathBuf,
        lockfile: PathBuf,
        target: PathBuf,
        when: SystemTime,
    }

    impl Fixture {
        /// A host-built target folder beside its `Cargo.lock`, and an empty murmur home.
        fn new() -> Self {
            let scratch = scratch();
            let root = scratch.path().to_path_buf();
            let murmur_home = root.join("home/.murmur");
            let project = root.join("project");
            let target = root.join("warm");
            std::fs::create_dir_all(&project).unwrap();
            let lockfile = project.join(LOCKFILE_NAME);
            std::fs::write(&lockfile, LOCK).unwrap();
            let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
            for (rel, bytes, mode) in [
                (
                    "CACHEDIR.TAG",
                    b"Signature: 8a477f597d28d172789f06886806bc55".to_vec(),
                    0o664,
                ),
                (".rustc_info.json", RUSTC_INFO.as_bytes().to_vec(), 0o664),
                ("debug/deps/libdep_a.rlib", vec![9u8; 40_000], 0o664),
                (
                    "debug/build/dep-a/build-script-build",
                    b"#!/bin/sh\n".to_vec(),
                    0o775,
                ),
            ] {
                let path = target.join(rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, bytes).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
                std::fs::File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_times(std::fs::FileTimes::new().set_modified(when))
                    .unwrap();
            }
            Self {
                _scratch: scratch,
                store: murmur_home.join(BUILD_CACHE_DIR),
                root,
                murmur_home,
                lockfile,
                target,
                when,
            }
        }

        fn add(&self) -> Result<AddedEntry, AddError> {
            add(
                &self.store,
                &self.murmur_home,
                &self.lockfile,
                &self.target,
                u64::MAX,
            )
        }

        /// A work folder holding `lockfile` at its root, and a session home folder.
        fn session(&self, name: &str, lockfile: Option<&[u8]>) -> (WorkdirRoot, WorkdirRoot) {
            let workdir = self.root.join(name).join("workdir");
            let home = self.root.join(name).join("home");
            std::fs::create_dir_all(&workdir).unwrap();
            std::fs::create_dir_all(&home).unwrap();
            if let Some(bytes) = lockfile {
                std::fs::write(workdir.join(LOCKFILE_NAME), bytes).unwrap();
            }
            (
                WorkdirRoot::open(&workdir).unwrap(),
                WorkdirRoot::open(&home).unwrap(),
            )
        }

        fn seed(
            &self,
            workdir: &WorkdirRoot,
            home: &WorkdirRoot,
            max_bytes: u64,
        ) -> Option<SessionSeed> {
            seed_session(
                workdir,
                home,
                &self.store,
                &SeedLimits {
                    max_bytes,
                    measured: vec![workdir.path(), home.path()],
                    reflink: Reflink::Try,
                },
            )
        }
    }

    fn partials(store: &Path) -> Vec<String> {
        std::fs::read_dir(store)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .filter(|name| name.starts_with(PARTIAL_PREFIX))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Every file under `dir`, relative, with its bytes.
    fn digest(dir: &Path) -> Vec<(String, Vec<u8>)> {
        let mut files = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(at) = stack.pop() {
            for entry in std::fs::read_dir(&at).unwrap() {
                let path = entry.unwrap().path();
                let meta = std::fs::symlink_metadata(&path).unwrap();
                if meta.is_dir() {
                    stack.push(path);
                } else if meta.is_file() {
                    files.push((
                        path.strip_prefix(dir).unwrap().display().to_string(),
                        std::fs::read(&path).unwrap(),
                    ));
                }
            }
        }
        files.sort();
        files
    }

    #[test]
    fn build_cache_lockfile_key_is_the_sha256_of_its_bytes() {
        assert_eq!(
            lockfile_key(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn build_cache_rustc_is_the_first_line_of_the_recorded_rustc_vv() {
        let fixture = Fixture::new();
        assert_eq!(
            rustc_of_target(&fixture.target).as_deref(),
            Some("rustc 1.95.0 (59807616e 2026-04-14)")
        );
        std::fs::remove_file(fixture.target.join(".rustc_info.json")).unwrap();
        assert_eq!(rustc_of_target(&fixture.target), None);
    }

    /// `add` stores the target under the lockfile's SHA-256 with its record, keeps every
    /// modification time, holds every directory and executable at `0700` and every other file at
    /// `0600`, and hard-links nothing to the source.
    #[test]
    fn build_cache_add_stores_a_private_copy_keyed_by_the_lockfile() {
        let fixture = Fixture::new();
        let added = fixture.add().unwrap();
        let key = lockfile_key(LOCK);
        assert_eq!(added.entry, fixture.store.join(&key));
        let record = read_entry_record(&added.entry).unwrap();
        assert_eq!(record, added.record);
        assert_eq!(record.lockfile_sha256, key);
        assert_eq!(
            record.source,
            std::fs::canonicalize(&fixture.target)
                .unwrap()
                .display()
                .to_string()
        );
        assert_eq!(record.files, 4);
        assert_eq!(
            record.bytes,
            digest(&fixture.target)
                .iter()
                .map(|(_, b)| b.len() as u64)
                .sum::<u64>()
        );
        assert_eq!(
            record.rustc.as_deref(),
            Some("rustc 1.95.0 (59807616e 2026-04-14)")
        );
        assert!(chrono::DateTime::parse_from_rfc3339(&record.added_at).is_ok());
        assert!(record.added_at.ends_with('Z'));

        let stored = added.entry.join(ENTRY_TARGET_DIR);
        assert_eq!(digest(&stored), digest(&fixture.target));
        let mode = |path: &Path| std::fs::symlink_metadata(path).unwrap().mode() & 0o777;
        assert_eq!(mode(&fixture.store), 0o700);
        assert_eq!(mode(&added.entry), 0o700);
        assert_eq!(mode(&stored), 0o700);
        assert_eq!(mode(&stored.join("debug/deps")), 0o700);
        assert_eq!(
            mode(&stored.join("debug/build/dep-a/build-script-build")),
            0o700
        );
        assert_eq!(mode(&stored.join("debug/deps/libdep_a.rlib")), 0o600);
        assert_eq!(mode(&added.entry.join(ENTRY_FILE)), 0o600);
        for (rel, _) in digest(&fixture.target) {
            let from = std::fs::metadata(fixture.target.join(&rel)).unwrap();
            let to = std::fs::metadata(stored.join(&rel)).unwrap();
            assert_eq!(to.modified().unwrap(), fixture.when, "{rel}");
            assert_eq!(to.nlink(), 1, "{rel}");
            assert_ne!(from.ino(), to.ino(), "{rel}");
        }
        assert!(partials(&fixture.store).is_empty());

        let listed = list(&fixture.store).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].key, key);
        assert_eq!(listed[0].record.as_ref().unwrap(), &record);
    }

    /// A second `add` of the same lockfile replaces the entry whole, leaving no `.partial-*`.
    #[test]
    fn build_cache_add_again_replaces_the_entry_whole() {
        let fixture = Fixture::new();
        let first = fixture.add().unwrap();
        std::fs::write(first.entry.join("target/stale"), b"from before").unwrap();
        std::fs::write(fixture.target.join("debug/new"), b"new").unwrap();
        let second = fixture.add().unwrap();
        assert_eq!(first.entry, second.entry);
        assert!(!second.entry.join("target/stale").exists());
        assert_eq!(
            std::fs::read(second.entry.join("target/debug/new")).unwrap(),
            b"new"
        );
        assert_eq!(second.record.files, 5);
        assert!(partials(&fixture.store).is_empty());
        assert_eq!(list(&fixture.store).unwrap().len(), 1);
    }

    /// Every refusal names its path and leaves the store as it was: absent here.
    #[test]
    fn build_cache_add_refusals_leave_the_store_unchanged() {
        let fixture = Fixture::new();
        let not_target = fixture.root.join("not-target");
        std::fs::create_dir_all(not_target.join("debug")).unwrap();
        let inside = fixture
            .murmur_home
            .join("records/x/home/.cache/cargo-target");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::write(inside.join("CACHEDIR.TAG"), b"x").unwrap();
        let cases: Vec<(PathBuf, PathBuf, &str)> = vec![
            (
                fixture.lockfile.clone(),
                not_target.clone(),
                "neither CACHEDIR.TAG nor .rustc_info.json",
            ),
            (
                fixture.root.join("missing.lock"),
                fixture.target.clone(),
                "does not exist",
            ),
            (
                fixture.root.join("project"),
                fixture.target.clone(),
                "is not a regular file",
            ),
            (
                fixture.lockfile.clone(),
                fixture.root.join("missing"),
                "does not exist",
            ),
            (fixture.lockfile.clone(), inside.clone(), "is inside"),
        ];
        for (lockfile, source, words) in cases {
            let error = add(
                &fixture.store,
                &fixture.murmur_home,
                &lockfile,
                &source,
                u64::MAX,
            )
            .unwrap_err();
            let message = error.to_string();
            assert!(message.contains(words), "{message}");
            assert!(!fixture.store.exists(), "{message}");
        }
        assert!(list(&fixture.store).unwrap().is_empty());
    }

    /// A work folder whose `Cargo.lock` matches an entry is seeded with a byte-identical copy in
    /// the session home, reported with counts that add up, and the copy is removed when the
    /// holder drops; the store is unchanged by a write to the copy.
    #[test]
    fn build_cache_seed_copies_the_matching_entry_into_the_session_home() {
        let fixture = Fixture::new();
        let added = fixture.add().unwrap();
        let (workdir, home) = fixture.session("a", Some(LOCK));
        let before = digest(&added.entry);
        let seed = fixture.seed(&workdir, &home, u64::MAX).unwrap();
        let report = &seed.report;
        assert_eq!(report.outcome, SeedOutcome::Seeded);
        assert_eq!(report.reason, None);
        assert_eq!(report.lockfile_sha256, lockfile_key(LOCK));
        assert_eq!(report.entry, added.entry.display().to_string());
        let target = home.path().join(SEED_TARGET_REL);
        assert_eq!(
            report.target_dir.as_deref(),
            Some(target.display().to_string().as_str())
        );
        assert_eq!(report.files, 4);
        assert_eq!(report.reflinked + report.copied, report.files);
        if reflinks_in(&fixture.root) {
            assert_eq!(report.reflinked, 4);
        }
        assert_eq!(report.bytes, added.record.bytes);
        assert_eq!(report.rustc, added.record.rustc);
        assert_eq!(digest(&target), digest(&added.entry.join(ENTRY_TARGET_DIR)));
        assert_eq!(seed.seeded.as_ref().unwrap().path(), target);

        std::fs::write(target.join("debug/deps/libdep_a.rlib"), b"junk").unwrap();
        assert_eq!(digest(&added.entry), before);
        assert!(!workdir.path().join("target").exists());

        drop(seed);
        assert!(!target.exists());
        assert!(home.path().exists());
        assert_eq!(digest(&added.entry), before);
    }

    /// Removal at session end unlinks a link a command planted inside the seed, or in place of
    /// it, without following it.
    #[test]
    fn build_cache_seed_removal_never_follows_a_link() {
        let fixture = Fixture::new();
        fixture.add().unwrap();
        let outside = fixture.root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("canary"), b"keep").unwrap();

        let (workdir, home) = fixture.session("inside", Some(LOCK));
        let seed = fixture.seed(&workdir, &home, u64::MAX).unwrap();
        let target = home.path().join(SEED_TARGET_REL);
        std::fs::remove_dir_all(target.join("debug")).unwrap();
        symlink(&outside, target.join("debug")).unwrap();
        drop(seed);
        assert!(!target.exists());
        assert_eq!(std::fs::read(outside.join("canary")).unwrap(), b"keep");

        let (workdir, home) = fixture.session("replaced", Some(LOCK));
        let seed = fixture.seed(&workdir, &home, u64::MAX).unwrap();
        let target = home.path().join(SEED_TARGET_REL);
        std::fs::remove_dir_all(&target).unwrap();
        symlink(&outside, &target).unwrap();
        drop(seed);
        assert!(std::fs::symlink_metadata(&target).is_err());
        assert_eq!(std::fs::read(outside.join("canary")).unwrap(), b"keep");
    }

    /// No `Cargo.lock`, one that differs by a byte, one that is a link, or no store: nothing is
    /// looked up, reported or created.
    #[test]
    fn build_cache_seed_is_none_where_nothing_matches() {
        let fixture = Fixture::new();
        fixture.add().unwrap();
        let mut other = LOCK.to_vec();
        other.push(b'\n');
        for (name, lockfile) in [("none", None), ("differs", Some(other.as_slice()))] {
            let (workdir, home) = fixture.session(name, lockfile);
            assert!(fixture.seed(&workdir, &home, u64::MAX).is_none(), "{name}");
            assert!(!home.path().join(".cache").exists(), "{name}");
        }
        let (workdir, home) = fixture.session("link", None);
        symlink(&fixture.lockfile, workdir.path().join(LOCKFILE_NAME)).unwrap();
        assert!(fixture.seed(&workdir, &home, u64::MAX).is_none());
        assert!(workdir.take_refusals().is_empty());

        let (workdir, home) = fixture.session("no-store", Some(LOCK));
        let missing = fixture.root.join("no-such-store");
        assert!(seed_session(
            &workdir,
            &home,
            &missing,
            &SeedLimits {
                max_bytes: u64::MAX,
                measured: vec![],
                reflink: Reflink::Try,
            },
        )
        .is_none());
    }

    /// An entry that would pass the ceiling with what the folders already hold is skipped before
    /// any copy, naming both byte counts and the ceiling; an entry file that cannot be read is
    /// skipped naming it, and leaves no partial seed.
    #[test]
    fn build_cache_seed_skips_an_unusable_entry_and_leaves_nothing() {
        let fixture = Fixture::new();
        let added = fixture.add().unwrap();
        let (workdir, home) = fixture.session("ceiling", Some(LOCK));
        std::fs::write(workdir.path().join("big"), vec![0u8; 1000]).unwrap();
        let used = crate::resources::directory_size_bytes(workdir.path());
        let max = added.record.bytes + used - 1;
        let seed = fixture.seed(&workdir, &home, max).unwrap();
        assert_eq!(seed.report.outcome, SeedOutcome::Skipped);
        assert!(seed.seeded.is_none());
        assert_eq!(seed.report.target_dir, None);
        let reason = seed.report.reason.clone().unwrap();
        assert!(
            reason.contains(&format!("{} bytes", added.record.bytes)),
            "{reason}"
        );
        assert!(reason.contains(&format!("{used} bytes")), "{reason}");
        assert!(
            reason.contains(&format!("workdir_max_bytes of {max} bytes")),
            "{reason}"
        );
        assert!(!home.path().join(".cache").exists());

        if rustix::process::geteuid().is_root() {
            crate::runtime_err!("[SKIP-HOST] running as root: no file is unreadable");
            return;
        }
        let secret = added.entry.join("target/debug/deps/libdep_a.rlib");
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o000)).unwrap();
        let (workdir, home) = fixture.session("unreadable", Some(LOCK));
        let seed = fixture.seed(&workdir, &home, u64::MAX).unwrap();
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(seed.report.outcome, SeedOutcome::Skipped);
        let reason = seed.report.reason.clone().unwrap();
        assert!(reason.contains(&secret.display().to_string()), "{reason}");
        assert!(!home.path().join(".cache").exists());
        assert!(home.take_refusals().is_empty());
    }

    /// The report's serialized keys are the documented `session_start.build_cache` shape.
    #[test]
    fn build_cache_report_serializes_the_documented_keys() {
        let report = BuildCacheReport {
            outcome: SeedOutcome::Skipped,
            reason: Some("why".to_string()),
            lockfile_sha256: "ab".to_string(),
            entry: "/e".to_string(),
            target_dir: None,
            files: 0,
            bytes: 0,
            reflinked: 0,
            copied: 0,
            duration_ms: 3,
            rustc: None,
        };
        let value = serde_json::to_value(&report).unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "bytes",
                "copied",
                "duration_ms",
                "entry",
                "files",
                "lockfile_sha256",
                "outcome",
                "reason",
                "reflinked",
                "rustc",
                "target_dir"
            ]
        );
        assert_eq!(value["outcome"], "skipped");
        assert_eq!(value["target_dir"], serde_json::Value::Null);
    }

    // ── what a seed was built from, and what a work folder reads ──

    /// A dep-info file whose unit is `dep_a-<hash>`, compiled from `crate_root` into `root`.
    fn dep_info(root: &str, rel_dir: &str, stem: &str, sources: &[&str]) -> String {
        let escaped: Vec<String> = sources.iter().map(|s| s.replace(' ', "\\ ")).collect();
        format!(
            "{root}/{rel_dir}/{stem}.d: {}\n\n{root}/{rel_dir}/lib{stem}.rlib: {}\n\n{}\n",
            escaped.join(" "),
            escaped.join(" "),
            escaped
                .iter()
                .map(|s| format!("{s}:"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    }

    const REMOTE_LOCK: &str = "version = 4\n\n[[package]]\nname = \"dep-a\"\nversion = \"0.1.0\"\n\
        source = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n[[package]]\n\
        name = \"git-dep\"\nversion = \"0.1.0\"\nsource = \"git+https://example.com/g#abc\"\n\n\
        [[package]]\nname = \"fixture\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"path-dep\"\n\
        version = \"0.1.0\"\n";

    #[test]
    fn build_cache_dep_info_reads_escaped_spaces_continuations_and_env_deps() {
        let text = "/t/debug/deps/x-1a.d: /v/my\\ dep/src/lib.rs \\\n  /v/my\\ dep/src/a.rs\n\n\
                    /t/debug/deps/libx-1a.rlib: /v/my\\ dep/src/lib.rs /v/my\\ dep/src/a.rs\n\n\
                    /v/my\\ dep/src/lib.rs:\n/v/my\\ dep/src/a.rs:\n\n\
                    # env-dep:CARGO_BIN_EXE_x=/t/debug/x\n";
        let info = parse_dep_info(text);
        assert_eq!(
            info.outputs,
            ["/t/debug/deps/x-1a.d", "/t/debug/deps/libx-1a.rlib"]
        );
        assert_eq!(info.sources, ["/v/my dep/src/lib.rs", "/v/my dep/src/a.rs"]);
        assert_eq!(
            info.env,
            [("CARGO_BIN_EXE_x".to_string(), "/t/debug/x".to_string())]
        );
        assert_eq!(
            written_target_root(&info, "debug/deps/x-1a.d").as_deref(),
            Some("/t")
        );
    }

    /// Units are found under `debug/deps/` and under Cargo 1.100's `debug/build/<pkg>/<hash>/`;
    /// a registry and a git package count, a workspace member, a path dependency and a build
    /// script do not; toolchain sources and files generated inside the target folder are passed
    /// over to find the crate root.
    #[test]
    fn build_cache_dependency_units_are_registry_and_git_packages_only() {
        let scratch = scratch();
        let root = &std::fs::canonicalize(scratch.path()).unwrap();
        let vendor = root.join("vendor");
        let git = root.join("cargo-home/git/checkouts/g-0123/abc");
        for package in [vendor.join("dep-a"), git.clone()] {
            std::fs::create_dir_all(package.join("src")).unwrap();
            std::fs::write(package.join("Cargo.toml"), "[package]\n").unwrap();
        }
        let target = root.join("warm");
        let t = target.display().to_string();
        let dep_a = vendor.join("dep-a/src/lib.rs").display().to_string();
        let git_lib = git.join("src/lib.rs").display().to_string();
        let files = [
            (
                "debug/deps/dep_a-0123456789abcdef.d",
                dep_info(
                    &t,
                    "debug/deps",
                    "dep_a-0123456789abcdef",
                    &[
                        "/rust/lib/rustlib/src/rust/library/core/src/lib.rs",
                        &format!("{t}/debug/build/dep-a-1/out/gen.rs"),
                        &dep_a,
                    ],
                ),
            ),
            (
                "debug/build/git-dep/fedcba9876543210/git_dep-fedcba9876543210.d",
                dep_info(
                    &t,
                    "debug/build/git-dep/fedcba9876543210",
                    "git_dep-fedcba9876543210",
                    &[&git_lib],
                ),
            ),
            (
                "debug/deps/fixture-1111111111111111.d",
                dep_info(
                    &t,
                    "debug/deps",
                    "fixture-1111111111111111",
                    &["src/lib.rs"],
                ),
            ),
            (
                "debug/deps/path_dep-2222222222222222.d",
                dep_info(
                    &t,
                    "debug/deps",
                    "path_dep-2222222222222222",
                    &["/p/src/lib.rs"],
                ),
            ),
            (
                "debug/build/dep-a-3/build_script_build-3333333333333333.d",
                dep_info(
                    &t,
                    "debug/build/dep-a-3",
                    "build_script_build-3333333333333333",
                    &[&dep_a],
                ),
            ),
            (
                "debug/fixture-bin.d",
                format!("{t}/debug/fixture-bin: src/main.rs\n"),
            ),
        ];
        for (rel, text) in &files {
            let path = target.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
        }
        let infos = host_dep_infos(&target);
        assert_eq!(infos.len(), files.len());
        let units = dependency_units(&infos, REMOTE_LOCK);
        assert_eq!(
            units,
            [
                DependencyUnit {
                    unit: "dep_a-0123456789abcdef".to_string(),
                    folder: vendor.display().to_string(),
                },
                DependencyUnit {
                    unit: "git_dep-fedcba9876543210".to_string(),
                    folder: root
                        .join("cargo-home/git/checkouts/g-0123")
                        .display()
                        .to_string(),
                },
            ]
        );
        assert_eq!(
            unit_folders(&units),
            [
                root.join("cargo-home/git/checkouts/g-0123")
                    .display()
                    .to_string(),
                vendor.display().to_string()
            ]
        );
        // Without a `Cargo.toml` on this host, the folder above `src` names the package.
        assert_eq!(
            package_folder("/gone/vendor/dep-b/src/lib.rs").as_deref(),
            Some("/gone/vendor")
        );
    }

    fn sources_of(files: &[(&str, &str)]) -> ProjectSource {
        let mut sources = CargoSources::default();
        for (parent, text) in files {
            read_cargo_sources(text, Path::new(parent), parent, &mut sources);
        }
        resolve_project_source(&sources)
    }

    const REPLACE: &str = "[source.crates-io]\nreplace-with = \"vendored-sources\"\n\n\
                           [source.vendored-sources]\ndirectory = \"vendor\"\n";

    #[test]
    fn build_cache_project_source_follows_replace_with_to_a_directory() {
        assert_eq!(sources_of(&[]), ProjectSource::Registry);
        assert_eq!(
            sources_of(&[("/work/a", REPLACE)]),
            ProjectSource::Directory("/work/a/vendor".to_string())
        );
        // An absolute directory, quoted keys, a literal string and comments.
        assert_eq!(
            sources_of(&[(
                "/work/a",
                "# vendored\n[source.\"crates-io\"]\nreplace-with = 'v' # here\n[source.v]\n\
                 directory = \"/srv/../srv/vendor/\"\n[build]\njobs = 2\n"
            )]),
            ProjectSource::Directory("/srv/vendor".to_string())
        );
        // A deeper file's keys replace an ancestor's.
        assert_eq!(
            sources_of(&[
                ("/work", REPLACE),
                (
                    "/work/a",
                    "[source.vendored-sources]\ndirectory = \"/elsewhere\"\n"
                ),
            ]),
            ProjectSource::Directory("/elsewhere".to_string())
        );
        // An ancestor's replacement reaches a work folder with no configuration of its own.
        assert_eq!(
            sources_of(&[("/work", REPLACE), ("/work/a", "[build]\njobs = 1\n")]),
            ProjectSource::Directory("/work/vendor".to_string())
        );
    }

    #[test]
    fn build_cache_unrecognised_config_forms_are_unknown() {
        for text in [
            "[source]\ncrates-io = { replace-with = \"v\" }\n",
            "source.crates-io.replace-with = \"v\"\n",
            "[source.crates-io]\nreplace-with = { name = \"v\" }\n",
            "[source.crates-io]\nreplace-with = \"\"\"v\"\"\"\n",
            "[source.crates-io]\nreplace-with = \"v\"\n[source.v]\nlocal-registry = \"/r\"\n",
            "[source.crates-io]\nreplace-with = \"missing\"\n",
            "[source.crates-io]\nreplace-with = \"v\"\n[source.v]\nreplace-with = \"crates-io\"\n",
        ] {
            assert!(
                matches!(sources_of(&[("/w", text)]), ProjectSource::Unknown(_)),
                "{text}"
            );
        }
    }

    #[test]
    fn build_cache_fit_decision_table() {
        let vendor = || ProjectSource::Directory("/b/vendor".to_string());
        let registry_folder = "/h/.cargo/registry/src/index.crates.io-0000000000000000";
        let git_folder = "/h/.cargo/git/checkouts/g-0123";
        let one = |folder: &str| Some(vec![folder.to_string()]);
        let unknown = ProjectSource::Unknown("why".to_string());
        let cases: Vec<(Option<Vec<String>>, ProjectSource, SourceFit)> = vec![
            (one("/b/vendor"), vendor(), SourceFit::Fit),
            (one("/b/./x/../vendor/"), vendor(), SourceFit::Fit),
            (one("/b/vendor2"), vendor(), SourceFit::Mismatch),
            (one(registry_folder), vendor(), SourceFit::Mismatch),
            (
                one("/b/vendor"),
                ProjectSource::Registry,
                SourceFit::Mismatch,
            ),
            (
                one(registry_folder),
                ProjectSource::Registry,
                SourceFit::Fit,
            ),
            (one(git_folder), ProjectSource::Registry, SourceFit::Fit),
            (Some(vec![]), vendor(), SourceFit::Fit),
            (
                Some(vec!["/b/vendor".to_string(), registry_folder.to_string()]),
                vendor(),
                SourceFit::Fit,
            ),
        ];
        for (folders, project, fit) in cases {
            assert_eq!(
                source_fit(folders.as_deref(), &project),
                fit,
                "{folders:?} {project:?}"
            );
        }
        assert!(matches!(
            source_fit(one("/b/vendor").as_deref(), &unknown),
            SourceFit::Unknown(_)
        ));
        assert!(matches!(
            source_fit(None, &vendor()),
            SourceFit::Unknown(reason) if reason.contains("predates source recording")
        ));
    }

    /// A work folder's own `.cargo` is read with no link followed: a link at `.cargo` or at its
    /// configuration file makes the source unknown, and no refusal is latched.
    #[test]
    fn build_cache_workdir_config_links_are_not_followed() {
        let scratch = scratch();
        let real = scratch.path().join("real");
        std::fs::create_dir_all(real.join(".cargo")).unwrap();
        std::fs::write(real.join(".cargo/config.toml"), REPLACE).unwrap();
        let own = WorkdirRoot::open(&real).unwrap();
        assert_eq!(
            workdir_project_source(&own),
            ProjectSource::Directory(normalize(&real.join("vendor").display().to_string()))
        );

        let linked_dir = scratch.path().join("linked-dir");
        std::fs::create_dir_all(&linked_dir).unwrap();
        symlink(real.join(".cargo"), linked_dir.join(".cargo")).unwrap();
        let linked_file = scratch.path().join("linked-file");
        std::fs::create_dir_all(linked_file.join(".cargo")).unwrap();
        symlink(
            real.join(".cargo/config.toml"),
            linked_file.join(".cargo/config.toml"),
        )
        .unwrap();
        for dir in [linked_dir, linked_file] {
            let root = WorkdirRoot::open(&dir).unwrap();
            assert!(
                matches!(workdir_project_source(&root), ProjectSource::Unknown(_)),
                "{}",
                dir.display()
            );
            assert!(root.take_refusals().is_empty());
        }
    }

    /// A Fixture whose target holds one dependency unit compiled from `<root>/vendor`, under a
    /// lockfile listing `dep-a` from the registry and a project replacing crates-io with
    /// `project_vendor`.
    fn sourced_fixture(project_vendor: &str) -> Fixture {
        let fixture = Fixture::new();
        let vendor = canonical_root(&fixture).join("vendor/dep-a");
        std::fs::create_dir_all(vendor.join("src")).unwrap();
        std::fs::write(vendor.join("Cargo.toml"), "[package]\n").unwrap();
        std::fs::write(&fixture.lockfile, REMOTE_LOCK).unwrap();
        let t = std::fs::canonicalize(&fixture.target)
            .unwrap()
            .display()
            .to_string();
        std::fs::write(
            fixture.target.join("debug/deps/dep_a-0123456789abcdef.d"),
            dep_info(
                &t,
                "debug/deps",
                "dep_a-0123456789abcdef",
                &[&vendor.join("src/lib.rs").display().to_string()],
            ),
        )
        .unwrap();
        let project = fixture.lockfile.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(project.join(".cargo")).unwrap();
        std::fs::write(
            project.join(".cargo/config.toml"),
            format!(
                "[source.crates-io]\nreplace-with = \"v\"\n[source.v]\ndirectory = \"{project_vendor}\"\n"
            ),
        )
        .unwrap();
        fixture
    }

    /// The fixture's root as Cargo, started in a folder beneath it, names it.
    fn canonical_root(fixture: &Fixture) -> PathBuf {
        std::fs::canonicalize(&fixture.root).unwrap()
    }

    #[test]
    fn build_cache_add_records_the_sources_and_whether_the_project_reads_them() {
        let fixture = sourced_fixture("../vendor");
        let vendor = canonical_root(&fixture)
            .join("vendor")
            .display()
            .to_string();
        let added = fixture.add().unwrap();
        assert_eq!(added.fit, SourceFit::Fit);
        assert_eq!(
            added.project_source,
            ProjectSource::Directory(vendor.clone())
        );
        let record = read_entry_record(&added.entry).unwrap();
        assert_eq!(record.dependency_sources, Some(vec![vendor.clone()]));
        assert_eq!(record.dependency_units, Some(1));
        assert_eq!(
            record.project.as_deref(),
            Some(
                std::fs::canonicalize(fixture.lockfile.parent().unwrap())
                    .unwrap()
                    .display()
                    .to_string()
                    .as_str()
            )
        );

        let fixture = sourced_fixture("/elsewhere/vendor2");
        let added = fixture.add().unwrap();
        assert_eq!(added.fit, SourceFit::Mismatch);
        let text = source_mismatch(
            added.record.dependency_sources.as_deref().unwrap(),
            "the project",
            &added.project_source,
        );
        let vendor = canonical_root(&fixture).join("vendor");
        assert!(text.contains(&vendor.display().to_string()), "{text}");
        assert!(text.contains("/elsewhere/vendor2"), "{text}");
        assert!(list(&fixture.store).unwrap().len() == 1);
    }

    /// An entry written before sources were recorded still parses, and its new keys are absent.
    #[test]
    fn build_cache_an_entry_without_sources_parses_and_seeds() {
        let fixture = sourced_fixture("/elsewhere/vendor2");
        let added = fixture.add().unwrap();
        let path = added.entry.join(ENTRY_FILE);
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for key in ["project", "dependency_sources", "dependency_units"] {
            assert!(
                value.as_object_mut().unwrap().remove(key).is_some(),
                "{key}"
            );
        }
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        let record = read_entry_record(&added.entry).unwrap();
        assert_eq!(record.dependency_sources, None);
        let reserialized = serde_json::to_value(&record).unwrap();
        assert!(reserialized.get("project").is_none());

        let (workdir, home) = fixture.session("old", Some(REMOTE_LOCK.as_bytes()));
        std::fs::create_dir_all(workdir.path().join(".cargo")).unwrap();
        std::fs::write(
            workdir.path().join(".cargo/config.toml"),
            "[source.crates-io]\nreplace-with = \"v\"\n[source.v]\ndirectory = \"/elsewhere/vendor2\"\n",
        )
        .unwrap();
        let seed = fixture.seed(&workdir, &home, u64::MAX).unwrap();
        assert_eq!(seed.report.outcome, SeedOutcome::Seeded);
    }

    /// A work folder reading its dependencies from another folder is left out before any copy,
    /// naming both folders; one whose configuration cannot be read is seeded.
    #[test]
    fn build_cache_seed_skips_an_entry_built_from_other_sources() {
        let fixture = sourced_fixture("../vendor");
        fixture.add().unwrap();
        let vendor = canonical_root(&fixture)
            .join("vendor")
            .display()
            .to_string();
        let (workdir, home) = fixture.session("other", Some(REMOTE_LOCK.as_bytes()));
        std::fs::create_dir_all(workdir.path().join(".cargo")).unwrap();
        std::fs::write(
            workdir.path().join(".cargo/config.toml"),
            "[source.crates-io]\nreplace-with = \"v\"\n[source.v]\ndirectory = \"/srv/vendor2\"\n",
        )
        .unwrap();
        let seed = fixture.seed(&workdir, &home, u64::MAX).unwrap();
        assert_eq!(seed.report.outcome, SeedOutcome::Skipped);
        let reason = seed.report.reason.unwrap();
        assert!(reason.contains(&vendor), "{reason}");
        assert!(reason.contains("/srv/vendor2"), "{reason}");
        assert!(reason.contains("reuse none of its units"), "{reason}");
        assert!(!home.path().join(".cache").exists());

        let (workdir, home) = fixture.session("unknown", Some(REMOTE_LOCK.as_bytes()));
        std::fs::create_dir_all(workdir.path().join(".cargo")).unwrap();
        std::fs::write(
            workdir.path().join(".cargo/config.toml"),
            "[source]\ncrates-io = { replace-with = \"v\" }\n",
        )
        .unwrap();
        let seed = fixture.seed(&workdir, &home, u64::MAX).unwrap();
        assert_eq!(seed.report.outcome, SeedOutcome::Seeded);
        assert!(workdir.take_refusals().is_empty());
    }

    /// A target folder larger than the ceiling is refused, naming both sizes and the setting,
    /// before the store is created; one exactly at the ceiling is stored.
    #[test]
    fn build_cache_add_refuses_a_target_larger_than_a_work_folder_may_hold() {
        let fixture = Fixture::new();
        let bytes = crate::resources::directory_size_bytes(&fixture.target);
        let error = add(
            &fixture.store,
            &fixture.murmur_home,
            &fixture.lockfile,
            &fixture.target,
            bytes - 1,
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(
            matches!(error, AddError::SourceTooLarge { .. }),
            "{message}"
        );
        assert!(
            message.contains(&format!("holds {bytes} bytes")),
            "{message}"
        );
        assert!(
            message.contains(&format!("the {} bytes", bytes - 1)),
            "{message}"
        );
        assert!(
            message.contains("capabilities.resources.workdir_max_bytes"),
            "{message}"
        );
        assert!(message.contains("--workdir-max-bytes"), "{message}");
        assert!(message.contains("--manifest"), "{message}");
        assert!(!fixture.murmur_home.exists(), "{message}");
        add(
            &fixture.store,
            &fixture.murmur_home,
            &fixture.lockfile,
            &fixture.target,
            bytes,
        )
        .unwrap();
    }

    /// `check` reports the entry, its size against the ceiling, the sources on both sides and
    /// the units reused, and writes nothing.
    #[test]
    fn build_cache_check_reports_whether_the_entry_applies() {
        let fixture = sourced_fixture("../vendor");
        let added = fixture.add().unwrap();
        let before = digest(&fixture.store);
        let project = WorkdirRoot::open(&canonical_root(&fixture).join("project")).unwrap();
        let report = check(&project, &fixture.store, u64::MAX);
        assert!(report.applies(), "{:?}", report.reasons());
        let checked = report.entry.as_ref().unwrap();
        assert_eq!(checked.entry, added.entry);
        assert_eq!(checked.fit, SourceFit::Fit);
        assert_eq!((checked.reused, checked.units.len()), (1, 1));

        let report = check(&project, &fixture.store, 10);
        assert!(!report.applies());
        assert!(report.reasons()[0].contains("workdir_max_bytes of 10 bytes"));

        let (other, _) = fixture.session("other", Some(REMOTE_LOCK.as_bytes()));
        std::fs::create_dir_all(other.path().join(".cargo")).unwrap();
        std::fs::write(
            other.path().join(".cargo/config.toml"),
            "[source.crates-io]\nreplace-with = \"v\"\n[source.v]\ndirectory = \"/srv/vendor2\"\n",
        )
        .unwrap();
        let report = check(&other, &fixture.store, u64::MAX);
        assert!(!report.applies());
        let checked = report.entry.as_ref().unwrap();
        assert_eq!(checked.fit, SourceFit::Mismatch);
        assert_eq!((checked.reused, checked.units.len()), (0, 1));
        assert!(report.reasons()[0].contains("no reused units"));

        let (none, _) = fixture.session("none", Some(b"other"));
        let report = check(&none, &fixture.store, u64::MAX);
        assert!(report.entry.is_none());
        assert!(report.reasons()[0].contains(&lockfile_key(b"other")));
        let (missing, _) = fixture.session("missing", None);
        let report = check(&missing, &fixture.store, u64::MAX);
        assert_eq!(report.lockfile_sha256, None);
        assert!(report.reasons()[0].contains("has no Cargo.lock"));
        assert_eq!(digest(&fixture.store), before);
        assert!(!other.path().join("target").exists());
    }

    /// A unit that compiled a path inside the operator's target folder loses its output in the
    /// seed, so Cargo compiles it again; every other unit, and the store, is left alone.
    #[test]
    fn build_cache_seed_forgets_units_that_name_the_operators_target() {
        let fixture = Fixture::new();
        let t = std::fs::canonicalize(&fixture.target)
            .unwrap()
            .display()
            .to_string();
        let deps = fixture.target.join("debug/deps");
        std::fs::write(
            deps.join("spawn-0123456789abcdef.d"),
            format!(
                "{t}/debug/deps/spawn-0123456789abcdef.d: tests/spawn.rs\n\n\
                 {t}/debug/deps/spawn-0123456789abcdef: tests/spawn.rs\n\ntests/spawn.rs:\n\n\
                 # env-dep:CARGO_BIN_EXE_fixture-bin={t}/debug/fixture-bin\n"
            ),
        )
        .unwrap();
        std::fs::write(deps.join("spawn-0123456789abcdef"), b"\x7fELF").unwrap();
        std::fs::write(
            deps.join("tmp-0123456789abcdef.d"),
            format!(
                "{t}/debug/deps/tmp-0123456789abcdef: tests/tmp.rs\n\ntests/tmp.rs:\n\n\
                 # env-dep:CARGO_TARGET_TMPDIR={t}/tmp\n"
            ),
        )
        .unwrap();
        std::fs::write(deps.join("tmp-0123456789abcdef"), b"\x7fELF").unwrap();
        std::fs::write(
            deps.join("other-0123456789abcdef.d"),
            format!(
                "{t}/debug/deps/other-0123456789abcdef: tests/other.rs\n\ntests/other.rs:\n\n\
                 # env-dep:CARGO_BIN_EXE_x=/usr/bin/x\n# env-dep:OUT_DIR={t}/debug/build/o/out\n"
            ),
        )
        .unwrap();
        std::fs::write(deps.join("other-0123456789abcdef"), b"\x7fELF").unwrap();
        let added = fixture.add().unwrap();
        let before = digest(&added.entry);
        let (workdir, home) = fixture.session("a", Some(LOCK));
        let seed = fixture.seed(&workdir, &home, u64::MAX).unwrap();
        assert_eq!(seed.report.outcome, SeedOutcome::Seeded);
        let seeded = home.path().join(SEED_TARGET_REL).join("debug/deps");
        assert!(!seeded.join("spawn-0123456789abcdef").exists());
        assert!(!seeded.join("tmp-0123456789abcdef").exists());
        assert!(seeded.join("spawn-0123456789abcdef.d").exists());
        assert!(seeded.join("other-0123456789abcdef").exists());
        assert!(seeded.join("libdep_a.rlib").exists());
        assert_eq!(digest(&added.entry), before);
        assert!(home.take_refusals().is_empty());
    }

    /// What Cargo knows of a package `Cargo.lock` lists without a registry or git source leaves
    /// the seed in both Cargo layouts, as do its copies of built programs at the top of `debug/`;
    /// the registry package's fingerprint, every unit output and the store stay, and a link where
    /// a fingerprint folder would be is removed without being followed.
    #[test]
    fn build_cache_seed_drops_what_cargo_knows_of_local_packages() {
        const LOCAL_LOCK: &str = "version = 4\n\n[[package]]\nname = \"dep-a\"\n\
            version = \"0.1.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n\
            [[package]]\nname = \"fixture\"\nversion = \"0.1.0\"\ndependencies = [\"dep-a\"]\n";
        const H: &str = "0123456789abcdef";
        const H2: &str = "fedcba9876543210";
        struct Row {
            name: &'static str,
            /// Files written into the operator's target, `{t}` standing for its path.
            files: Vec<(String, String)>,
            /// Links to a folder outside the target that holds `canary`.
            links: Vec<String>,
            gone: Vec<String>,
            kept: Vec<String>,
        }
        let uplifted = |extra: &str| {
            vec![
                ("debug/.cargo-lock".to_string(), String::new()),
                ("debug/fixture-bin".to_string(), "\x7fELF".to_string()),
                (
                    "debug/fixture-bin.d".to_string(),
                    format!("{{t}}/debug/fixture-bin: /checkout-a/src/main.rs\n{extra}"),
                ),
                (
                    "debug/examples/ex.d".to_string(),
                    "{t}/debug/examples/ex: examples/ex.rs\n".to_string(),
                ),
                ("debug/examples/ex".to_string(), "\x7fELF".to_string()),
            ]
        };
        let owned = |rels: &[&str]| rels.iter().map(|rel| rel.to_string()).collect::<Vec<_>>();
        let old = |links: Vec<String>, gone: &[&str], kept: &[&str]| {
            let mut files = uplifted(&format!("{{t}}/debug/deps/fixture-{H}: src/main.rs\n"));
            for (rel, text) in [
                (format!("debug/.fingerprint/fixture-{H}/bin-fixture"), "1"),
                (
                    format!("debug/.fingerprint/fixture-{H}/bin-fixture.json"),
                    "{}",
                ),
                (format!("debug/.fingerprint/dep-a-{H2}/lib-dep_a"), "2"),
                ("debug/.fingerprint/fixture-notahash/x".to_string(), "3"),
                (format!("debug/deps/fixture-{H}"), "\x7fELF"),
            ] {
                files.push((rel, text.to_string()));
            }
            files.push((
                format!("debug/deps/fixture-{H}.d"),
                format!("{{t}}/debug/deps/fixture-{H}: src/main.rs\n"),
            ));
            (files, links, owned(gone), owned(kept))
        };
        let new = |links: Vec<String>, gone: &[&str], kept: &[&str]| {
            let mut files = uplifted("");
            for (rel, text) in [
                (
                    format!("debug/build/fixture/{H}/fingerprint/bin-fixture"),
                    "1",
                ),
                (format!("debug/build/fixture/{H}/out/fixture"), "\x7fELF"),
                (format!("debug/build/dep-a/{H2}/fingerprint/lib-dep_a"), "2"),
                (format!("debug/build/dep-a/{H2}/out/libdep_a.rlib"), "rlib"),
            ] {
                files.push((rel, text.to_string()));
            }
            files.push((
                format!("debug/build/fixture/{H}/out/fixture.d"),
                format!("{{t}}/debug/build/fixture/{H}/out/fixture: src/main.rs\n"),
            ));
            (files, links, owned(gone), owned(kept))
        };
        let always_gone = [
            "debug/fixture-bin",
            "debug/fixture-bin.d",
            "debug/examples/ex",
            "debug/examples/ex.d",
        ];
        let rows = [
            (
                "before 1.100",
                old(
                    Vec::new(),
                    &[&format!("debug/.fingerprint/fixture-{H}")],
                    &[
                        &format!("debug/.fingerprint/dep-a-{H2}/lib-dep_a"),
                        "debug/.fingerprint/fixture-notahash/x",
                        &format!("debug/deps/fixture-{H}"),
                        &format!("debug/deps/fixture-{H}.d"),
                    ],
                ),
            ),
            (
                "1.100 and later",
                new(
                    Vec::new(),
                    &[&format!("debug/build/fixture/{H}/fingerprint")],
                    &[
                        &format!("debug/build/dep-a/{H2}/fingerprint/lib-dep_a"),
                        &format!("debug/build/dep-a/{H2}/out/libdep_a.rlib"),
                        &format!("debug/build/fixture/{H}/out/fixture"),
                        &format!("debug/build/fixture/{H}/out/fixture.d"),
                    ],
                ),
            ),
            (
                "before 1.100, .fingerprint a link",
                old(
                    vec!["debug/.fingerprint-link".to_string()],
                    &["debug/.fingerprint"],
                    &[&format!("debug/deps/fixture-{H}")],
                ),
            ),
            (
                "1.100 and later, a unit's fingerprint a link",
                new(
                    vec![format!("debug/build/fixture/{H}/fingerprint-link")],
                    &[&format!("debug/build/fixture/{H}/fingerprint")],
                    &[&format!("debug/build/dep-a/{H2}/fingerprint/lib-dep_a")],
                ),
            ),
        ]
        .map(|(name, (files, links, gone, kept))| Row {
            name,
            files,
            links,
            gone,
            kept,
        });

        for row in rows {
            let fixture = Fixture::new();
            std::fs::write(&fixture.lockfile, LOCAL_LOCK).unwrap();
            let t = fixture.target.display().to_string();
            for (rel, text) in &row.files {
                let path = fixture.target.join(rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, text.replace("{t}", &t)).unwrap();
            }
            let outside = fixture.root.join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::write(outside.join("canary"), b"keep").unwrap();
            for link in &row.links {
                // `<folder>-link` names the folder the link takes the place of.
                let at = fixture.target.join(link.strip_suffix("-link").unwrap());
                if at.exists() {
                    std::fs::remove_dir_all(&at).unwrap();
                }
                std::fs::create_dir_all(at.parent().unwrap()).unwrap();
                symlink(&outside, &at).unwrap();
            }
            let added = fixture.add().unwrap();
            let before = digest(&added.entry);
            let (workdir, home) = fixture.session("a", Some(LOCAL_LOCK.as_bytes()));
            let seed = fixture.seed(&workdir, &home, u64::MAX).unwrap();
            let name = row.name;
            assert_eq!(seed.report.outcome, SeedOutcome::Seeded, "{name}");
            assert_eq!(seed.report.files, added.record.files, "{name}");
            assert_eq!(seed.report.bytes, added.record.bytes, "{name}");
            let seeded = home.path().join(SEED_TARGET_REL);
            for rel in row.gone.iter().map(String::as_str).chain(always_gone) {
                assert!(
                    std::fs::symlink_metadata(seeded.join(rel)).is_err(),
                    "{name}: {rel} is still in the seed"
                );
            }
            for rel in row
                .kept
                .iter()
                .chain([&"debug/deps/libdep_a.rlib".to_string()])
            {
                assert!(seeded.join(rel).is_file(), "{name}: {rel} left the seed");
            }
            assert!(seeded.join("debug/.cargo-lock").is_file(), "{name}");
            assert_eq!(
                std::fs::read(outside.join("canary")).unwrap(),
                b"keep",
                "{name}"
            );
            assert_eq!(digest(&added.entry), before, "{name}");
            assert!(home.take_refusals().is_empty(), "{name}");
        }
    }
}
