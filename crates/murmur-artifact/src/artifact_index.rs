//! The artifact index: every version a source serves of every artifact, each with the release
//! that holds its payload, the payload's SHA-256, and the `murmur:` interfaces its component
//! exports and imports. A source publishes one beside its release assets as
//! [`ARTIFACT_INDEX_FILE_NAME`]; MAP, the Murmur Artifact Proxy, publishes one at
//! [`MAP_FACTS_URL`] that lists every source it found.
//!
//! The format is MAP's facts schema [`ARTIFACT_INDEX_SCHEMA`]: one entry per artifact, its newest
//! version's fields inline and every older version under `previous_versions`. MAP adds fields only
//! its crawl knows, such as the owner id and whether the release is attested; the reader ignores
//! every key it does not define, so one reader serves both files.
//!
//! [`index_directory`] derives a source's index from the `.mur.zip` files themselves; only the
//! scope and the release tag say where the files live. [`ArtifactIndex::from_json`] is the one
//! reader, and [`ArtifactIndex::to_json`] the one writer: its output is a pure function of the
//! index value, so indexing the same files twice gives the same bytes.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;

use semver::Version;
use serde::Serialize;
use serde_json::{Map, Value};
use thiserror::Error;

use crate::{
    artifact::ArtifactError, artifact_name_format_error, is_reserved_version,
    load_manifest_from_artifact_bytes, read_component_contracts, sha256_hex, version_fit,
    AuthRequirement, FitSubject, Requires, RuntimeType, VersionFit, WitLevel, LOCAL_SCOPE,
};

/// The `schema` [`ArtifactIndex::from_json`] reads and [`ArtifactIndex::to_json`] writes.
pub const ARTIFACT_INDEX_SCHEMA: u64 = 1;

/// The file name a source publishes its index under, and `mur index`'s default output.
pub const ARTIFACT_INDEX_FILE_NAME: &str = "artifacts-index.json";

/// Where MAP publishes the index of every source it lists.
pub const MAP_FACTS_URL: &str = "https://map.murmur.nexus/facts.json";

/// The extension every payload file carries.
pub const ARTIFACT_FILE_SUFFIX: &str = ".mur.zip";

/// The namespace of the interfaces an index records. `wasi:` imports link against any
/// semver-compatible version the host provides, so they never decide whether a version fits.
pub const MURMUR_INTERFACE_PREFIX: &str = "murmur:";

/// An index: [`Self::artifacts`] unique by scope and name. A source's own index holds one scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactIndex {
    pub artifacts: Vec<IndexedArtifact>,
}

/// One artifact. The artifact-level fields describe its newest version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedArtifact {
    pub scope: String,
    /// The bare name, as packed in `murmur.yaml`.
    pub name: String,
    /// The packed `runtime:` role (`tool`, `hook`, `driver`, `skill`, …).
    pub kind: String,
    /// The first sentence of the packed `description:`; empty when it has none. Plain text
    /// written by the artifact's author.
    pub description: String,
    pub tags: Vec<String>,
    /// The entry's `auth.requirement`; `None` when the entry declares none or the value is not
    /// one of the three words. Only an index such as MAP's carries it: [`index_directory`] sets
    /// `None` and [`ArtifactIndex::to_json`] never writes it.
    pub auth: Option<AuthRequirement>,
    /// Newest first by semver precedence; never empty. The first is written inline in the
    /// artifact's entry, the rest under `previous_versions`.
    pub versions: Vec<IndexedVersion>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedVersion {
    pub version: String,
    /// The release tag whose assets hold the payload, [`asset_file_name`] of the name and version.
    pub release: String,
    /// [`sha256_hex`] of the payload's bytes.
    pub sha256: String,
    /// The `murmur:` interfaces the version's component exports, sorted and unique.
    pub exports: Vec<String>,
    /// The `murmur:` interfaces the version's component imports, sorted and unique.
    pub imports: Vec<String>,
    /// The packed manifest's `requires:`; written only when it declares a key.
    pub requires: Requires,
}

/// Why a JSON document is not an index this reader accepts.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ArtifactIndexError {
    #[error("is not valid JSON: {0}")]
    Malformed(String),
    /// The document carries `schema_version`, the key of the formats before this one.
    #[error("is a schema_version {0} index, and this mur reads only the schema 1 index")]
    Superseded(String),
    #[error("has schema {0}, and this mur reads only schema 1")]
    UnsupportedSchema(String),
    /// `at` locates the offending value, e.g. `artifacts[2].previous_versions[0].sha256`.
    #[error("is not a valid schema 1 index: {at} {reason}")]
    Invalid { at: String, reason: String },
}

/// Why [`index_directory`] or [`merge_indexes`] wrote no index.
#[derive(Debug, Error)]
pub enum IndexBuildError {
    #[error("cannot read the directory {dir}: {source}")]
    ReadDir {
        dir: String,
        #[source]
        source: io::Error,
    },
    #[error("{dir} holds no {ARTIFACT_FILE_SUFFIX} file to index")]
    NoArtifacts { dir: String },
    #[error("{file} cannot be indexed: {reason}")]
    File { file: String, reason: String },
    #[error("'{scope}' is not a usable index scope: it {reason}")]
    InvalidScope { scope: String, reason: String },
    #[error("'{release}' is not a usable release tag: it {reason}")]
    InvalidRelease {
        release: String,
        reason: &'static str,
    },
    #[error("the index being merged lists scope '{previous}', and these files are indexed for scope '{scope}'")]
    ScopeMismatch { previous: String, scope: String },
}

/// What [`merge_indexes`] did with the earlier index's versions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MergeReport {
    /// Versions only the earlier index holds, carried over verbatim.
    pub kept: usize,
    /// Versions both hold whose payload digests differ, written from the new files.
    pub replaced: usize,
}

