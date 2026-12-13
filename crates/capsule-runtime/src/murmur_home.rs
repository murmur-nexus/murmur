//! The murmur home, `~/.murmur`, and the modes of what it holds.
//!
//! Every writer under the home holds `~/.murmur` itself at [`MURMUR_HOME_DIR_MODE`] before it
//! creates anything beneath it, so a store directory is never reachable through a home the umask
//! left `0755`. Files that hold a secret go through [`write_private_file`], which lands them at
//! [`PRIVATE_FILE_MODE`] by rename.
//!
//! [`audit_murmur_home`] is the read-only half: it reports the mode of every entry and every wider
//! than expected path under an owner-only one, for `mur doctor`. It reads metadata only, never a
//! file's contents, and changes nothing.

use std::path::{Path, PathBuf};

use murmur_artifact::{security_warning_link, W_SEC_028};

/// Mode `~/.murmur` and every owner-only directory beneath it are held at.
pub const MURMUR_HOME_DIR_MODE: u32 = 0o700;

/// Mode every owner-only file under `~/.murmur` is held at.
pub const PRIVATE_FILE_MODE: u32 = 0o600;

/// The most wide descendants one entry's report lists; the rest are counted in
/// `HomeEntryState::Present::wide_descendants_omitted`.
const WIDE_DESCENDANT_CAP: usize = 20;

/// Resolve `~/.murmur`, create it at [`MURMUR_HOME_DIR_MODE`] if missing, and strip every group
/// and other bit from it whether or not this call created it.
///
/// An existing home keeps the owner bits it has: a home the owner closed to `0500` stays closed,
/// so every write beneath it fails and reports, rather than the runtime reopening it.
///
/// Errors when `HOME` is unset or relative, when the path is not a directory, or when the
/// directory cannot be created or its mode set. Each caller wraps the reason in its own error
/// type.
pub fn ensure_murmur_home() -> Result<PathBuf, String> {
    let home = crate::state_store::murmur_home_dir()?;
    ensure_murmur_home_at(&home)?;
    Ok(home)
}

/// [`ensure_murmur_home`] for a murmur home its caller already resolved.
pub fn ensure_murmur_home_at(home: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    let located = |reason: String| format!("{}: {reason}", home.display());
    match std::fs::metadata(home) {
        Ok(metadata) if !metadata.is_dir() => return Err(located("not a directory".to_string())),
        Ok(metadata) => {
            let mode = metadata.permissions().mode() & 0o777;
            let narrowed = mode & MURMUR_HOME_DIR_MODE;
            if narrowed != mode {
                std::fs::set_permissions(home, std::fs::Permissions::from_mode(narrowed))
                    .map_err(|err| located(format!("failed to set mode {narrowed:04o}: {err}")))?;
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            hold_private_dir(home).map_err(located)?;
        }
        Err(err) => return Err(located(err.to_string())),
    }
    Ok(())
}

/// The name prefix of a store folder being assembled, or of an entry being replaced: never read as
/// an entry.
pub const PARTIAL_PREFIX: &str = ".partial-";

/// A store entry being assembled: an owner-only `<store_root>/.partial-<random>/`, removed when
/// dropped unless [`Self::keep`] was called once it was renamed into place.
#[derive(Debug)]
pub struct PartialDir {
    dir: PathBuf,
    kept: bool,
}

impl PartialDir {
    /// Creates a fresh owner-only `.partial-*` folder under `store_root`.
    pub fn create(store_root: &Path) -> std::io::Result<Self> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let dir = partial_name(store_root)?;
        std::fs::DirBuilder::new()
            .mode(MURMUR_HOME_DIR_MODE)
            .create(&dir)?;
        let partial = Self { dir, kept: false };
        std::fs::set_permissions(
            &partial.dir,
            std::fs::Permissions::from_mode(MURMUR_HOME_DIR_MODE),
        )?;
        Ok(partial)
    }

    /// The folder being assembled.
    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// Leaves the folder where it was renamed to: dropping no longer removes it.
    pub fn keep(&mut self) {
        self.kept = true;
    }
}

impl Drop for PartialDir {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// A fresh `<store_root>/.partial-<random>` name. Creates nothing.
pub fn partial_name(store_root: &Path) -> std::io::Result<PathBuf> {
    let mut random = [0u8; 8];
    getrandom::fill(&mut random)
        .map_err(|error| std::io::Error::other(format!("no randomness for a name: {error}")))?;
    Ok(store_root.join(format!(
        "{PARTIAL_PREFIX}{:016x}",
        u64::from_be_bytes(random)
    )))
}

/// Create `path` if missing and hold it at [`MURMUR_HOME_DIR_MODE`]. Only `path` itself gets the
/// mode; a missing ancestor is created under the umask, so callers hold each level oldest first.
pub fn hold_private_dir(path: &Path) -> Result<(), String> {
    crate::state_store::ensure_private_dir(path, MURMUR_HOME_DIR_MODE)
}

/// Why `HOME` cannot hold `~/.murmur`, and with it a session's runtime and records directories.
///
/// The one answer every launch and every reader of a records group gives: `mur` renders it as
/// `E-IO-004`, and nothing is written anywhere when it is returned.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HomeUnusable {
    #[error(
        "HOME is not set, so there is no ~/.murmur to hold this session's runtime and records \
         directories"
    )]
    NotSet,
    #[error(
        "HOME is '{0}', which is not an absolute path, so there is no ~/.murmur to hold this \
         session's runtime and records directories"
    )]
    NotAbsolute(String),
    #[error("~/.murmur ({}) cannot hold this session's runtime and records directories: {reason}", path.display())]
    CannotHold { path: PathBuf, reason: String },
}

/// What an operator sets to clear any [`HomeUnusable`].
pub const HOME_UNUSABLE_HINT: &str = "set HOME to the absolute path of a directory you own, in \
                                      which ~/.murmur exists or can be created as a 0700 directory";

/// `~/.murmur`, when `HOME` names an absolute path in which it exists as a directory this process
/// can create entries in, or can be created. Creates nothing.
///
/// Also refuses a `~/.murmur/sessions` or `~/.murmur/records` that exists and is not such a
/// directory, the two places every launch creates something beneath.
pub fn usable_murmur_home() -> Result<PathBuf, HomeUnusable> {
    let home = home_path()?;
    let murmur_home = home.join(".murmur");
    let cannot_hold = |reason: String| HomeUnusable::CannotHold {
        path: murmur_home.clone(),
        reason,
    };
    for sub in [
        crate::runtime_dir::SESSIONS_DIR_NAME,
        crate::records_dir::RECORDS_DIR_NAME,
    ] {
        let path = murmur_home.join(sub);
        if std::fs::symlink_metadata(&path).is_ok() {
            writable_dir(&path)
                .map_err(|reason| cannot_hold(format!("{}: {reason}", path.display())))?;
        }
    }
    if std::fs::symlink_metadata(&murmur_home).is_ok() {
        writable_dir(&murmur_home).map_err(cannot_hold)?;
    } else {
        writable_dir(&home)
            .map_err(|reason| cannot_hold(format!("HOME {}: {reason}", home.display())))?;
    }
    Ok(murmur_home)
}

