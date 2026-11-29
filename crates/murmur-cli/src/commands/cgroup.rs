//! `mur cgroup sweep`: removing the `murmur-<pid>-p` cgroups that launches killed before their
//! exit hook ran left under a delegated parent.
//!
//! The sweep is [`capsule_runtime::sweep_delegated_parent`]'s; this command chooses the parent and
//! prints what it removed and what it left.

use std::path::PathBuf;

use capsule_runtime::{ParentSweep, SweepRefusal};
use clap::Subcommand;

use crate::error::{CliError, E_IO_001, E_IO_002, E_IO_003};

#[derive(Debug, Subcommand)]
pub(crate) enum CgroupCommand {
    /// Remove the cgroups launches that were killed left under the delegated parent: every empty
    /// murmur-<pid>-p directly under it whose process is gone. A cgroup that holds a process or is
    /// named for a live process is never removed, and no process is killed or moved
    Sweep {
        /// The parent cgroup directory to sweep; default: the parent of mur's own cgroup. Must be
        /// a directory this uid owns
        #[arg(long, value_name = "PATH")]
        parent: Option<PathBuf>,
    },
}

/// `mur cgroup sweep`.
pub(crate) fn run_cgroup(command: CgroupCommand) -> Result<(), CliError> {
    match command {
        CgroupCommand::Sweep { parent } => {
            let sweep = capsule_runtime::sweep_delegated_parent(parent.as_deref())
                .map_err(sweep_refusal)?;
            for line in sweep_lines(&sweep) {
                capsule_runtime::report_println!("{line}");
            }
            Ok(())
        }
    }
}

/// The code each refusal is reported under.
fn sweep_refusal(refusal: SweepRefusal) -> CliError {
    let code = match &refusal {
        SweepRefusal::Missing(_) => E_IO_001,
        SweepRefusal::NotOwned { .. } => E_IO_002,
        SweepRefusal::NoParent(_) | SweepRefusal::NotLinux => E_IO_003,
    };
    CliError::new(code, format!("mur cgroup sweep: {refusal}"))
}

/// The final component of `path`, the whole path when it has none.
fn name_of(path: &std::path::Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The report: `swept <parent>`, a `removed` line per removed cgroup, a `left` line per cgroup
/// `rmdir` refused, each sorted by name, then the counts.
fn sweep_lines(sweep: &ParentSweep) -> Vec<String> {
    let mut lines = vec![format!("swept {}", sweep.parent.display())];
    let mut removed: Vec<String> = sweep.removed.iter().map(|path| name_of(path)).collect();
    removed.sort();
    lines.extend(removed.into_iter().map(|name| format!("  removed  {name}")));
    let mut left: Vec<(String, &str)> = sweep
        .left
        .iter()
        .map(|(path, error)| (name_of(path), error.as_str()))
        .collect();
    left.sort();
    lines.extend(
        left.into_iter()
            .map(|(name, error)| format!("  left     {name}: {error}")),
    );
    lines.push(format!(
        "removed {}, running {}, left {}",
        sweep.removed.len(),
        sweep.running,
        sweep.left.len()
    ));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_lists_removed_then_left_sorted_by_name_and_counts_running() {
        let sweep = ParentSweep {
            parent: PathBuf::from("/sys/fs/cgroup/launch.service"),
            removed: vec![
                PathBuf::from("/sys/fs/cgroup/launch.service/murmur-20-p"),
                PathBuf::from("/sys/fs/cgroup/launch.service/murmur-100-p"),
            ],
            running: 3,
            left: vec![(
                PathBuf::from("/sys/fs/cgroup/launch.service/murmur-7-p"),
                "Device or resource busy (os error 16)".to_string(),
            )],
        };
        assert_eq!(
            sweep_lines(&sweep),
            vec![
                "swept /sys/fs/cgroup/launch.service",
                "  removed  murmur-100-p",
                "  removed  murmur-20-p",
                "  left     murmur-7-p: Device or resource busy (os error 16)",
                "removed 2, running 3, left 1",
            ]
        );
    }

    #[test]
    fn refusals_map_to_their_codes() {
        for (refusal, code) in [
            (SweepRefusal::Missing(PathBuf::from("/x")), E_IO_001),
            (
                SweepRefusal::NotOwned {
                    path: PathBuf::from("/"),
                    owner: Some(0),
                },
                E_IO_002,
            ),
            (SweepRefusal::NoParent("why".to_string()), E_IO_003),
            (SweepRefusal::NotLinux, E_IO_003),
        ] {
            let text = refusal.to_string();
            let error = sweep_refusal(refusal);
            assert_eq!(error.code, code, "{text}");
            assert!(error.message.ends_with(&text), "{}", error.message);
        }
    }
}
