//! The `mur on PATH` block of `mur doctor`: every `mur` on `PATH` with its version, and the
//! `W-RUN-023` warning when the one typing `mur` runs is older than another doctor found.
//!
//! The rule compares versions, not files. A different file of the same version, such as a
//! `cargo install`ed copy beside a checkout's `target/debug/mur`, gets the same release when
//! `mur` is typed, so it is listed and never warned about.

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use semver::Version;

/// How long one `mur --version` probe may run before its process group is killed.
pub(crate) const VERSION_PROBE_DEADLINE: Duration = Duration::from_secs(5);

/// The most of a probe's stdout that is kept. A version line is far shorter.
const VERSION_OUTPUT_BYTES: usize = 4096;

/// An executable file named `mur` in one `PATH` directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    /// The path as `PATH` names it: the directory joined with `mur`.
    pub(crate) path: PathBuf,
    /// The file it resolves to, which is what tells two `PATH` entries for one file apart from
    /// two files.
    pub(crate) canonical: PathBuf,
}

/// One `mur` doctor found: an entry of `mur_on_path` in `mur doctor --json`. Serialized keys keep
/// the field order.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct MurOnPath {
    /// The path as found on `PATH`; for the running binary when it is not on `PATH`, its
    /// canonical path.
    #[serde(serialize_with = "path_text")]
    pub(crate) path: PathBuf,
    /// The version its `--version` printed, or why none could be read: `null` in the JSON.
    #[serde(serialize_with = "version_or_null")]
    pub(crate) version: Result<Version, String>,
    /// Whether this is the `mur` typing `mur` runs.
    pub(crate) first_on_path: bool,
    /// Whether this is the binary running `mur doctor`.
    pub(crate) this_binary: bool,
    /// Whether `PATH` holds it. Only the running binary can be listed without being on `PATH`.
    pub(crate) on_path: bool,
}

fn path_text<S: serde::Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&path.to_string_lossy())
}

fn version_or_null<S: serde::Serializer>(
    version: &Result<Version, String>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match version {
        Ok(version) => serializer.serialize_str(&version.to_string()),
        Err(_) => serializer.serialize_none(),
    }
}

/// Why the first `mur` on `PATH` is warned about. Each index points into
/// [`Assessment::entries`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathWarning {
    /// The first entry's version is older than `newer`'s.
    Older { first: usize, newer: usize },
    /// The first entry is not the running binary, `running`, and its version could not be read.
    Unreadable { first: usize, running: usize },
}

/// Every `mur` doctor found and what it warns about them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Assessment {
    /// The `mur`s on `PATH` in `PATH` order, one per file, then the running binary when `PATH`
    /// does not hold it.
    pub(crate) entries: Vec<MurOnPath>,
    pub(crate) warning: Option<PathWarning>,
}

/// Every executable file named `mur` in `path_var`'s directories, in `PATH` order, each `PATH`
/// entry that holds one included, so one file reached twice is listed twice. An entry is resolved
/// as [`capsule_runtime::find_on_path`] resolves it: an empty or relative directory is relative to
/// the current directory.
pub(crate) fn candidates_on_path(path_var: &OsStr) -> Vec<Candidate> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(path_var)
        .map(|dir| dir.join("mur"))
        .filter(|candidate| {
            std::fs::metadata(candidate)
                .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
        })
        .map(|path| Candidate {
            canonical: std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone()),
            path,
        })
        .collect()
}

/// Reads the version `path --version` prints: the last whitespace-separated word of its first
/// stdout line, which must be a semver version. Run with stdin and stderr closed, in a process
/// group of its own; after `deadline` the group is killed with `SIGKILL` and reaped. The error is
/// the reason the version is unknown.
pub(crate) fn read_version(path: &Path, deadline: Duration) -> Result<Version, String> {
    use std::os::unix::process::CommandExt;

    let mut child = Command::new(path)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|error| format!("could not run it: {error}"))?;

    // Read on a thread so a child that fills the pipe cannot block, and so a process it leaves
    // behind holding the pipe open cannot hold doctor past the deadline.
    let (sent, output) = std::sync::mpsc::channel::<Vec<u8>>();
    if let Some(stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut kept = Vec::new();
            let _ = stdout
                .take(VERSION_OUTPUT_BYTES as u64)
                .read_to_end(&mut kept);
            let _ = sent.send(kept);
        });
    }

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() >= deadline => {
                // Signalled before it is reaped, so the child's pid, which is the group's id,
                // cannot have been reused.
                capsule_runtime::formation_launch::signal_group(
                    i64::from(child.id()),
                    libc::SIGKILL,
                );
                let _ = child.wait();
                return Err(format!(
                    "`--version` did not finish within {} s",
                    deadline.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("could not wait for `--version`: {error}"));
            }
        }
    };
    if !status.success() {
        return Err(format!("`--version` failed: {status}"));
    }
    let stdout = output
        .recv_timeout(deadline.saturating_sub(started.elapsed()))
        .map_err(|_| "`--version` left its output open".to_string())?;
    parse_version_line(&String::from_utf8_lossy(&stdout))
}