/// `HOME`, when it is set, non-empty and absolute. Checks and creates nothing.
///
/// The one place the runtime reads `HOME`; every caller either checks `~/.murmur` further
/// ([`usable_murmur_home`]) or wraps the reason in its own error.
pub(crate) fn home_path() -> Result<PathBuf, HomeUnusable> {
    let home = match std::env::var_os("HOME").filter(|home| !home.is_empty()) {
        None => return Err(HomeUnusable::NotSet),
        Some(home) => PathBuf::from(home),
    };
    if !home.is_absolute() {
        return Err(HomeUnusable::NotAbsolute(home.display().to_string()));
    }
    Ok(home)
}

/// `Ok` when `path` is a directory this process may create entries in.
pub(crate) fn writable_dir(path: &Path) -> Result<(), String> {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err("not a directory".to_string()),
        Err(error) => return Err(error.to_string()),
    }
    rustix::fs::access(
        path,
        rustix::fs::Access::WRITE_OK | rustix::fs::Access::EXEC_OK,
    )
    .map_err(|errno| format!("cannot be written ({})", std::io::Error::from(errno)))
}

/// Replace `target` with `contents` at [`PRIVATE_FILE_MODE`].
///
/// Staged beside `target` and renamed over it, so a reader sees the old file or the new one, and
/// the inode changes on every write — which is how a running capsule's credential stamp notices a
/// `mur config set -g`. The mode is set on the staged file before the rename, so the new contents
/// are never visible at a wider mode. The parent directory must already exist.
pub fn write_private_file(target: &Path, contents: &[u8]) -> Result<(), String> {
    crate::retention::StagedRewrite::stage_with_mode(
        target,
        contents,
        Some(PRIVATE_FILE_MODE),
        crate::retention::Durability::Synced,
    )?
    .commit()
}

/// The identity and last change of a file, as `fstat(2)` reports them on an open handle: device,
/// inode, size, owner, mode, mtime and ctime.
///
/// The kernel sets ctime to the current time on every write, truncate, chmod, chown and rename of
/// the inode, and nothing without `CAP_SYS_TIME` can set it back, so a file changed or replaced
/// since its stamp was taken has a different stamp even when its mtime was restored. Where ctime
/// has timer-tick resolution, as on Linux before 6.13, a same-size write within one tick of the
/// stamp can keep it.
///
/// Its `Display` form is recorded on disk beside each compiled form and in each host facts entry,
/// so changing the format makes every recorded stamp miss once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileStamp {
    dev: u64,
    ino: u64,
    len: u64,
    uid: u32,
    pub(crate) mode: u32,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl FileStamp {
    pub(crate) fn of(metadata: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;

        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            len: metadata.len(),
            uid: metadata.uid(),
            mode: metadata.mode(),
            mtime: (metadata.mtime(), metadata.mtime_nsec()),
            ctime: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

impl std::fmt::Display for FileStamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} {} {} {} {:o} {}.{:09} {}.{:09}",
            self.dev,
            self.ino,
            self.len,
            self.uid,
            self.mode,
            self.mtime.0,
            self.mtime.1,
            self.ctime.0,
            self.ctime.1,
        )
    }
}

/// `<home>/<name>`, a cache directory of this uid held owner-only, and whether this call found
/// it wider than that and emptied it; `None` when it cannot be used. `reachable` says whether a
/// directory can be written from the capsule being staged: a `home` or directory it reaches is
/// neither read nor written. Only `create` touches the disk: it holds the directory owner-only,
/// as every other writer under the home does, and creates or narrows nothing through a symlink.
/// The home is checked before anything is created beneath it and the directory again after.
///
/// A directory `create` finds wider than owner-only is narrowed and emptied of everything but
/// subdirectories: while it was wide, another uid could have planted or hard-linked an entry that
/// passes every per-file check of [`open_private`].
pub(crate) fn private_subdir(
    home: &Path,
    name: &str,
    create: bool,
    reachable: impl Fn(&Path) -> bool,
) -> Option<(PathBuf, bool)> {
    let (dir, widened) = narrowed_subdir(home, name, create, reachable)?;
    if widened {
        for (path, _) in direct_files(&dir) {
            let _ = std::fs::remove_file(path);
        }
    }
    Some((dir, widened))
}

/// [`private_subdir`] without the emptying, for files that cannot be rebuilt: a directory found
/// wider than owner-only is narrowed and keeps what it holds, so each file needs its own owner
/// and mode check. The flag says whether this call found it wider.
pub(crate) fn narrowed_subdir(
    home: &Path,
    name: &str,
    create: bool,
    reachable: impl Fn(&Path) -> bool,
) -> Option<(PathBuf, bool)> {
    if reachable(home) {
        return None;
    }
    let dir = home.join(name);
    let mut widened = false;
    if create {
        // `hold_private_dir` sets the mode through a symlink, so it only ever sees a real
        // directory or a missing path.
        match std::fs::symlink_metadata(&dir) {
            Ok(metadata) if metadata.is_dir() => widened = !held_private(&dir),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            _ => return None,
        }
        hold_private_dir(&dir).ok()?;
    }
    if !held_private(&dir) || reachable(&dir) {
        return None;
    }
    Some((dir, widened))
}

/// Whether `dir` is `root` or lies beneath it once both are resolved. A `dir` that cannot be
/// resolved, or a `root` that cannot be resolved for any reason but not existing, counts as
/// reachable.
pub(crate) fn reachable_from(dir: &Path, root: &Path) -> bool {
    match (dir.canonicalize(), root.canonicalize()) {
        (Ok(dir), Ok(root)) => dir.starts_with(root),
        (Ok(_), Err(err)) => err.kind() != std::io::ErrorKind::NotFound,
        (Err(_), _) => true,
    }
}

/// Whether `dir` itself, not a symlink to it, is a directory of this uid in the state
/// [`hold_private_dir`] leaves it in.
pub(crate) fn held_private(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir).is_ok_and(|metadata| {
        metadata.is_dir() && owned_within(&metadata, current_euid(), MURMUR_HOME_DIR_MODE)
    })
}

