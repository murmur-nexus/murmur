//! `mur build-cache`: importing a Cargo target folder the operator built on the host into the
//! build cache store, checking whether an entry applies to a work folder, and listing what the
//! store holds.
//!
//! The store and its layout are [`capsule_runtime::build_cache`]'s; this command is the only writer
//! of the store, and staging the only reader.

use std::io::Write;
use std::path::{Path, PathBuf};

use capsule_runtime::artifact::{declared_workdir_max_bytes, DeclaredLimitError};
use capsule_runtime::build_cache::{self, AddError, CheckReport, SourceFit};
use capsule_runtime::resources::DEFAULT_WORKDIR_MAX_BYTES;
use capsule_runtime::workdir_fs::WorkdirRoot;
use clap::Subcommand;
use murmur_artifact::{resolve_manifest_path, runtime_warning_link, W_RUN_022};

use crate::error::{CliError, E_IO_001, E_IO_002, E_IO_003, E_IO_005, E_MAN_002, E_MAN_003};

#[derive(Debug, Subcommand)]
pub(crate) enum BuildCacheCommand {
    /// Import a Cargo target folder built on this host, keyed by the SHA-256 of the Cargo.lock it
    /// was built from. Every capsule whose work folder's root holds a byte-identical Cargo.lock
    /// then starts with a private copy of it as CARGO_TARGET_DIR. Replaces an entry for the same
    /// lockfile whole. Refuses a folder larger than a capsule's work folder may hold, and warns
    /// when its dependencies were compiled from folders the lockfile's project does not read
    Add {
        /// The Cargo.lock the target folder was built from
        #[arg(long, value_name = "PATH")]
        lockfile: PathBuf,
        /// The target folder: one Cargo wrote CACHEDIR.TAG or .rustc_info.json into
        #[arg(value_name = "TARGET")]
        source: PathBuf,
        /// The capabilities.resources.workdir_max_bytes your capsules declare; a larger target
        /// folder is refused. Wins over --manifest; with neither, 10737418240
        #[arg(long, value_name = "BYTES")]
        workdir_max_bytes: Option<u64>,
        /// The capsule's murmur.yaml, or a folder holding one: its
        /// capabilities.resources.workdir_max_bytes is the limit unless --workdir-max-bytes is
        /// given, and 10737418240 when it declares none. Always read, so a path that cannot be
        /// read is refused
        #[arg(long, value_name = "PATH")]
        manifest: Option<PathBuf>,
    },
    /// Report whether a work folder's Cargo.lock has an entry and whether a session there would
    /// be seeded with it. Reads only; exits 1 when no entry applies
    Check {
        /// The work folder; the current directory when omitted
        #[arg(value_name = "WORKDIR")]
        workdir: Option<PathBuf>,
        /// The capabilities.resources.workdir_max_bytes the capsule declares. Wins over
        /// --manifest; with neither, 10737418240
        #[arg(long, value_name = "BYTES")]
        workdir_max_bytes: Option<u64>,
        /// The capsule's murmur.yaml, or a folder holding one: its
        /// capabilities.resources.workdir_max_bytes is the limit unless --workdir-max-bytes is
        /// given, and 10737418240 when it declares none. Always read, so a path that cannot be
        /// read is refused
        #[arg(long, value_name = "PATH")]
        manifest: Option<PathBuf>,
    },
    /// List the entries of the build cache store
    List,
}

/// `mur build-cache add`, `check` and `list`.
pub(crate) fn run_build_cache(command: BuildCacheCommand) -> Result<(), CliError> {
    let store = build_cache::build_cache_store_root()
        .map_err(|reason| CliError::new(crate::error::E_IO_004, reason))?;
    match command {
        BuildCacheCommand::Add {
            lockfile,
            source,
            workdir_max_bytes,
            manifest,
        } => {
            let limit = resolve_workdir_limit("add", workdir_max_bytes, manifest.as_deref())?;
            run_add(&store, &lockfile, &source, &limit)
        }
        BuildCacheCommand::Check {
            workdir,
            workdir_max_bytes,
            manifest,
        } => {
            let limit = resolve_workdir_limit("check", workdir_max_bytes, manifest.as_deref())?;
            run_check(&store, workdir.as_deref(), &limit)
        }
        BuildCacheCommand::List => run_list(&store),
    }
}

/// The work folder limit `add` and `check` judge a seed by, and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WorkdirLimit {
    bytes: u64,
    source: LimitSource,
}

