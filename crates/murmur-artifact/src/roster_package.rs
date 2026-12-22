//! `mur build` of a roster folder: a `murmur.yaml` declaring `runtime: roster` beside its
//! `roster.yaml`, and the folders of its private (`source:`) members.
//!
//! The archive packs the roster's `murmur.yaml`, `roster.yaml` byte for byte, the roster's own
//! `requires_files:`, each private member's folder as `mur build` of that folder would pack it
//! plus its `murmur.lock`, under the member's normalized `source:` path, then the generated
//! [`ROSTER_SUMMARY_FILE`] and [`BUILD_INFO_FILE`]. Every refusal happens before anything is
//! written, and the bytes depend on the packed files alone.

use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use zip::ZipWriter;

use crate::build::{
    check_artifact_folder, packed_entry_options, select_root_wasm, BuildError, BuiltArtifact,
    PackedEntry,
};
use crate::build_info::{BuildInfo, BUILD_INFO_FILE};
use crate::fit::newest_fitting_level;
use crate::lockfile::read_lockfile;
use crate::manifest_path::MANIFEST_FILENAME;
use crate::roster::{load_roster, MemberForm, ROSTER_FILENAME};
use crate::roster_summary::{
    normalize_member_source, roster_summary, PackageFiles, MEMBER_LOCK_FILE, ROSTER_SUMMARY_FILE,
};
use crate::runtime_manifest::RuntimeManifest;
use crate::wit_contract::WitContracts;
use crate::wit_level::WitLevel;

/// Why a private member's folder cannot be packed into a roster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RosterMemberFault {
    /// `source:` names the roster folder itself.
    IsTheRosterFolder,
    /// `source:` climbs out of the roster folder, as written or through a link.
    OutsideTheRosterFolder,
    /// The folder cannot be read, or is not a directory.
    Unreadable(String),
    NoManifest,
    ManifestInvalid(String),
    NoLock,
    LockInvalid(String),
    /// An `artifacts:` entry without `source:` the lock does not pin.
    Unpinned {
        artifact: String,
    },
    /// An `artifacts:` entry the lock pins at another version.
    PinnedAtAnotherVersion {
        artifact: String,
        declared: String,
        locked: String,
    },
    /// An `artifacts:` entry with a `source:` of its own, which no other machine has.
    ArtifactWithSource {
        artifact: String,
    },
    /// `mur build` of the folder alone refuses it.
    Unbuildable(String),
}

impl std::fmt::Display for RosterMemberFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::IsTheRosterFolder => write!(f, "it names the roster folder itself"),
            Self::OutsideTheRosterFolder => {
                write!(f, "its folder is outside the roster folder")
            }
            Self::Unreadable(reason) => write!(f, "its folder cannot be read: {reason}"),
            Self::NoManifest => write!(f, "its folder holds no {MANIFEST_FILENAME}"),
            Self::ManifestInvalid(reason) => {
                write!(f, "its {MANIFEST_FILENAME} does not parse: {reason}")
            }
            Self::NoLock => write!(
                f,
                "its folder holds no {MEMBER_LOCK_FILE} pinning what its {MANIFEST_FILENAME} \
                 declares"
            ),
            Self::LockInvalid(reason) => {
                write!(f, "its {MEMBER_LOCK_FILE} does not parse: {reason}")
            }
            Self::Unpinned { artifact } => write!(
                f,
                "its {MEMBER_LOCK_FILE} pins no '{artifact}', which its {MANIFEST_FILENAME} \
                 declares"
            ),
            Self::PinnedAtAnotherVersion {
                artifact,
                declared,
                locked,
            } => write!(
                f,
                "its {MEMBER_LOCK_FILE} pins '{artifact}' at {locked}, and its \
                 {MANIFEST_FILENAME} declares {declared}"
            ),
            Self::ArtifactWithSource { artifact } => write!(
                f,
                "its artifact '{artifact}' declares a source: folder, which a published roster \
                 cannot carry"
            ),
            Self::Unbuildable(reason) => write!(f, "mur build of its folder refuses it: {reason}"),
        }
    }
}