impl ArtifactIndex {
    /// Read an index, checking `schema` before anything else, then every constraint of the
    /// format: part-rule scopes and names, artifacts unique by scope and name, versions that parse
    /// as semver newest first, release tags, and 64-character lowercase digests. An entry's
    /// `auth.requirement` is read and never refused: any other shape reads as undeclared. Keys the
    /// format does not define are ignored.
    pub fn from_json(text: &str) -> Result<Self, ArtifactIndexError> {
        let value: Value = serde_json::from_str(text)
            .map_err(|error| ArtifactIndexError::Malformed(error.to_string()))?;
        let root = value
            .as_object()
            .ok_or_else(|| invalid("the document", "is not a JSON object"))?;
        if let Some(old) = root.get("schema_version") {
            let shown = match old {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            return Err(ArtifactIndexError::Superseded(shown));
        }
        match root.get("schema") {
            Some(Value::Number(n)) if n.as_u64() == Some(ARTIFACT_INDEX_SCHEMA) => {}
            Some(other) => return Err(ArtifactIndexError::UnsupportedSchema(other.to_string())),
            None => return Err(invalid("schema", "is missing")),
        }
        read_index(root)
    }

    /// The index as `serde_json` pretty JSON with one trailing newline.
    #[must_use]
    pub fn to_json(&self) -> String {
        let wire = WireIndex {
            schema: ARTIFACT_INDEX_SCHEMA,
            artifacts: self.artifacts.iter().map(WireArtifact::of).collect(),
        };
        let mut text = serde_json::to_string_pretty(&wire)
            .unwrap_or_else(|error| unreachable!("an index always serializes: {error}"));
        text.push('\n');
        text
    }

    /// The number of versions across every artifact.
    #[must_use]
    pub fn version_count(&self) -> usize {
        self.artifacts.iter().map(|a| a.versions.len()).sum()
    }

    /// The artifact listed as `scope`/`name`.
    #[must_use]
    pub fn artifact(&self, scope: &str, name: &str) -> Option<&IndexedArtifact> {
        self.artifacts
            .iter()
            .find(|artifact| artifact.scope == scope && artifact.name == name)
    }

    /// The first scope the index lists other than `scope`, if any. A source's own index lists
    /// only the scope the source serves.
    #[must_use]
    pub fn foreign_scope(&self, scope: &str) -> Option<&str> {
        self.artifacts
            .iter()
            .map(|artifact| artifact.scope.as_str())
            .find(|listed| *listed != scope)
    }
}

impl IndexedArtifact {
    /// `<scope>/<name>`, the name `mur install` takes.
    #[must_use]
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.scope, self.name)
    }

    /// The newest version [`version_fit`] accepts for `level`.
    #[must_use]
    pub fn newest_fitting(&self, level: &WitLevel) -> Option<&IndexedVersion> {
        self.versions
            .iter()
            .find(|version| version_fit(&FitSubject::indexed(version), level) == VersionFit::Fits)
    }

    /// The release asset holding `version`'s payload: [`asset_file_name`] of this artifact's name
    /// and the version.
    #[must_use]
    pub fn asset_file(&self, version: &IndexedVersion) -> String {
        asset_file_name(&self.name, &version.version)
    }
}

/// The written shape of an index.
#[derive(Serialize)]
struct WireIndex<'a> {
    schema: u64,
    artifacts: Vec<WireArtifact<'a>>,
}

/// One artifact as written: the newest version's fields inline.
#[derive(Serialize)]
struct WireArtifact<'a> {
    scope: &'a str,
    name: &'a str,
    kind: &'a str,
    description: &'a str,
    tags: &'a [String],
    #[serde(flatten)]
    newest: WireVersion<'a>,
    previous_versions: Vec<WireVersion<'a>>,
}

#[derive(Serialize)]
struct WireVersion<'a> {
    version: &'a str,
    release: &'a str,
    sha256: &'a str,
    exports: &'a [String],
    imports: &'a [String],
    #[serde(skip_serializing_if = "Requires::is_empty")]
    requires: &'a Requires,
}

impl<'a> WireArtifact<'a> {
    fn of(artifact: &'a IndexedArtifact) -> Self {
        let (newest, previous) = artifact
            .versions
            .split_first()
            .unwrap_or_else(|| unreachable!("an indexed artifact always has a version"));
        Self {
            scope: &artifact.scope,
            name: &artifact.name,
            kind: &artifact.kind,
            description: &artifact.description,
            tags: &artifact.tags,
            newest: WireVersion::of(newest),
            previous_versions: previous.iter().map(WireVersion::of).collect(),
        }
    }
}

impl<'a> WireVersion<'a> {
    fn of(version: &'a IndexedVersion) -> Self {
        Self {
            version: &version.version,
            release: &version.release,
            sha256: &version.sha256,
            exports: &version.exports,
            imports: &version.imports,
            requires: &version.requires,
        }
    }
}

/// The `murmur:` names among `names`, sorted and deduplicated.
#[must_use]
pub fn murmur_interfaces(names: &[String]) -> Vec<String> {
    let mut matching: Vec<String> = names
        .iter()
        .filter(|name| name.starts_with(MURMUR_INTERFACE_PREFIX))
        .cloned()
        .collect();
    matching.sort();
    matching.dedup();
    matching
}

/// Why `scope` cannot head an index, if it cannot: it must pass the part rule and must not be
/// [`LOCAL_SCOPE`], which no source serves.
#[must_use]
pub fn index_scope_error(scope: &str) -> Option<String> {
    if let Some(reason) = artifact_name_format_error(scope) {
        return Some(reason);
    }
    (scope == LOCAL_SCOPE).then(|| {
        format!("is '{LOCAL_SCOPE}', which names artifacts installed from a .mur.zip file")
    })
}

/// Why `tag` cannot be recorded as a version's `release`, if it cannot.
#[must_use]
pub fn release_tag_error(tag: &str) -> Option<&'static str> {
    if tag.is_empty() {
        Some("is empty")
    } else if tag.chars().any(|c| c.is_whitespace() || c.is_control()) {
        Some("contains whitespace or a control character")
    } else {
        None
    }
}

/// The file name of one payload, as a release asset and in a store's version directory:
/// `<name>-<version>.mur.zip`, `name` the bare part.
#[must_use]
pub fn asset_file_name(name: &str, version: &str) -> String {
    format!("{}{ARTIFACT_FILE_SUFFIX}", payload_stem(name, version))
}

