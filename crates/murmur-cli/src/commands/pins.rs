//! `mur pins`: what the project's `murmur.lock` pins for each artifact `murmur.yaml` declares,
//! and whether the pinned version fits this mur. Reads only: nothing is written and no
//! registry is contacted.

use std::path::Path;

use capsule_runtime::served_wit_level;
use murmur_artifact::{
    load_runtime_manifest, read_lockfile, resolve_manifest_path, running_mur_release, version_fit,
    ArtifactName, FitSubject, LocalRegistry, LockfileError, MurmurLock, Registry, RegistryError,
    UnservedInterface, VersionFit, MANIFEST_FILENAME,
};
use serde::Serialize;

use super::install::find_project_root;
use super::{lockfile_error_to_cli, manifest_error_naming_installed};

const LOCK_FILENAME: &str = "murmur.lock";

/// The exit code when every row is `ok`.
const EXIT_OK: i32 = 0;
/// The exit code when a row is not `ok`.
const EXIT_CHANGES: i32 = 1;
/// The exit code when `murmur.yaml` or `murmur.lock` could not be read.
const EXIT_UNREADABLE: i32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
enum Status {
    #[serde(rename = "ok")]
    Ok,
    #[serde(rename = "not pinned")]
    NotPinned,
    #[serde(rename = "lock differs")]
    LockDiffers,
    #[serde(rename = "does not fit")]
    DoesNotFit,
    #[serde(rename = "not installed")]
    NotInstalled,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::NotPinned => "not pinned",
            Self::LockDiffers => "lock differs",
            Self::DoesNotFit => "does not fit",
            Self::NotInstalled => "not installed",
        }
    }
}

#[derive(Debug, Serialize)]
struct UnservedRow {
    interface: String,
    direction: &'static str,
    package: String,
    version_found: Option<String>,
    version_served: Option<String>,
}

#[derive(Debug, Serialize)]
struct PinRow {
    name: String,
    declared_version: String,
    pinned_version: Option<String>,
    status: Status,
    reason: Option<String>,
    unserved: Vec<UnservedRow>,
    required_mur: Option<String>,
    running_mur: Option<String>,
}

#[derive(Debug, Serialize)]
struct PinsReport {
    mur_version: String,
    exit_code: i32,
    artifacts: Vec<PinRow>,
}

impl PinRow {
    fn new(name: &str, declared: &str, pinned: Option<&str>, status: Status) -> Self {
        Self {
            name: name.to_string(),
            declared_version: declared.to_string(),
            pinned_version: pinned.map(str::to_string),
            status,
            reason: None,
            unserved: Vec::new(),
            required_mur: None,
            running_mur: None,
        }
    }

    fn with_reason(mut self, reason: String) -> Self {
        self.reason = Some(reason);
        self
    }
}

fn direction_word(unserved: &UnservedInterface) -> &'static str {
    match unserved.direction {
        murmur_artifact::ContractDirection::Export => "exports",
        murmur_artifact::ContractDirection::Import => "imports",
    }
}

fn unserved_reason(unserved: &UnservedInterface) -> String {
    let found = unserved
        .artifact_version
        .as_deref()
        .map_or_else(|| "no version".to_string(), |v| format!("version {v}"));
    let served = unserved.served_version.as_deref().map_or_else(
        || format!("this mur serves no version of {}", unserved.package),
        |v| format!("this mur serves {}@{v}", unserved.package),
    );
    format!(
        "{} {} (found {found}); {served}",
        direction_word(unserved),
        unserved.package
    )
}

/// The row of one declared artifact, judged against `lock` and the project store.
fn judge(name: &str, declared: &str, lock: Option<&MurmurLock>, store: &LocalRegistry) -> PinRow {
    let Some(pin) = lock.and_then(|lock| lock.artifact_for(name)) else {
        return PinRow::new(name, declared, None, Status::NotPinned);
    };
    let pinned = pin.resolved_version.as_str();
    if pinned != declared {
        return PinRow::new(name, declared, Some(pinned), Status::LockDiffers).with_reason(
            format!("murmur.lock pins {pinned}, murmur.yaml declares {declared}"),
        );
    }
    let not_installed = |reason: String| {
        PinRow::new(name, declared, Some(pinned), Status::NotInstalled).with_reason(reason)
    };
    let Ok(artifact_name) = ArtifactName::parse(name) else {
        return not_installed(format!("{name} is not an artifact name"));
    };
    let resolved = match store.resolve(&artifact_name, pinned) {
        Ok(resolved) => resolved,
        Err(RegistryError::NotFound { .. }) => {
            return not_installed("the project store does not hold it".to_string())
        }
        Err(error) => return not_installed(format!("the project store cannot read it: {error}")),
    };
    let subject = FitSubject::stored(&resolved.meta, Some(&resolved.bytes));
    let mut row = PinRow::new(name, declared, Some(pinned), Status::Ok);
    match version_fit(&subject, served_wit_level()) {
        VersionFit::Fits => {}
        VersionFit::NeedsLaterMur { required, running } => {
            row.status = Status::DoesNotFit;
            row.reason = Some(format!("requires mur {required}, this mur is {running}"));
            row.required_mur = Some(required.to_string());
            row.running_mur = Some(running.to_string());
        }
        VersionFit::Unserved(unserved) => {
            row.status = Status::DoesNotFit;
            row.reason = Some(
                unserved
                    .iter()
                    .map(unserved_reason)
                    .collect::<Vec<_>>()
                    .join("; "),
            );
            row.unserved = unserved
                .iter()
                .map(|interface| UnservedRow {
                    interface: interface.interface.clone(),
                    direction: direction_word(interface),
                    package: interface.package.clone(),
                    version_found: interface.artifact_version.clone(),
                    version_served: interface.served_version.clone(),
                })
                .collect();
        }
    }
    row
}