/// The hint every [`BuildError::RosterMember`] carries.
pub const ROSTER_MEMBER_HINT: &str = "keep each source: member folder inside the roster folder, \
     with no artifacts of its own named by source:, and run `mur install` in the member's folder \
     so its murmur.lock pins what its murmur.yaml declares";

/// Everything a roster archive packs, in write order, before the build info.
pub struct RosterPackage {
    /// Archive entry name and bytes, ending with [`ROSTER_SUMMARY_FILE`].
    pub entries: Vec<(String, Vec<u8>)>,
}

impl RosterPackage {
    /// The archive bytes, with [`BUILD_INFO_FILE`] naming `built_at_level` when given.
    fn write(&self, built_at_level: Option<u64>) -> Result<Vec<u8>, BuildError> {
        let zip_error = |source| BuildError::Zip {
            path: "roster archive".to_string(),
            source,
        };
        let write_error = |source| BuildError::PackageFile {
            path: "roster archive".to_string(),
            source,
        };
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let build_info = built_at_level.map(|level| {
            (
                BUILD_INFO_FILE.to_string(),
                BuildInfo {
                    built_at_level: level,
                }
                .to_json()
                .into_bytes(),
            )
        });
        for (name, bytes) in self.entries.iter().chain(build_info.iter()) {
            zip.start_file(name, packed_entry_options())
                .map_err(zip_error)?;
            zip.write_all(bytes).map_err(write_error)?;
        }
        Ok(zip.finish().map_err(zip_error)?.into_inner())
    }
}

/// Plan the package of the roster folder `roster_dir`, whose manifest declares `runtime: roster`:
/// every check, every file read, and the generated summary. `output_path`, when given, is left
/// out of the roster's own entries.
pub fn plan_roster_package(
    roster_dir: &Path,
    output_path: Option<&Path>,
) -> Result<RosterPackage, BuildError> {
    let (_, roster_plan) = check_artifact_folder(roster_dir, output_path)?;
    let roster = load_roster(&roster_dir.join(ROSTER_FILENAME)).map_err(BuildError::Roster)?;
    let canonical_root = roster_dir
        .canonicalize()
        .map_err(|source| BuildError::ReadSource {
            path: roster_dir.display().to_string(),
            source,
        })?;

    let mut planned: Vec<PackedEntry> = roster_plan.entries;
    planned.insert(
        1.min(planned.len()),
        PackedEntry {
            declared: ROSTER_FILENAME.to_string(),
            source_path: canonical_root.join(ROSTER_FILENAME),
            archive_name: ROSTER_FILENAME.to_string(),
        },
    );
    let mut folders = BTreeSet::new();
    for member in &roster.members {
        let MemberForm::Source { source } = &member.form else {
            continue;
        };
        let fault = |fault: RosterMemberFault| BuildError::RosterMember {
            member: member.name.clone(),
            source_path: source.clone(),
            fault,
        };
        let archive_folder = match normalize_member_source(source) {
            Some(folder) => folder,
            None if source
                .split(['/', '\\'])
                .all(|part| part.is_empty() || part == ".") =>
            {
                return Err(fault(RosterMemberFault::IsTheRosterFolder))
            }
            None => return Err(fault(RosterMemberFault::OutsideTheRosterFolder)),
        };
        if !folders.insert(archive_folder.clone()) {
            continue;
        }
        let folder = member_folder(&canonical_root, &archive_folder).map_err(fault)?;
        for entry in member_entries(&folder).map_err(fault)? {
            planned.push(PackedEntry {
                declared: format!("{source} ({})", entry.declared),
                source_path: entry.source_path,
                archive_name: format!("{archive_folder}/{}", entry.archive_name),
            });
        }
    }

    let mut claimed: HashMap<&str, &str> = HashMap::new();
    for entry in &planned {
        if entry.archive_name == BUILD_INFO_FILE {
            return Err(BuildError::ReservedBuildInfoEntry {
                declared: entry.declared.clone(),
            });
        }
        if entry.archive_name == ROSTER_SUMMARY_FILE {
            return Err(BuildError::DuplicateArchiveEntry {
                first: entry.declared.clone(),
                second: "the generated summary".to_string(),
                entry: ROSTER_SUMMARY_FILE.to_string(),
            });
        }
        if let Some(first) = claimed.insert(&entry.archive_name, &entry.declared) {
            return Err(BuildError::DuplicateArchiveEntry {
                first: first.to_string(),
                second: entry.declared.clone(),
                entry: entry.archive_name.clone(),
            });
        }
    }

    let mut entries = Vec::with_capacity(planned.len() + 1);
    for entry in planned {
        let mut bytes = Vec::new();
        File::open(&entry.source_path)
            .and_then(|mut file| file.read_to_end(&mut bytes))
            .map_err(|source| BuildError::PackageFile {
                path: entry.source_path.display().to_string(),
                source,
            })?;
        entries.push((entry.archive_name, bytes));
    }
    let files: PackageFiles = entries.iter().cloned().collect();
    let summary = roster_summary(&files).map_err(BuildError::RosterSummary)?;
    entries.push((ROSTER_SUMMARY_FILE.to_string(), summary.into_bytes()));
    Ok(RosterPackage { entries })
}