/// The file name of the sha256 a store keeps beside the payload [`asset_file_name`] names:
/// `<name>-<version>.sha256`.
#[must_use]
pub fn sha256_file_name(name: &str, version: &str) -> String {
    format!("{}.sha256", payload_stem(name, version))
}

/// The suffix a release asset's attestation adds to the asset's file name, and that a store's
/// attestation sidecar adds to the payload stem: `<file>.sigstore.json`.
pub const ATTESTATION_FILE_SUFFIX: &str = ".sigstore.json";

/// The file name of the attestation a store keeps beside the payload [`asset_file_name`] names:
/// `<name>-<version>.sigstore.json`, the Sigstore bundle the payload was installed with.
#[must_use]
pub fn attestation_file_name(name: &str, version: &str) -> String {
    format!("{}{ATTESTATION_FILE_SUFFIX}", payload_stem(name, version))
}

/// The file name of the metadata sidecar a store keeps beside the payload [`asset_file_name`]
/// names: `<name>-<version>.meta.json`.
#[must_use]
pub fn metadata_file_name(name: &str, version: &str) -> String {
    format!("{}.meta.json", payload_stem(name, version))
}

/// `<name>-<version>`, the part of a payload's file name before its extension.
pub(crate) fn payload_stem(name: &str, version: &str) -> String {
    format!("{name}-{version}")
}

/// The first sentence of a manifest `description:`: its first non-empty line, trimmed, cut after
/// the first `.`, `!` or `?` that ends the line or is followed by whitespace. `None` when no line
/// has text.
#[must_use]
pub fn description_summary(description: &str) -> Option<String> {
    let line = description
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let mut chars = line.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if matches!(c, '.' | '!' | '?') && chars.peek().is_none_or(|(_, next)| next.is_whitespace())
        {
            return Some(line[..at + c.len_utf8()].to_string());
        }
    }
    Some(line.to_string())
}

/// The search tags for an artifact: the role tags of its `runtime`, then each `-`-separated word
/// of its bare name except `murmur`, skipping words already present.
#[must_use]
pub fn derived_tags(runtime: &str, name: &str) -> Vec<String> {
    let mut tags: Vec<String> = match runtime {
        "driver" => vec!["driver".into(), "inference".into()],
        other => vec![other.to_string()],
    };
    for word in name.split('-') {
        if word.is_empty() || word == "murmur" || tags.iter().any(|tag| tag == word) {
            continue;
        }
        tags.push(word.to_string());
    }
    tags
}

/// One `.mur.zip` file read for indexing.
struct ScannedFile {
    name: String,
    version: String,
    kind: String,
    sha256: String,
    exports: Vec<String>,
    imports: Vec<String>,
    description: Option<String>,
    requires: Requires,
}

