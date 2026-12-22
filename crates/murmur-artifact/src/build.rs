use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{Read, Seek, Write},
    path::{Component, Path, PathBuf},
};

use thiserror::Error;
use zip::{
    write::{FileOptions, SimpleFileOptions},
    CompressionMethod, ZipWriter,
};

use crate::build_info::{BuildInfo, BUILD_INFO_FILE};
use crate::fit::newest_fitting_level;
use crate::manifest::{
    declares_upstream_auth, load_manifest, parse_auth, parse_model_limits, parse_provider_tool,
    refuse_key_method_without_upstream_auth, refuse_retired_auth_block, Manifest, ManifestError,
};
use crate::manifest_path::{resolve_manifest_path, MANIFEST_FILENAME};
use crate::payload_shape::{select_root_wasm_from_entries, PayloadShapeError};
use crate::registry::RuntimeType;
use crate::runtime_manifest::{RuntimeManifest, DEFAULT_SYSTEM_PROMPT_FILE};
use crate::wit_contract::extract_wit_contracts;
use crate::wit_level::WitLevel;
use crate::zip_guard::{sanitize_entry_path, ZipGuardError};

/// The name the project manifest is stored under *inside* a `.mur.zip`.
///
/// Addressing a zip entry and resolving a project-root path are separate concerns,
/// so they keep separate names. They now resolve to the same string: an artifact's
/// manifest is spelled `murmur.yaml` whether you are looking inside the archive or
/// at the project directory it was built from. Defining this as an alias of
/// [`MANIFEST_FILENAME`] rather than a second literal keeps that guarantee
/// mechanical — the two cannot drift apart without an explicit edit here.
///
/// `capsule-runtime`'s artifact unpacking and `murmur-artifact::artifact`'s readers
/// both address the packed entry through this constant.
pub const PACKED_MANIFEST_ENTRY: &str = MANIFEST_FILENAME;

/// Longest `name:` an artifact manifest may declare.
///
/// A name is an identifier that ends up in a filename (`<name>-<version>.mur.zip`), a registry
/// key and a store directory, so it gets a bound well below any filesystem limit rather than
/// whatever the YAML happened to contain.
pub const MAX_ARTIFACT_NAME_LEN: usize = 100;

#[derive(Debug, Error)]
pub enum BuildError {
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error("output path must end with .mur.zip: {0}")]
    InvalidOutputExtension(String),
    #[error("missing required file '{file}' in {path}")]
    MissingRequiredFile { file: String, path: String },
    /// A `murmur.yaml` declaring `runtime: skill`: a skill's name, description and version live
    /// in its `SKILL.md` front block, so a skill is never built from a manifest.
    #[error("{path} declares runtime: skill; a skill is built from a folder holding SKILL.md, not from murmur.yaml")]
    SkillManifest { path: String },
    /// A preset is packed by nexus, which knows its folders; `mur` stores and installs it.
    #[error("{path} declares runtime: preset; a preset is packed by nexus, not by mur build")]
    PresetManifest { path: String },
    #[error("failed to create output file at {path}: {source}")]
    CreateOutput {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to read source at {path}: {source}")]
    ReadSource {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to determine working directory: {0}")]
    WorkingDir(std::io::Error),
    #[error("failed to package file {path}: {source}")]
    PackageFile {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("zip error while writing {path}: {source}")]
    Zip {
        path: String,
        #[source]
        source: zip::result::ZipError,
    },
    /// `name:` is not a usable artifact identifier. Format only — nothing here reserves a
    /// prefix or a namespace, which is a registry concern rather than a packaging one.
    #[error("invalid artifact name '{name}': {reason}")]
    InvalidArtifactName { name: String, reason: String },
    /// `name:` carries a scope. An artifact declares its bare name; the scope is the source's.
    #[error(
        "invalid artifact name '{name}': an artifact's own name carries no scope, so it may not \
         contain '/'"
    )]
    ScopedArtifactName { name: String },
    /// A `requires_files:` entry would not survive the runtime's own entry-name rule
    /// ([`sanitize_entry_path`]): it is absolute, or it climbs out of the source tree.
    #[error("requires_files entry '{entry}' has an unsafe path: {reason}")]
    UnsafeRequiredPath { entry: String, reason: String },
    /// A `requires_files:` entry is a symlink. Packing it would silently ship whatever the
    /// link resolves to — possibly from outside the source tree — under the declared name.
    #[error("requires_files entry '{entry}' is a symlink ({path}); declare the file it points to instead")]
    SymlinkedRequiredFile { entry: String, path: String },
    /// Two distinct source files claim the same entry name inside the archive, so one would
    /// silently overwrite the other on unpack.
    #[error(
        "requires_files entries '{first}' and '{second}' both pack as the archive entry '{entry}'"
    )]
    DuplicateArchiveEntry {
        first: String,
        second: String,
        entry: String,
    },
    /// The curated entry set is not a launchable wasm payload. Reported verbatim: the text an
    /// author sees at build time is the text the runtime would have printed at launch.
    #[error(transparent)]
    PayloadShape(#[from] PayloadShapeError),
    /// A `requires_files:` entry packs as [`BUILD_INFO_FILE`], which only `mur build` writes.
    #[error(
        "requires_files entry '{declared}' packs as the archive entry '{BUILD_INFO_FILE}', which \
         is reserved for mur build"
    )]
    ReservedBuildInfoEntry { declared: String },
    /// The manifest declares [`crate::RETIRED_AUTH_BLOCK`]. The runtime refuses such an artifact at
    /// launch whenever its entry declares `gateway:`, so it is never packed.
    #[error(transparent)]
    RetiredAuthBlock(ManifestError),
    /// The manifest's `models:` table is malformed, or declared on an artifact whose `runtime` is
    /// not `driver`. A driver that shipped it would refuse every launch on it.
    #[error(transparent)]
    ModelLimits(ManifestError),
    /// The manifest's `provider_tool:` block is malformed, or declared on an artifact whose
    /// `runtime` is `driver`, `hook` or `skill`. A tool shipped with it would refuse every launch
    /// that declares it.
    #[error(transparent)]
    ProviderTool(ManifestError),
    /// The manifest's `programs:` block is malformed, names a need by host path, or is declared
    /// on an artifact whose `runtime` is `driver`, `hook` or `skill`. A tool shipped with it would
    /// refuse every launch that declares it.
    #[error(transparent)]
    ProgramNeeds(ManifestError),
    /// The manifest's `auth:` block is malformed. Nothing outside `mur build` reads the block,
    /// so this is the only place a malformed one is refused.
    #[error(transparent)]
    Auth(ManifestError),
    /// The manifest's `auth:` block needs an `api_key` or `oauth2` credential and the manifest
    /// has no `upstream_auth:` block. The credential gateway is what presents such a key, and it
    /// refuses to launch an artifact whose manifest does not say how (`E-RUN-025`), so that
    /// method could never be satisfied through it.
    #[error(transparent)]
    AuthWithoutUpstreamAuth(ManifestError),
    /// A roster's private member folder cannot be packed. Names the member, the `source:` it was
    /// named by, and why.
    #[error("roster member '{member}' (source {source_path}) cannot be packed: {fault}")]
    RosterMember {
        member: String,
        source_path: String,
        fault: crate::roster_package::RosterMemberFault,
    },
    /// A roster folder's `roster.yaml` is missing or fails a shape rule.
    #[error(transparent)]
    Roster(crate::roster::RosterError),
    /// The summary of a planned roster package cannot be generated.
    #[error("the roster summary cannot be generated: {0}")]
    RosterSummary(crate::roster_summary::RosterSummaryError),
}