/// The version in `mur --version`'s output, `murmur-cli <version>`: the last word of the first
/// line.
fn parse_version_line(stdout: &str) -> Result<Version, String> {
    let line = stdout.lines().next().unwrap_or_default().trim();
    let Some(word) = line.split_whitespace().last() else {
        return Err("`--version` printed nothing".to_string());
    };
    Version::parse(word).map_err(|_| {
        let shown: String = line.chars().take(80).collect();
        format!("`--version` printed no version: {shown}")
    })
}

/// Lists `candidates` and the running binary, and decides the warning.
///
/// `candidates` are deduplicated by canonical path, keeping the first occurrence. The one whose
/// canonical path is `running` is the running binary and gets `running_version` without being
/// run; every other is read with `probe`. When none is the running binary, it is appended with
/// `on_path: false`.
///
/// The first entry on `PATH` is warned about when its version is older, by semver precedence,
/// than the newest version among all entries ([`PathWarning::Older`], naming the first entry that
/// holds it), or when it is not the running
/// binary and its version is unknown ([`PathWarning::Unreadable`]).
pub(crate) fn assess(
    candidates: &[Candidate],
    running: &Path,
    running_version: &Version,
    mut probe: impl FnMut(&Path) -> Result<Version, String>,
) -> Assessment {
    let mut seen: Vec<&Path> = Vec::new();
    let mut entries: Vec<MurOnPath> = Vec::new();
    for candidate in candidates {
        if seen.contains(&candidate.canonical.as_path()) {
            continue;
        }
        seen.push(&candidate.canonical);
        let this_binary = candidate.canonical == running;
        entries.push(MurOnPath {
            path: candidate.path.clone(),
            version: if this_binary {
                Ok(running_version.clone())
            } else {
                probe(&candidate.path)
            },
            first_on_path: entries.is_empty(),
            this_binary,
            on_path: true,
        });
    }
    let running_index = match entries.iter().position(|entry| entry.this_binary) {
        Some(index) => index,
        None => {
            entries.push(MurOnPath {
                path: running.to_path_buf(),
                version: Ok(running_version.clone()),
                first_on_path: false,
                this_binary: true,
                on_path: false,
            });
            entries.len() - 1
        }
    };

    let warning = entries
        .iter()
        .position(|entry| entry.first_on_path)
        .and_then(|first| {
            let newer = newest(&entries, running_index);
            match &entries[first].version {
                Ok(version) => {
                    let newest_version = entries[newer].version.as_ref().ok()?;
                    version
                        .cmp_precedence(newest_version)
                        .is_lt()
                        .then_some(PathWarning::Older { first, newer })
                }
                Err(_) if !entries[first].this_binary => Some(PathWarning::Unreadable {
                    first,
                    running: running_index,
                }),
                Err(_) => None,
            }
        });
    Assessment { entries, warning }
}

/// The index of the first entry holding the newest readable version. The entries are in `PATH`
/// order with the running binary last when `PATH` does not hold it, so a `PATH` directory is
/// named before a binary that would have to be added to `PATH`. `running` always has a version,
/// so there is one.
fn newest(entries: &[MurOnPath], running: usize) -> usize {
    let mut best = running;
    for (index, entry) in entries.iter().enumerate() {
        let (Ok(version), Ok(best_version)) = (&entry.version, &entries[best].version) else {
            continue;
        };
        let ordering = version.cmp_precedence(best_version);
        if ordering.is_gt() || (ordering.is_eq() && index < best) {
            best = index;
        }
    }
    best
}

impl Assessment {
    /// Whether doctor prints the block and `mur_on_path`: `PATH` holds two or more distinct
    /// `mur`s, or the first one is warned about.
    pub(crate) fn shows_block(&self) -> bool {
        self.warning.is_some() || self.entries.iter().filter(|entry| entry.on_path).count() >= 2
    }