/// Where a [`WorkdirLimit`] came from. Manifest paths are canonical.
#[derive(Debug, Clone, PartialEq, Eq)]
enum LimitSource {
    /// `--workdir-max-bytes`; `manifest` is the `--manifest` also given, with what it declares.
    Flag {
        manifest: Option<(PathBuf, Option<u64>)>,
    },
    /// The manifest's `capabilities.resources.workdir_max_bytes`.
    Manifest(PathBuf),
    /// The default, because the manifest declares no limit.
    ManifestDeclaresNone(PathBuf),
    /// The default, because neither flag was given.
    Default,
}

impl WorkdirLimit {
    /// The limit and its source, as the `limit:` line and the `E-IO-005` refusal state them.
    fn describe(&self) -> String {
        let n = self.bytes;
        match &self.source {
            LimitSource::Default => {
                format!("{n} bytes, the default: no --manifest or --workdir-max-bytes given")
            }
            LimitSource::ManifestDeclaresNone(path) => format!(
                "{n} bytes, the default: {} declares no capabilities.resources.workdir_max_bytes",
                path.display()
            ),
            LimitSource::Manifest(path) => format!("{n} bytes, declared by {}", path.display()),
            LimitSource::Flag { manifest: None } => format!("{n} bytes, from --workdir-max-bytes"),
            LimitSource::Flag {
                manifest: Some((path, Some(declared))),
            } => format!(
                "{n} bytes, from --workdir-max-bytes, which wins over the {declared} bytes {} \
                 declares",
                path.display()
            ),
            LimitSource::Flag {
                manifest: Some((path, None)),
            } => format!(
                "{n} bytes, from --workdir-max-bytes; {} declares none",
                path.display()
            ),
        }
    }
}

/// The limit `mur build-cache <command>` uses: `flag`, else what `manifest` declares, else
/// [`DEFAULT_WORKDIR_MAX_BYTES`]. A named manifest is read even when `flag` wins, so a path that
/// cannot be read is refused rather than ignored; a folder names the `murmur.yaml` inside it.
fn resolve_workdir_limit(
    command: &str,
    flag: Option<u64>,
    manifest: Option<&Path>,
) -> Result<WorkdirLimit, CliError> {
    let declared = manifest
        .map(|given| read_declared_limit(command, given))
        .transpose()?;
    let (bytes, source) = match (flag, declared) {
        (Some(bytes), manifest) => (bytes, LimitSource::Flag { manifest }),
        (None, Some((path, Some(bytes)))) => (bytes, LimitSource::Manifest(path)),
        (None, Some((path, None))) => (
            DEFAULT_WORKDIR_MAX_BYTES,
            LimitSource::ManifestDeclaresNone(path),
        ),
        (None, None) => (DEFAULT_WORKDIR_MAX_BYTES, LimitSource::Default),
    };
    Ok(WorkdirLimit { bytes, source })
}

/// The canonical path of the manifest `given` names and the work folder limit it declares.
fn read_declared_limit(command: &str, given: &Path) -> Result<(PathBuf, Option<u64>), CliError> {
    let file = if given.is_dir() {
        resolve_manifest_path(given)
    } else {
        given.to_path_buf()
    };
    let text = std::fs::canonicalize(&file)
        .and_then(|path| std::fs::read_to_string(&path).map(|text| (path, text)));
    let (path, text) = text.map_err(|error| {
        let code = match error.kind() {
            std::io::ErrorKind::NotFound => E_IO_001,
            std::io::ErrorKind::PermissionDenied => E_IO_002,
            _ => E_IO_003,
        };
        CliError::new(
            code,
            format!(
                "mur build-cache {command}: cannot read the manifest {}: {error}",
                file.display()
            ),
        )
    })?;
    match declared_workdir_max_bytes(&text) {
        Ok(declared) => Ok((path, declared)),
        Err(DeclaredLimitError::Syntax(reason)) => Err(CliError::new(
            E_MAN_002,
            format!(
                "mur build-cache {command}: the manifest {} is not valid YAML: {reason}",
                path.display()
            ),
        )),
        Err(DeclaredLimitError::NotAByteCount(reason)) => Err(CliError::new(
            E_MAN_003,
            format!(
                "mur build-cache {command}: the manifest {} does not declare \
                 capabilities.resources.workdir_max_bytes as a non-negative integer: {reason}",
                path.display()
            ),
        )),
    }
}