/// Index every `.mur.zip` regular file directly inside `dir` under `scope`, recording `release`
/// on every version. Every other entry is ignored.
///
/// Each version is one file, `<name>-<version>.mur.zip`. Refuses the whole directory when any one
/// file cannot be indexed (unreadable, no packed `murmur.yaml`, a name or version the registry
/// would refuse, a file name that is not `<name>-<version>.mur.zip` for its packed name and
/// version), or when `dir` holds no such file. The result depends only on the files' names and
/// bytes, never on directory order or file times.
pub fn index_directory(
    dir: &Path,
    scope: &str,
    release: &str,
) -> Result<ArtifactIndex, IndexBuildError> {
    if let Some(reason) = index_scope_error(scope) {
        return Err(IndexBuildError::InvalidScope {
            scope: scope.to_string(),
            reason,
        });
    }
    if let Some(reason) = release_tag_error(release) {
        return Err(IndexBuildError::InvalidRelease {
            release: release.to_string(),
            reason,
        });
    }

    let read_dir_error = |source| IndexBuildError::ReadDir {
        dir: dir.display().to_string(),
        source,
    };
    let mut file_names = Vec::new();
    for entry in fs::read_dir(dir).map_err(read_dir_error)? {
        let entry = entry.map_err(read_dir_error)?;
        let Some(file_name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if file_name.ends_with(ARTIFACT_FILE_SUFFIX)
            && fs::metadata(entry.path()).is_ok_and(|meta| meta.is_file())
        {
            file_names.push(file_name);
        }
    }
    if file_names.is_empty() {
        return Err(IndexBuildError::NoArtifacts {
            dir: dir.display().to_string(),
        });
    }
    file_names.sort();

    // name → version → the one file of that version. A file name is `<name>-<version>.mur.zip`
    // for the name and version it packs, so no two files share a version.
    let mut grouped: BTreeMap<String, BTreeMap<String, ScannedFile>> = BTreeMap::new();
    for file_name in file_names {
        let scanned = scan_file(dir, file_name)?;
        grouped
            .entry(scanned.name.clone())
            .or_default()
            .insert(scanned.version.clone(), scanned);
    }

    let artifacts = grouped
        .into_iter()
        .map(|(name, versions)| {
            let mut versions: Vec<(String, ScannedFile)> = versions.into_iter().collect();
            versions.sort_by(|(a, _), (b, _)| compare_versions(b, a));
            let newest = &versions[0].1;
            let kind = newest.kind.clone();
            let description = newest
                .description
                .as_deref()
                .and_then(description_summary)
                .unwrap_or_default();
            let tags = derived_tags(&kind, &name);
            let versions = versions
                .into_iter()
                .map(|(version, file)| IndexedVersion {
                    version,
                    release: release.to_string(),
                    sha256: file.sha256,
                    exports: file.exports,
                    imports: file.imports,
                    requires: file.requires,
                })
                .collect();
            IndexedArtifact {
                scope: scope.to_string(),
                name,
                kind,
                description,
                tags,
                auth: None,
                versions,
            }
        })
        .collect();

    Ok(ArtifactIndex { artifacts })
}

fn scan_file(dir: &Path, file: String) -> Result<ScannedFile, IndexBuildError> {
    let path = dir.join(&file).display().to_string();
    let refuse = |reason: String| IndexBuildError::File {
        file: path.clone(),
        reason,
    };

    let bytes = fs::read(dir.join(&file)).map_err(|e| refuse(format!("it cannot be read: {e}")))?;
    let manifest = load_manifest_from_artifact_bytes(&bytes).map_err(|error| {
        refuse(match error {
            ArtifactError::Zip { source, .. } => format!("it is not a zip archive ({source})"),
            ArtifactError::MissingManifest => "it holds no packed murmur.yaml".to_string(),
            ArtifactError::Manifest(error) => format!("its packed murmur.yaml is invalid: {error}"),
            other => format!("its packed murmur.yaml cannot be read: {other}"),
        })
    })?;

    let name = manifest.name.clone();
    if let Some(reason) = artifact_name_format_error(&name) {
        return Err(refuse(format!("its packed name '{name}' {reason}")));
    }
    let version = manifest.version.clone();
    if is_reserved_version(&version) {
        return Err(refuse(format!(
            "its packed version '{version}' is reserved and names no single release"
        )));
    }
    if let Err(error) = Version::parse(&version) {
        return Err(refuse(format!(
            "its packed version '{version}' is not a semantic version ({error})"
        )));
    }

    let expected = asset_file_name(&name, &version);
    if file != expected {
        return Err(refuse(format!(
            "its file name does not match its packed name '{name}' and version '{version}': \
             expected {expected}"
        )));
    }

    if manifest.runtime == crate::preset::PRESET_RUNTIME {
        crate::preset::check_preset_entries(&bytes)
            .map_err(|error| refuse(format!("it is a preset that cannot be indexed: {error}")))?;
    }

    if manifest.runtime == crate::roster_summary::ROSTER_RUNTIME {
        crate::roster_summary::verify_roster_archive(&bytes)
            .map_err(|error| refuse(format!("{error}; rebuild it with `mur build`")))?;
    }

    // Only a wasm payload carries a component; a static one declares no interface.
    let contracts = match manifest.registry_runtime() {
        RuntimeType::Wasm => read_component_contracts(&bytes).map_err(|error| {
            refuse(format!(
                "its wasm payload cannot be read as a component: {error}"
            ))
        })?,
        RuntimeType::Static => Default::default(),
    };

    Ok(ScannedFile {
        sha256: sha256_hex(&bytes),
        name,
        version,
        kind: manifest.runtime,
        exports: murmur_interfaces(&contracts.exports),
        imports: murmur_interfaces(&contracts.imports),
        description: manifest.description,
        requires: manifest.requires,
    })
}

/// Merge `fresh`, indexed from a release's files, over `previous`, an earlier index, both of
/// `scope`.
///
/// Every version `fresh` holds is taken from it; one `previous` also holds with another digest is
/// counted as replaced. Every other version is kept verbatim. An artifact's own fields come from
/// whichever index holds its newest version, `fresh` on a tie.
pub fn merge_indexes(
    scope: &str,
    fresh: ArtifactIndex,
    previous: ArtifactIndex,
) -> Result<(ArtifactIndex, MergeReport), IndexBuildError> {
    for index in [&fresh, &previous] {
        if let Some(listed) = index.foreign_scope(scope) {
            return Err(IndexBuildError::ScopeMismatch {
                previous: listed.to_string(),
                scope: scope.to_string(),
            });
        }
    }

    let mut report = MergeReport::default();
    let mut merged: BTreeMap<String, IndexedArtifact> = BTreeMap::new();
    let mut earlier: BTreeMap<String, IndexedArtifact> = previous
        .artifacts
        .into_iter()
        .map(|artifact| (artifact.name.clone(), artifact))
        .collect();

    for mut artifact in fresh.artifacts {
        let Some(old) = earlier.remove(&artifact.name) else {
            merged.insert(artifact.name.clone(), artifact);
            continue;
        };
        let old_is_newer =
            compare_versions(&old.versions[0].version, &artifact.versions[0].version)
                == Ordering::Greater;
        for old_version in &old.versions {
            match artifact
                .versions
                .iter()
                .find(|version| version.version == old_version.version)
            {
                Some(version) if version.sha256 == old_version.sha256 => {}
                Some(_) => report.replaced += 1,
                None => {
                    report.kept += 1;
                    artifact.versions.push(old_version.clone());
                }
            }
        }
        artifact
            .versions
            .sort_by(|a, b| compare_versions(&b.version, &a.version));
        if old_is_newer {
            artifact.kind = old.kind;
            artifact.description = old.description;
            artifact.tags = old.tags;
            artifact.auth = old.auth;
        }
        merged.insert(artifact.name.clone(), artifact);
    }
    for (name, artifact) in earlier {
        report.kept += artifact.versions.len();
        merged.insert(name, artifact);
    }

    Ok((
        ArtifactIndex {
            artifacts: merged.into_values().collect(),
        },
        report,
    ))
}

/// Semver precedence, then build metadata, so two distinct versions never compare equal. A
/// string that is not semver sorts below every one that is, and two such strings compare as
/// text: a store files any version string that is not reserved.
#[must_use]
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    Version::parse(a)
        .ok()
        .cmp(&Version::parse(b).ok())
        .then_with(|| a.cmp(b))
}

// ── Reading ───────────────────────────────────────────────────────────────────

fn invalid(at: impl Into<String>, reason: impl Into<String>) -> ArtifactIndexError {
    ArtifactIndexError::Invalid {
        at: at.into(),
        reason: reason.into(),
    }
}

fn child(at: &str, key: &str) -> String {
    if at.is_empty() {
        key.to_string()
    } else {
        format!("{at}.{key}")
    }
}

fn object<'a>(value: &'a Value, at: &str) -> Result<&'a Map<String, Value>, ArtifactIndexError> {
    value
        .as_object()
        .ok_or_else(|| invalid(at, "is not a JSON object"))
}

fn required<'a>(
    obj: &'a Map<String, Value>,
    at: &str,
    key: &str,
) -> Result<&'a Value, ArtifactIndexError> {
    obj.get(key)
        .ok_or_else(|| invalid(child(at, key), "is missing"))
}

fn string(value: &Value, at: &str) -> Result<String, ArtifactIndexError> {
    value
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| invalid(at, "is not a string"))
}