    /// The block's lines: a `mur on PATH` header, then one indented line per entry.
    pub(crate) fn block_lines(&self) -> Vec<String> {
        let mut lines = vec!["mur on PATH".to_string()];
        for entry in &self.entries {
            let version = match &entry.version {
                Ok(version) => version.to_string(),
                Err(reason) => format!("version unknown ({reason})"),
            };
            let marks: Vec<&str> = [
                (entry.first_on_path, "first on PATH: what `mur` runs"),
                (entry.this_binary, "this binary"),
                (!entry.on_path, "not on PATH"),
            ]
            .into_iter()
            .filter_map(|(set, mark)| set.then_some(mark))
            .collect();
            let marks = if marks.is_empty() {
                String::new()
            } else {
                format!("  ({})", marks.join(", "))
            };
            lines.push(format!("  {}  {version}{marks}", entry.path.display()));
        }
        lines
    }

    /// The `W-RUN-023` subject (the first path on `PATH`), one-line message and fix, when the
    /// first `mur` on `PATH` is warned about.
    pub(crate) fn warning_text(&self) -> Option<(String, String, String)> {
        let (first, other, message) = match self.warning? {
            PathWarning::Older { first, newer } => {
                let (first_entry, newer_entry) = (&self.entries[first], &self.entries[newer]);
                (
                    first_entry,
                    newer_entry,
                    format!(
                        "the first mur on PATH, {} ({}), is older than {} ({}): typing `mur` runs \
                         the older one",
                        first_entry.path.display(),
                        version_text(&first_entry.version),
                        newer_entry.path.display(),
                        version_text(&newer_entry.version),
                    ),
                )
            }
            PathWarning::Unreadable { first, running } => {
                let (first_entry, running_entry) = (&self.entries[first], &self.entries[running]);
                let reason = first_entry
                    .version
                    .as_ref()
                    .err()
                    .map_or("", String::as_str);
                (
                    first_entry,
                    running_entry,
                    format!(
                        "the version of the first mur on PATH, {}, could not be read ({reason}); \
                         this binary is {} ({})",
                        first_entry.path.display(),
                        running_entry.path.display(),
                        version_text(&running_entry.version),
                    ),
                )
            }
        };
        let fix = format!(
            "remove {}, or put {} before {} in PATH",
            first.path.display(),
            directory(&other.path),
            directory(&first.path),
        );
        Some((first.path.display().to_string(), message, fix))
    }
}

fn version_text(version: &Result<Version, String>) -> String {
    match version {
        Ok(version) => version.to_string(),
        Err(_) => "version unknown".to_string(),
    }
}

/// The directory holding `path`, as `PATH` would name it.
fn directory(path: &Path) -> String {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.display().to_string(),
        _ => ".".to_string(),
    }
}