fn run_add(
    store: &Path,
    lockfile: &Path,
    source: &Path,
    limit: &WorkdirLimit,
) -> Result<(), CliError> {
    let murmur_home = store.parent().unwrap_or(store);
    let added = build_cache::add(store, murmur_home, lockfile, source, limit.bytes)
        .map_err(|error| add_error(error, limit))?;
    capsule_runtime::report_println!(
        "added {} ({} files, {} bytes) from {}",
        added.record.lockfile_sha256,
        added.record.files,
        added.record.bytes,
        added.record.source
    );
    capsule_runtime::report_println!("limit: {}", limit.describe());
    if added.fit == SourceFit::Mismatch {
        let project = added.record.project.as_deref().unwrap_or_default();
        capsule_runtime::runtime_err!(
            "warning[{W_RUN_022}]: mur build-cache add: {}, so a capsule seeded with it gets no \
             reused units: Cargo compiles every dependency again ({})",
            build_cache::source_mismatch(
                added
                    .record
                    .dependency_sources
                    .as_deref()
                    .unwrap_or_default(),
                &format!("the project at {project}"),
                &added.project_source
            ),
            runtime_warning_link(W_RUN_022)
        );
    }
    Ok(())
}

/// `mur build-cache check`: prints the report and exits 1 when no entry applies.
fn run_check(store: &Path, workdir: Option<&Path>, limit: &WorkdirLimit) -> Result<(), CliError> {
    let given = match workdir {
        Some(workdir) => workdir.to_path_buf(),
        None => std::env::current_dir().map_err(|error| {
            CliError::new(
                E_IO_003,
                format!("mur build-cache check: cannot read the current directory: {error}"),
            )
        })?,
    };
    let opened = std::fs::canonicalize(&given)
        .and_then(|path| WorkdirRoot::open(&path).map_err(std::io::Error::from));
    let root = opened.map_err(|error| {
        let code = match error.kind() {
            std::io::ErrorKind::NotFound => E_IO_001,
            std::io::ErrorKind::PermissionDenied => E_IO_002,
            _ => E_IO_003,
        };
        CliError::new(
            code,
            format!(
                "mur build-cache check: cannot open the work folder {}: {error}",
                given.display()
            ),
        )
    })?;
    let report = build_cache::check(&root, store, limit.bytes);
    for line in check_lines(&report, store, limit) {
        capsule_runtime::report_println!("{line}");
    }
    if report.applies() {
        return Ok(());
    }
    let _ = std::io::stdout().flush();
    std::process::exit(1);
}

/// The lines `mur build-cache check` prints for `report`, judged against `limit`.
fn check_lines(report: &CheckReport, store: &Path, limit: &WorkdirLimit) -> Vec<String> {
    let mut lines = vec![
        format!("work folder: {}", report.workdir.display()),
        format!("limit:       {}", limit.describe()),
    ];
    let Some(key) = &report.lockfile_sha256 else {
        lines.push("Cargo.lock:  none at the work folder's root".to_string());
        lines.push(format!(
            "result:      no entry applies: {}",
            report.reasons().join("; ")
        ));
        return lines;
    };
    lines.push(format!("Cargo.lock:  {key}"));
    let Some(checked) = &report.entry else {
        lines.push(format!(
            "entry:       none for this Cargo.lock in {}",
            store.display()
        ));
        lines.push(format!(
            "result:      no entry applies: {}",
            report.reasons().join("; ")
        ));
        return lines;
    };
    match &checked.record {
        Ok(record) => lines.push(format!(
            "entry:       {} ({} files, {} bytes, {})",
            checked.entry.display(),
            record.files,
            record.bytes,
            record.rustc.as_deref().unwrap_or("no rustc recorded")
        )),
        Err(reason) => lines.push(format!(
            "entry:       {} (its record cannot be read: {reason})",
            checked.entry.display()
        )),
    }
    if let Some(size) = &checked.size {
        lines.push(format!(
            "size:        {} bytes in the entry + {} bytes in the work folder = {} of {} bytes \
             (capabilities.resources.workdir_max_bytes): {}",
            size.entry_bytes,
            size.workdir_bytes,
            size.entry_bytes.saturating_add(size.workdir_bytes),
            size.max_bytes,
            if size.fits() { "fits" } else { "does not fit" }
        ));
    }
    if let Ok(record) = &checked.record {
        let project = &checked.project_source;
        let sources = match (&checked.fit, record.dependency_sources.as_deref()) {
            (SourceFit::Unknown(reason), _) => format!("cannot tell: {reason}"),
            (fit, folders) => {
                let folders = folders.unwrap_or_default();
                let built = if folders.is_empty() {
                    "built from no dependency source".to_string()
                } else {
                    format!("built from {}", folders.join(", "))
                };
                let verdict = match (fit, project) {
                    (SourceFit::Mismatch, _) => {
                        "they do not match, so a seed gives no reused units".to_string()
                    }
                    (_, build_cache::ProjectSource::Registry) => {
                        "they match, if the capsule reads the same Cargo home at the same path"
                            .to_string()
                    }
                    _ => "they match".to_string(),
                };
                format!(
                    "{built}; this work folder reads its dependencies from {project}: {verdict}"
                )
            }
        };
        lines.push(format!("sources:     {sources}"));
    }
    lines.push(format!(
        "reuse:       {} of {} dependency units would be reused; workspace members always rebuild",
        checked.reused,
        checked.units.len()
    ));
    let reasons = report.reasons();
    if reasons.is_empty() {
        lines.push("result:      the entry applies: a session here is seeded with it".to_string());
    } else {
        lines.push(format!(
            "result:      the entry does not apply: {}",
            reasons.join("; ")
        ));
    }
    lines
}