fn required_string(
    obj: &Map<String, Value>,
    at: &str,
    key: &str,
) -> Result<String, ArtifactIndexError> {
    string(required(obj, at, key)?, &child(at, key))
}

fn required_array<'a>(
    obj: &'a Map<String, Value>,
    at: &str,
    key: &str,
) -> Result<&'a Vec<Value>, ArtifactIndexError> {
    required(obj, at, key)?
        .as_array()
        .ok_or_else(|| invalid(child(at, key), "is not an array"))
}

fn string_array(
    obj: &Map<String, Value>,
    at: &str,
    key: &str,
) -> Result<Vec<String>, ArtifactIndexError> {
    let at = child(at, key);
    let items = obj
        .get(key)
        .ok_or_else(|| invalid(&at, "is missing"))?
        .as_array()
        .ok_or_else(|| invalid(&at, "is not an array"))?;
    items
        .iter()
        .enumerate()
        .map(|(i, item)| string(item, &format!("{at}[{i}]")))
        .collect()
}

fn read_index(root: &Map<String, Value>) -> Result<ArtifactIndex, ArtifactIndexError> {
    let mut artifacts: Vec<IndexedArtifact> = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    for (i, value) in required_array(root, "", "artifacts")?.iter().enumerate() {
        let at = format!("artifacts[{i}]");
        let artifact = read_artifact(value, &at)?;
        if !seen.insert((artifact.scope.clone(), artifact.name.clone())) {
            return Err(invalid(
                child(&at, "name"),
                format!(
                    "repeats '{}'; an index lists each artifact once",
                    artifact.full_name()
                ),
            ));
        }
        artifacts.push(artifact);
    }
    Ok(ArtifactIndex { artifacts })
}

fn read_artifact(value: &Value, at: &str) -> Result<IndexedArtifact, ArtifactIndexError> {
    let obj = object(value, at)?;
    let scope = required_string(obj, at, "scope")?;
    if let Some(reason) = index_scope_error(&scope) {
        return Err(invalid(child(at, "scope"), format!("'{scope}' {reason}")));
    }
    let name = required_string(obj, at, "name")?;
    if let Some(reason) = artifact_name_format_error(&name) {
        return Err(invalid(child(at, "name"), format!("'{name}' {reason}")));
    }
    let kind = required_string(obj, at, "kind")?;
    if kind.is_empty() {
        return Err(invalid(child(at, "kind"), "is empty"));
    }
    let description = required_string(obj, at, "description")?;
    let tags = string_array(obj, at, "tags")?;
    for (i, tag) in tags.iter().enumerate() {
        if tags[..i].contains(tag) {
            return Err(invalid(
                format!("{at}.tags[{i}]"),
                format!("repeats '{tag}'"),
            ));
        }
    }

    let mut versions = vec![read_version(obj, at)?];
    for (j, value) in required_array(obj, at, "previous_versions")?
        .iter()
        .enumerate()
    {
        let at = format!("{at}.previous_versions[{j}]");
        let version = read_version(object(value, &at)?, &at)?;
        let newer = versions.last().map(|v| v.version.as_str()).unwrap_or("");
        if compare_versions(newer, &version.version) != Ordering::Greater {
            return Err(invalid(
                child(&at, "version"),
                format!(
                    "'{}' is not older than '{newer}'; versions are unique and newest first",
                    version.version
                ),
            ));
        }
        versions.push(version);
    }

    let auth = obj
        .get("auth")
        .and_then(Value::as_object)
        .and_then(|auth| auth.get("requirement"))
        .and_then(Value::as_str)
        .and_then(AuthRequirement::parse);

    Ok(IndexedArtifact {
        scope,
        name,
        kind,
        description,
        tags,
        auth,
        versions,
    })
}

fn read_version(obj: &Map<String, Value>, at: &str) -> Result<IndexedVersion, ArtifactIndexError> {
    let version = required_string(obj, at, "version")?;
    if is_reserved_version(&version) {
        return Err(invalid(
            child(at, "version"),
            format!("'{version}' is reserved"),
        ));
    }
    if let Err(error) = Version::parse(&version) {
        return Err(invalid(
            child(at, "version"),
            format!("'{version}' is not a semantic version ({error})"),
        ));
    }
    let release = required_string(obj, at, "release")?;
    if let Some(reason) = release_tag_error(&release) {
        return Err(invalid(child(at, "release"), reason));
    }
    let sha256 = required_string(obj, at, "sha256")?;
    if sha256.len() != 64
        || !sha256
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(invalid(
            child(at, "sha256"),
            "is not 64 lowercase hexadecimal characters",
        ));
    }
    Ok(IndexedVersion {
        version,
        release,
        sha256,
        exports: interface_array(obj, at, "exports")?,
        imports: interface_array(obj, at, "imports")?,
        requires: match obj.get("requires") {
            None => Requires::default(),
            Some(value) => serde_json::from_value(value.clone()).map_err(|error| {
                invalid(
                    child(at, "requires"),
                    format!("is not a mapping of mur and nexus versions ({error})"),
                )
            })?,
        },
    })
}