/// One file the packer will write into the archive.
pub(crate) struct PackedEntry {
    /// The `requires_files:` entry (or [`MANIFEST_FILENAME`]) this came from, as declared.
    pub(crate) declared: String,
    /// Absolute, normalized path of the file to read.
    pub(crate) source_path: PathBuf,
    /// The name this file is written under inside the `.mur.zip`.
    pub(crate) archive_name: String,
}

/// A `requires_files:` declaration the curation dropped because the slot it claims is already
/// filled — today only ever the root manifest the packer seeds for itself.
pub(crate) struct ShadowedDeclaration {
    pub(crate) declared: String,
    pub(crate) archive_name: String,
}

/// Everything `mur build` decides about *what* it will pack, before it writes a byte.
pub(crate) struct PackedPlan {
    pub(crate) entries: Vec<PackedEntry>,
    pub(crate) shadowed: Vec<ShadowedDeclaration>,
}

/// What [`build_artifact`] wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltArtifact {
    pub path: PathBuf,
    /// The level packed as [`BUILD_INFO_FILE`]: the newest of the `levels` given that the
    /// payload fits. `None`, and no entry packed, when it fits none of them.
    pub built_at_level: Option<u64>,
}

/// Refuse a manifest the manifest path of `mur build` does not pack: `runtime: skill`, built from
/// a folder holding `SKILL.md`, and `runtime: preset`, packed by nexus.
pub fn refuse_skill_manifest(manifest: &Manifest, manifest_path: &Path) -> Result<(), BuildError> {
    let path = manifest_path.display().to_string();
    if manifest.runtime == "skill" {
        return Err(BuildError::SkillManifest { path });
    }
    if manifest.runtime == crate::preset::PRESET_RUNTIME {
        return Err(BuildError::PresetManifest { path });
    }
    Ok(())
}

/// Pack `source_dir`'s manifest and `requires_files:` into `output_path`, then append
/// [`BUILD_INFO_FILE`] naming the newest of `levels` the payload's `murmur:*` interfaces fit.
/// Refuses a manifest declaring `runtime: skill` or `runtime: preset` ([`refuse_skill_manifest`]).
/// A manifest declaring `runtime: roster` is packed as a roster ([`crate::roster_package`]).
///
/// A payload with no component (a core module, a static payload) names no `murmur:*`
/// interface and so fits every level. Every authored entry is packed byte for byte.
#[must_use = "artifact path is needed for caller output and follow-up actions"]
pub fn build_artifact(
    source_dir: &Path,
    output_path: &Path,
    levels: &[WitLevel],
) -> Result<BuiltArtifact, BuildError> {
    if load_manifest(&resolve_manifest_path(source_dir))?.runtime
        == crate::roster_summary::ROSTER_RUNTIME
    {
        return crate::roster_package::build_roster_artifact(source_dir, output_path, levels);
    }
    let (manifest, plan) = check_artifact_folder(source_dir, Some(output_path))?;

    if !output_path.to_string_lossy().ends_with(".mur.zip") {
        return Err(BuildError::InvalidOutputExtension(
            output_path.display().to_string(),
        ));
    }

    let root_wasm = select_root_wasm(&manifest, &plan)?;

    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent).map_err(|source| BuildError::CreateOutput {
            path: output_path.display().to_string(),
            source,
        })?;
    }

    let output_file = File::create(output_path).map_err(|source| BuildError::CreateOutput {
        path: output_path.display().to_string(),
        source,
    })?;
    let mut zip = ZipWriter::new(output_file);

    let root_bytes = write_packed_entries(&mut zip, plan.entries, root_wasm.as_deref())?;
    let contracts = root_bytes
        .as_deref()
        .and_then(|content| extract_wit_contracts(content).ok().flatten());

    let built_at_level = newest_fitting_level(&contracts.unwrap_or_default(), levels);
    if let Some(built_at_level) = built_at_level {
        zip.start_file(BUILD_INFO_FILE, packed_entry_options())
            .map_err(|source| BuildError::Zip {
                path: output_path.display().to_string(),
                source,
            })?;
        zip.write_all(BuildInfo { built_at_level }.to_json().as_bytes())
            .map_err(|source| BuildError::PackageFile {
                path: output_path.display().to_string(),
                source,
            })?;
    }

    zip.finish().map_err(|source| BuildError::Zip {
        path: output_path.display().to_string(),
        source,
    })?;

    Ok(BuiltArtifact {
        path: output_path.to_path_buf(),
        built_at_level,
    })
}

/// Pack `source_dir` in memory by the rules [`build_artifact`] packs it with: the same
/// manifest checks, the same curated entry set and the same payload-shape check, written with
/// the same entry options. No [`BUILD_INFO_FILE`] is appended; a caller that needs the WIT
/// level reads it from the component.
///
/// The bytes are a function of the folder's packed files alone, so an unchanged folder packs
/// to the same bytes, and the same sha256, every time.
pub fn pack_artifact_folder(source_dir: &Path) -> Result<Vec<u8>, BuildError> {
    let (manifest, plan) = check_artifact_folder(source_dir, None)?;
    let root_wasm = select_root_wasm(&manifest, &plan)?;

    let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    write_packed_entries(&mut zip, plan.entries, root_wasm.as_deref())?;
    let cursor = zip.finish().map_err(|source| BuildError::Zip {
        path: source_dir.display().to_string(),
        source,
    })?;
    Ok(cursor.into_inner())
}

/// Every check [`build_artifact`] and [`pack_artifact_folder`] run before writing a byte, and
/// the entry plan they write. `output_path`, when given, is left out of the plan.
pub(crate) fn check_artifact_folder(
    source_dir: &Path,
    output_path: Option<&Path>,
) -> Result<(Manifest, PackedPlan), BuildError> {
    let manifest_path = resolve_manifest_path(source_dir);
    let manifest = load_manifest(&manifest_path)?;
    refuse_skill_manifest(&manifest, &manifest_path)?;
    let manifest_yaml =
        fs::read_to_string(&manifest_path).map_err(|source| BuildError::ReadSource {
            path: manifest_path.display().to_string(),
            source,
        })?;
    refuse_retired_auth_block(&manifest_yaml).map_err(BuildError::RetiredAuthBlock)?;
    parse_model_limits(&manifest_yaml).map_err(BuildError::ModelLimits)?;
    parse_provider_tool(&manifest_yaml).map_err(BuildError::ProviderTool)?;
    crate::parse_program_needs(&manifest_yaml).map_err(BuildError::ProgramNeeds)?;
    if let Some(auth) = parse_auth(&manifest_yaml).map_err(BuildError::Auth)? {
        refuse_key_method_without_upstream_auth(&auth, declares_upstream_auth(&manifest_yaml)?)
            .map_err(BuildError::AuthWithoutUpstreamAuth)?;
    }

    // Everything that decides *what* ships — name validation, per-entry path safety, curation
    // and archive-name collisions — happens here, and is the same computation the build lints
    // read. Nothing downstream re-derives the entry list.
    let plan = plan_packed_entries(source_dir, &manifest, &manifest_yaml, output_path)?;
    Ok((manifest, plan))
}