/// The canonical folder a normalized `source:` names, refused when it is not a directory strictly
/// inside the canonical roster folder: a link leading out is caught here.
fn member_folder(
    canonical_root: &Path,
    archive_folder: &str,
) -> Result<PathBuf, RosterMemberFault> {
    let folder = canonical_root
        .join(archive_folder)
        .canonicalize()
        .map_err(|error| RosterMemberFault::Unreadable(error.to_string()))?;
    if folder == canonical_root {
        return Err(RosterMemberFault::IsTheRosterFolder);
    }
    if !folder.starts_with(canonical_root) {
        return Err(RosterMemberFault::OutsideTheRosterFolder);
    }
    if !folder.is_dir() {
        return Err(RosterMemberFault::Unreadable(format!(
            "{} is not a directory",
            folder.display()
        )));
    }
    Ok(folder)
}

/// What `mur build` of the member `folder` would pack, plus its `murmur.lock`, after the member's
/// manifest and lock are held to each other.
fn member_entries(folder: &Path) -> Result<Vec<PackedEntry>, RosterMemberFault> {
    let manifest_path = folder.join(MANIFEST_FILENAME);
    if !manifest_path.is_file() {
        return Err(RosterMemberFault::NoManifest);
    }
    let text = fs::read_to_string(&manifest_path)
        .map_err(|error| RosterMemberFault::ManifestInvalid(error.to_string()))?;
    let manifest = RuntimeManifest::from_yaml_str_without_secrets(&text)
        .map_err(|error| RosterMemberFault::ManifestInvalid(error.to_string()))?;
    let lock_path = folder.join(MEMBER_LOCK_FILE);
    if !lock_path.is_file() {
        return Err(RosterMemberFault::NoLock);
    }
    let lock = read_lockfile(&lock_path)
        .map_err(|error| RosterMemberFault::LockInvalid(error.to_string()))?;
    for artifact in &manifest.artifacts {
        if artifact.source.is_some() {
            return Err(RosterMemberFault::ArtifactWithSource {
                artifact: artifact.name.clone(),
            });
        }
        let locked =
            lock.artifact_for(&artifact.name)
                .ok_or_else(|| RosterMemberFault::Unpinned {
                    artifact: artifact.name.clone(),
                })?;
        if locked.resolved_version != artifact.version {
            return Err(RosterMemberFault::PinnedAtAnotherVersion {
                artifact: artifact.name.clone(),
                declared: artifact.version.clone(),
                locked: locked.resolved_version.clone(),
            });
        }
    }

    let unbuildable = |error: BuildError| RosterMemberFault::Unbuildable(error.to_string());
    let (member_manifest, plan) = check_artifact_folder(folder, None).map_err(unbuildable)?;
    select_root_wasm(&member_manifest, &plan).map_err(unbuildable)?;
    let mut entries = plan.entries;
    if !entries
        .iter()
        .any(|entry| entry.archive_name == MEMBER_LOCK_FILE)
    {
        entries.push(PackedEntry {
            declared: MEMBER_LOCK_FILE.to_string(),
            source_path: lock_path,
            archive_name: MEMBER_LOCK_FILE.to_string(),
        });
    }
    Ok(entries)
}