/// A list of `murmur:` interface names, each named once.
fn interface_array(
    obj: &Map<String, Value>,
    at: &str,
    key: &str,
) -> Result<Vec<String>, ArtifactIndexError> {
    let names = string_array(obj, at, key)?;
    for (i, name) in names.iter().enumerate() {
        let at = format!("{at}.{key}[{i}]");
        if !name.starts_with(MURMUR_INTERFACE_PREFIX) {
            return Err(invalid(
                at,
                format!("'{name}' is not a {MURMUR_INTERFACE_PREFIX} interface"),
            ));
        }
        if names[..i].contains(name) {
            return Err(invalid(at, format!("repeats '{name}'")));
        }
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use zip::{write::SimpleFileOptions, ZipWriter};

    use super::*;

    fn served() -> WitLevel {
        crate::parse_wit_levels("1 murmur:hook@0.9.0\n1 murmur:tool@0.1.0\n")
            .unwrap()
            .remove(0)
    }

    fn payload(manifest: &str, component: Option<&str>) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut zip = ZipWriter::new(Cursor::new(&mut buf));
            zip.start_file("murmur.yaml", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(manifest.as_bytes()).unwrap();
            if let Some(wat) = component {
                zip.start_file("capsule.wasm", SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(&wat::parse_str(wat).unwrap()).unwrap();
            }
            zip.finish().unwrap();
        }
        buf
    }

    /// A component importing each of `imports` and exporting each of `exports` as an instance.
    fn component(imports: &[&str], exports: &[&str]) -> String {
        let imports: String = imports
            .iter()
            .map(|name| format!("(import \"{name}\" (instance))"))
            .collect();
        let exports: String = exports
            .iter()
            .enumerate()
            .map(|(i, name)| format!("(instance $e{i}) (export \"{name}\" (instance $e{i}))"))
            .collect();
        format!("(component {imports} {exports})")
    }

    fn sha(fill: char) -> String {
        fill.to_string().repeat(64)
    }

    fn version(version: &str, release: &str, fill: char) -> IndexedVersion {
        IndexedVersion {
            version: version.to_string(),
            release: release.to_string(),
            sha256: sha(fill),
            exports: vec![],
            imports: vec![],
            requires: Requires::default(),
        }
    }

    fn artifact(name: &str, versions: Vec<IndexedVersion>) -> IndexedArtifact {
        IndexedArtifact {
            scope: "ana".to_string(),
            name: name.to_string(),
            kind: "tool".to_string(),
            description: String::new(),
            tags: derived_tags("tool", name),
            auth: None,
            versions,
        }
    }

    fn index(artifacts: Vec<IndexedArtifact>) -> ArtifactIndex {
        ArtifactIndex { artifacts }
    }

    fn two_versions() -> ArtifactIndex {
        index(vec![artifact(
            "tool-x",
            vec![version("0.2.0", "v2", 'a'), version("0.1.0", "v1", 'b')],
        )])
    }

    #[test]
    fn versions_order_by_semver_then_text() {
        let mut versions = vec!["0.9.0", "dev", "0.10.0", "abc", "1.0.0-rc.1"];
        versions.sort_by(|a, b| compare_versions(b, a));
        assert_eq!(versions, ["1.0.0-rc.1", "0.10.0", "0.9.0", "dev", "abc"]);
    }

    #[test]
    fn description_summary_takes_the_first_sentence_of_the_first_line() {
        assert_eq!(
            description_summary("\n  Read, write and patch files. Also more.\nSecond line."),
            Some("Read, write and patch files.".to_string())
        );
        assert_eq!(
            description_summary("Version 1.2 ships! Next"),
            Some("Version 1.2 ships!".to_string())
        );
        assert_eq!(
            description_summary("Does it work?"),
            Some("Does it work?".to_string())
        );
        assert_eq!(
            description_summary("no terminator here"),
            Some("no terminator here".to_string())
        );
        assert_eq!(description_summary(" \n \n"), None);
    }

    #[test]
    fn derived_tags_follow_the_role_then_the_name_words() {
        assert_eq!(derived_tags("tool", "tool-editor"), ["tool", "editor"]);
        assert_eq!(
            derived_tags("driver", "murmur-driver-anthropic"),
            ["driver", "inference", "anthropic"]
        );
        assert_eq!(derived_tags("hook", "murmur-hook-x"), ["hook", "x"]);
        assert_eq!(derived_tags("skill", "skill"), ["skill"]);
        assert_eq!(derived_tags("recipe", "a-b-a"), ["recipe", "a", "b"]);
    }

    #[test]
    fn a_schema_version_document_is_named_as_an_earlier_format() {
        for (text, shown) in [
            (r#"{"schema_version":"1","artifacts":[]}"#, "1"),
            (r#"{"schema_version":2,"scope":"ana","artifacts":[]}"#, "2"),
        ] {
            assert_eq!(
                ArtifactIndex::from_json(text),
                Err(ArtifactIndexError::Superseded(shown.to_string()))
            );
        }
        assert_eq!(
            ArtifactIndex::from_json(r#"{"schema":2,"artifacts":[]}"#),
            Err(ArtifactIndexError::UnsupportedSchema("2".to_string()))
        );
        assert_eq!(
            ArtifactIndex::from_json(r#"{"artifacts":[]}"#),
            Err(invalid("schema", "is missing"))
        );
        assert!(matches!(
            ArtifactIndex::from_json("{not json"),
            Err(ArtifactIndexError::Malformed(_))
        ));
    }

    #[test]
    fn a_written_index_reads_back_equal_with_the_newest_version_inline() {
        let mut written = two_versions();
        written.artifacts[0].versions[1].imports = vec!["murmur:tool/run@0.1.0".to_string()];
        written.artifacts[0].description = "Does x.".to_string();
        let text = written.to_json();
        assert!(text.ends_with("}\n") && !text.ends_with("\n\n"));
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["schema"], 1);
        assert_eq!(value["artifacts"][0]["version"], "0.2.0");
        assert_eq!(
            value["artifacts"][0]["previous_versions"][0]["version"],
            "0.1.0"
        );
        assert_eq!(ArtifactIndex::from_json(&text).unwrap(), written);
    }

    #[test]
    fn a_map_facts_file_reads_ignoring_the_crawl_fields() {
        let text = r#"{
          "schema": 1,
          "generated_at": "2026-12-02T05:00:29.422Z",
          "artifacts": [{
            "id": "ana/tool-x", "name": "tool-x", "scope": "ana", "owner_id": 7, "kind": "tool",
            "version": "0.2.0", "description": "Does x.", "tags": ["x"],
            "sha256": "dfae34c9766609476ec8260f2159157fa262cf3af911a90e3751703ae158b2d7",
            "exports": ["murmur:tool/run@0.2.0"], "imports": [], "grants": [],
            "file_url": "https://github.com/ana/murmur-artifacts/releases/download/v2/tool-x-0.2.0.mur.zip",
            "source_repo": "ana/murmur-artifacts", "release": "v2",
            "published_at": "2026-11-13T00:04:57Z", "immutable": true, "attested": true,
            "auth": {"requirement": "required", "methods": [{"kind": "api_key", "credential": "TAVILY_API_KEY", "endpoint": "https://api.tavily.com"}]},
            "previous_versions": [{
              "version": "0.1.0",
              "sha256": "be94f88da990515f6b63164a797d97e8bd7aa3888e76f3abc25affc800cf60dc",
              "exports": ["murmur:tool/run@0.1.0"], "imports": [],
              "file_url": "https://github.com/ana/murmur-artifacts/releases/download/v1/tool-x-0.1.0.mur.zip",
              "release": "v1", "published_at": "2026-11-11T23:27:32Z",
              "immutable": false, "attested": false
            }]
          }]
        }"#;
        let read = ArtifactIndex::from_json(text).unwrap();
        let artifact = read.artifact("ana", "tool-x").unwrap();
        assert_eq!(artifact.full_name(), "ana/tool-x");
        assert_eq!(artifact.versions.len(), 2);
        assert_eq!(artifact.versions[1].exports, ["murmur:tool/run@0.1.0"]);
        assert_eq!(
            artifact.asset_file(&artifact.versions[1]),
            "tool-x-0.1.0.mur.zip"
        );
        assert_eq!(read.foreign_scope("ana"), None);
        assert_eq!(read.foreign_scope("bob"), Some("ana"));
    }

    #[test]
    fn invalid_structure_names_the_json_location() {
        let mut value: Value = serde_json::from_str(&two_versions().to_json()).unwrap();
        value["artifacts"][0]["previous_versions"][0]
            .as_object_mut()
            .unwrap()
            .remove("imports");
        let err = ArtifactIndex::from_json(&value.to_string()).unwrap_err();
        assert_eq!(
            err,
            invalid("artifacts[0].previous_versions[0].imports", "is missing"),
            "{err}"
        );
    }

    #[test]
    fn the_reader_refuses_what_the_format_forbids() {
        type Mutation = Box<dyn Fn(&mut Value)>;
        let cases: Vec<(&str, Mutation)> = vec![
            (
                "artifacts[0].scope",
                Box::new(|v| v["artifacts"][0]["scope"] = "local".into()),
            ),
            (
                "artifacts[0].scope",
                Box::new(|v| v["artifacts"][0]["scope"] = "Ana".into()),
            ),
            (
                "artifacts[0].previous_versions[0].version",
                Box::new(|v| v["artifacts"][0]["previous_versions"][0]["version"] = "0.3.0".into()),
            ),
            (
                "artifacts[0].version",
                Box::new(|v| v["artifacts"][0]["version"] = "latest".into()),
            ),
            (
                "artifacts[0].sha256",
                Box::new(|v| v["artifacts"][0]["sha256"] = "A".repeat(64).into()),
            ),
            (
                "artifacts[0].imports[0]",
                Box::new(|v| {
                    v["artifacts"][0]["imports"] = serde_json::json!(["wasi:cli/run@0.2.0"])
                }),
            ),
            (
                "artifacts[0].exports[1]",
                Box::new(|v| {
                    v["artifacts"][0]["exports"] =
                        serde_json::json!(["murmur:tool/run@0.1.0", "murmur:tool/run@0.1.0"])
                }),
            ),
            (
                "artifacts[0].previous_versions[0].release",
                Box::new(|v| v["artifacts"][0]["previous_versions"][0]["release"] = "v 1".into()),
            ),
            (
                "artifacts[1].name",
                Box::new(|v| {
                    let first = v["artifacts"][0].clone();
                    v["artifacts"].as_array_mut().unwrap().push(first);
                }),
            ),
        ];
        for (at, mutate) in cases {
            let mut value: Value = serde_json::from_str(&two_versions().to_json()).unwrap();
            mutate(&mut value);
            match ArtifactIndex::from_json(&value.to_string()) {
                Err(ArtifactIndexError::Invalid { at: got, .. }) => assert_eq!(got, at),
                other => panic!("expected Invalid at {at}, got {other:?}"),
            }
        }
    }

    #[test]
    fn fit_checks_exports_and_imports() {
        let mut v = version("1.0.0", "v1", 'a');
        assert_eq!(
            version_fit(&FitSubject::indexed(&v), &served()),
            VersionFit::Fits
        );
        v.exports = vec!["murmur:tool/run@9.9.9".to_string()];
        match version_fit(&FitSubject::indexed(&v), &served()) {
            VersionFit::Unserved(unserved) => {
                assert_eq!(unserved[0].served_version.as_deref(), Some("0.1.0"))
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn merge_keeps_old_versions_and_counts_replacements() {
        let previous = index(vec![
            artifact("tool-gone", vec![version("1.0.0", "v0.1.0", 'e')]),
            artifact(
                "tool-x",
                vec![
                    version("0.2.0", "v0.2.0", 'b'),
                    version("0.1.0", "v0.1.0", 'a'),
                ],
            ),
        ]);
        let fresh = index(vec![artifact(
            "tool-x",
            vec![
                version("0.3.0", "v0.3.0", 'c'),
                version("0.2.0", "v0.3.0", 'd'),
            ],
        )]);
        let (merged, report) = merge_indexes("ana", fresh, previous).unwrap();
        assert_eq!(
            report,
            MergeReport {
                kept: 2,
                replaced: 1
            }
        );
        assert_eq!(merged.artifacts[0].name, "tool-gone");
        let listed: Vec<_> = merged.artifacts[1]
            .versions
            .iter()
            .map(|v| (v.version.as_str(), v.release.as_str()))
            .collect();
        assert_eq!(
            listed,
            [
                ("0.3.0", "v0.3.0"),
                ("0.2.0", "v0.3.0"),
                ("0.1.0", "v0.1.0")
            ]
        );
        assert!(ArtifactIndex::from_json(&merged.to_json()).is_ok());
    }

    #[test]
    fn merge_keeps_artifact_fields_from_the_index_holding_the_newest_version() {
        let mut newer = artifact("tool-x", vec![version("2.0.0", "v2", 'a')]);
        newer.description = "Old but newest.".to_string();
        let mut older = artifact("tool-x", vec![version("1.0.0", "v1", 'b')]);
        older.description = "Fresh but older.".to_string();
        let (merged, _) = merge_indexes("ana", index(vec![older]), index(vec![newer])).unwrap();
        assert_eq!(merged.artifacts[0].description, "Old but newest.");
    }

    #[test]
    fn merge_refuses_another_scope() {
        let mut previous = two_versions();
        previous.artifacts[0].scope = "bob".to_string();
        assert!(matches!(
            merge_indexes("ana", index(vec![]), previous),
            Err(IndexBuildError::ScopeMismatch { .. })
        ));
    }

    #[test]
    fn index_directory_derives_every_field_from_the_files() {
        let dir = tempfile::tempdir().unwrap();
        let tool = |v: &str| {
            payload(
                &format!(
                    "name: tool-echo\nversion: {v}\nruntime: tool\ndescription: |\n  Echo it back. Twice.\n"
                ),
                Some(&component(
                    &["murmur:runtime/tokens@0.4.0", "wasi:cli/environment@0.2.0"],
                    &["murmur:tool/run@0.1.0"],
                )),
            )
        };
        fs::write(dir.path().join("tool-echo-0.10.0.mur.zip"), tool("0.10.0")).unwrap();
        fs::write(dir.path().join("tool-echo-0.9.0.mur.zip"), tool("0.9.0")).unwrap();
        let skill = payload("name: zz-skill\nversion: 1.0.0\nruntime: skill\n", None);
        fs::write(dir.path().join("zz-skill-1.0.0.mur.zip"), &skill).unwrap();
        let needing = payload(
            "name: needs-mur\nversion: 0.1.0\nruntime: skill\nrequires:\n  mur: 0.18.0\n",
            None,
        );
        fs::write(dir.path().join("needs-mur-0.1.0.mur.zip"), &needing).unwrap();
        fs::write(dir.path().join("notes.txt"), "x").unwrap();
        fs::create_dir(dir.path().join("sub.mur.zip")).unwrap();

        let full = index_directory(dir.path(), "ana", "v1.0.0").unwrap();
        assert_eq!(full.artifacts.len(), 3);
        assert_eq!(ArtifactIndex::from_json(&full.to_json()).unwrap(), full);
        let needs = &full.artifacts[0];
        assert_eq!(
            needs.versions[0].requires,
            Requires {
                mur: Some(Version::new(0, 18, 0)),
                nexus: None
            }
        );
        let json: Value = serde_json::from_str(&full.to_json()).unwrap();
        assert_eq!(
            json["artifacts"][0]["requires"],
            serde_json::json!({"mur": "0.18.0"})
        );
        assert!(json["artifacts"][1].get("requires").is_none());
        assert!(json["artifacts"][2].get("requires").is_none());
        let built = ArtifactIndex {
            artifacts: full.artifacts[1..].to_vec(),
        };
        let echo = &built.artifacts[0];
        assert_eq!(
            (echo.scope.as_str(), echo.name.as_str()),
            ("ana", "tool-echo")
        );
        assert_eq!(echo.description, "Echo it back.");
        assert_eq!(echo.tags, ["tool", "echo"]);
        assert_eq!(echo.versions[0].version, "0.10.0");
        assert_eq!(echo.versions[0].release, "v1.0.0");
        assert_eq!(echo.versions[0].exports, ["murmur:tool/run@0.1.0"]);
        assert_eq!(echo.versions[0].imports, ["murmur:runtime/tokens@0.4.0"]);
        assert_eq!(echo.versions[0].sha256, sha256_hex(&tool("0.10.0")));
        let skill = &built.artifacts[1];
        assert_eq!(skill.versions.len(), 1);
        assert_eq!(skill.description, "");
        assert!(skill.versions[0].imports.is_empty() && skill.versions[0].exports.is_empty());
        assert_eq!(ArtifactIndex::from_json(&built.to_json()).unwrap(), built);
    }

    #[test]
    fn index_directory_refuses_a_file_that_cannot_be_indexed() {
        let cases: Vec<(&str, Vec<u8>, &str)> = vec![
            ("tool-a-0.1.0.mur.zip", Vec::new(), "not a zip archive"),
            (
                "tool-a-0.2.0.mur.zip",
                payload("name: tool-a\nversion: 0.1.0\nruntime: tool\n", None),
                "does not match",
            ),
            (
                "tool-a-banana.mur.zip",
                payload("name: tool-a\nversion: banana\nruntime: tool\n", None),
                "not a semantic version",
            ),
            (
                "tool-a-latest.mur.zip",
                payload("name: tool-a\nversion: latest\nruntime: tool\n", None),
                "reserved",
            ),
            (
                "tool-a-0.1.0.mur.zip",
                payload(
                    "name: tool-a\nversion: 0.1.0\nruntime: tool\nimplementation: native\n",
                    None,
                ),
                "artifact 'tool-a' declares implementation: native",
            ),
            (
                "tool-a-0.1.0-linux-x86_64.mur.zip",
                payload("name: tool-a\nversion: 0.1.0\nruntime: tool\n", None),
                "expected tool-a-0.1.0.mur.zip",
            ),
            (
                "tool-a-0.1.0.mur.zip",
                payload("name: tool-a\nversion: 0.1.0\nruntime: tool\n", None),
                "its wasm payload cannot be read as a component: it has no root .wasm entry",
            ),
            (
                "tool-a-0.1.0.mur.zip",
                payload(
                    "name: tool-a\nversion: 0.1.0\nruntime: tool\n",
                    Some("(module)"),
                ),
                "its wasm payload cannot be read as a component: its root .wasm entry \
                 capsule.wasm is a core module, not a component",
            ),
        ];
        for (file, bytes, reason) in cases {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join(file), bytes).unwrap();
            let error = index_directory(dir.path(), "ana", "v1").unwrap_err();
            let text = error.to_string();
            assert!(
                matches!(error, IndexBuildError::File { .. })
                    && text.contains(file)
                    && text.contains(reason),
                "{file}: {text}"
            );
        }
    }

    #[test]
    fn index_directory_refuses_an_empty_directory() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "x").unwrap();
        assert!(matches!(
            index_directory(dir.path(), "ana", "v1"),
            Err(IndexBuildError::NoArtifacts { .. })
        ));
    }
}