/// The code each refusal and failure of `add` is reported under; a size refusal also states the
/// limit it was judged by.
fn add_error(error: AddError, limit: &WorkdirLimit) -> CliError {
    let code = match &error {
        AddError::LockfileMissing { .. } | AddError::SourceMissing { .. } => E_IO_001,
        AddError::LockfileNotRegular { .. }
        | AddError::SourceNotTarget { .. }
        | AddError::SourceInsideMurmurHome { .. }
        | AddError::SourceTooLarge { .. } => E_IO_005,
        AddError::Unreadable { source, .. } | AddError::Io { source, .. }
            if source.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            E_IO_002
        }
        AddError::Unreadable { .. } | AddError::Io { .. } => E_IO_003,
    };
    let message = match &error {
        AddError::SourceTooLarge { .. } => {
            format!(
                "mur build-cache add: {error}; limit used: {}",
                limit.describe()
            )
        }
        _ => format!("mur build-cache add: {error}"),
    };
    CliError::new(code, message)
}

fn run_list(store: &Path) -> Result<(), CliError> {
    let entries = build_cache::list(store).map_err(|error| {
        CliError::new(
            E_IO_003,
            format!(
                "cannot list the build cache store {}: {error}",
                store.display()
            ),
        )
    })?;
    if entries.is_empty() {
        capsule_runtime::report_println!("no build cache entries in {}", store.display());
        return Ok(());
    }
    for entry in entries {
        match entry.record {
            Ok(record) => capsule_runtime::report_println!(
                "{}  {} files  {} bytes  {}  {}  {}",
                entry.key,
                record.files,
                record.bytes,
                record.rustc.as_deref().unwrap_or("-"),
                record.added_at,
                record.source
            ),
            Err(reason) => {
                capsule_runtime::report_println!("{}  unreadable entry record: {reason}", entry.key)
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn parse(args: &[&str]) -> BuildCacheCommand {
        let mut argv = vec!["mur", "build-cache"];
        argv.extend_from_slice(args);
        match crate::Cli::try_parse_from(argv).unwrap().command {
            crate::Commands::BuildCache { command } => command,
            other => panic!("parsed as {other:?}"),
        }
    }

    #[test]
    fn add_takes_an_optional_workdir_max_bytes_and_manifest() {
        match parse(&["add", "--lockfile", "Cargo.lock", "target"]) {
            BuildCacheCommand::Add {
                workdir_max_bytes,
                manifest,
                ..
            } => {
                assert_eq!(workdir_max_bytes, None);
                assert_eq!(manifest, None);
            }
            other => panic!("{other:?}"),
        }
        match parse(&[
            "add",
            "--lockfile",
            "Cargo.lock",
            "--workdir-max-bytes",
            "1000",
            "--manifest",
            "capsule/murmur.yaml",
            "target",
        ]) {
            BuildCacheCommand::Add {
                workdir_max_bytes,
                manifest,
                source,
                ..
            } => {
                assert_eq!(workdir_max_bytes, Some(1000));
                assert_eq!(manifest, Some(PathBuf::from("capsule/murmur.yaml")));
                assert_eq!(source, PathBuf::from("target"));
            }
            other => panic!("{other:?}"),
        }
        assert!(crate::Cli::try_parse_from([
            "mur",
            "build-cache",
            "add",
            "--lockfile",
            "Cargo.lock",
            "--workdir-max-bytes",
            "lots",
            "target"
        ])
        .is_err());
    }

    #[test]
    fn check_takes_an_optional_workdir_workdir_max_bytes_and_manifest() {
        match parse(&["check"]) {
            BuildCacheCommand::Check {
                workdir,
                workdir_max_bytes,
                manifest,
            } => {
                assert_eq!(workdir, None);
                assert_eq!(workdir_max_bytes, None);
                assert_eq!(manifest, None);
            }
            other => panic!("{other:?}"),
        }
        match parse(&[
            "check",
            "/w",
            "--workdir-max-bytes",
            "7",
            "--manifest",
            "capsule",
        ]) {
            BuildCacheCommand::Check {
                workdir,
                workdir_max_bytes,
                manifest,
            } => {
                assert_eq!(workdir, Some(PathBuf::from("/w")));
                assert_eq!(workdir_max_bytes, Some(7));
                assert_eq!(manifest, Some(PathBuf::from("capsule")));
            }
            other => panic!("{other:?}"),
        }
        assert!(crate::Cli::try_parse_from([
            "mur",
            "build-cache",
            "check",
            "--workdir-max-bytes",
            "x"
        ])
        .is_err());
    }

    /// A scratch folder and its canonical path, the form the `limit:` text names.
    fn scratch() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = std::fs::canonicalize(dir.path()).unwrap();
        (dir, path)
    }

    fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    const FORTY: &str =
        "name: c\nversion: 0.1.0\ncapabilities:\n  resources:\n    workdir_max_bytes: 42949672960\n";
    const NONE: &str = "name: c\nversion: 0.1.0\ncapabilities:\n  env:\n    allow: [A_KEY]\n";

    #[test]
    fn resolve_workdir_limit_takes_the_flag_then_the_manifest_then_the_default() {
        let (_scratch, dir) = scratch();
        let forty = write(&dir, "forty.yaml", FORTY);
        let none = write(&dir, "none.yaml", NONE);
        let folder = dir.join("capsule");
        std::fs::create_dir(&folder).unwrap();
        let in_folder = write(&folder, "murmur.yaml", FORTY);

        let cases = [
            (
                None,
                None,
                10_737_418_240,
                LimitSource::Default,
                "10737418240 bytes, the default: no --manifest or --workdir-max-bytes given"
                    .to_string(),
            ),
            (
                None,
                Some(none.as_path()),
                10_737_418_240,
                LimitSource::ManifestDeclaresNone(none.clone()),
                format!(
                    "10737418240 bytes, the default: {} declares no \
                     capabilities.resources.workdir_max_bytes",
                    none.display()
                ),
            ),
            (
                None,
                Some(forty.as_path()),
                42_949_672_960,
                LimitSource::Manifest(forty.clone()),
                format!("42949672960 bytes, declared by {}", forty.display()),
            ),
            (
                None,
                Some(folder.as_path()),
                42_949_672_960,
                LimitSource::Manifest(in_folder.clone()),
                format!("42949672960 bytes, declared by {}", in_folder.display()),
            ),
            (
                Some(1000),
                None,
                1000,
                LimitSource::Flag { manifest: None },
                "1000 bytes, from --workdir-max-bytes".to_string(),
            ),
            (
                Some(1000),
                Some(forty.as_path()),
                1000,
                LimitSource::Flag {
                    manifest: Some((forty.clone(), Some(42_949_672_960))),
                },
                format!(
                    "1000 bytes, from --workdir-max-bytes, which wins over the 42949672960 \
                     bytes {} declares",
                    forty.display()
                ),
            ),
            (
                Some(1000),
                Some(none.as_path()),
                1000,
                LimitSource::Flag {
                    manifest: Some((none.clone(), None)),
                },
                format!(
                    "1000 bytes, from --workdir-max-bytes; {} declares none",
                    none.display()
                ),
            ),
        ];
        for (flag, manifest, bytes, source, text) in cases {
            let limit = resolve_workdir_limit("check", flag, manifest).unwrap();
            assert_eq!(
                limit,
                WorkdirLimit { bytes, source },
                "{flag:?} {manifest:?}"
            );
            assert_eq!(limit.describe(), text);
        }
    }

    #[test]
    fn resolve_workdir_limit_refuses_a_manifest_it_cannot_read_a_limit_from() {
        let (_scratch, dir) = scratch();
        let missing = dir.join("missing.yaml");
        let broken = write(&dir, "broken.yaml", "capabilities: [unclosed\n");
        let lots = write(
            &dir,
            "lots.yaml",
            "capabilities:\n  resources:\n    workdir_max_bytes: lots\n",
        );
        let empty_folder = dir.join("empty");
        std::fs::create_dir(&empty_folder).unwrap();
        let cases = [
            ("add", None, missing.clone(), E_IO_001, missing.clone()),
            (
                "check",
                None,
                empty_folder.clone(),
                E_IO_001,
                empty_folder.join("murmur.yaml"),
            ),
            ("check", None, broken.clone(), E_MAN_002, broken.clone()),
            ("add", None, lots.clone(), E_MAN_003, lots.clone()),
            ("check", Some(1000), lots.clone(), E_MAN_003, lots.clone()),
            (
                "add",
                Some(1000),
                missing.clone(),
                E_IO_001,
                missing.clone(),
            ),
        ];
        for (command, flag, manifest, code, named) in cases {
            let error = resolve_workdir_limit(command, flag, Some(&manifest)).unwrap_err();
            assert_eq!(error.code, code, "{}", error.message);
            assert!(
                error
                    .message
                    .starts_with(&format!("mur build-cache {command}: ")),
                "{}",
                error.message
            );
            assert!(
                error.message.contains(&named.display().to_string()),
                "{}",
                error.message
            );
            if code == E_MAN_003 {
                assert!(
                    error
                        .message
                        .contains("capabilities.resources.workdir_max_bytes"),
                    "{}",
                    error.message
                );
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = write(&dir, "locked.yaml", FORTY);
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
            if std::fs::read(&locked).is_err() {
                let error = resolve_workdir_limit("add", None, Some(&locked)).unwrap_err();
                assert_eq!(error.code, E_IO_002, "{}", error.message);
            }
        }
    }

    #[test]
    fn a_size_refusal_states_the_limit_it_was_judged_by() {
        let limit = WorkdirLimit {
            bytes: 1000,
            source: LimitSource::Flag { manifest: None },
        };
        let error = add_error(
            AddError::SourceTooLarge {
                path: PathBuf::from("/t"),
                bytes: 2000,
                max_bytes: 1000,
            },
            &limit,
        );
        assert_eq!(error.code, E_IO_005);
        assert!(
            error
                .message
                .ends_with("; limit used: 1000 bytes, from --workdir-max-bytes"),
            "{}",
            error.message
        );
        let error = add_error(
            AddError::LockfileMissing {
                path: PathBuf::from("/l"),
            },
            &limit,
        );
        assert!(!error.message.contains("limit used"), "{}", error.message);
    }

    #[test]
    fn check_lines_stop_where_there_is_nothing_more_to_check() {
        let limit = WorkdirLimit {
            bytes: DEFAULT_WORKDIR_MAX_BYTES,
            source: LimitSource::Default,
        };
        let report = CheckReport {
            workdir: PathBuf::from("/w"),
            lockfile_sha256: None,
            entry: None,
        };
        assert_eq!(
            check_lines(&report, Path::new("/s"), &limit),
            [
                "work folder: /w",
                "limit:       10737418240 bytes, the default: no --manifest or \
                 --workdir-max-bytes given",
                "Cargo.lock:  none at the work folder's root",
                "result:      no entry applies: /w has no Cargo.lock at its root",
            ]
        );
        let report = CheckReport {
            lockfile_sha256: Some("ab".to_string()),
            ..report
        };
        let limit = WorkdirLimit {
            bytes: 7,
            source: LimitSource::Manifest(PathBuf::from("/c/murmur.yaml")),
        };
        assert_eq!(
            check_lines(&report, Path::new("/s"), &limit),
            [
                "work folder: /w",
                "limit:       7 bytes, declared by /c/murmur.yaml",
                "Cargo.lock:  ab",
                "entry:       none for this Cargo.lock in /s",
                "result:      no entry applies: the store has no entry for this Cargo.lock (ab)",
            ]
        );
    }
}