/// Finds every `mur` on this process's `PATH` and assesses them against the running binary,
/// probing each other file with [`read_version`]. `None` when the running binary's path cannot be
/// read, since nothing can then be told apart from it.
pub(crate) fn assess_this_host() -> Option<Assessment> {
    let running = std::env::current_exe().ok()?;
    let running = std::fs::canonicalize(&running).unwrap_or(running);
    let running_version = Version::parse(env!("CARGO_PKG_VERSION"))
        .unwrap_or_else(|error| unreachable!("the crate version is semver: {error}"));
    let candidates = std::env::var_os("PATH")
        .map(|path_var| candidates_on_path(&path_var))
        .unwrap_or_default();
    Some(assess(&candidates, &running, &running_version, |path| {
        read_version(path, VERSION_PROBE_DEADLINE)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What one `mur` on `PATH` is in a row: its directory, the file it resolves to, and what its
    /// `--version` gives.
    struct Row {
        name: &'static str,
        /// `(path as found, canonical path, version or None for unreadable)`.
        on_path: &'static [(&'static str, &'static str, Option<&'static str>)],
        /// Indices into the resulting entries, or `None` for no warning.
        warning: Option<PathWarning>,
        shows_block: bool,
        /// Entries listed, the appended running binary included.
        entries: usize,
    }

    const RUNNING: &str = "/build/target/debug/mur";
    const RUNNING_VERSION: &str = "0.15.0-dev";

    #[test]
    fn the_first_mur_on_path_is_warned_about_only_when_older_or_unreadable() {
        use PathWarning::{Older, Unreadable};
        let rows = [
            Row {
                name: "the running binary only",
                on_path: &[],
                warning: None,
                shows_block: false,
                entries: 1,
            },
            Row {
                name: "one entry that is the running binary",
                on_path: &[("/bin-a/mur", RUNNING, None)],
                warning: None,
                shows_block: false,
                entries: 1,
            },
            Row {
                name: "one same-version different file",
                on_path: &[("/cargo/mur", "/cargo/mur", Some("0.15.0-dev"))],
                warning: None,
                shows_block: false,
                entries: 2,
            },
            Row {
                name: "one older entry, the running binary not on PATH",
                on_path: &[("/local/mur", "/local/mur", Some("0.14.0"))],
                warning: Some(Older { first: 0, newer: 1 }),
                shows_block: true,
                entries: 2,
            },
            Row {
                name: "older first, running second",
                on_path: &[
                    ("/local/mur", "/local/mur", Some("0.14.0")),
                    ("/bin-a/mur", RUNNING, None),
                ],
                warning: Some(Older { first: 0, newer: 1 }),
                shows_block: true,
                entries: 2,
            },
            Row {
                name: "running first, older second",
                on_path: &[
                    ("/bin-a/mur", RUNNING, None),
                    ("/local/mur", "/local/mur", Some("0.14.0")),
                ],
                warning: None,
                shows_block: true,
                entries: 2,
            },
            Row {
                name: "running first and older, a newer later entry",
                on_path: &[
                    ("/bin-a/mur", RUNNING, None),
                    ("/new/mur", "/new/mur", Some("0.16.0")),
                ],
                warning: Some(Older { first: 0, newer: 1 }),
                shows_block: true,
                entries: 2,
            },
            Row {
                name: "first unreadable and not running",
                on_path: &[
                    ("/broken/mur", "/broken/mur", None),
                    ("/bin-a/mur", RUNNING, None),
                ],
                warning: Some(Unreadable {
                    first: 0,
                    running: 1,
                }),
                shows_block: true,
                entries: 2,
            },
            Row {
                name: "a later entry unreadable",
                on_path: &[
                    ("/bin-a/mur", RUNNING, None),
                    ("/broken/mur", "/broken/mur", None),
                ],
                warning: None,
                shows_block: true,
                entries: 2,
            },
            Row {
                name: "two PATH directories resolving to one file",
                on_path: &[("/bin-a/mur", RUNNING, None), ("/bin-b/mur", RUNNING, None)],
                warning: None,
                shows_block: false,
                entries: 1,
            },
            Row {
                name: "older first, a same-version file on PATH before the running binary",
                on_path: &[
                    ("/local/mur", "/local/mur", Some("0.14.0")),
                    ("/cargo/mur", "/cargo/mur", Some("0.15.0-dev")),
                ],
                warning: Some(Older { first: 0, newer: 1 }),
                shows_block: true,
                entries: 3,
            },
            Row {
                name: "a prerelease of the same release is older",
                on_path: &[("/local/mur", "/local/mur", Some("0.15.0-alpha"))],
                warning: Some(Older { first: 0, newer: 1 }),
                shows_block: true,
                entries: 2,
            },
        ];
        let running_version = Version::parse(RUNNING_VERSION).unwrap();
        for row in rows {
            let candidates: Vec<Candidate> = row
                .on_path
                .iter()
                .map(|(path, canonical, _)| Candidate {
                    path: PathBuf::from(path),
                    canonical: PathBuf::from(canonical),
                })
                .collect();
            let mut probed = Vec::new();
            let assessment = assess(&candidates, Path::new(RUNNING), &running_version, |path| {
                probed.push(path.to_path_buf());
                let (_, _, version) = row
                    .on_path
                    .iter()
                    .find(|(found, _, _)| Path::new(found) == path)
                    .unwrap();
                version
                    .map(|text| Version::parse(text).unwrap())
                    .ok_or_else(|| "printed nothing".to_string())
            });
            assert_eq!(assessment.warning, row.warning, "{}", row.name);
            assert_eq!(assessment.shows_block(), row.shows_block, "{}", row.name);
            assert_eq!(assessment.entries.len(), row.entries, "{}", row.name);
            assert_eq!(
                assessment
                    .entries
                    .iter()
                    .filter(|entry| entry.this_binary)
                    .count(),
                1,
                "{}: exactly one entry is the running binary",
                row.name
            );
            assert!(
                probed
                    .iter()
                    .all(|path| row.on_path.iter().any(|(found, canonical, _)| {
                        Path::new(found) == path && *canonical != RUNNING
                    })),
                "{}: the running binary is never probed, got {probed:?}",
                row.name
            );
        }
    }
}
