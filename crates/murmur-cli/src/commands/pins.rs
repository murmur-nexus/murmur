//! `mur pins`: what the project's `murmur.lock` pins for each artifact `murmur.yaml` declares,
//! and whether the pinned version fits this mur. Reads only: nothing is written and no
//! registry is contacted.
//!
//! `mur pins set <scope>/<name>@<version>` picks an exact version of one declared artifact, and
//! `mur pins apply` moves every pin that does not fit to one that does, in `murmur.yaml` and
//! `murmur.lock`, all or nothing. They are the subcommands that write.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use capsule_runtime::served_wit_level;
use murmur_artifact::{
    compare_versions, is_reserved_version, load_runtime_manifest, read_lockfile,
    resolve_manifest_path, running_mur_release, version_fit, ArtifactName, FitSubject,
    LocalRegistry, LockfileError, MurmurLock, Registry, RegistryError, RuntimeManifest,
    UnservedInterface, VersionFit, MANIFEST_FILENAME,
};
use serde::Serialize;

use super::install::{find_project_root, pin_exact};
use super::{lockfile_error_to_cli, manifest_error_naming_installed};
use crate::error::{artifact_name_arg, CliError, E_IO_001, E_IO_003, E_REG_004};
use crate::source::{
    index_fit, install_resolve_error, newest_fitting, select_version, ResolveError, SourceError,
    Sources,
};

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

/// What `murmur.yaml` in `root` declares and what `murmur.lock` pins. A missing `murmur.lock` pins
/// nothing; a `murmur.lock` or `murmur.yaml` that cannot be read is `Err`, naming the file.
fn read_project(root: &Path) -> Result<(RuntimeManifest, Option<MurmurLock>), String> {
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
    Ok((manifest, lock))
}