/// Build the roster folder `roster_dir` into `output_path`, labelled with the newest of `levels`:
/// a roster packs no component, so it names no `murmur:*` interface.
pub fn build_roster_artifact(
    roster_dir: &Path,
    output_path: &Path,
    levels: &[WitLevel],
) -> Result<BuiltArtifact, BuildError> {
    if !output_path.to_string_lossy().ends_with(".mur.zip") {
        return Err(BuildError::InvalidOutputExtension(
            output_path.display().to_string(),
        ));
    }
    let package = plan_roster_package(roster_dir, Some(output_path))?;
    let built_at_level = newest_fitting_level(&WitContracts::default(), levels);
    let bytes = package.write(built_at_level)?;
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent).map_err(|source| BuildError::CreateOutput {
            path: output_path.display().to_string(),
            source,
        })?;
    }
    fs::write(output_path, bytes).map_err(|source| BuildError::CreateOutput {
        path: output_path.display().to_string(),
        source,
    })?;
    Ok(BuiltArtifact {
        path: output_path.to_path_buf(),
        built_at_level,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::roster_summary::read_package_files;
    use tempfile::tempdir;

    const DRIVER_LOCK: &str = "lock_version: 3
artifacts:
  - name: local/driver-x
    resolved_version: 0.1.0
    sha256:
      any: 3333333333333333333333333333333333333333333333333333333333333333
";

    fn capsule(artifact_extra: &str) -> String {
        format!(
            "name: lead-capsule\nversion: 0.1.0\nruntime: capsule\nexecution: static\n\
             artifacts:\n  - name: local/driver-x\n    version: 0.1.0\n    runtime: driver\n\
             {artifact_extra}"
        )
    }

    /// A roster folder at `<tmp>/roster` whose one member is `source`, with the member folder
    /// `<tmp>/roster/capsules/lead` written as `manifest` and `lock` give.
    fn roster_folder(
        source: &str,
        manifest: Option<&str>,
        lock: Option<&str>,
    ) -> tempfile::TempDir {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("roster");
        let lead = root.join("capsules/lead");
        fs::create_dir_all(&lead).unwrap();
        fs::write(
            root.join(MANIFEST_FILENAME),
            "name: roster-review\nversion: 0.1.0\nruntime: roster\n",
        )
        .unwrap();
        fs::write(
            root.join(ROSTER_FILENAME),
            format!(
                "roster_version: 1\nmembers:\n  - name: lead\n    source: {source}\n    entry: true\n"
            ),
        )
        .unwrap();
        if let Some(manifest) = manifest {
            fs::write(lead.join(MANIFEST_FILENAME), manifest).unwrap();
        }
        if let Some(lock) = lock {
            fs::write(lead.join(MEMBER_LOCK_FILE), lock).unwrap();
        }
        tmp
    }

    #[test]
    fn a_roster_folder_that_cannot_be_published_is_refused_naming_the_member() {
        let good = capsule("");
        type Expected = fn(&RosterMemberFault) -> bool;
        let rows: Vec<(&str, tempfile::TempDir, Expected)> = vec![
            (
                "../outside",
                {
                    let tmp = roster_folder("../outside", Some(&good), Some(DRIVER_LOCK));
                    let outside = tmp.path().join("outside");
                    fs::create_dir_all(&outside).unwrap();
                    fs::write(outside.join(MANIFEST_FILENAME), &good).unwrap();
                    fs::write(outside.join(MEMBER_LOCK_FILE), DRIVER_LOCK).unwrap();
                    tmp
                },
                |fault| *fault == RosterMemberFault::OutsideTheRosterFolder,
            ),
            (
                "a link leading out",
                {
                    let tmp = roster_folder("./linked", Some(&good), Some(DRIVER_LOCK));
                    let outside = tmp.path().join("outside");
                    fs::create_dir_all(&outside).unwrap();
                    fs::write(outside.join(MANIFEST_FILENAME), &good).unwrap();
                    fs::write(outside.join(MEMBER_LOCK_FILE), DRIVER_LOCK).unwrap();
                    std::os::unix::fs::symlink(&outside, tmp.path().join("roster/linked"))
                        .unwrap();
                    tmp
                },
                |fault| *fault == RosterMemberFault::OutsideTheRosterFolder,
            ),
            (
                ".",
                roster_folder(".", Some(&good), Some(DRIVER_LOCK)),
                |fault| *fault == RosterMemberFault::IsTheRosterFolder,
            ),
            (
                "no murmur.lock",
                roster_folder("capsules/lead", Some(&good), None),
                |fault| *fault == RosterMemberFault::NoLock,
            ),
            (
                "a lock missing a pin",
                roster_folder(
                    "capsules/lead",
                    Some(&good),
                    Some("lock_version: 3\nartifacts: []\n"),
                ),
                |fault| matches!(fault, RosterMemberFault::Unpinned { artifact } if artifact == "local/driver-x"),
            ),
            (
                "a lock at another version",
                roster_folder(
                    "capsules/lead",
                    Some(&good),
                    Some(&DRIVER_LOCK.replace("resolved_version: 0.1.0", "resolved_version: 0.2.0")),
                ),
                |fault| matches!(fault, RosterMemberFault::PinnedAtAnotherVersion { locked, .. } if locked == "0.2.0"),
            ),
            (
                "a member artifact with its own source",
                roster_folder(
                    "capsules/lead",
                    Some(&format!(
                        "{good}  - name: my-skill\n    version: 1.0.0\n    runtime: skill\n    source: ./skill\n"
                    )),
                    Some(DRIVER_LOCK),
                ),
                |fault| matches!(fault, RosterMemberFault::ArtifactWithSource { artifact } if artifact == "my-skill"),
            ),
            (
                "no murmur.yaml",
                roster_folder("capsules/lead", None, Some(DRIVER_LOCK)),
                |fault| *fault == RosterMemberFault::NoManifest,
            ),
        ];
        for (label, tmp, expected) in rows {
            let root = tmp.path().join("roster");
            let out = tmp.path().join("out/roster-review-0.1.0.mur.zip");
            match build_roster_artifact(&root, &out, &[]) {
                Err(BuildError::RosterMember { member, fault, .. }) => {
                    assert_eq!(member, "lead", "{label}");
                    assert!(expected(&fault), "{label}: {fault}");
                }
                other => panic!("{label}: {other:?}"),
            }
            assert!(!out.exists(), "{label}: a zip was written");
        }

        let tmp = roster_folder(
            "./capsules/../capsules/lead",
            Some(&good),
            Some(DRIVER_LOCK),
        );
        let root = tmp.path().join("roster");
        let out = tmp.path().join("roster-review-0.1.0.mur.zip");
        build_roster_artifact(&root, &out, &[]).unwrap();
        let first = fs::read(&out).unwrap();
        build_roster_artifact(&root, &out, &[]).unwrap();
        assert_eq!(first, fs::read(&out).unwrap(), "the build is deterministic");
        let names: Vec<String> = read_package_files(&first).unwrap().into_keys().collect();
        assert_eq!(
            names,
            [
                "capsules/lead/murmur.lock",
                "capsules/lead/murmur.yaml",
                "murmur-summary.json",
                "murmur.yaml",
                "roster.yaml",
            ]
        );
    }
}