/// The shape check the runtime applies at launch, applied to the entry set about to be
/// written: a wasm payload whose root component cannot be selected is refused before packing,
/// with the runtime's own message. `None` for a payload that is not wasm.
pub(crate) fn select_root_wasm(
    manifest: &Manifest,
    plan: &PackedPlan,
) -> Result<Option<String>, BuildError> {
    if manifest.registry_runtime() != RuntimeType::Wasm {
        return Ok(None);
    }
    Ok(Some(select_root_wasm_from_entries(
        plan.entries.iter().map(|entry| entry.archive_name.as_str()),
    )?))
}

/// Options for every packed entry. The timestamp is fixed so the archive bytes depend only on
/// the packed files.
pub(crate) fn packed_entry_options() -> SimpleFileOptions {
    FileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(zip::DateTime::default())
}

/// Write `entries` in plan order, and return the bytes of the entry named `root_wasm`.
fn write_packed_entries<W: Write + Seek>(
    zip: &mut ZipWriter<W>,
    entries: Vec<PackedEntry>,
    root_wasm: Option<&str>,
) -> Result<Option<Vec<u8>>, BuildError> {
    let options = packed_entry_options();
    let mut root_bytes = None;
    for entry in entries {
        zip.start_file(&entry.archive_name, options)
            .map_err(|source| BuildError::Zip {
                path: entry.source_path.display().to_string(),
                source,
            })?;

        let mut content = Vec::new();
        File::open(&entry.source_path)
            .and_then(|mut f| f.read_to_end(&mut content))
            .map_err(|source| BuildError::PackageFile {
                path: entry.source_path.display().to_string(),
                source,
            })?;

        zip.write_all(&content)
            .map_err(|source| BuildError::PackageFile {
                path: entry.source_path.display().to_string(),
                source,
            })?;
        if root_wasm == Some(entry.archive_name.as_str()) {
            root_bytes = Some(content);
        }
    }
    Ok(root_bytes)
}