/// Whether `metadata` belongs to `euid` and grants no permission bit beyond `allowed`.
pub(crate) fn owned_within(metadata: &std::fs::Metadata, euid: u32, allowed: u32) -> bool {
    use std::os::unix::fs::MetadataExt;

    metadata.uid() == euid && !is_wider_than(metadata.mode(), allowed)
}

#[allow(unsafe_code)]
pub(crate) fn current_euid() -> u32 {
    // SAFETY: `geteuid` takes no arguments, touches no memory of the caller and cannot fail.
    unsafe { libc::geteuid() }
}

/// `path` opened for reading, when it is a regular file of this uid at [`PRIVATE_FILE_MODE`] or
/// narrower. Does not follow a symlink on the final component, does not block on a FIFO, and
/// checks the owner, type and mode on the open handle.
pub(crate) fn open_private(path: &Path) -> Option<(std::fs::File, std::fs::Metadata)> {
    let (file, metadata) = crate::resource_plane::open_no_follow(path).ok()?;
    (metadata.is_file() && owned_within(&metadata, current_euid(), PRIVATE_FILE_MODE))
        .then_some((file, metadata))
}

/// Every direct entry of `dir` that is not a directory, with its `lstat` metadata. Never recurses,
/// never follows a symlink, and skips an entry it cannot read.
pub(crate) fn direct_files(dir: &Path) -> impl Iterator<Item = (PathBuf, std::fs::Metadata)> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            let metadata = std::fs::symlink_metadata(&path).ok()?;
            (!metadata.is_dir()).then_some((path, metadata))
        })
}

/// Whether `mode` grants any permission bit `allowed` does not.
pub fn is_wider_than(mode: u32, allowed: u32) -> bool {
    (mode & 0o777) & !allowed != 0
}

/// What one top-level entry of `~/.murmur` is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HomeEntryKind {
    Home,
    Config,
    DeployKeys,
    DeployStaging,
    Deployments,
    Spend,
    Conversations,
    Running,
    State,
    Artifacts,
    CompiledForms,
    HostFacts,
    BinaryCache,
    Formations,
    Sessions,
    Records,
    Programs,
    Keys,
    BuildCache,
    TokenTables,
    OAuth,
    /// A top-level name this build writes nothing under.
    Unrecognised(String),
}

impl HomeEntryKind {
    /// Every kind with a fixed name, in the order the audit reports them after the home itself.
    const KNOWN: [HomeEntryKind; 20] = [
        Self::Config,
        Self::DeployKeys,
        Self::DeployStaging,
        Self::Deployments,
        Self::Spend,
        Self::Conversations,
        Self::Running,
        Self::State,
        Self::Artifacts,
        Self::CompiledForms,
        Self::HostFacts,
        Self::BinaryCache,
        Self::Formations,
        Self::Sessions,
        Self::Records,
        Self::Programs,
        Self::Keys,
        Self::BuildCache,
        Self::TokenTables,
        Self::OAuth,
    ];

    /// The entry's name under `~/.murmur`, or `None` for the home itself.
    pub fn file_name(&self) -> Option<&str> {
        Some(match self {
            Self::Home => return None,
            Self::Config => "config.yaml",
            Self::DeployKeys => "deploy_keys",
            Self::DeployStaging => "deploy_staging",
            Self::Deployments => "deployments.json",
            Self::Spend => "spend",
            Self::Conversations => "conversations",
            Self::Running => "running",
            Self::State => "state",
            Self::Artifacts => "artifacts",
            Self::CompiledForms => "compiled",
            Self::HostFacts => "host_facts",
            Self::BinaryCache => "bin",
            Self::Formations => crate::formation_launch::FORMATIONS_DIR,
            Self::Sessions => crate::runtime_dir::SESSIONS_DIR_NAME,
            Self::Records => crate::records_dir::RECORDS_DIR_NAME,
            Self::Programs => crate::pinned_programs::PROGRAMS_DIR,
            Self::Keys => crate::record_seal::KEYS_DIR,
            Self::BuildCache => crate::build_cache::BUILD_CACHE_DIR,
            Self::TokenTables => crate::token_table::TOKEN_TABLES_DIR,
            Self::OAuth => crate::oauth_state::OAUTH_DIR,
            Self::Unrecognised(name) => name,
        })
    }

    /// What the entry holds, as a noun phrase that completes "`<path>` holds …".
    pub fn holds(&self) -> &'static str {
        match self {
            Self::Home => "the murmur home",
            Self::Config => "provider credentials",
            Self::DeployKeys => "SSH private keys",
            Self::DeployStaging => "deployment staging copies",
            Self::Deployments => "deployment records",
            Self::Spend => "the machine spend ledger",
            Self::Conversations => "conversation records",
            Self::Running => "running-capsule records",
            Self::State => "capsule state stores",
            Self::Artifacts => "installed artifacts",
            Self::CompiledForms => "compiled WASM cache",
            Self::HostFacts => "facts about allowlisted host binaries",
            Self::BinaryCache => "cached mur binaries",
            Self::Formations => "formation members' working directories",
            Self::Sessions => "running sessions' runtime directories",
            Self::Records => "every session's trace, logs, eval scores and delegation outcome",
            Self::Programs => "pinned program downloads",
            Self::Keys => "the record-seal key",
            Self::BuildCache => "imported Cargo build caches",
            Self::TokenTables => "the shared cl100k token table",
            Self::OAuth => "OAuth refresh and access tokens",
            Self::Unrecognised(_) => "something not recognised by this build",
        }
    }

    /// How long what the entry holds is kept, as a clause that follows [`Self::holds`] after a
    /// comma, or `None` for an entry `mur` never removes on its own.
    pub fn kept(&self) -> Option<&'static str> {
        match self {
            Self::Formations => Some(
                "each kept until its formation has ended and the entry member's trace.retain \
                 expires it",
            ),
            Self::Sessions => Some(
                "each removed when its session ends, and by the next launch when a session \
                 ended without removing its own",
            ),
            Self::Records => Some(
                "each kept after its session ends, until its capsule's trace.retain expires it",
            ),
            _ => None,
        }
    }

    /// Whether deleting the entry loses nothing, because `mur` writes it again when it needs it.
    ///
    /// `formations/` is not: deleting an ended formation's directory stops nothing, but its peers'
    /// traces go with it and are never written again.
    pub fn safe_to_delete(&self) -> bool {
        matches!(
            self,
            Self::CompiledForms | Self::HostFacts | Self::TokenTables
        )
    }

    /// Whether the entry, and everything beneath it down to [`Self::private_depth`], is expected
    /// to be owner-only.
    pub fn expected_private(&self) -> bool {
        !matches!(
            self,
            Self::Artifacts | Self::BinaryCache | Self::Unrecognised(_)
        )
    }

    /// The widest mode a regular file beneath the entry may have: [`PRIVATE_FILE_MODE`], or
    /// `0700` under `programs/` and `build-cache/`, whose files keep their owner execute bit.
    pub fn allowed_file_mode(&self) -> u32 {
        match self {
            Self::Programs | Self::BuildCache => crate::pinned_programs::EXECUTABLE_FILE_MODE,
            // `record-seal.pub` is world-readable by design; the seed beside it is refused by
            // every launch at any group or other bit ([`crate::record_seal::HostKey`]).
            Self::Keys => crate::record_seal::PUBLIC_KEY_MODE,
            _ => PRIVATE_FILE_MODE,
        }
    }

    /// How many directory levels below the entry the audit holds owner-only, or `None` for every
    /// level.
    ///
    /// `formations/<frm_id>/<member>/` is held at two: the launcher makes those directories
    /// owner-only, and below them is a member's ordinary working directory, whose sessions are
    /// written at the umask's modes like any `--workdir`. The owner-only member directory is what
    /// keeps them from other accounts, so walking further reports every file a session writes.
    pub fn private_depth(&self) -> Option<usize> {
        match self {
            Self::Formations => Some(2),
            // `sessions/<id>/` and the three directories in it are created owner-only; below
            // them are the runtime's own files, written at the umask's modes.
            Self::Sessions => Some(2),
            // `records/<first component of a workdir root>/` is held owner-only; the rest of the
            // mirrored path and each `<session-id>/` are created owner-only too, at a depth that
            // varies with the workdir, and below them are the runtime's own files at the umask's
            // modes. The owner-only `records/` is what keeps them from other accounts.
            Self::Records => Some(1),
            _ => None,
        }
    }
}

