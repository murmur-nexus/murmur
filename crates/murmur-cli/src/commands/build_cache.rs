//! `mur build-cache`: importing a Cargo target folder the operator built on the host into the
//! build cache store, checking whether an entry applies to a work folder, and listing what the
//! store holds.
//!
//! The store and its layout are [`capsule_runtime::build_cache`]'s; this command is the only writer
//! of the store, and staging the only reader.

use std::io::Write;
use std::path::{Path, PathBuf};

use capsule_runtime::build_cache::{self, AddError, CheckReport, SourceFit};
use capsule_runtime::resources::DEFAULT_WORKDIR_MAX_BYTES;
use capsule_runtime::workdir_fs::WorkdirRoot;
use clap::Subcommand;
use murmur_artifact::{runtime_warning_link, W_RUN_022};

use crate::error::{CliError, E_IO_001, E_IO_002, E_IO_003, E_IO_005};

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
        /// folder is refused
        #[arg(long, value_name = "BYTES", default_value_t = DEFAULT_WORKDIR_MAX_BYTES)]
        workdir_max_bytes: u64,
    },
    /// Report whether a work folder's Cargo.lock has an entry and whether a session there would
    /// be seeded with it. Reads only; exits 1 when no entry applies
    Check {
        /// The work folder; the current directory when omitted
        #[arg(value_name = "WORKDIR")]
        workdir: Option<PathBuf>,
        /// The capabilities.resources.workdir_max_bytes the capsule declares
        #[arg(long, value_name = "BYTES", default_value_t = DEFAULT_WORKDIR_MAX_BYTES)]
        workdir_max_bytes: u64,
    },
    /// List the entries of the build cache store
    List,
}

/// `mur build-cache add` and `mur build-cache list`.
pub(crate) fn run_build_cache(command: BuildCacheCommand) -> Result<(), CliError> {
    let store = build_cache::build_cache_store_root()
        .map_err(|reason| CliError::new(crate::error::E_IO_004, reason))?;
    match command {
        BuildCacheCommand::Add {
            lockfile,
            source,
            workdir_max_bytes,
        } => run_add(&store, &lockfile, &source, workdir_max_bytes),
        BuildCacheCommand::Check {
            workdir,
            workdir_max_bytes,
        } => run_check(&store, workdir.as_deref(), workdir_max_bytes),
        BuildCacheCommand::List => run_list(&store),
    }
}

fn run_add(
    store: &Path,
    lockfile: &Path,
    source: &Path,
    workdir_max_bytes: u64,
) -> Result<(), CliError> {
    let murmur_home = store.parent().unwrap_or(store);
    let added = build_cache::add(store, murmur_home, lockfile, source, workdir_max_bytes)
        .map_err(add_error)?;
    capsule_runtime::report_println!(
        "added {} ({} files, {} bytes) from {}",
        added.record.lockfile_sha256,
        added.record.files,
        added.record.bytes,
        added.record.source
    );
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
fn run_check(store: &Path, workdir: Option<&Path>, max_bytes: u64) -> Result<(), CliError> {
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
    let report = build_cache::check(&root, store, max_bytes);
    for line in check_lines(&report, store) {
        capsule_runtime::report_println!("{line}");
    }
    if report.applies() {
        return Ok(());
    }
    let _ = std::io::stdout().flush();
    std::process::exit(1);
}

/// The lines `mur build-cache check` prints for `report`.
fn check_lines(report: &CheckReport, store: &Path) -> Vec<String> {
    let mut lines = vec![format!("work folder: {}", report.workdir.display())];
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

/// The code each refusal and failure of `add` is reported under.
fn add_error(error: AddError) -> CliError {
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
    CliError::new(code, format!("mur build-cache add: {error}"))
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
    fn add_takes_workdir_max_bytes_defaulting_to_the_manifest_default() {
        match parse(&["add", "--lockfile", "Cargo.lock", "target"]) {
            BuildCacheCommand::Add {
                workdir_max_bytes, ..
            } => assert_eq!(workdir_max_bytes, 10_737_418_240),
            other => panic!("{other:?}"),
        }
        match parse(&[
            "add",
            "--lockfile",
            "Cargo.lock",
            "--workdir-max-bytes",
            "1000",
            "target",
        ]) {
            BuildCacheCommand::Add {
                workdir_max_bytes,
                source,
                ..
            } => {
                assert_eq!(workdir_max_bytes, 1000);
                assert_eq!(source, PathBuf::from("target"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn check_takes_an_optional_workdir_and_workdir_max_bytes() {
        match parse(&["check"]) {
            BuildCacheCommand::Check {
                workdir,
                workdir_max_bytes,
            } => {
                assert_eq!(workdir, None);
                assert_eq!(workdir_max_bytes, DEFAULT_WORKDIR_MAX_BYTES);
            }
            other => panic!("{other:?}"),
        }
        match parse(&["check", "/w", "--workdir-max-bytes", "7"]) {
            BuildCacheCommand::Check {
                workdir,
                workdir_max_bytes,
            } => {
                assert_eq!(workdir, Some(PathBuf::from("/w")));
                assert_eq!(workdir_max_bytes, 7);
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

    #[test]
    fn check_lines_stop_where_there_is_nothing_more_to_check() {
        let report = CheckReport {
            workdir: PathBuf::from("/w"),
            lockfile_sha256: None,
            entry: None,
        };
        assert_eq!(
            check_lines(&report, Path::new("/s")),
            [
                "work folder: /w",
                "Cargo.lock:  none at the work folder's root",
                "result:      no entry applies: /w has no Cargo.lock at its root",
            ]
        );
        let report = CheckReport {
            lockfile_sha256: Some("ab".to_string()),
            ..report
        };
        assert_eq!(
            check_lines(&report, Path::new("/s")),
            [
                "work folder: /w",
                "Cargo.lock:  ab",
                "entry:       none for this Cargo.lock in /s",
                "result:      no entry applies: the store has no entry for this Cargo.lock (ab)",
            ]
        );
    }
}