/// The rows for every artifact `murmur.yaml` in `root` declares. A missing `murmur.lock` pins
/// nothing; a `murmur.lock` or `murmur.yaml` that cannot be read is `Err`, naming the file.
fn rows_for(root: &Path) -> Result<Vec<PinRow>, String> {
    let manifest = load_runtime_manifest(&resolve_manifest_path(root))
        .map_err(|error| manifest_error_naming_installed(error, root))
        .map_err(|error| format!("cannot read {MANIFEST_FILENAME}: {}", error.message))?;
    let lock = match read_lockfile(&root.join(LOCK_FILENAME)) {
        Ok(lock) => Some(lock),
        Err(LockfileError::NotFound(_)) => None,
        Err(error) => {
            return Err(format!(
                "cannot read {LOCK_FILENAME}: {}",
                lockfile_error_to_cli(error).message
            ))
        }
    };
    let store = LocalRegistry::new(root.join(".murmur").join("artifacts"));
    Ok(manifest
        .artifacts
        .iter()
        .map(|artifact| judge(&artifact.name, &artifact.version, lock.as_ref(), &store))
        .collect())
}

fn table_lines(rows: &[PinRow]) -> Vec<String> {
    let width = |value: &dyn Fn(&PinRow) -> usize, header: usize| {
        rows.iter().map(value).max().unwrap_or(0).max(header)
    };
    let name_w = width(&|row| row.name.len(), "NAME".len());
    let declared_w = width(&|row| row.declared_version.len(), "DECLARED".len());
    let pinned_w = width(
        &|row| row.pinned_version.as_deref().unwrap_or("-").len(),
        "PINNED".len(),
    );
    let mut lines = vec![format!(
        "{:<name_w$}  {:<declared_w$}  {:<pinned_w$}  STATUS",
        "NAME", "DECLARED", "PINNED"
    )];
    for row in rows {
        let status = match &row.reason {
            Some(reason) => format!("{}: {reason}", row.status.label()),
            None => row.status.label().to_string(),
        };
        lines.push(format!(
            "{:<name_w$}  {:<declared_w$}  {:<pinned_w$}  {status}",
            row.name,
            row.declared_version,
            row.pinned_version.as_deref().unwrap_or("-"),
        ));
    }
    lines
}

/// Print the rows and return the exit code. A `murmur.yaml` or `murmur.lock` that cannot be read
/// is named on standard error, prints nothing on standard output and returns 2.
pub(crate) fn run_pins(json: bool) -> i32 {
    match pins_report(json) {
        Ok(code) => code,
        Err(message) => {
            capsule_runtime::report_eprintln!("error: {message}");
            EXIT_UNREADABLE
        }
    }
}

fn pins_report(json: bool) -> Result<i32, String> {
    let root = find_project_root().map_err(|_| {
        format!("cannot read {MANIFEST_FILENAME}: no project root found from the current folder")
    })?;
    let rows = rows_for(&root)?;
    let code = if rows.iter().all(|row| row.status == Status::Ok) {
        EXIT_OK
    } else {
        EXIT_CHANGES
    };
    if json {
        let report = PinsReport {
            mur_version: running_mur_release().to_string(),
            exit_code: code,
            artifacts: rows,
        };
        capsule_runtime::report_println!(
            "{}",
            serde_json::to_string_pretty(&report)
                .expect("rows of strings and numbers always serialize")
        );
    } else if rows.is_empty() {
        capsule_runtime::report_println!("no artifacts declared in {MANIFEST_FILENAME}");
    } else {
        for line in table_lines(&rows) {
            capsule_runtime::report_println!("{line}");
        }
    }
    Ok(code)
}