/// A path under an owner-only entry whose mode grants more than it should.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WideEntry {
    pub path: PathBuf,
    /// Permission bits only, `& 0o777`.
    pub mode: u32,
    /// [`MURMUR_HOME_DIR_MODE`] for a directory, [`PRIVATE_FILE_MODE`] for a file.
    pub allowed: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HomeEntryState {
    Absent,
    Present {
        /// Permission bits only, `& 0o777`, from `lstat`.
        mode: u32,
        /// Whether the entry itself is wider than its kind allows. Always `false` for a kind that
        /// is not [`HomeEntryKind::expected_private`], and for a symlink.
        wide: bool,
        /// Wide paths beneath an owner-only directory, depth first, at most
        /// [`WIDE_DESCENDANT_CAP`].
        wide_descendants: Vec<WideEntry>,
        /// Wide paths found beyond the cap.
        wide_descendants_omitted: usize,
    },
    /// `lstat` failed for a reason other than the entry not existing.
    Unreadable {
        error: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeEntryReport {
    pub path: PathBuf,
    pub kind: HomeEntryKind,
    pub state: HomeEntryState,
}

impl HomeEntryReport {
    /// The mode this entry is held to: [`MURMUR_HOME_DIR_MODE`] for a directory,
    /// [`PRIVATE_FILE_MODE`] otherwise.
    pub fn allowed(&self) -> u32 {
        allowed_for(&self.path)
    }
}

/// Report `murmur_home` and every entry in it.
///
/// The home first, then every [`HomeEntryKind`] with a fixed name, absent ones included, then
/// every other top-level name, sorted. Owner-only directories are walked without following
/// symlinks; entries that are not expected to be owner-only get their mode and nothing else.
/// Reads metadata only and changes nothing on disk.
pub fn audit_murmur_home(murmur_home: &Path) -> Vec<HomeEntryReport> {
    let mut reports = vec![report_entry(murmur_home.to_path_buf(), HomeEntryKind::Home)];

    for kind in HomeEntryKind::KNOWN {
        let name = kind.file_name().expect("a known kind has a fixed name");
        reports.push(report_entry(murmur_home.join(name), kind));
    }

    let mut others: Vec<String> = std::fs::read_dir(murmur_home)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| {
                    !HomeEntryKind::KNOWN
                        .iter()
                        .any(|kind| kind.file_name() == Some(name.as_str()))
                })
                .collect()
        })
        .unwrap_or_default();
    others.sort();
    for name in others {
        reports.push(report_entry(
            murmur_home.join(&name),
            HomeEntryKind::Unrecognised(name),
        ));
    }

    reports
}

fn report_entry(path: PathBuf, kind: HomeEntryKind) -> HomeEntryReport {
    use std::os::unix::fs::PermissionsExt;

    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return HomeEntryReport {
                path,
                kind,
                state: HomeEntryState::Absent,
            }
        }
        Err(err) => {
            return HomeEntryReport {
                path,
                kind,
                state: HomeEntryState::Unreadable {
                    error: err.to_string(),
                },
            }
        }
    };
    let mode = metadata.permissions().mode() & 0o777;
    let private = kind.expected_private();
    let file_type = metadata.file_type();
    let wide =
        private && !file_type.is_symlink() && is_wider_than(mode, allowed_for_type(file_type));

    let mut wide_descendants = Vec::new();
    let mut omitted = 0;
    // The home's own entries are reported one by one, so only an entry below it is walked.
    if private && file_type.is_dir() && kind != HomeEntryKind::Home {
        collect_wide_descendants(
            &path,
            kind.private_depth(),
            kind.allowed_file_mode(),
            &mut wide_descendants,
            &mut omitted,
        );
    }

    HomeEntryReport {
        path,
        kind,
        state: HomeEntryState::Present {
            mode,
            wide,
            wide_descendants,
            wide_descendants_omitted: omitted,
        },
    }
}

/// Wide paths beneath `dir`, `depth` levels down, or every level for `None`.
fn collect_wide_descendants(
    dir: &Path,
    depth: Option<usize>,
    file_allowed: u32,
    found: &mut Vec<WideEntry>,
    omitted: &mut usize,
) {
    use std::os::unix::fs::PermissionsExt;

    if depth == Some(0) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let file_type = metadata.file_type();
        if file_type.is_symlink() || !(file_type.is_dir() || file_type.is_file()) {
            continue;
        }
        let mode = metadata.permissions().mode() & 0o777;
        let allowed = if file_type.is_dir() {
            MURMUR_HOME_DIR_MODE
        } else {
            file_allowed
        };
        if is_wider_than(mode, allowed) {
            if found.len() < WIDE_DESCENDANT_CAP {
                found.push(WideEntry {
                    path: path.clone(),
                    mode,
                    allowed,
                });
            } else {
                *omitted += 1;
            }
        }
        if file_type.is_dir() {
            collect_wide_descendants(
                &path,
                depth.map(|depth| depth - 1),
                file_allowed,
                found,
                omitted,
            );
        }
    }
}