/// The rows for every artifact `murmur.yaml` in `root` declares.
fn rows_for(root: &Path) -> Result<Vec<PinRow>, String> {
    let (manifest, lock) = read_project(root)?;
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

// ─── mur pins set ────────────────────────────────────────────────────────────

/// The exit code of every `mur pins set` refusal or failure.
const EXIT_REFUSED: i32 = 2;

/// Suffix of the file a write goes to before it replaces its target.
const TEMP_SUFFIX: &str = "pins-set.tmp";

/// `<scope>/<name>@<version>` of a `mur pins set`, the version exact.
fn parse_set_ref(text: &str) -> Result<(String, String), CliError> {
    let Some((name, version)) = text.split_once('@') else {
        return Err(CliError::with_hint(
            E_IO_003,
            format!("'{text}' names no version; mur pins set needs an exact one"),
            "write it as <scope>/<name>@<version>, for example local/counter@0.2.0",
        ));
    };
    let name = artifact_name_arg(name)?.to_string();
    if is_reserved_version(version) {
        return Err(CliError::with_hint(
            E_REG_004,
            format!("version '{version}' is reserved and names no single version of {name}"),
            "mur pins set takes an exact version, not a tag",
        ));
    }
    if semver::Version::parse(version).is_err() {
        return Err(CliError::with_hint(
            E_IO_003,
            format!("'{version}' is not an exact version of {name}"),
            "an exact version has three numbers, for example 0.2.0; a range or a partial version \
             picks nothing",
        ));
    }
    Ok((name, version.to_string()))
}

/// `text` of a `murmur.yaml` with the `version:` of the artifact entry named `name` set to
/// `version`, every other byte as it was. Refused, naming why, for a layout it cannot edit in
/// place.
fn with_version_set(text: &str, name: &str, version: &str) -> Result<String, String> {
    let cannot = |why: &str| format!("cannot edit {MANIFEST_FILENAME} in place: {why}");
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let body = |line: &str| line.trim_end_matches(['\n', '\r']).to_string();
    let indent_of = |line: &str| line.len() - line.trim_start_matches(' ').len();

    let key_at = |line: &str, col: usize, key: &str| -> Option<usize> {
        let rest = line.get(col..)?;
        let after = rest.strip_prefix(key)?.strip_prefix(':')?;
        after
            .is_empty()
            .then_some(())
            .or_else(|| after.starts_with([' ', '\t', '\r', '\n']).then_some(()))?;
        Some(col + key.len() + 1)
    };
    let scalar = |line: &str, from: usize| -> String {
        let rest = line[from..].trim_start();
        let first = rest.chars().next();
        let token = match first {
            Some(quote @ ('"' | '\'')) => {
                rest[1..].find(quote).map_or(rest, |end| &rest[..end + 2])
            }
            _ => rest.split(" #").next().unwrap_or(rest).trim_end(),
        };
        token.trim_end().to_string()
    };
    let unquoted =
        |token: &str| -> String { token.trim_matches(|c| c == '"' || c == '\'').to_string() };

    let artifacts_at = lines
        .iter()
        .position(|line| line.starts_with("artifacts:"))
        .ok_or_else(|| cannot("no top-level `artifacts:` list"))?;
    if !body(lines[artifacts_at])["artifacts:".len()..]
        .trim_start()
        .is_empty()
        && !body(lines[artifacts_at])["artifacts:".len()..]
            .trim_start()
            .starts_with('#')
    {
        return Err(cannot("`artifacts:` is not written as a block list"));
    }
    let mut end = lines.len();
    for (i, line) in lines.iter().enumerate().skip(artifacts_at + 1) {
        let b = body(line);
        let blank = b.trim().is_empty() || b.trim_start().starts_with('#');
        if !blank && indent_of(&b) == 0 && !b.starts_with('-') {
            end = i;
            break;
        }
    }
    let dashes: Vec<usize> = (artifacts_at + 1..end)
        .filter(|&i| {
            let b = body(lines[i]);
            let t = b.trim_start();
            t == "-" || t.starts_with("- ")
        })
        .collect();
    let item_indent = dashes.first().map(|&i| indent_of(lines[i]));
    let items: Vec<usize> = dashes
        .into_iter()
        .filter(|&i| Some(indent_of(lines[i])) == item_indent)
        .collect();

    let mut found: Option<(usize, usize)> = None; // (line, byte offset of the value)
    for (n, &start) in items.iter().enumerate() {
        let stop = items.get(n + 1).copied().unwrap_or(end);
        let dash_line = body(lines[start]);
        let dash_indent = indent_of(&dash_line);
        let after_dash = &dash_line[dash_indent + 1..];
        let key_col = dash_indent + 1 + (after_dash.len() - after_dash.trim_start().len());
        if dash_line[key_col..].starts_with('{') {
            return Err(cannot("an artifact is written in flow style"));
        }
        let mut item_name = None;
        let mut item_version = None;
        for (i, raw) in lines.iter().enumerate().take(stop).skip(start) {
            let line = body(raw);
            if i != start && (line.trim().is_empty() || indent_of(&line) != key_col) {
                continue;
            }
            if let Some(from) = key_at(&line, key_col, "name") {
                item_name = Some(unquoted(&scalar(&line, from)));
            }
            if let Some(from) = key_at(&line, key_col, "version") {
                item_version = Some((i, from));
            }
        }
        if item_name.as_deref() == Some(name) {
            if found.is_some() {
                return Err(cannot(&format!("{name} is declared twice")));
            }
            found =
                Some(item_version.ok_or_else(|| {
                    cannot(&format!("the entry of {name} has no `version:` line"))
                })?);
        }
    }
    let (line_at, from) = found.ok_or_else(|| cannot(&format!("no entry named {name}")))?;
    let line = body(lines[line_at]);
    let token = scalar(&line, from);
    if token.is_empty() || token.starts_with(['|', '>', '&', '*', '!']) {
        return Err(cannot(&format!(
            "the version of {name} is not a plain value on its line"
        )));
    }
    let value_at = from + (line[from..].len() - line[from..].trim_start().len());
    let replacement = match token.chars().next() {
        Some(quote @ ('"' | '\'')) => format!("{quote}{version}{quote}"),
        _ => version.to_string(),
    };
    let mut out = String::with_capacity(text.len() + version.len());
    for (i, original) in lines.iter().enumerate() {
        if i == line_at {
            out.push_str(&original[..value_at]);
            out.push_str(&replacement);
            out.push_str(&original[value_at + token.len()..]);
        } else {
            out.push_str(original);
        }
    }
    Ok(out)
}

/// `path`'s sibling that holds a write until it is renamed over `path`.
fn temp_sibling(path: &Path) -> PathBuf {
    let file = path.file_name().and_then(|f| f.to_str()).unwrap_or("file");
    path.with_file_name(format!(".{file}.{TEMP_SUFFIX}"))
}

/// Replace `path` with `bytes`: written to a sibling, then renamed over it, with the mode `path`
/// had.
fn replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let temp = temp_sibling(path);
    let written = (|| {
        let mut file = fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if let Ok(meta) = fs::metadata(path) {
            fs::set_permissions(&temp, meta.permissions())?;
        }
        fs::rename(&temp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

fn write_error(path: &Path, error: &std::io::Error) -> CliError {
    CliError::new(
        E_IO_001,
        format!("cannot write {}: {error}", path.display()),
    )
}

/// Write `yaml` and `lock` when each differs from what the file holds, `murmur.yaml` first. When
/// the second write fails the first file is put back as it was.
fn write_both(
    yaml: Option<(&Path, &str, &str)>,
    lock: Option<(&Path, &str)>,
) -> Result<(), CliError> {
    if let Some((path, _, new)) = yaml {
        replace_file(path, new.as_bytes()).map_err(|error| write_error(path, &error))?;
    }
    if let Some((lock_path, new)) = lock {
        if let Err(error) = replace_file(lock_path, new.as_bytes()) {
            let mut failure = write_error(lock_path, &error);
            if let Some((path, old, _)) = yaml {
                failure.message = match replace_file(path, old.as_bytes()) {
                    Ok(()) => format!("{}; {} is as it was", failure.message, path.display()),
                    Err(restore) => format!(
                        "{}; and {} could not be put back: {restore}",
                        failure.message,
                        path.display()
                    ),
                };
            }
            return Err(failure);
        }
    }
    Ok(())
}

fn set_pin(reference: &str) -> Result<(), CliError> {
    let (name, version) = parse_set_ref(reference)?;
    let root = find_project_root()?;
    let manifest_path = resolve_manifest_path(&root);
    let manifest = load_runtime_manifest(&manifest_path)
        .map_err(|error| manifest_error_naming_installed(error, &root))?;
    let Some(declared) = manifest.artifacts.iter().find(|a| a.name == name) else {
        return Err(CliError::with_hint(
            E_IO_003,
            format!("{name} is not declared in {MANIFEST_FILENAME}"),
            "declare it under artifacts: first; `mur pins set` changes only the version of one that is",
        ));
    };
    if declared.source.is_some() {
        return Err(CliError::new(
            E_IO_003,
            format!("{name} is declared from a local source path, which pins no version"),
        ));
    }
    let lock_path = root.join(LOCK_FILENAME);
    let lock = match read_lockfile(&lock_path) {
        Ok(lock) => Some(lock),
        Err(LockfileError::NotFound(_)) => None,
        Err(error) => return Err(lockfile_error_to_cli(error)),
    };

    let mut wanted = declared.clone();
    wanted.version = version.clone();
    let store = LocalRegistry::new(root.join(".murmur").join("artifacts"));
    let (pinned, notes) = pin_exact(&wanted, &store, lock.as_ref())?;
    for line in notes {
        capsule_runtime::report_println!("{line}");
    }

    let old_yaml = fs::read_to_string(&manifest_path).map_err(|error| {
        CliError::new(
            E_IO_001,
            format!("cannot read {}: {error}", manifest_path.display()),
        )
    })?;
    let new_yaml = with_version_set(&old_yaml, &name, &version)
        .map_err(|message| CliError::new(E_IO_003, message))?;
    let edited = RuntimeManifest::from_yaml_str(&new_yaml).map_err(|error| {
        CliError::new(
            E_IO_003,
            format!("the edited {MANIFEST_FILENAME} would not load: {error}"),
        )
    })?;
    let others_kept = edited.artifacts.len() == manifest.artifacts.len()
        && edited
            .artifacts
            .iter()
            .zip(&manifest.artifacts)
            .all(|(new, old)| {
                new.name == old.name
                    && if new.name == name {
                        new.version == version
                    } else {
                        new.version == old.version
                    }
            });
    if !others_kept {
        return Err(CliError::new(
            E_IO_003,
            format!("cannot edit {MANIFEST_FILENAME} in place: the edit changed more than {name}"),
        ));
    }

    pinned.validate().map_err(lockfile_error_to_cli)?;
    let new_lock = serde_norway::to_string(&pinned).map_err(|error| {
        CliError::new(E_IO_003, format!("cannot write {LOCK_FILENAME}: {error}"))
    })?;
    let yaml_changes = new_yaml != old_yaml;
    let lock_changes = lock.as_ref() != Some(&pinned);
    if !yaml_changes && !lock_changes {
        capsule_runtime::report_println!("{name} is already set to {version}: nothing changed");
        return Ok(());
    }
    write_both(
        yaml_changes.then_some((
            manifest_path.as_path(),
            old_yaml.as_str(),
            new_yaml.as_str(),
        )),
        lock_changes.then_some((lock_path.as_path(), new_lock.as_str())),
    )?;
    capsule_runtime::report_println!(
        "Set {name} to {version} in {MANIFEST_FILENAME} and {LOCK_FILENAME}"
    );
    Ok(())
}

/// `mur pins set <scope>/<name>@<version>`: the exit code, 0 when set, 2 for any refusal.
pub(crate) fn run_pins_set(reference: &str) -> i32 {
    match set_pin(reference) {
        Ok(()) => EXIT_OK,
        Err(error) => {
            capsule_runtime::report_eprintln!("{error}");
            EXIT_REFUSED
        }
    }
}

// ─── mur pins apply ──────────────────────────────────────────────────────────

/// One version of an artifact some place holds, and whether it fits this mur.
struct Candidate {
    version: String,
    fit: VersionFit,
}

/// The reason a version that does not fit gives, as `mur pins` words it.
fn unfit_reason(fit: &VersionFit) -> String {
    match fit {
        VersionFit::Fits => "fits".to_string(),
        VersionFit::NeedsLaterMur { required, running } => {
            format!("requires mur {required}, this mur is {running}")
        }
        VersionFit::Unserved(unserved) => unserved
            .iter()
            .map(unserved_reason)
            .collect::<Vec<_>>()
            .join("; "),
    }
}

/// Every version of `name` the project store or the global store holds, with its fit.
fn stored_candidates(
    name: &ArtifactName,
    stores: [&LocalRegistry; 2],
) -> Result<Vec<Candidate>, CliError> {
    let mut found: Vec<Candidate> = Vec::new();
    for store in stores {
        for meta in store.list_index().map_err(CliError::from)? {
            if meta.name != *name || found.iter().any(|seen| seen.version == meta.version) {
                continue;
            }
            match store.resolve(name, &meta.version) {
                Ok(resolved) => {
                    let subject = FitSubject::stored(&resolved.meta, Some(&resolved.bytes));
                    found.push(Candidate {
                        version: meta.version,
                        fit: version_fit(&subject, served_wit_level()),
                    });
                }
                Err(RegistryError::NotFound { .. }) => {}
                Err(error) => return Err(CliError::from(error)),
            }
        }
    }
    Ok(found)
}

/// The index of `name`'s scope source, as the entry it lists for `name`: `None` for a `local/`
/// artifact, which has no source, and for a name the index does not list.
fn indexed_entry(
    name: &ArtifactName,
    sources: &Sources,
) -> Result<Option<murmur_artifact::IndexedArtifact>, CliError> {
    if name.is_local() {
        return Ok(None);
    }
    let source = sources.source_for(name, None)?;
    let target = name.to_string();
    let unanswered = |error: SourceError| {
        install_resolve_error(Box::new(match error {
            SourceError::NotFound(_) => ResolveError::RepositoryMissing {
                source: source.label().to_string(),
                target: target.clone(),
            },
            SourceError::NoIndex { release } => ResolveError::NoIndex {
                source: source.label().to_string(),
                repo: source.repo().to_string(),
                target: target.clone(),
                release,
            },
            SourceError::BadIndex { release, error } => ResolveError::BadIndex {
                source: source.label().to_string(),
                repo: source.repo().to_string(),
                target: target.clone(),
                release,
                error,
            },
            error => ResolveError::Unanswered {
                source: source.label().to_string(),
                target: target.clone(),
                error,
            },
        }))
    };
    let published = source.index().map_err(unanswered)?;
    if let Some(claimed) = published.index.foreign_scope(source.scope()) {
        return Err(install_resolve_error(Box::new(
            ResolveError::ScopeClaimed {
                source: source.label().to_string(),
                target,
                claimed: claimed.to_string(),
                scope: source.scope().to_string(),
            },
        )));
    }
    Ok(published
        .index
        .artifact(source.scope(), name.name())
        .cloned())
}

/// What `mur pins apply` does with one artifact.
enum Move {
    /// Pin `to`; `murmur.yaml` changes too when `yaml` is set.
    To { to: String, yaml: bool },
    /// No version fits: the pin stays, for this reason.
    Left(String),
}

/// Where `artifact` goes: the declared version when `prefer_declared` and it fits, otherwise the
/// newest version that fits among the stores and the scope's index.
fn plan_move(
    name: &ArtifactName,
    declared: &str,
    prefer_declared: bool,
    stores: [&LocalRegistry; 2],
    sources: &Sources,
) -> Result<Move, CliError> {
    let mut candidates = stored_candidates(name, stores)?;
    let mut entry = None;
    let mut entry_read = false;
    if prefer_declared {
        match candidates.iter().find(|held| held.version == declared) {
            Some(held) if held.fit == VersionFit::Fits => {
                return Ok(Move::To {
                    to: declared.to_string(),
                    yaml: false,
                })
            }
            Some(_) => {}
            None => {
                entry = indexed_entry(name, sources)?;
                entry_read = true;
                let listed = entry
                    .as_ref()
                    .and_then(|artifact| select_version(artifact, declared));
                if listed.is_some_and(|version| index_fit(version) == VersionFit::Fits) {
                    return Ok(Move::To {
                        to: declared.to_string(),
                        yaml: false,
                    });
                }
            }
        }
    }
    if !entry_read {
        entry = indexed_entry(name, sources)?;
    }
    if let Some(artifact) = &entry {
        for version in [newest_fitting(artifact), artifact.versions.first()]
            .into_iter()
            .flatten()
        {
            candidates.push(Candidate {
                version: version.version.clone(),
                fit: index_fit(version),
            });
        }
    }
    let newest = |fitting: bool| {
        candidates
            .iter()
            .filter(|candidate| !fitting || candidate.fit == VersionFit::Fits)
            .max_by(|a, b| compare_versions(&a.version, &b.version))
    };
    if let Some(best) = newest(true) {
        return Ok(Move::To {
            to: best.version.clone(),
            yaml: best.version != declared,
        });
    }
    Ok(Move::Left(match newest(false) {
        Some(newest) => format!(
            "no version fits; the newest, {}, {}",
            newest.version,
            unfit_reason(&newest.fit)
        ),
        None => "no version of it is in the project store, the global store or the source's index"
            .to_string(),
    }))
}

fn apply_pins() -> Result<i32, CliError> {
    let root = find_project_root()?;
    let manifest_path = resolve_manifest_path(&root);
    let (manifest, lock) =
        read_project(&root).map_err(|message| CliError::new(E_IO_001, message))?;
    let store = LocalRegistry::new(root.join(".murmur").join("artifacts"));
    let global_store = LocalRegistry::from_default_home().map_err(CliError::from)?;
    let sources = Sources::load()?;

    let mut moves: Vec<(&murmur_artifact::RuntimeArtifact, Option<String>, Move)> = Vec::new();
    for artifact in &manifest.artifacts {
        let row = judge(&artifact.name, &artifact.version, lock.as_ref(), &store);
        if !matches!(
            row.status,
            Status::DoesNotFit | Status::LockDiffers | Status::NotPinned
        ) {
            continue;
        }
        let name = artifact_name_arg(&artifact.name)?;
        let planned = if artifact.source.is_some() {
            Move::Left("it is declared from a local source path, which pins no version".to_string())
        } else {
            plan_move(
                &name,
                &artifact.version,
                row.status != Status::DoesNotFit,
                [&store, &global_store],
                &sources,
            )?
        };
        moves.push((artifact, row.pinned_version, planned));
    }

    let old_yaml = fs::read_to_string(&manifest_path).map_err(|error| {
        CliError::new(
            E_IO_001,
            format!("cannot read {}: {error}", manifest_path.display()),
        )
    })?;
    let mut new_yaml = old_yaml.clone();
    let mut pinned = lock.clone();
    let mut lines = Vec::new();
    let mut left = Vec::new();
    let mut wanted_versions: Vec<(&str, &str)> = Vec::new();
    for (artifact, was, planned) in &moves {
        match planned {
            Move::Left(reason) => left.push(format!(
                "{} {} left as it is: {reason}",
                artifact.name, artifact.version
            )),
            Move::To { to, yaml } => {
                let mut wanted = (*artifact).clone();
                wanted.version.clone_from(to);
                let (next, notes) = pin_exact(&wanted, &store, pinned.as_ref())?;
                lines.extend(notes);
                pinned = Some(next);
                if *yaml {
                    new_yaml = with_version_set(&new_yaml, &artifact.name, to)
                        .map_err(|message| CliError::new(E_IO_003, message))?;
                    wanted_versions.push((&artifact.name, to));
                }
                lines.push(format!(
                    "{} {} -> {to}",
                    artifact.name,
                    was.as_deref().unwrap_or("not pinned")
                ));
            }
        }
    }

    if new_yaml != old_yaml {
        let edited = RuntimeManifest::from_yaml_str(&new_yaml).map_err(|error| {
            CliError::new(
                E_IO_003,
                format!("the edited {MANIFEST_FILENAME} would not load: {error}"),
            )
        })?;
        let kept = edited.artifacts.len() == manifest.artifacts.len()
            && edited
                .artifacts
                .iter()
                .zip(&manifest.artifacts)
                .all(|(new, old)| {
                    new.name == old.name
                        && match wanted_versions.iter().find(|(name, _)| *name == new.name) {
                            Some((_, version)) => new.version == *version,
                            None => new.version == old.version,
                        }
                });
        if !kept {
            return Err(CliError::new(
                E_IO_003,
                format!(
                    "cannot edit {MANIFEST_FILENAME} in place: the edit changed more than the \
                     versions to move"
                ),
            ));
        }
    }
    let lock_path = root.join(LOCK_FILENAME);
    let new_lock = match &pinned {
        Some(pinned) if pinned.artifacts.is_empty() && lock.is_none() => None,
        Some(pinned) => {
            pinned.validate().map_err(lockfile_error_to_cli)?;
            Some(serde_norway::to_string(pinned).map_err(|error| {
                CliError::new(E_IO_003, format!("cannot write {LOCK_FILENAME}: {error}"))
            })?)
        }
        None => None,
    };
    let lock_changes = pinned != lock && new_lock.is_some();
    let yaml_changes = new_yaml != old_yaml;
    if yaml_changes || lock_changes {
        write_both(
            yaml_changes.then_some((
                manifest_path.as_path(),
                old_yaml.as_str(),
                new_yaml.as_str(),
            )),
            new_lock
                .as_deref()
                .filter(|_| lock_changes)
                .map(|text| (lock_path.as_path(), text)),
        )?;
    }

    for line in lines.iter().chain(&left) {
        capsule_runtime::report_println!("{line}");
    }
    if moves.is_empty() {
        capsule_runtime::report_println!("no pin needs a change");
    }
    Ok(if left.is_empty() {
        EXIT_OK
    } else {
        EXIT_CHANGES
    })
}

/// `mur pins apply`: the exit code, 0 when every pin that needed a change was changed, 1 when
/// some pin has no version that fits (the rest are changed), 2 when nothing could be written.
pub(crate) fn run_pins_apply() -> i32 {
    match apply_pins() {
        Ok(code) => code,
        Err(error) => {
            capsule_runtime::report_eprintln!("{error}");
            EXIT_REFUSED
        }
    }
}