/// Decide the exact entry set `build_artifact` will write, rejecting anything unsafe.
///
/// The single source of truth for "what's packed": [`build_artifact`] writes this list and
/// [`crate::build_lints::lint_build_warnings`] lints it, so the two cannot drift. It touches
/// the filesystem only to check that declared files exist and are not symlinks — no bytes are
/// read and no output is created, so every rejection here leaves the disk untouched.
pub(crate) fn plan_packed_entries(
    source_dir: &Path,
    manifest: &Manifest,
    manifest_yaml: &str,
    output_path: Option<&Path>,
) -> Result<PackedPlan, BuildError> {
    validate_artifact_name(&manifest.name)?;

    // Which companion files an artifact needs is the artifact's own declaration
    // (`requires_files:`), not something this function infers from the role. The one
    // exception is the default system prompt, which ships because the runtime reads it.
    for required in &manifest.requires_files {
        check_declared_entry(source_dir, required)?;
    }
    let default_prompt = default_system_prompt_entry(source_dir, manifest, manifest_yaml);
    if let Some(entry) = default_prompt {
        check_declared_entry(source_dir, entry)?;
    }

    let output_abs = output_path.map(absolute_normalized).transpose()?;
    let source_abs = source_dir
        .canonicalize()
        .map_err(|source| BuildError::ReadSource {
            path: source_dir.display().to_string(),
            source,
        })?;

    // An artifact ships what it declares, not what happens to sit next to it. The packed set is
    // the manifest plus the `requires_files:` entries validated above — so `src/`, `Cargo.toml`,
    // `README.md`, editor droppings and stray build output stay in the source tree rather than
    // riding along in every published `.mur.zip`. Order is manifest-first, then declaration
    // order: deterministic, and the same shape hand-rolled release packaging already produces.
    let declared = std::iter::once(MANIFEST_FILENAME)
        .chain(manifest.requires_files.iter().map(String::as_str))
        .chain(default_prompt);
    let mut entries: Vec<PackedEntry> = Vec::new();
    let mut shadowed: Vec<ShadowedDeclaration> = Vec::new();
    let mut packed: HashSet<PathBuf> = HashSet::new();
    for rel in declared {
        // Dedup on the resolved path, so a manifest that redundantly lists `murmur.yaml` (or
        // spells a file two ways) still yields exactly one zip entry per file on disk. The
        // dropped declarations are kept so a lint can point at the redundant line.
        let abs = absolute_normalized(&source_abs.join(rel))?;
        let archive_name = archive_entry_name(rel);
        if packed.insert(abs.clone()) {
            entries.push(PackedEntry {
                declared: rel.to_string(),
                source_path: abs,
                archive_name,
            });
        } else {
            shadowed.push(ShadowedDeclaration {
                declared: rel.to_string(),
                archive_name,
            });
        }
    }
    if let Some(output_abs) = output_abs {
        entries.retain(|entry| entry.source_path != output_abs);
    }

    // Deduping on the source path is not enough: the archive name is a rewrite of the declared
    // path (`\` → `/`), so two distinct files can still land in the same slot, where one would
    // silently overwrite the other on unpack.
    let mut claimed: HashMap<&str, &str> = HashMap::new();
    for entry in &entries {
        if entry.archive_name == BUILD_INFO_FILE {
            return Err(BuildError::ReservedBuildInfoEntry {
                declared: entry.declared.clone(),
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

    Ok(PackedPlan { entries, shadowed })
}

/// [`DEFAULT_SYSTEM_PROMPT_FILE`] when the runtime will read it as the system prompt: an agent
/// capsule whose manifest declares no prompt source, with the file beside its `murmur.yaml`.
/// A manifest the runtime parser refuses adds nothing here; the runtime reports it at launch.
fn default_system_prompt_entry(
    source_dir: &Path,
    manifest: &Manifest,
    manifest_yaml: &str,
) -> Option<&'static str> {
    if manifest.runtime != "capsule" {
        return None;
    }
    let runtime_manifest = RuntimeManifest::from_yaml_str_without_secrets(manifest_yaml).ok()?;
    if runtime_manifest.inference?.declares_system_prompt() {
        return None;
    }
    // A symlink counts as present so that `check_declared_entry` refuses it.
    let metadata = fs::symlink_metadata(source_dir.join(DEFAULT_SYSTEM_PROMPT_FILE)).ok()?;
    (metadata.is_file() || metadata.file_type().is_symlink()).then_some(DEFAULT_SYSTEM_PROMPT_FILE)
}

/// The name a declared file is written under inside the archive.
///
/// Exactly one candidate can be spelled [`MANIFEST_FILENAME`] — it is the entry the packer
/// seeds, and the dedup drops any `requires_files:` restatement of it — so the
/// [`PACKED_MANIFEST_ENTRY`] slot is claimed once, by the manifest `resolve_manifest_path`
/// loaded. A same-named file in a subdirectory packs under its own relative path and never
/// displaces it.
fn archive_entry_name(rel: &str) -> String {
    if Path::new(rel) == Path::new(MANIFEST_FILENAME) {
        PACKED_MANIFEST_ENTRY.to_string()
    } else {
        rel.replace('\\', "/")
    }
}

/// Validate one `requires_files:` entry before anything is resolved or opened on its behalf.
fn check_declared_entry(source_dir: &Path, declared: &str) -> Result<(), BuildError> {
    // `sanitize_entry_path` *strips* a leading `/` — the right call when hardening an entry
    // read out of someone else's archive, the wrong one for a declaration being written into
    // ours: joining an absolute path onto the source directory discards the source directory.
    // Rejected here for the same reason `payload_shape` refuses a leading `/` as a root entry.
    if declared.starts_with('/') || Path::new(declared).is_absolute() {
        return Err(BuildError::UnsafeRequiredPath {
            entry: declared.to_string(),
            reason: "is an absolute path".to_string(),
        });
    }

    // The runtime's own entry-name rule, applied at authoring time: an entry that a
    // `.mur.zip` reader would refuse to unpack must never be written into one.
    sanitize_entry_path(declared).map_err(|error| BuildError::UnsafeRequiredPath {
        entry: declared.to_string(),
        reason: match error {
            ZipGuardError::UnsafeEntryPath { reason, .. } => reason,
            other => other.to_string(),
        },
    })?;

    let path = source_dir.join(declared);
    if !path.exists() {
        return Err(BuildError::MissingRequiredFile {
            file: declared.to_string(),
            path: source_dir.display().to_string(),
        });
    }

    // Read the link itself, not its target: following it would ship bytes from wherever it
    // points — plausibly outside the source tree — under the declared name.
    let metadata = fs::symlink_metadata(&path).map_err(|source| BuildError::ReadSource {
        path: path.display().to_string(),
        source,
    })?;
    if metadata.file_type().is_symlink() {
        return Err(BuildError::SymlinkedRequiredFile {
            entry: declared.to_string(),
            path: path.display().to_string(),
        });
    }

    Ok(())
}

/// Validate an artifact `name:` as a format, and nothing more.
///
/// The rule itself is [`artifact_name_format_error`]; this wraps its reason in the build error,
/// and names a scoped name as such.
pub fn validate_artifact_name(name: &str) -> Result<(), BuildError> {
    if name.contains('/') {
        return Err(BuildError::ScopedArtifactName {
            name: name.to_string(),
        });
    }
    match artifact_name_format_error(name) {
        Some(reason) => Err(BuildError::InvalidArtifactName {
            name: name.to_string(),
            reason,
        }),
        None => Ok(()),
    }
}

/// The reason `name` is not a valid artifact name, or `None` when it is.
///
/// A name becomes a filename, a registry key and a store directory, so it is held to the
/// lowest common denominator of all three: ASCII lowercase, digits and inner hyphens, at most
/// [`MAX_ARTIFACT_NAME_LEN`] characters. This is a format rule, not a namespace or prefix policy —
/// who may publish which name is a registry question. `mur build` and the runtime's install grant
/// both apply this one rule.
pub fn artifact_name_format_error(name: &str) -> Option<String> {
    if name.is_empty() {
        return Some("must not be empty".to_string());
    }
    if name.chars().count() > MAX_ARTIFACT_NAME_LEN {
        return Some(format!(
            "must be at most {MAX_ARTIFACT_NAME_LEN} characters"
        ));
    }
    if let Some(bad) = name
        .chars()
        .find(|c| !(c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-'))
    {
        return Some(format!(
            "may contain only lowercase letters, digits and '-' (found {bad:?})"
        ));
    }
    if name.starts_with('-') || name.ends_with('-') {
        return Some("must not start or end with '-'".to_string());
    }
    None
}

fn absolute_normalized(path: &Path) -> Result<PathBuf, BuildError> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(BuildError::WorkingDir)?
            .join(path)
    };

    Ok(normalize_path(&abs))
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::payload_shape::SKILL_MD_ENTRY;
    use tempfile::tempdir;
    use zip::ZipArchive;

    #[test]
    fn a_skill_manifest_is_refused_before_anything_is_written() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: test-skill\nversion: 0.1.0\nruntime: skill\n",
        )
        .unwrap();
        fs::write(dir.path().join(SKILL_MD_ENTRY), "# Skill\nGuidance.\n").unwrap();

        let out = dir.path().join("artifact.mur.zip");
        let err = build_artifact(dir.path(), &out, &[]).unwrap_err();
        assert!(matches!(err, BuildError::SkillManifest { .. }), "{err}");
        assert!(
            err.to_string()
                .ends_with("declares runtime: skill; a skill is built from a folder holding SKILL.md, not from murmur.yaml"),
            "{err}"
        );
        assert!(!out.exists(), "no zip should be created on failure");
    }

    #[test]
    fn requires_files_is_enforced_for_non_skill_role() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: test-tool\nversion: 0.1.0\nruntime: tool\nrequires_files:\n  - config.json\n  - tool.wasm\n",
        )
        .unwrap();
        fs::write(dir.path().join("tool.wasm"), b"\0asm").unwrap();

        let out = dir.path().join("artifact.mur.zip");
        let err = build_artifact(dir.path(), &out, &[]).unwrap_err();
        assert!(
            matches!(&err, BuildError::MissingRequiredFile { file, .. } if file == "config.json"),
            "expected MissingRequiredFile for config.json; got: {err}"
        );
        assert!(!out.exists(), "no zip should be created on failure");

        fs::write(dir.path().join("config.json"), "{}\n").unwrap();
        build_artifact(dir.path(), &out, &[])
            .expect("build succeeds once the declared file exists");
    }

    /// `pack_artifact_folder` refuses every folder `build_artifact` refuses, with the same
    /// error, and its bytes follow the packed files alone.
    #[test]
    fn pack_artifact_folder_matches_build_and_is_deterministic() {
        const TOOL: &str =
            "name: probe\nversion: 0.1.0\nruntime: tool\nrequires_files:\n  - tool.wasm\n";
        type Setup = fn(&Path);
        type Expected = fn(&BuildError) -> bool;
        let refusals: [(&str, Setup, Expected); 6] = [
            (
                "no murmur.yaml",
                |_| {},
                |err| matches!(err, BuildError::Manifest(ManifestError::NotFound(_))),
            ),
            (
                "runtime: skill",
                |dir| {
                    fs::write(
                        dir.join(MANIFEST_FILENAME),
                        "name: probe\nversion: 0.1.0\nruntime: skill\n",
                    )
                    .unwrap()
                },
                |err| matches!(err, BuildError::SkillManifest { .. }),
            ),
            (
                "runtime: preset",
                |dir| {
                    fs::write(
                        dir.join(MANIFEST_FILENAME),
                        "name: probe\nversion: 0.1.0\nruntime: preset\n",
                    )
                    .unwrap()
                },
                |err| matches!(err, BuildError::PresetManifest { .. }),
            ),
            (
                "missing requires_files entry",
                |dir| fs::write(dir.join(MANIFEST_FILENAME), TOOL).unwrap(),
                |err| matches!(err, BuildError::MissingRequiredFile { file, .. } if file == "tool.wasm"),
            ),
            (
                "symlinked entry",
                |dir| {
                    fs::write(dir.join(MANIFEST_FILENAME), TOOL).unwrap();
                    fs::write(dir.join("real.wasm"), b"\0asm").unwrap();
                    std::os::unix::fs::symlink(dir.join("real.wasm"), dir.join("tool.wasm"))
                        .unwrap();
                },
                |err| matches!(err, BuildError::SymlinkedRequiredFile { .. }),
            ),
            (
                "no root wasm",
                |dir| {
                    fs::write(
                        dir.join(MANIFEST_FILENAME),
                        "name: probe\nversion: 0.1.0\nruntime: tool\nrequires_files:\n  - lib/tool.wasm\n",
                    )
                    .unwrap();
                    fs::create_dir_all(dir.join("lib")).unwrap();
                    fs::write(dir.join("lib/tool.wasm"), b"\0asm").unwrap();
                },
                |err| {
                    matches!(
                        err,
                        BuildError::PayloadShape(PayloadShapeError::MissingRootWasm)
                    )
                },
            ),
        ];
        for (case, setup, expected) in refusals {
            let dir = tempdir().unwrap();
            let folder = dir.path().join("tool");
            fs::create_dir(&folder).unwrap();
            setup(&folder);
            let packed = pack_artifact_folder(&folder).expect_err(case);
            assert!(expected(&packed), "{case}: pack gave {packed}");
            let built =
                build_artifact(&folder, &dir.path().join("out.mur.zip"), &[]).expect_err(case);
            assert_eq!(packed.to_string(), built.to_string(), "{case}");
        }

        let dir = tempdir().unwrap();
        fs::write(dir.path().join(MANIFEST_FILENAME), TOOL).unwrap();
        fs::write(dir.path().join("tool.wasm"), b"\0asm first").unwrap();
        let first = pack_artifact_folder(dir.path()).unwrap();
        assert_eq!(
            first,
            pack_artifact_folder(dir.path()).unwrap(),
            "unchanged folder"
        );
        let mut archive = ZipArchive::new(std::io::Cursor::new(&first)).unwrap();
        assert!(
            archive.by_name(BUILD_INFO_FILE).is_err(),
            "no build info packed"
        );
        fs::write(dir.path().join("tool.wasm"), b"\0asm second").unwrap();
        assert_ne!(
            first,
            pack_artifact_folder(dir.path()).unwrap(),
            "changed .wasm"
        );
    }

    /// Names every entry in a built archive, in the order the packer wrote them.
    fn entry_names(archive_path: &Path) -> Vec<String> {
        let file = File::open(archive_path).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().into_owned())
            .collect()
    }

    /// `instructions.md` ships without a `requires_files:` entry exactly when the runtime reads
    /// it as the system prompt: an agent capsule that declares no prompt source.
    #[cfg(unix)]
    #[test]
    fn instructions_md_is_packed_only_when_it_is_the_default_prompt() {
        fn manifest(runtime: &str, requires: &str, inference: Option<&str>) -> String {
            let inference = inference.map_or(String::new(), |prompt| {
                format!(
                    "inference:\n  model: test-model\n{prompt}  driver:\n    artifact: murmur/driver-anthropic\n"
                )
            });
            format!(
                "name: probe\nversion: 0.1.0\nruntime: {runtime}\nexecution: static\n{requires}\
                 artifacts:\n  - name: local/my-skill\n    version: 1.0.0\n    runtime: skill\n\
                 \x20 - name: murmur/driver-anthropic\n    version: 0.1.0\n    runtime: driver\n    \
                 gateway:\n      endpoint: http://127.0.0.1:8080\n      keyless: true\n{inference}"
            )
        }
        enum Prompt {
            File,
            Absent,
            Symlink,
        }
        enum Expected {
            Entries(&'static [&'static str]),
            Symlinked,
        }
        use Expected::{Entries, Symlinked};
        let packed: &[&str] = &[MANIFEST_FILENAME, DEFAULT_SYSTEM_PROMPT_FILE];
        let not_packed: &[&str] = &[MANIFEST_FILENAME];
        let other_file: &[&str] = &[MANIFEST_FILENAME, "other.md"];
        let cases: [(&str, String, Prompt, Expected); 9] = [
            (
                "no prompt key",
                manifest("capsule", "", Some("")),
                Prompt::File,
                Entries(packed),
            ),
            (
                "system_prompt_file",
                manifest(
                    "capsule",
                    "requires_files: [other.md]\n",
                    Some("  system_prompt_file: other.md\n"),
                ),
                Prompt::File,
                Entries(other_file),
            ),
            (
                "system_prompt_artifact",
                manifest(
                    "capsule",
                    "",
                    Some("  system_prompt_artifact: local/my-skill\n"),
                ),
                Prompt::File,
                Entries(not_packed),
            ),
            (
                "blank inline system_prompt",
                manifest("capsule", "", Some("  system_prompt: \"   \"\n")),
                Prompt::File,
                Entries(packed),
            ),
            (
                "no inference block",
                manifest("capsule", "", None),
                Prompt::File,
                Entries(not_packed),
            ),
            (
                "runtime: tool",
                manifest("tool", "", Some("")),
                Prompt::File,
                Entries(not_packed),
            ),
            (
                "already in requires_files",
                manifest("capsule", "requires_files: [instructions.md]\n", Some("")),
                Prompt::File,
                Entries(packed),
            ),
            (
                "no instructions.md",
                manifest("capsule", "", Some("")),
                Prompt::Absent,
                Entries(not_packed),
            ),
            (
                "symlinked instructions.md",
                manifest("capsule", "", Some("")),
                Prompt::Symlink,
                Symlinked,
            ),
        ];
        for (label, yaml, prompt, expected) in cases {
            let dir = tempdir().unwrap();
            fs::write(dir.path().join(MANIFEST_FILENAME), &yaml).unwrap();
            fs::write(dir.path().join("other.md"), "other\n").unwrap();
            let prompt_path = dir.path().join(DEFAULT_SYSTEM_PROMPT_FILE);
            match prompt {
                Prompt::File => fs::write(&prompt_path, "Be brief.\n").unwrap(),
                Prompt::Absent => {}
                Prompt::Symlink => {
                    std::os::unix::fs::symlink(dir.path().join("other.md"), &prompt_path).unwrap()
                }
            }
            let out = dir.path().join("probe.mur.zip");
            match (build_artifact(dir.path(), &out, &[]), expected) {
                (Ok(_), Entries(want)) => {
                    let names = entry_names(&out);
                    let names: Vec<&str> = names
                        .iter()
                        .map(String::as_str)
                        .filter(|name| *name != BUILD_INFO_FILE)
                        .collect();
                    assert_eq!(names, want, "{label}");
                }
                (Err(err), Symlinked) => assert!(
                    matches!(&err, BuildError::SymlinkedRequiredFile { entry, .. } if entry == DEFAULT_SYSTEM_PROMPT_FILE),
                    "{label}: {err}"
                ),
                (Ok(_), Symlinked) => panic!("{label}: the build succeeded"),
                (Err(err), Entries(_)) => panic!("{label}: {err}"),
            }
        }
    }

    /// The shape the project's own release packaging builds by hand (`zip -j out.mur.zip
    /// murmur.yaml <name>.wasm`): a declared payload ships, and the source tree it was compiled
    /// from does not.
    #[test]
    fn packs_only_the_manifest_and_declared_files() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: hook-compact\nversion: 0.3.0\nruntime: hook\nexecution: wasm\nrequires_files:\n  - murmur_hook_compact.wasm\n",
        )
        .unwrap();
        fs::write(dir.path().join("murmur_hook_compact.wasm"), b"\0asm").unwrap();

        // Everything below is undeclared, so none of it may ship.
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/lib.rs"), "fn main() {}").unwrap();
        fs::write(dir.path().join("Cargo.toml"), "[package]\n").unwrap();
        fs::write(dir.path().join("README.md"), "# hook\n").unwrap();
        fs::write(dir.path().join(".DS_Store"), "junk").unwrap();

        let out = dir.path().join("artifact.mur.zip");
        build_artifact(dir.path(), &out, &[]).unwrap();

        assert_eq!(
            entry_names(&out),
            vec![
                PACKED_MANIFEST_ENTRY.to_string(),
                "murmur_hook_compact.wasm".to_string()
            ],
            "a curated artifact carries its manifest and its declared payload, nothing else"
        );
    }

    /// Curation is per declared entry, not per directory: declaring one file in `assets/` does
    /// not sweep in its neighbours.
    #[test]
    fn declaring_a_nested_asset_excludes_its_undeclared_siblings() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: nested\nversion: 0.1.0\nruntime: tool\nrequires_files:\n  - assets/logo.png\n  - tool.wasm\n",
        )
        .unwrap();
        fs::write(dir.path().join("tool.wasm"), b"\0asm").unwrap();
        fs::create_dir_all(dir.path().join("assets")).unwrap();
        fs::write(dir.path().join("assets/logo.png"), "png").unwrap();
        fs::write(dir.path().join("assets/other.txt"), "not declared").unwrap();

        let out = dir.path().join("artifact.mur.zip");
        build_artifact(dir.path(), &out, &[]).unwrap();

        assert_eq!(
            entry_names(&out),
            vec![
                PACKED_MANIFEST_ENTRY.to_string(),
                "assets/logo.png".to_string(),
                "tool.wasm".to_string()
            ],
            "only the declared member of assets/ ships"
        );
    }

    /// The accepted consequence of allowlist packing: an artifact that declares no companion
    /// files gets a manifest-only zip. Nothing infers a payload from the role or the name — an
    /// undeclared `.wasm` sitting in the directory is still not packed. A *wasm* artifact can no
    /// longer end up here (a manifest-only wasm payload fails the shape check, see
    /// `wasm_artifact_without_a_root_wasm_fails_before_any_zip_is_written`), so the role is
    /// declared `static`.
    #[test]
    fn empty_requires_files_packs_a_manifest_only_zip() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: undeclared\nversion: 0.1.0\nruntime: tool\nexecution: static\n",
        )
        .unwrap();
        fs::write(dir.path().join("undeclared.wasm"), b"\0asm").unwrap();
        fs::write(dir.path().join("notes.txt"), "stray").unwrap();

        let out = dir.path().join("artifact.mur.zip");
        build_artifact(dir.path(), &out, &[]).expect("nothing declared is not an error");

        assert_eq!(
            entry_names(&out),
            vec![PACKED_MANIFEST_ENTRY.to_string()],
            "nothing declared means nothing but the manifest is packed"
        );
    }

    /// A manifest that redundantly lists itself is a degenerate declaration, not a request for
    /// a duplicate entry.
    #[test]
    fn requires_files_naming_the_manifest_does_not_double_pack_it() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: redundant\nversion: 0.1.0\nruntime: tool\nexecution: static\nrequires_files:\n  - murmur.yaml\n  - payload.bin\n",
        )
        .unwrap();
        fs::write(dir.path().join("payload.bin"), "bytes").unwrap();

        let out = dir.path().join("artifact.mur.zip");
        build_artifact(dir.path(), &out, &[]).unwrap();

        assert_eq!(
            entry_names(&out),
            vec![PACKED_MANIFEST_ENTRY.to_string(), "payload.bin".to_string()],
            "the manifest is packed once regardless of how often it is declared"
        );
    }

    /// The declared-file check runs before anything is written, so a build that cannot ship its
    /// payload leaves no half-formed artifact behind.
    #[test]
    fn missing_declared_payload_fails_before_any_zip_is_written() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: hook-compact\nversion: 0.3.0\nruntime: hook\nexecution: wasm\nrequires_files:\n  - murmur_hook_compact.wasm\n",
        )
        .unwrap();

        let out = dir.path().join("artifact.mur.zip");
        let err = build_artifact(dir.path(), &out, &[]).unwrap_err();

        assert!(
            matches!(&err, BuildError::MissingRequiredFile { file, .. } if file == "murmur_hook_compact.wasm"),
            "expected MissingRequiredFile for the declared wasm; got: {err}"
        );
        assert!(!out.exists(), "no zip should be created on failure");
    }

    #[test]
    fn builds_zip_with_manifest_at_root() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: hello\nversion: 0.0.1\nruntime: wasm\nrequires_files:\n  - assets/file.txt\n  - tool.wasm\n",
        )
        .unwrap();
        fs::write(dir.path().join("tool.wasm"), b"\0asm").unwrap();
        fs::create_dir_all(dir.path().join("assets")).unwrap();
        fs::write(dir.path().join("assets/file.txt"), "ok").unwrap();

        let out = dir.path().join("artifact.mur.zip");
        build_artifact(dir.path(), &out, &[]).unwrap();

        let file = File::open(&out).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();

        let mut names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        names.sort();

        assert!(
            names.contains(&"murmur.yaml".to_string()),
            "murmur.yaml must be at archive root, got: {:?}",
            names
        );
        assert!(
            names.contains(&"assets/file.txt".to_string()),
            "nested file must be included, got: {:?}",
            names
        );

        let mut content = String::new();
        archive
            .by_name("murmur.yaml")
            .unwrap()
            .read_to_string(&mut content)
            .unwrap();
        assert!(content.contains("name: hello"));

        assert!(
            !names.iter().any(|n| n.ends_with(".mur.zip")),
            "output artifact must not appear inside zip"
        );
    }

    /// The packed-entry slot can only ever be claimed by the source manifest: a
    /// directory cannot hold two files named `MANIFEST_FILENAME`, and a same-named
    /// file in a subdirectory packs under its own relative path, not the root slot.
    #[test]
    fn source_manifest_is_the_only_root_manifest_entry() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: root\nversion: 0.0.2\nruntime: wasm\nrequires_files:\n  - tools/murmur.yaml\n  - tool.wasm\n",
        )
        .unwrap();
        fs::write(dir.path().join("tool.wasm"), b"\0asm").unwrap();
        fs::create_dir_all(dir.path().join("tools")).unwrap();
        fs::write(
            dir.path().join("tools").join(MANIFEST_FILENAME),
            "name: nested\nversion: 0.0.1\nruntime: wasm\n",
        )
        .unwrap();

        let out = dir.path().join("artifact.mur.zip");
        build_artifact(dir.path(), &out, &[]).unwrap();

        let file = File::open(&out).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        let names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();

        assert_eq!(
            names.iter().filter(|n| *n == PACKED_MANIFEST_ENTRY).count(),
            1,
            "exactly one root manifest entry expected, got: {names:?}"
        );
        assert!(
            names.contains(&"tools/murmur.yaml".to_string()),
            "a same-named nested file must keep its own path, got: {names:?}"
        );

        let mut content = String::new();
        archive
            .by_name(PACKED_MANIFEST_ENTRY)
            .unwrap()
            .read_to_string(&mut content)
            .unwrap();
        assert!(
            content.contains("name: root"),
            "packed entry must come from the root {MANIFEST_FILENAME}, got: {content}"
        );
    }

    #[test]
    fn built_artifact_round_trips_through_manifest_readers() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: roundtrip\nversion: 0.4.2\nruntime: wasm\nrequires_files:\n  - tool.wasm\n",
        )
        .unwrap();
        fs::write(dir.path().join("tool.wasm"), b"\0asm").unwrap();

        let out = dir.path().join("artifact.mur.zip");
        build_artifact(dir.path(), &out, &[]).unwrap();
        let bytes = fs::read(&out).unwrap();

        let yaml = crate::artifact::load_manifest_yaml_from_artifact_bytes(&bytes).unwrap();
        assert!(yaml.contains("name: roundtrip"));

        let manifest = crate::artifact::load_manifest_from_artifact_bytes(&bytes).unwrap();
        assert_eq!(manifest.name, "roundtrip");
        assert_eq!(manifest.version, "0.4.2");
    }

    // ── name format ─────────────────────────────────────────────────────────────────────

    /// Writes a manifest declaring `name` and builds it, returning the outcome.
    fn build_named(name: &str) -> Result<BuiltArtifact, BuildError> {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            format!("name: {name}\nversion: 0.1.0\nruntime: tool\nexecution: static\nrequires_files: []\n"),
        )
        .unwrap();

        let out = dir.path().join("artifact.mur.zip");
        let result = build_artifact(dir.path(), &out, &[]);
        if result.is_err() {
            assert!(!out.exists(), "no zip should be created on failure");
        }
        result
    }

    #[test]
    fn malformed_artifact_names_are_rejected() {
        for (name, expected_reason) in [
            ("My-Tool", "lowercase"),
            ("my tool", "lowercase"),
            ("tools/my-tool", "carries no scope"),
            ("ana/tool-x", "carries no scope"),
            ("tools\\\\my-tool", "lowercase"),
            ("my_tool", "lowercase"),
            ("-my-tool", "start or end"),
            ("my-tool-", "start or end"),
            ("''", "empty"),
        ] {
            let err = build_named(name)
                .expect_err("expected an invalid-name failure")
                .to_string();
            assert!(
                err.contains("invalid artifact name") && err.contains(expected_reason),
                "name {name:?} should be rejected as {expected_reason}; got: {err}"
            );
        }
    }

    #[test]
    fn an_over_long_artifact_name_is_rejected() {
        let name = "a".repeat(MAX_ARTIFACT_NAME_LEN + 1);
        let err = build_named(&name).unwrap_err().to_string();
        assert!(
            err.contains("at most 100 characters"),
            "expected a length rejection; got: {err}"
        );

        build_named(&"a".repeat(MAX_ARTIFACT_NAME_LEN)).expect("the bound itself is allowed");
    }

    /// The project's own artifacts are named `murmur-*`; validation is about format, never
    /// about reserving a brand prefix.
    #[test]
    fn conventional_artifact_names_including_murmur_prefixed_ones_are_accepted() {
        for name in [
            "murmur-hook-compact",
            "murmur-tool-git",
            "murmur-driver-anthropic",
            "hello-slice",
            "jsonl-line-count",
            "tool2",
        ] {
            build_named(name).unwrap_or_else(|err| panic!("{name} should build; got: {err}"));
        }
    }

    // ── structural path safety ──────────────────────────────────────────────────────────

    #[test]
    fn a_traversing_requires_files_entry_is_rejected() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("secret.txt"), "outside").unwrap();
        let source = dir.path().join("artifact");
        fs::create_dir_all(&source).unwrap();
        fs::write(
            source.join(MANIFEST_FILENAME),
            "name: traversal\nversion: 0.1.0\nruntime: tool\nexecution: static\nrequires_files:\n  - ../secret.txt\n",
        )
        .unwrap();

        let out = source.join("artifact.mur.zip");
        let err = build_artifact(&source, &out, &[]).unwrap_err();

        assert!(
            matches!(&err, BuildError::UnsafeRequiredPath { entry, reason } if entry == "../secret.txt" && reason.contains("'..'")),
            "expected UnsafeRequiredPath; got: {err}"
        );
        assert!(!out.exists(), "no zip should be created on failure");
    }

    #[test]
    fn an_absolute_requires_files_entry_is_rejected() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: absolute\nversion: 0.1.0\nruntime: tool\nexecution: static\nrequires_files:\n  - /etc/hosts\n",
        )
        .unwrap();

        let out = dir.path().join("artifact.mur.zip");
        let err = build_artifact(dir.path(), &out, &[]).unwrap_err();

        assert!(
            matches!(&err, BuildError::UnsafeRequiredPath { entry, reason } if entry == "/etc/hosts" && reason.contains("absolute")),
            "expected UnsafeRequiredPath; got: {err}"
        );
        assert!(!out.exists(), "no zip should be created on failure");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_requires_files_entry_is_rejected_without_following_it() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("real.txt"), "real bytes").unwrap();
        std::os::unix::fs::symlink(dir.path().join("real.txt"), dir.path().join("link.txt"))
            .unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: symlinked\nversion: 0.1.0\nruntime: tool\nexecution: static\nrequires_files:\n  - link.txt\n",
        )
        .unwrap();

        let out = dir.path().join("artifact.mur.zip");
        let err = build_artifact(dir.path(), &out, &[]).unwrap_err();

        assert!(
            matches!(&err, BuildError::SymlinkedRequiredFile { entry, .. } if entry == "link.txt"),
            "expected SymlinkedRequiredFile; got: {err}"
        );
        assert!(!out.exists(), "no zip should be created on failure");
    }

    /// The archive name is a rewrite of the declared path, so two distinct files can collide in
    /// the archive even though the source-path dedup sees them as different files. On unix a
    /// literal backslash is an ordinary filename character, which is exactly how the rewrite
    /// becomes lossy.
    #[cfg(unix)]
    #[test]
    fn two_declared_files_may_not_claim_the_same_archive_entry() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("sub/payload.bin"), "nested").unwrap();
        fs::write(dir.path().join("sub\\payload.bin"), "flat").unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: collision\nversion: 0.1.0\nruntime: tool\nexecution: static\nrequires_files:\n  - sub/payload.bin\n  - sub\\payload.bin\n",
        )
        .unwrap();

        let out = dir.path().join("artifact.mur.zip");
        let err = build_artifact(dir.path(), &out, &[]).unwrap_err();

        assert!(
            matches!(&err, BuildError::DuplicateArchiveEntry { entry, .. } if entry == "sub/payload.bin"),
            "expected DuplicateArchiveEntry; got: {err}"
        );
        assert!(!out.exists(), "no zip should be created on failure");
    }

    // ── payload shape ───────────────────────────────────────────────────────────────────

    #[test]
    fn wasm_artifact_without_a_root_wasm_fails_before_any_zip_is_written() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: no-payload\nversion: 0.1.0\nruntime: wasm\nrequires_files:\n  - README.md\n",
        )
        .unwrap();
        fs::write(dir.path().join("README.md"), "# docs\n").unwrap();

        let out = dir.path().join("artifact.mur.zip");
        let err = build_artifact(dir.path(), &out, &[]).unwrap_err();

        assert_eq!(
            err.to_string(),
            "missing root .wasm file (expected capsule.wasm or one root *.wasm)",
            "the build-time message is the runtime's message, verbatim"
        );
        assert!(!out.exists(), "no zip should be created on failure");
    }

    #[test]
    fn wasm_artifact_with_two_root_wasm_files_fails_with_sorted_names() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: ambiguous\nversion: 0.1.0\nruntime: hook\nexecution: wasm\nrequires_files:\n  - zeta.wasm\n  - alpha.wasm\n",
        )
        .unwrap();
        fs::write(dir.path().join("zeta.wasm"), b"\0asm").unwrap();
        fs::write(dir.path().join("alpha.wasm"), b"\0asm").unwrap();

        let out = dir.path().join("artifact.mur.zip");
        let err = build_artifact(dir.path(), &out, &[]).unwrap_err();

        assert_eq!(
            err.to_string(),
            "multiple root .wasm files found: alpha.wasm, zeta.wasm"
        );
        assert!(!out.exists(), "no zip should be created on failure");
    }

    /// `capsule.wasm` resolves the ambiguity the runtime's own selection rule resolves, so this
    /// builds — the author gets a warning about it instead (see `build_lints`).
    #[test]
    fn capsule_wasm_beside_another_root_wasm_still_builds() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: preferred\nversion: 0.1.0\nruntime: wasm\nrequires_files:\n  - capsule.wasm\n  - tool.wasm\n",
        )
        .unwrap();
        fs::write(dir.path().join("capsule.wasm"), b"\0asm").unwrap();
        fs::write(dir.path().join("tool.wasm"), b"\0asm").unwrap();

        let out = dir.path().join("artifact.mur.zip");
        build_artifact(dir.path(), &out, &[])
            .expect("capsule.wasm makes the selection unambiguous");
        assert_eq!(
            entry_names(&out),
            vec![
                PACKED_MANIFEST_ENTRY.to_string(),
                "capsule.wasm".to_string(),
                "tool.wasm".to_string()
            ]
        );
    }

    /// A manifest declaring a native tool is refused before anything is packed.
    #[test]
    fn a_native_tool_manifest_is_refused_and_no_archive_is_written() {
        for (manifest, field) in [
            ("name: nat-tool\nversion: 0.1.0\nruntime: tool\nimplementation: native\nrequires_files: []\n", "implementation"),
            ("name: nat-tool\nversion: 0.1.0\nruntime: tool\nexecution: native\nrequires_files: []\n", "execution"),
        ] {
            let dir = tempdir().unwrap();
            fs::write(dir.path().join(MANIFEST_FILENAME), manifest).unwrap();
            let out = dir.path().join("artifact.mur.zip");
            let err = build_artifact(dir.path(), &out, &[]).unwrap_err();
            let msg = err.to_string();
            assert!(
                msg.contains(&format!("artifact 'nat-tool' declares {field}: native")),
                "{msg}"
            );
            assert!(!out.exists());
        }
    }

    /// The payload-shape rule is the wasm rule. A static artifact is packed by the same curation
    /// without acquiring a `.wasm` requirement it never had.
    #[test]
    fn static_artifacts_are_not_held_to_the_wasm_payload_shape() {
        let manifest =
            "name: static-thing\nversion: 0.1.0\nruntime: tool\nexecution: static\nrequires_files: []\n";
        let dir = tempdir().unwrap();
        fs::write(dir.path().join(MANIFEST_FILENAME), manifest).unwrap();

        let out = dir.path().join("artifact.mur.zip");
        build_artifact(dir.path(), &out, &[])
            .unwrap_or_else(|err| panic!("{manifest} should build; got: {err}"));
        assert_eq!(entry_names(&out), vec![PACKED_MANIFEST_ENTRY.to_string()]);
    }

    /// Level 1 and a level 2 that moves only `murmur:tool`, enough to tell the newest fitting
    /// level from the only one.
    fn tool_levels() -> Vec<WitLevel> {
        crate::parse_wit_levels("1 murmur:tool@0.0.9\n2 murmur:tool@0.1.0\n").unwrap()
    }

    fn tool_component(version: &str) -> Vec<u8> {
        wat::parse_str(format!(
            r#"(component
                 (core module $m (func (export "run")))
                 (core instance $i (instantiate $m))
                 (func $run (canon lift (core func $i "run")))
                 (instance $iface (export "run" (func $run)))
                 (export "murmur:tool/run@{version}" (instance $iface)))"#
        ))
        .unwrap()
    }

    fn read_entry(out: &Path, name: &str) -> Vec<u8> {
        let mut archive = ZipArchive::new(File::open(out).unwrap()).unwrap();
        let mut entry = archive.by_name(name).unwrap();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        bytes
    }

    fn build_tool(wasm: &[u8], levels: &[WitLevel]) -> (tempfile::TempDir, BuiltArtifact) {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: tool-x\nversion: 0.1.0\nruntime: tool\nrequires_files:\n  - tool.wasm\n",
        )
        .unwrap();
        fs::write(dir.path().join("tool.wasm"), wasm).unwrap();
        let out = dir.path().join("artifact.mur.zip");
        let built = build_artifact(dir.path(), &out, levels).unwrap();
        (dir, built)
    }

    #[test]
    fn build_labels_a_current_tool_with_the_newest_level_it_fits() {
        let wasm = tool_component("0.1.0");
        let (dir, built) = build_tool(&wasm, &tool_levels());
        assert_eq!(built.built_at_level, Some(2));
        assert_eq!(
            entry_names(&built.path),
            vec![
                PACKED_MANIFEST_ENTRY.to_string(),
                "tool.wasm".to_string(),
                BUILD_INFO_FILE.to_string()
            ]
        );
        assert_eq!(
            read_entry(&built.path, BUILD_INFO_FILE),
            b"{\"built_at_level\":2}\n"
        );
        // The authored entries are packed byte for byte, label or not.
        assert_eq!(read_entry(&built.path, "tool.wasm"), wasm);
        assert_eq!(
            read_entry(&built.path, PACKED_MANIFEST_ENTRY),
            fs::read(dir.path().join(MANIFEST_FILENAME)).unwrap()
        );
    }

    #[test]
    fn build_labels_an_older_tool_with_the_older_level_and_one_fitting_none_with_nothing() {
        let (_dir, built) = build_tool(&tool_component("0.0.9"), &tool_levels());
        assert_eq!(built.built_at_level, Some(1));
        assert_eq!(
            read_entry(&built.path, BUILD_INFO_FILE),
            b"{\"built_at_level\":1}\n"
        );

        let (_dir, built) = build_tool(&tool_component("0.0.8"), &tool_levels());
        assert_eq!(built.built_at_level, None);
        assert_eq!(
            entry_names(&built.path),
            vec![PACKED_MANIFEST_ENTRY.to_string(), "tool.wasm".to_string()]
        );
    }

    #[test]
    fn build_labels_a_static_payload_with_the_newest_level() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: test-notes\nversion: 0.1.0\nruntime: tool\nexecution: static\nrequires_files:\n  - notes.md\n",
        )
        .unwrap();
        fs::write(dir.path().join("notes.md"), "# Notes\n").unwrap();
        let out = dir.path().join("artifact.mur.zip");
        let built = build_artifact(dir.path(), &out, &tool_levels()).unwrap();
        assert_eq!(built.built_at_level, Some(2));
        assert_eq!(
            read_entry(&out, BUILD_INFO_FILE),
            b"{\"built_at_level\":2}\n"
        );
    }

    #[test]
    fn build_refuses_an_authored_build_info_entry() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join(MANIFEST_FILENAME),
            "name: test-skill\nversion: 0.1.0\nruntime: tool\nexecution: static\nrequires_files:\n  - notes.md\n  - murmur-build.json\n",
        )
        .unwrap();
        fs::write(dir.path().join("notes.md"), "# Notes\n").unwrap();
        fs::write(
            dir.path().join("murmur-build.json"),
            "{\"built_at_level\":9}",
        )
        .unwrap();
        let out = dir.path().join("artifact.mur.zip");
        let err = build_artifact(dir.path(), &out, &tool_levels()).unwrap_err();
        assert_eq!(
            err.to_string(),
            "requires_files entry 'murmur-build.json' packs as the archive entry \
             'murmur-build.json', which is reserved for mur build"
        );
        assert!(!out.exists());
    }
}