fn allowed_for_type(file_type: std::fs::FileType) -> u32 {
    if file_type.is_dir() {
        MURMUR_HOME_DIR_MODE
    } else {
        PRIVATE_FILE_MODE
    }
}

fn allowed_for(path: &Path) -> u32 {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => allowed_for_type(metadata.file_type()),
        Err(_) => PRIVATE_FILE_MODE,
    }
}

/// The `W-SEC-028` line for a path under `~/.murmur` that holds `holds` and is wider than
/// `allowed`. Names the path and its mode, never its contents.
pub fn wide_entry_warning(path: &Path, holds: &str, mode: u32, allowed: u32) -> String {
    let path = path.display();
    format!(
        "[capsule-runtime] warning[{W_SEC_028}]: {path} holds {holds} and is mode {:04o}, which \
         other accounts on this host can read; run `chmod {:o} {path}` ({})",
        mode & 0o777,
        allowed,
        security_warning_link(W_SEC_028)
    )
}

/// Print `W-SEC-028` when the config file an inference credential was just read from grants any
/// group or other bit. Never a refusal, and never names the value.
pub fn warn_on_wide_credential_file(path: &Path, name: &str, mode: u32) {
    if let Some(warning) = wide_credential_file_warning(path, name, mode) {
        crate::runtime_err!("{warning}");
    }
}

fn wide_credential_file_warning(path: &Path, name: &str, mode: u32) -> Option<String> {
    if !is_wider_than(mode, PRIVATE_FILE_MODE) {
        return None;
    }
    let path = path.display();
    Some(format!(
        "[capsule-runtime] warning[{W_SEC_028}]: the credential credentials.{name} is \
         read from {path}, which is mode {:04o} and readable by other accounts on this host; run \
         `chmod 600 {path}` ({})",
        mode & 0o777,
        security_warning_link(W_SEC_028)
    ))
}

/// Runs one `#[ignore]`d test of this crate in a child process with `HOME` set to `home`.
///
/// `HOME` is process-global, and every staging test in this binary resolves `~/.murmur` from it,
/// so a test that needs a scratch home gets its own process rather than a lock no other test
/// takes. The child test returns without asserting unless [`INNER_HOME_ENV`] is set.
#[cfg(test)]
pub(crate) fn run_with_home(test: &str, home: &Path) {
    finish_with_home(test, spawn_with_home(test, home, &[]));
}

/// Starts the child [`run_with_home`] runs, with `env` set besides `HOME` and
/// [`INNER_HOME_ENV`], and returns it without waiting, so a test can run several at once. Its
/// stdout and stderr are piped; [`finish_with_home`] collects them.
#[cfg(test)]
pub(crate) fn spawn_with_home(
    test: &str,
    home: &Path,
    env: &[(&str, &std::ffi::OsStr)],
) -> std::process::Child {
    let exe = std::env::current_exe().expect("test binary path");
    let mut command = std::process::Command::new(exe);
    command
        .args([
            test,
            "--exact",
            "--ignored",
            "--test-threads=1",
            "--nocapture",
        ])
        .env("HOME", home)
        .env(INNER_HOME_ENV, "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    for (name, value) in env {
        command.env(name, value);
    }
    command
        .spawn()
        .expect("re-exec the test binary with a scratch HOME")
}

/// Waits for a child [`spawn_with_home`] started for `test`, asserts that it ran that one test
/// and passed, and returns its stdout.
#[cfg(test)]
pub(crate) fn finish_with_home(test: &str, child: std::process::Child) -> String {
    let output = child
        .wait_with_output()
        .expect("wait for the scratch-HOME child");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "{test} failed\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}"
    );
    assert!(
        stdout.contains("1 passed"),
        "{test} was not selected\n--- stdout ---\n{stdout}"
    );
    stdout
}

/// Set only in the child [`run_with_home`] starts.
#[cfg(test)]
pub(crate) const INNER_HOME_ENV: &str = "MURMUR_TEST_INNER_HOME";

/// Whether this process is a [`run_with_home`] child.
#[cfg(test)]
pub(crate) fn in_scratch_home() -> bool {
    std::env::var_os(INNER_HOME_ENV).is_some()
}

/// `path`'s permission bits.
#[cfg(test)]
pub(crate) fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::symlink_metadata(path)
        .unwrap_or_else(|err| panic!("{}: {err}", path.display()))
        .permissions()
        .mode()
        & 0o777
}

/// Creates `path` as a directory at `mode`.
#[cfg(test)]
pub(crate) fn wide_dir(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Writes `path` with `contents` at `mode`.
#[cfg(test)]
pub(crate) fn wide_file(path: &Path, contents: &str, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, contents).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn murmur_home_is_wider_than_truth_table() {
        for (mode, allowed, wide) in [
            (0o600, 0o600, false),
            (0o644, 0o600, true),
            (0o640, 0o600, true),
            (0o700, 0o700, false),
            (0o711, 0o700, true),
            (0o400, 0o600, false),
        ] {
            assert_eq!(
                is_wider_than(mode, allowed),
                wide,
                "{mode:04o} against {allowed:04o}"
            );
        }
    }

    #[test]
    fn ensure_murmur_home_creates_and_tightens_the_home_directory() {
        let wide = tempfile::tempdir().unwrap();
        wide_dir(&wide.path().join(".murmur"), 0o755);
        run_with_home(
            "murmur_home::tests::inner_ensure_murmur_home_holds_the_home_at_0700",
            wide.path(),
        );
        assert_eq!(mode_of(&wide.path().join(".murmur")), 0o700);

        let missing = tempfile::tempdir().unwrap();
        run_with_home(
            "murmur_home::tests::inner_ensure_murmur_home_holds_the_home_at_0700",
            missing.path(),
        );
        assert_eq!(mode_of(&missing.path().join(".murmur")), 0o700);

        let closed = tempfile::tempdir().unwrap();
        wide_dir(&closed.path().join(".murmur"), 0o555);
        run_with_home(
            "murmur_home::tests::inner_ensure_murmur_home_holds_the_home_at_0700",
            closed.path(),
        );
        assert_eq!(
            mode_of(&closed.path().join(".murmur")),
            0o500,
            "an owner-closed home loses group and other bits and is not reopened"
        );
    }

    #[test]
    #[ignore = "run by ensure_murmur_home_creates_and_tightens_the_home_directory"]
    fn inner_ensure_murmur_home_holds_the_home_at_0700() {
        if !in_scratch_home() {
            return;
        }
        let home = ensure_murmur_home().unwrap();
        assert!(home.ends_with(".murmur"));
        assert_eq!(mode_of(&home) & 0o077, 0);
    }

    #[test]
    fn murmur_home_write_private_file_replaces_a_wide_file_owner_only() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        wide_file(&path, "old", 0o644);
        let before = std::fs::metadata(&path).unwrap().ino();

        write_private_file(&path, b"new").unwrap();

        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(mode_of(&path), 0o600);
        assert_ne!(std::fs::metadata(&path).unwrap().ino(), before);
    }

    #[test]
    fn murmur_home_write_private_file_is_synced_before_its_rename() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.yaml");
        crate::retention::take_staged_rewrite_journal();

        write_private_file(&path, b"secret").unwrap();

        let journal = crate::retention::take_staged_rewrite_journal();
        assert_eq!(journal.synced, vec![path.clone()]);
        assert_eq!(journal.committed, vec![path]);
    }

    /// Re-runs `test` with `HOME` removed from its environment, on [`run_with_home`]'s terms.
    fn run_without_home(test: &str) {
        let exe = std::env::current_exe().expect("test binary path");
        let output = std::process::Command::new(exe)
            .args([
                test,
                "--exact",
                "--ignored",
                "--test-threads=1",
                "--nocapture",
            ])
            .env_remove("HOME")
            .env(INNER_HOME_ENV, "1")
            .output()
            .expect("re-exec the test binary with no HOME");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{test} failed\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Each way `HOME` cannot hold `~/.murmur` names `HOME` and its cause, and creates nothing.
    #[test]
    fn an_unusable_home_names_home_and_its_cause() {
        run_without_home("murmur_home::tests::an_unset_home_inner");
        let relative = std::path::Path::new("relative-home");
        run_with_home("murmur_home::tests::a_relative_home_inner", relative);
        let closed = tempfile::tempdir().unwrap();
        run_with_home("murmur_home::tests::a_closed_home_inner", closed.path());
    }

    #[test]
    #[ignore = "run by an_unusable_home_names_home_and_its_cause"]
    fn an_unset_home_inner() {
        if !in_scratch_home() {
            return;
        }
        let error = usable_murmur_home().unwrap_err();
        assert_eq!(error, HomeUnusable::NotSet);
        assert_eq!(
            error.to_string(),
            "HOME is not set, so there is no ~/.murmur to hold this session's runtime and \
             records directories"
        );
        assert!(crate::runtime_dir::sessions_dir().is_err());
        assert!(crate::records_dir::records_group(Path::new("/w")).is_err());
    }

    #[test]
    #[ignore = "run by an_unusable_home_names_home_and_its_cause"]
    fn a_relative_home_inner() {
        if !in_scratch_home() {
            return;
        }
        let error = usable_murmur_home().unwrap_err();
        assert_eq!(
            error.to_string(),
            "HOME is 'relative-home', which is not an absolute path, so there is no ~/.murmur to \
             hold this session's runtime and records directories"
        );
        assert!(!Path::new("relative-home").exists());
    }

    #[test]
    #[ignore = "run by an_unusable_home_names_home_and_its_cause"]
    fn a_closed_home_inner() {
        if !in_scratch_home() {
            return;
        }
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let murmur = home.join(".murmur");
        std::fs::create_dir(&murmur).unwrap();
        std::fs::set_permissions(&murmur, std::fs::Permissions::from_mode(0o500)).unwrap();
        // Root writes through any mode, and then there is nothing to refuse.
        if std::fs::write(murmur.join("probe"), b"x").is_err() {
            let error = usable_murmur_home().unwrap_err();
            let text = error.to_string();
            assert!(
                text.starts_with(&format!(
                    "~/.murmur ({}) cannot hold this session's runtime and records directories: ",
                    murmur.display()
                )),
                "{text}"
            );
            assert!(text.contains("cannot be written"), "{text}");
        }
        std::fs::set_permissions(&murmur, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(usable_murmur_home().unwrap(), murmur);
    }

    #[test]
    fn murmur_home_audit_reports_absent_entries_in_kind_order() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join(".murmur");

        let reports = audit_murmur_home(&home);

        assert_eq!(reports.len(), 21);
        assert_eq!(reports[0].kind, HomeEntryKind::Home);
        assert_eq!(reports[1].kind, HomeEntryKind::Config);
        assert_eq!(reports[10].kind, HomeEntryKind::CompiledForms);
        assert_eq!(reports[11].kind, HomeEntryKind::HostFacts);
        assert_eq!(reports[11].path, home.join("host_facts"));
        assert_eq!(reports[12].kind, HomeEntryKind::BinaryCache);
        assert_eq!(reports[13].kind, HomeEntryKind::Formations);
        assert_eq!(reports[14].kind, HomeEntryKind::Sessions);
        assert_eq!(reports[15].kind, HomeEntryKind::Records);
        assert_eq!(reports[16].kind, HomeEntryKind::Programs);
        assert_eq!(reports[16].path, home.join("programs"));
        assert_eq!(reports[17].kind, HomeEntryKind::Keys);
        assert_eq!(reports[17].path, home.join("keys"));
        assert_eq!(reports[18].kind, HomeEntryKind::BuildCache);
        assert_eq!(reports[18].path, home.join("build-cache"));
        assert_eq!(reports[19].kind, HomeEntryKind::TokenTables);
        assert_eq!(reports[19].path, home.join("token_tables"));
        assert_eq!(reports[20].kind, HomeEntryKind::OAuth);
        assert_eq!(reports[20].path, home.join("oauth"));
        assert!(reports
            .iter()
            .all(|report| report.state == HomeEntryState::Absent));
    }

    /// `token_tables/` holds the shared cl100k token table, is owner-only with `0600` files, and
    /// is safe to delete: the next `mur install`, `mur precompile` or counting launch writes it.
    #[test]
    fn murmur_home_token_tables_entry_is_private_and_safe_to_delete() {
        assert_eq!(HomeEntryKind::TokenTables.file_name(), Some("token_tables"));
        assert_eq!(
            HomeEntryKind::TokenTables.holds(),
            "the shared cl100k token table"
        );
        assert_eq!(HomeEntryKind::TokenTables.kept(), None);
        assert!(HomeEntryKind::TokenTables.expected_private());
        assert!(HomeEntryKind::TokenTables.safe_to_delete());
        assert_eq!(
            HomeEntryKind::TokenTables.allowed_file_mode(),
            PRIVATE_FILE_MODE
        );
        assert_eq!(HomeEntryKind::TokenTables.private_depth(), None);
    }

    /// `build-cache/` holds imported Cargo build caches, is kept until removed by hand, and an
    /// entry as `mur build-cache add` writes it — `0700` directories and executables, `0600`
    /// files — is not wide; a group-readable file under it is.
    #[test]
    fn murmur_home_build_cache_entry_names_the_store_and_allows_owner_executables() {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(HomeEntryKind::BuildCache.file_name(), Some("build-cache"));
        assert_eq!(
            HomeEntryKind::BuildCache.holds(),
            "imported Cargo build caches"
        );
        assert_eq!(HomeEntryKind::BuildCache.kept(), None);
        assert!(HomeEntryKind::BuildCache.expected_private());
        assert!(!HomeEntryKind::BuildCache.safe_to_delete());

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join(".murmur");
        let target = home.join("build-cache").join("ab12").join("target");
        std::fs::create_dir_all(&target).unwrap();
        for dir in [
            home.clone(),
            home.join("build-cache"),
            home.join("build-cache/ab12"),
            target.clone(),
        ] {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let build_script = target.join("build-script-build");
        std::fs::write(&build_script, b"x").unwrap();
        std::fs::set_permissions(&build_script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let rlib = target.join("libdep_a.rlib");
        std::fs::write(&rlib, b"x").unwrap();
        std::fs::set_permissions(&rlib, std::fs::Permissions::from_mode(0o600)).unwrap();

        let report = |reports: Vec<HomeEntryReport>| {
            reports
                .into_iter()
                .find(|report| report.kind == HomeEntryKind::BuildCache)
                .unwrap()
        };
        match report(audit_murmur_home(&home)).state {
            HomeEntryState::Present {
                wide,
                wide_descendants,
                ..
            } => {
                assert!(!wide);
                assert!(wide_descendants.is_empty(), "{wide_descendants:?}");
            }
            other => panic!("unexpected state: {other:?}"),
        }

        std::fs::set_permissions(&rlib, std::fs::Permissions::from_mode(0o640)).unwrap();
        match report(audit_murmur_home(&home)).state {
            HomeEntryState::Present {
                wide_descendants, ..
            } => assert_eq!(
                wide_descendants
                    .iter()
                    .map(|entry| entry.path.clone())
                    .collect::<Vec<_>>(),
                vec![rlib]
            ),
            other => panic!("unexpected state: {other:?}"),
        }
    }

    /// `programs/` holds pinned program downloads, is kept until removed by hand, and its
    /// executable files may be `0700`: a store entry as `mur install` writes it is not wide, a
    /// group-readable file under it is.
    #[test]
    fn murmur_home_programs_entry_names_the_store_and_allows_owner_executables() {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(HomeEntryKind::Programs.file_name(), Some("programs"));
        assert_eq!(HomeEntryKind::Programs.holds(), "pinned program downloads");
        assert_eq!(HomeEntryKind::Programs.kept(), None);
        assert!(HomeEntryKind::Programs.expected_private());
        assert!(!HomeEntryKind::Programs.safe_to_delete());

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join(".murmur");
        let files = home.join("programs/abc/files");
        std::fs::create_dir_all(&files).unwrap();
        for path in [
            home.clone(),
            home.join("programs"),
            home.join("programs/abc"),
            files.clone(),
        ] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        for (name, mode) in [("prog", 0o700), ("data.txt", 0o600)] {
            std::fs::write(files.join(name), "x").unwrap();
            std::fs::set_permissions(files.join(name), std::fs::Permissions::from_mode(mode))
                .unwrap();
        }
        std::os::unix::fs::symlink("../files/prog", home.join("programs/abc/prog-link")).unwrap();
        let programs = |reports: Vec<HomeEntryReport>| {
            reports
                .into_iter()
                .find(|report| report.kind == HomeEntryKind::Programs)
                .unwrap()
                .state
        };
        assert!(matches!(
            programs(audit_murmur_home(&home)),
            HomeEntryState::Present { wide: false, wide_descendants, .. } if wide_descendants.is_empty()
        ));
        std::fs::set_permissions(
            files.join("data.txt"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert!(matches!(
            programs(audit_murmur_home(&home)),
            HomeEntryState::Present { wide_descendants, .. }
                if wide_descendants.len() == 1 && wide_descendants[0].path == files.join("data.txt")
        ));
    }

    /// Only `formations/`, `sessions/` and `records/` say how long they are kept, and only
    /// `compiled/`, `host_facts/` and `token_tables/` are safe to delete: a formation directory and a session's
    /// records are removed by retention, and what they hold is never written again; a session's
    /// runtime directory is removed when it ends.
    #[test]
    fn murmur_home_kinds_say_how_formations_are_kept_and_only_the_caches_are_safe_to_delete() {
        let every = HomeEntryKind::KNOWN
            .into_iter()
            .chain([HomeEntryKind::Home, HomeEntryKind::Unrecognised("x".into())]);
        for kind in every {
            assert_eq!(
                kind.kept().is_some(),
                matches!(
                    kind,
                    HomeEntryKind::Formations | HomeEntryKind::Sessions | HomeEntryKind::Records
                ),
                "{kind:?}"
            );
            assert_eq!(
                kind.safe_to_delete(),
                matches!(
                    kind,
                    HomeEntryKind::CompiledForms
                        | HomeEntryKind::HostFacts
                        | HomeEntryKind::TokenTables
                ),
                "{kind:?}"
            );
            if kind.safe_to_delete() {
                assert!(kind.expected_private(), "{kind:?}");
            }
        }
        assert_eq!(
            HomeEntryKind::HostFacts.holds(),
            "facts about allowlisted host binaries"
        );
        assert_eq!(
            HomeEntryKind::Formations.kept(),
            Some(
                "each kept until its formation has ended and the entry member's trace.retain \
                 expires it"
            )
        );
    }

    #[test]
    fn owned_within_refuses_an_owner_other_than_the_expected_uid() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("form.cwasm");
        std::fs::write(&path, b"form").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let metadata = std::fs::metadata(&path).unwrap();

        assert!(owned_within(&metadata, current_euid(), 0o600));
        assert!(!owned_within(
            &metadata,
            current_euid().wrapping_add(1),
            0o600
        ));
    }

    #[test]
    fn held_private_accepts_only_an_owner_only_directory_reached_without_a_symlink() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("forms");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(held_private(&dir));

        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert!(!held_private(&link));

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o750)).unwrap();
        assert!(!held_private(&dir));
    }

    #[test]
    fn a_directory_beneath_the_capsule_workdir_is_reachable_from_it() {
        let temp = tempfile::tempdir().unwrap();
        let workdir = temp.path().join("work");
        let inside = workdir.join(".murmur");
        let outside = temp.path().join("home");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir(&outside).unwrap();

        assert!(reachable_from(&workdir, &workdir));
        assert!(reachable_from(&inside, &workdir));
        assert!(!reachable_from(&outside, &workdir));
        // A workdir staging has not created yet cannot contain an existing directory.
        assert!(!reachable_from(&outside, &temp.path().join("not-created")));
        // A directory that cannot be resolved is never used.
        assert!(reachable_from(&temp.path().join("missing"), &workdir));
    }

    /// `formations/` holds members' working directories: known, owner-only down to each member's
    /// directory, and never offered for deletion. What a member's sessions write beneath its
    /// directory, at the umask's modes, is not reported.
    #[test]
    fn murmur_home_audit_knows_formations_as_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join(".murmur");
        wide_dir(&home, 0o700);
        wide_dir(&home.join("formations"), 0o700);
        wide_dir(&home.join("formations/frm_x"), 0o700);
        wide_dir(&home.join("formations/frm_x/worker"), 0o755);
        wide_dir(&home.join("formations/frm_x/worker/.murmur/ses_1"), 0o775);
        wide_file(
            &home.join("formations/frm_x/worker/.murmur/ses_1/trace.jsonl"),
            "{}\n",
            0o664,
        );
        wide_file(&home.join("formations/frm_x/worker/task.md"), "t", 0o664);

        let report = audit_murmur_home(&home)
            .into_iter()
            .find(|report| report.kind == HomeEntryKind::Formations)
            .unwrap();
        assert_eq!(report.path, home.join("formations"));
        assert_eq!(
            report.kind.holds(),
            "formation members' working directories"
        );
        assert!(report.kind.expected_private());
        assert!(!report.kind.safe_to_delete());
        match report.state {
            HomeEntryState::Present {
                wide,
                wide_descendants,
                ..
            } => {
                assert!(!wide);
                assert_eq!(wide_descendants.len(), 1);
                assert!(wide_descendants[0].path.ends_with("frm_x/worker"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn murmur_home_audit_flags_wide_private_entries_and_never_non_private_ones() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join(".murmur");
        wide_dir(&home, 0o755);
        wide_file(&home.join("config.yaml"), "credentials: {}\n", 0o644);
        wide_dir(&home.join("artifacts"), 0o777);
        wide_file(&home.join("artifacts/loose"), "x", 0o666);
        wide_dir(&home.join("spend"), 0o700);
        wide_file(&home.join("spend/2026-09-13.jsonl"), "", 0o600);
        wide_file(&home.join("nexus-config.json"), "{}", 0o644);

        let reports = audit_murmur_home(&home);
        let find = |kind: &HomeEntryKind| {
            reports
                .iter()
                .find(|report| &report.kind == kind)
                .unwrap()
                .state
                .clone()
        };
        let wide = |state: HomeEntryState| match state {
            HomeEntryState::Present {
                wide,
                wide_descendants,
                ..
            } => (wide, wide_descendants.len()),
            other => panic!("{other:?}"),
        };

        assert_eq!(wide(find(&HomeEntryKind::Home)), (true, 0));
        assert_eq!(wide(find(&HomeEntryKind::Config)), (true, 0));
        assert_eq!(wide(find(&HomeEntryKind::Artifacts)), (false, 0));
        assert_eq!(wide(find(&HomeEntryKind::Spend)), (false, 0));
        let last = reports.last().unwrap();
        assert_eq!(
            last.kind,
            HomeEntryKind::Unrecognised("nexus-config.json".to_string())
        );
        assert_eq!(wide(last.state.clone()), (false, 0));
        assert_eq!(mode_of(&home), 0o755, "the audit changes nothing");
    }

    #[test]
    fn murmur_home_audit_does_not_follow_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join(".murmur");
        wide_dir(&home.join("state"), 0o700);
        let outside = dir.path().join("outside");
        wide_dir(&outside, 0o777);
        wide_file(&outside.join("secret"), "x", 0o666);
        std::os::unix::fs::symlink(&outside, home.join("state/link")).unwrap();

        let reports = audit_murmur_home(&home);
        let state = &reports
            .iter()
            .find(|report| report.kind == HomeEntryKind::State)
            .unwrap()
            .state;
        assert!(
            matches!(state, HomeEntryState::Present { wide: false, wide_descendants, .. } if wide_descendants.is_empty()),
            "{state:?}"
        );
    }

    #[test]
    fn murmur_home_audit_caps_wide_descendants_and_counts_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join(".murmur");
        let keys = home.join("deploy_keys");
        wide_dir(&keys, 0o700);
        for index in 0..25 {
            wide_file(&keys.join(format!("key_{index:02}")), "x", 0o644);
        }

        let reports = audit_murmur_home(&home);
        let state = &reports
            .iter()
            .find(|report| report.kind == HomeEntryKind::DeployKeys)
            .unwrap()
            .state;
        match state {
            HomeEntryState::Present {
                wide,
                wide_descendants,
                wide_descendants_omitted,
                ..
            } => {
                assert!(!wide);
                assert_eq!(wide_descendants.len(), WIDE_DESCENDANT_CAP);
                assert_eq!(*wide_descendants_omitted, 5);
                assert!(wide_descendants
                    .iter()
                    .all(|entry| entry.mode == 0o644 && entry.allowed == 0o600));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn murmur_home_wide_credential_file_warning_names_the_path_and_mode_only() {
        let path = Path::new("/home/someone/.murmur/config.yaml");
        assert_eq!(
            wide_credential_file_warning(path, "PROVIDER_KEY", 0o600),
            None
        );
        assert_eq!(
            wide_credential_file_warning(path, "PROVIDER_KEY", 0o100600),
            None
        );

        let warning = wide_credential_file_warning(path, "PROVIDER_KEY", 0o100644).unwrap();
        assert!(warning.contains("warning[W-SEC-028]"), "{warning}");
        assert!(warning.contains("credentials.PROVIDER_KEY"), "{warning}");
        assert!(
            warning.contains("/home/someone/.murmur/config.yaml"),
            "{warning}"
        );
        assert!(warning.contains("mode 0644"), "{warning}");
        assert!(
            warning.contains("`chmod 600 /home/someone/.murmur/config.yaml`"),
            "{warning}"
        );
        assert!(warning.ends_with("#w-sec-028)"), "{warning}");
    }

    #[test]
    fn murmur_home_wide_entry_warning_prints_the_chmod_for_the_allowed_mode() {
        let warning = wide_entry_warning(Path::new("/h/.murmur"), "the murmur home", 0o755, 0o700);
        assert_eq!(
            warning,
            "[capsule-runtime] warning[W-SEC-028]: /h/.murmur holds the murmur home and is mode \
             0755, which other accounts on this host can read; run `chmod 700 /h/.murmur` \
             (https://docs.murmur.nexus/reference/diagnostics/#w-sec-028)"
        );
    }
}
