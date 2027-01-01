use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::Duration,
};

use capsule_runtime::precompile::{PrecompileItem, Precompiler};
use capsule_runtime::served_wit_level;
use console::style;
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use murmur_artifact::{
    is_reserved_version, load_manifest_from_artifact_bytes, load_roster, load_runtime_manifest,
    read_lockfile, requires_from_artifact_bytes, resolve_manifest_path, resolve_roster_path,
    sha256_hex, verify_roster_archive, verify_sha256, version_fit, write_lockfile_atomic,
    ArtifactMeta, ArtifactName, ArtifactRef, ArtifactRefError, FitSubject, LocalRegistry,
    LockOrigin, LockedDownload, LockedSha256, LockfileError, Manifest, MemberForm, MurmurLock,
    Registry, RegistryError, ResolvedArtifact, Roster, RosterError, VersionFit, LOCAL_SCOPE,
    LOCK_VERSION, MANIFEST_FILENAME, MURMUR_SCOPE, ROSTER_FILENAME, W_REG_005, W_REG_006,
    W_REG_008,
};
use rayon::prelude::*;
use serde::Serialize;

use crate::{
    attestation::{self, AttestationState, Expected, ExpectedRepo},
    error::{
        artifact_name_arg, artifact_name_error, local_store_miss, native_payload_refusal,
        native_tool_install_error, needs_later_mur, roster_summary_refusal, CliError, E_IO_001,
        E_IO_003, E_REG_002, E_REG_004, E_REG_005, E_REG_006,
    },
    source::{
        check_owner, check_stored_owner, github::GitHubSource, github_scope, install_resolve_error,
        install_unanswered_hint, newest_fitting, packed_manifest, resolve, select_version,
        ArtifactSource, ExplicitVersion, ResolveError, Resolved, SourceError, Sources,
        MURMUR_OWNER_ID,
    },
    wit_level::{index_level_mismatch, level_mismatch},
};

use super::manifest_error_naming_installed;

/// What an install holds a resolved payload to against its `murmur.lock` entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LockCheck {
    /// The pinned version and, for that version, the pinned bytes: a named install from the
    /// global store, which takes no version the lock does not already pin.
    VersionAndPin,
    /// The pinned bytes of the pinned version only. A different version is a new pin, so the
    /// entry follows `murmur.yaml` on a manifest install and follows the reference on a named
    /// install from a source.
    PinOnly,
    /// `mur install --frozen`: the pinned version and bytes, since the lock is never written.
    Frozen,
}

/// The hint for a payload whose bytes disagree with the `murmur.lock` pin of the same version.
const CHANGED_BYTES_HINT: &str = "the bytes served for this version changed since murmur.lock \
                                  was written; to accept the new bytes, remove this entry from \
                                  murmur.lock and install again";

/// The hint for every `--frozen` refusal: nothing is pinned or re-pinned under it.
fn frozen_hint(what: &str) -> String {
    format!("--frozen does not change murmur.lock; run `mur install` without --frozen to {what}")
}

/// Compare a resolved `name@version` with pin `sha256` against its entry in `lock`, refusing
/// with `E-REG-005` when `check` says they disagree. No lock, or no entry for `name`, is not a
/// conflict: the artifact simply isn't pinned yet. `--frozen` refuses a missing entry before
/// anything is resolved (see [`check_frozen_lock`]).
fn check_lock_entry(
    lock: Option<&MurmurLock>,
    name: &str,
    version: &str,
    sha256: &LockedSha256,
    check: LockCheck,
) -> Result<(), CliError> {
    let Some(entry) = lock.and_then(|lock| lock.artifact_for(name)) else {
        return Ok(());
    };
    let conflict = |message: String, hint: String| {
        Err(CliError::with_hint(
            E_REG_005,
            format!("murmur.lock conflict for '{name}': {message}"),
            hint,
        ))
    };
    if let Some(message) = entry.same_version_conflict_with(version, sha256) {
        return conflict(message, CHANGED_BYTES_HINT.to_string());
    }
    if check != LockCheck::PinOnly {
        if let Some(message) = entry.conflict_with(version, sha256) {
            let hint = if check == LockCheck::Frozen {
                frozen_hint(&format!("take {version}"))
            } else {
                format!(
                    "to move {name} to {version}, change its version in murmur.yaml and run \
                     `mur install`"
                )
            };
            return conflict(message, hint);
        }
    }
    Ok(())
}

/// [`check_lock_entry`] against the `murmur.lock` at `lock_path`, read now.
fn check_lock_conflict(
    lock_path: &Path,
    name: &str,
    version: &str,
    sha256: &LockedSha256,
    check: LockCheck,
) -> Result<(), CliError> {
    let lock = read_lock_if_any(lock_path)?;
    check_lock_entry(lock.as_ref(), name, version, sha256, check)
}

/// `E-REG-005` for the whole `mur install --frozen` before anything is fetched or written: there
/// is no `murmur.lock`, or a declared artifact has no entry in it, or its `murmur.yaml` version is
/// not the one its entry pins.
fn check_frozen_lock(
    lock: Option<&MurmurLock>,
    lock_path: &Path,
    names: &[ArtifactName],
    artifacts: &[&murmur_artifact::RuntimeArtifact],
) -> Result<(), CliError> {
    let Some(lock) = lock else {
        return Err(CliError::with_hint(
            E_REG_005,
            format!(
                "--frozen installs what murmur.lock pins, but there is no murmur.lock at {}",
                lock_path.display()
            ),
            frozen_hint("write it"),
        ));
    };
    for (name, artifact) in names.iter().zip(artifacts) {
        let Some(entry) = lock.artifact_for(name.as_str()) else {
            return Err(CliError::with_hint(
                E_REG_005,
                format!(
                    "murmur.lock has no entry for '{name}', which murmur.yaml declares at {}",
                    artifact.version
                ),
                frozen_hint(&format!("pin {name}@{}", artifact.version)),
            ));
        };
        if entry.resolved_version != artifact.version {
            return Err(CliError::with_hint(
                E_REG_005,
                format!(
                    "murmur.lock conflict for '{name}': pinned {name}@{}, but {name}@{} was \
                     resolved",
                    entry.resolved_version, artifact.version
                ),
                frozen_hint(&format!("take {}", artifact.version)),
            ));
        }
    }
    Ok(())
}

/// A store write or read of `name@version` refused, as the CLI error naming it: the native-tool
/// refusal is `E-REG-012` with the version in hand, every other error maps as usual.
fn store_error(error: RegistryError, name: &str, version: &str) -> CliError {
    match error {
        RegistryError::NativeTool { field, .. } => native_tool_install_error(name, version, &field),
        error => CliError::from(error),
    }
}

/// The project's `murmur.lock`, or `None` when there is none yet.
fn read_lock_if_any(lock_path: &Path) -> Result<Option<MurmurLock>, CliError> {
    match read_lockfile(lock_path) {
        Ok(lock) => Ok(Some(lock)),
        Err(LockfileError::NotFound(_)) => Ok(None),
        Err(err) => Err(super::lockfile_error_to_cli(err)),
    }
}

/// Upsert a single artifact's entry into `murmur.lock` at `lock_path` as operator-declared,
/// creating the lockfile if it doesn't exist yet and preserving every other pre-existing entry.
/// `owner_id`, the GitHub owner id of the source that served the payload, is recorded on the
/// entry when known; an entry keeps the id it has otherwise. `signer` replaces the entry's
/// `signer` either way: it describes the bytes now pinned, so `None` clears an earlier one.
/// `download`, where the payload was downloaded, is recorded when given; otherwise the entry keeps
/// the location an unchanged pin recorded, and a changed pin has none.
///
/// Returns the line announcing the adoption when the entry was a `manage.pull()` pin, for the
/// caller to print once nothing else is drawing on the terminal.
fn upsert_lock_entry(
    lock_path: &Path,
    name: &str,
    version: &str,
    sha256: LockedSha256,
    owner_id: Option<u64>,
    signer: Option<&str>,
    download: Option<LockedDownload>,
) -> Result<Option<String>, CliError> {
    let mut lock = read_lock_if_any(lock_path)?.unwrap_or_else(|| MurmurLock {
        lock_version: LOCK_VERSION,
        artifacts: Vec::new(),
    });
    let adoption = pin_in_lock(&mut lock, name, version, sha256, owner_id, signer, download);
    write_lockfile_atomic(lock_path, &lock).map_err(super::lockfile_error_to_cli)?;
    Ok(adoption)
}

/// The in-memory half of [`upsert_lock_entry`]: `lock` pinned as that function describes, nothing
/// written.
fn pin_in_lock(
    lock: &mut MurmurLock,
    name: &str,
    version: &str,
    sha256: LockedSha256,
    owner_id: Option<u64>,
    signer: Option<&str>,
    download: Option<LockedDownload>,
) -> Option<String> {
    let previous = lock.upsert(name, version, sha256, LockOrigin::Operator);
    if let Some(owner_id) = owner_id {
        lock.set_owner_id(name, owner_id);
    }
    lock.set_signer(name, signer.map(str::to_string));
    if download.is_some() {
        lock.set_download(name, download);
    }
    match previous {
        Some(LockOrigin::Runtime { session }) => Some(format!(
            "Adopted {name}@{version} as operator-declared (it was pulled at runtime by session \
             {session})"
        )),
        Some(LockOrigin::Operator) | None => None,
    }
}

/// Print each line announcing a `murmur.lock` change — an `Updated` line or an adoption line
/// [`upsert_lock_entry`] returned — once the progress bars are finished.
fn print_lock_changes(lines: &[String]) {
    for line in lines {
        capsule_runtime::report_println!("{line}");
    }
}

// ─── attestation ─────────────────────────────────────────────────────────────

/// The owner id the attestation of a stored `name` is held to: [`MURMUR_OWNER_ID`] for the
/// `murmur` scope, else the owner id the stored payload records, else the one its `murmur.lock`
/// entry records.
pub(crate) fn stored_owner_expectation(
    name: &ArtifactName,
    stored_owner: Option<u64>,
    lock: Option<&MurmurLock>,
) -> Option<u64> {
    if name.scope() == MURMUR_SCOPE {
        return Some(MURMUR_OWNER_ID);
    }
    stored_owner.or_else(|| {
        lock.and_then(|lock| lock.artifact_for(name.as_str()))
            .and_then(|entry| entry.owner_id)
    })
}

/// Verify, offline, the attestation `store` (named `store_label` in messages) keeps beside
/// `name@version` against the stored payload's `sha256`, with no repository to compare. Returns the
/// state and the bundle to keep, `Some` only when it verified; a bundle that does not verify is
/// `E-REG-016`. A `local/` artifact is never checked.
pub(crate) fn check_stored_attestation(
    store: &LocalRegistry,
    store_label: &str,
    name: &ArtifactName,
    version: &str,
    sha256: &str,
    stored_owner: Option<u64>,
    lock: Option<&MurmurLock>,
) -> Result<(AttestationState, Option<bytes::Bytes>), CliError> {
    if name.is_local() {
        return Ok((AttestationState::Absent, None));
    }
    let Some(bundle) = store
        .read_attestation(name, version)
        .map_err(|error| store_error(error, name.as_str(), version))?
    else {
        return Ok((AttestationState::Absent, None));
    };
    let root = attestation::trusted_root()?;
    let expected = Expected {
        sha256,
        owner_id: stored_owner_expectation(name, stored_owner, lock),
        repo: None,
    };
    match attestation::assess(Some(&bundle), &expected, root) {
        Ok(state) => {
            let keep = matches!(state, AttestationState::Verified { .. }).then_some(bundle);
            Ok((state, keep))
        }
        Err(reason) => Err(attestation::refusal(
            &format!("{name}@{version}"),
            store_label,
            &reason,
        )),
    }
}

/// The `warning[W-REG-005]` and `warning[W-REG-006]` lines, each followed by its link line, for
/// an install of `name@version` from `origin` whose attestation is `state`, given the `signer`
/// its `murmur.lock` entry recorded. None for a `local/` artifact.
pub(crate) fn attestation_warnings(
    name: &ArtifactName,
    version: &str,
    origin: &str,
    state: &AttestationState,
    recorded: Option<&str>,
) -> Vec<String> {
    if name.is_local() {
        return Vec::new();
    }
    let target = format!("{name}@{version}");
    let mut lines = Vec::new();
    let mut warn = |code: &str, text: String| {
        lines.push(format!("warning[{code}]: {text}"));
        lines.push(format!(
            "  \u{2192} {}",
            murmur_artifact::registry_warning_link(code)
        ));
    };
    match state {
        AttestationState::Absent => warn(
            W_REG_005,
            format!(
                "{target} from {origin} has no attestation; installed without proof of who \
                 published it"
            ),
        ),
        AttestationState::Unverifiable(reason) => warn(
            W_REG_005,
            format!(
                "{target} from {origin} has an attestation in a form this mur does not verify \
                 ({reason}); installed without proof of who published it"
            ),
        ),
        AttestationState::Verified { .. } => {}
    }
    match (state, recorded) {
        (AttestationState::Verified { signer }, Some(recorded)) if signer != recorded => warn(
            W_REG_006,
            format!("{target} is attested by {signer}; murmur.lock recorded {recorded}"),
        ),
        (AttestationState::Absent | AttestationState::Unverifiable(_), Some(recorded)) => warn(
            W_REG_006,
            format!(
                "{target} has no attestation; murmur.lock recorded it as attested by {recorded}"
            ),
        ),
        _ => {}
    }
    lines
}

/// Print warning lines to stderr.
pub(crate) fn print_warnings(lines: &[String]) {
    for line in lines {
        capsule_runtime::report_eprintln!("{line}");
    }
}

/// `, attested by <signer>` for a verified attestation, else nothing: the tail of an `Installed`
/// line.
fn attested_suffix(state: &AttestationState) -> String {
    state
        .signer()
        .map(|signer| format!(", attested by {signer}"))
        .unwrap_or_default()
}

/// The `signer` `lock_path`'s entry for `name` records, read now.
fn recorded_signer(lock_path: Option<&Path>, name: &str) -> Result<Option<String>, CliError> {
    let Some(lock_path) = lock_path else {
        return Ok(None);
    };
    Ok(read_lock_if_any(lock_path)?.and_then(|lock| {
        lock.artifact_for(name)
            .and_then(|entry| entry.signer.clone())
    }))
}

// ─── source helpers ──────────────────────────────────────────────────────────

/// The [`ArtifactMeta`] of a payload a source served as `name@version`, recording the source's
/// `owner_id` when known.
pub(crate) fn source_meta(
    name: &ArtifactName,
    version: &str,
    manifest: &Manifest,
    owner_id: Option<u64>,
) -> ArtifactMeta {
    ArtifactMeta {
        name: name.clone(),
        version: version.to_string(),
        runtime: manifest.registry_runtime(),
        artifact_runtime: manifest.runtime.clone(),
        description: None,
        tags: Vec::new(),
        wit_contracts: None,
        owner_id,
        built_at_level: None,
    }
}

/// Keep a copy of a payload a project install received from a source in the global store, so the
/// next project that pins the same version copies it with no request. Skipped when the global
/// store already holds `meta`'s version or is `written`, the store just written. A copy that
/// cannot be written fails nothing: it is returned as the `warning[W-REG-008]` line and its link
/// line, for the caller to print.
fn keep_in_global_store(
    written: &LocalRegistry,
    meta: &ArtifactMeta,
    bytes: &[u8],
    sha256: &str,
    bundle: Option<&[u8]>,
) -> Vec<String> {
    let outcome = match LocalRegistry::from_default_home() {
        Err(error) => Err(format!("~/.murmur/artifacts: {error}")),
        Ok(global)
            if global.root() == written.root()
                || global.artifact_path_for(&meta.name, &meta.version).exists() =>
        {
            Ok(())
        }
        Ok(global) => global
            .store_installed_attested(meta.clone(), bytes, sha256, bundle)
            .map_err(|error| format!("{}: {error}", global.root().display())),
    };
    match outcome {
        Ok(()) => Vec::new(),
        Err(error) => vec![
            format!(
                "warning[{W_REG_008}]: could not keep {}@{} in the global store {error}",
                meta.name, meta.version
            ),
            format!(
                "  \u{2192} {}",
                murmur_artifact::registry_warning_link(W_REG_008)
            ),
        ],
    }
}

/// What `murmur.lock` is to a payload an install stores.
#[derive(Clone, Copy)]
enum LockRole<'a> {
    /// The lock at this path pins the payload: its entry is checked, then written.
    Pin(&'a Path),
    /// The lock at this path holds the payload to its entry for the same version, and is never
    /// written: a roster member.
    Hold(&'a Path),
    /// No lock is checked or written: a global install, or a capsule's pin.
    Ignore,
}

impl<'a> LockRole<'a> {
    /// [`LockRole::Pin`] for a project install, [`LockRole::Ignore`] for a global one.
    fn pin_in(lock_path: Option<&'a Path>) -> Self {
        lock_path.map_or(Self::Ignore, Self::Pin)
    }

    /// The lock this role reads, whether or not it writes it.
    fn path(self) -> Option<&'a Path> {
        match self {
            Self::Pin(path) | Self::Hold(path) => Some(path),
            Self::Ignore => None,
        }
    }
}

/// Where and on what terms an install stores a payload, beyond the store itself.
#[derive(Clone, Copy)]
struct Target<'a> {
    lock: LockRole<'a>,
    /// Keep a copy of a payload received from a source in the global store
    /// ([`keep_in_global_store`]): a project install.
    keep_global: bool,
    /// `<scope>/<name>@<version>` of the capsule whose pin this payload is.
    pinned_by: Option<&'a str>,
    /// The sha256 the payload's bytes must have: a roster's private member pins it in its own
    /// `murmur.lock`.
    digest: Option<&'a str>,
}

impl<'a> Target<'a> {
    /// A named reference: pinned in, and kept globally for, the project whose lock is
    /// `lock_path`; neither for a global install.
    fn named(lock_path: Option<&'a Path>) -> Self {
        Self {
            lock: LockRole::pin_in(lock_path),
            keep_global: lock_path.is_some(),
            pinned_by: None,
            digest: None,
        }
    }

    /// ` (pinned by <capsule>)`, the tail of a pin's `Installed` line; empty otherwise.
    fn pinned_suffix(&self) -> String {
        self.pinned_by
            .map(|capsule| format!(" (pinned by {capsule})"))
            .unwrap_or_default()
    }
}

/// Store a payload `name`'s source served and checked, on the terms `target` gives.
fn install_resolved(
    local_registry: &LocalRegistry,
    name: &ArtifactName,
    resolved: Resolved,
    target: Target<'_>,
) -> Result<Stored, CliError> {
    let meta = source_meta(
        name,
        &resolved.version,
        &resolved.manifest,
        Some(resolved.owner_id),
    );
    let (recorded, kept) = store_and_pin(
        local_registry,
        meta,
        &resolved.bytes,
        &resolved.sha256,
        target,
        &resolved.attestation,
        resolved.bundle.as_deref(),
        resolved.download,
    )?;
    capsule_runtime::report_println!(
        "Installed {name}@{} from {}{}{}",
        resolved.version,
        resolved.source,
        attested_suffix(&resolved.attestation),
        target.pinned_suffix()
    );
    print_warnings(&attestation_warnings(
        name,
        &resolved.version,
        &resolved.source,
        &resolved.attestation,
        recorded.as_deref(),
    ));
    print_warnings(&kept);
    Ok(Stored {
        name: name.to_string(),
        version: resolved.version,
        payload: resolved.bytes,
        pinned_by: target.pinned_by.map(str::to_string),
    })
}

/// Write `meta`'s payload, which a source served, to `local_registry`, with `bundle` beside it
/// when its attestation verified. The lock `target` reads holds a payload of the version it pins
/// to the pinned bytes, refusing a disagreement with `E-REG-005` before anything is stored; a
/// [`LockRole::Pin`] lock then pins it with the owner id `meta` records, the signer `attestation`
/// names and the `download` location, another version re-pinning. A copy is kept in the global
/// store ([`keep_in_global_store`]) when `target` says so.
///
/// Returns the `signer` the lock entry recorded before this pin, for the signer-change warning,
/// and the warning lines of a copy the global store did not take.
#[allow(clippy::too_many_arguments)]
fn store_and_pin(
    local_registry: &LocalRegistry,
    meta: ArtifactMeta,
    bytes: &[u8],
    sha256: &str,
    target: Target<'_>,
    attestation: &AttestationState,
    bundle: Option<&[u8]>,
    download: Option<LockedDownload>,
) -> Result<(Option<String>, Vec<String>), CliError> {
    let pin = LockedSha256::any(sha256);
    let name = meta.name.to_string();
    let version = meta.version.clone();
    let owner_id = meta.owner_id;
    let recorded = recorded_signer(target.lock.path(), &name)?;
    if let Some(lock_path) = target.lock.path() {
        check_lock_conflict(lock_path, &name, &version, &pin, LockCheck::PinOnly)?;
    }
    local_registry
        .store_installed_attested(meta.clone(), bytes, sha256, bundle)
        .map_err(|error| store_error(error, &name, &version))?;
    let kept = if target.keep_global {
        keep_in_global_store(local_registry, &meta, bytes, sha256, bundle)
    } else {
        Vec::new()
    };
    if let LockRole::Pin(lock_path) = target.lock {
        if let Some(adoption) = upsert_lock_entry(
            lock_path,
            &name,
            &version,
            pin,
            owner_id,
            attestation.signer(),
            download,
        )? {
            capsule_runtime::report_println!("{adoption}");
        }
    }
    Ok((recorded, kept))
}

/// `mur install github:<owner>/<repo>@<tag>`: every `.mur.zip` of that release, each filed under
/// its packed name in the owner's scope. The owner id is checked against `lock` and, for the
/// `murmur` scope, the compiled-in one before any payload is downloaded.
///
/// An asset that fails does not stop the ones after it. Each payload stored is pushed onto
/// `stored`, so the stored ones are there to compile when this returns an error; once every asset
/// was tried, the report names each failed asset and the error counts them.
fn install_github_release(
    owner: &str,
    repo: &str,
    tag: &str,
    store: &LocalRegistry,
    lock_path: Option<&Path>,
    batch: &mut Batch,
) -> Result<(), RefError> {
    let scope = github_scope(owner, repo)?;
    let sources = Sources::load()?;
    sources.check_scope(&scope, &format!("github:{owner}/{repo}@{tag}"))?;
    let token = sources.token_for(owner, repo);
    let source = GitHubSource::new(owner, repo, &scope, token);
    let label = source.label().to_string();
    let lock = match lock_path {
        Some(lock_path) => read_lock_if_any(lock_path)?,
        None => None,
    };
    let unanswered = |error: SourceError| match error {
        SourceError::RateLimited { .. } => CliError::with_hint(
            E_REG_006,
            format!("could not look up {label}: {}", error.reason()),
            install_unanswered_hint(&error, &format!("github:{owner}/{repo}@{tag}")),
        ),
        error => CliError::new(E_IO_003, format!("{label}: {}", error.reason())),
    };

    let owner_id = source.owner_id().map_err(unanswered)?;
    check_owner(
        &source,
        owner_id,
        lock.as_ref(),
        &format!("github:{owner}/{repo}@{tag}"),
    )
    .map_err(CliError::from)?;
    let payloads = source.release_payloads(tag).map_err(unanswered)?;
    let total = payloads.len();
    let mut failures = Vec::new();
    for payload in payloads {
        let install = || -> Result<(Stored, Option<CapsulePins>), RefError> {
            let manifest = load_manifest_from_artifact_bytes(&payload.bytes).map_err(|error| {
                native_payload_refusal(&error, &scope, &payload.bytes).unwrap_or_else(|| {
                    CliError::new(
                        E_IO_003,
                        format!(
                            "{} from {label} is not a valid .mur.zip artifact: {error}",
                            payload.file
                        ),
                    )
                })
            })?;
            let name = ArtifactName::from_parts(&scope, &manifest.name).map_err(|error| {
                CliError::new(
                    E_IO_003,
                    format!(
                        "an asset from {label} cannot be stored in the '{scope}' scope: {error}"
                    ),
                )
            })?;
            let version = manifest.version.clone();
            let sha256 = sha256_hex(&payload.bytes);
            let bundle_file = format!("{}{}", payload.file, attestation::BUNDLE_SUFFIX);
            let bundle = match source.fetch(tag, &bundle_file) {
                Ok(bundle) => Some(bundle),
                Err(SourceError::NotFound(_)) => None,
                Err(error) => return Err(unanswered(error).into()),
            };
            let state = match &bundle {
                None => AttestationState::Absent,
                Some(bundle) => {
                    let expected = Expected {
                        sha256: &sha256,
                        owner_id: Some(owner_id),
                        repo: Some(ExpectedRepo {
                            name: source.repo(),
                            id: source.repo_id().map_err(unanswered)?,
                        }),
                    };
                    attestation::assess(
                        Some(bundle),
                        &expected,
                        attestation::trusted_root().map_err(CliError::from)?,
                    )
                    .map_err(|reason| {
                        attestation::refusal(&format!("{name}@{version}"), &label, &reason)
                    })?
                }
            };
            let download = source
                .asset_id(tag, &payload.file)
                .map(|asset_id| LockedDownload {
                    source: label.clone(),
                    release: tag.to_string(),
                    file: payload.file.clone(),
                    asset_id,
                    attestation_asset_id: bundle
                        .as_ref()
                        .and_then(|_| source.asset_id(tag, &bundle_file)),
                });
            let pins = checked_pins(&name, &version, &payload.bytes, store)?;
            let keep = bundle.filter(|_| matches!(state, AttestationState::Verified { .. }));
            let meta = source_meta(&name, &version, &manifest, Some(owner_id));
            let (recorded, kept) = store_and_pin(
                store,
                meta,
                &payload.bytes,
                &sha256,
                Target::named(lock_path),
                &state,
                keep.as_deref(),
                download,
            )?;
            capsule_runtime::report_println!(
                "Installed {name}@{version} from {label}{}",
                attested_suffix(&state)
            );
            print_warnings(&attestation_warnings(
                &name,
                &version,
                &label,
                &state,
                recorded.as_deref(),
            ));
            print_warnings(&kept);
            Ok((
                Stored {
                    name: name.to_string(),
                    version,
                    payload: payload.bytes.clone(),
                    pinned_by: None,
                },
                pins,
            ))
        };
        match install() {
            Ok((installed, pins)) => batch.add(installed, pins, store, lock_path),
            Err(error) => failures.push(error.naming(&payload.file)),
        }
    }
    if failures.is_empty() {
        return Ok(());
    }

    capsule_runtime::report_eprintln!();
    capsule_runtime::report_eprintln!(
        "{} of {total} assets of github:{owner}/{repo}@{tag} failed to install:",
        failures.len()
    );
    for failure in &failures {
        failure.print();
    }
    let summary = CliError::new(
        failures[0].error.code,
        format!(
            "{} of {total} assets of github:{owner}/{repo}@{tag} failed to install",
            failures.len()
        ),
    );
    Err(RefError::Assets {
        summary,
        assets: failures,
    })
}

/// The one [`Precompiler`] an install command stores forms with, or `None` under
/// `--no-precompile` or when no engine can be built. `project_root` is the project whose store is
/// being installed into: its capsules' writable roots default to `<project_root>/workdir`, the
/// directory `stage_session` checks a form against, so forms are withheld from a murmur home that
/// directory could reach. `None` for the global store, which no one capsule stages from.
fn build_precompiler(no_precompile: bool, project_root: Option<&Path>) -> Option<Precompiler> {
    if no_precompile {
        return None;
    }
    let capsule_writable = project_root.map(|root| root.join("workdir"));
    Precompiler::new(capsule_writable.as_deref())
}

/// A payload an install stored as `name@version`, held until the command compiles everything it
/// stored as one batch.
pub(crate) struct Stored {
    name: String,
    version: String,
    payload: bytes::Bytes,
    /// `<scope>/<name>@<version>` of the capsule whose pin brought this payload in.
    pinned_by: Option<String>,
}

impl Stored {
    fn item(&self) -> PrecompileItem<'_> {
        PrecompileItem {
            name: &self.name,
            version: &self.version,
            payload: &self.payload,
        }
    }
}

/// Prints the credential block of each payload in `stored` that declares one
/// ([`super::credential_needs::print_credential_needs`]), in install order. Called last on every
/// exit of the commands that store [`Stored`] payloads, so the blocks are the last lines on stdout.
fn print_stored_credential_needs(stored: &[Stored]) {
    super::credential_needs::print_credential_needs(
        stored
            .iter()
            .map(|item| (item.name.as_str(), item.version.as_str(), &item.payload[..])),
    );
}

/// Stores the compiled forms of every payload in `stored` as one batch, with the precompiler
/// [`build_precompiler`] gives for `no_precompile` and `project_root`. The outcomes are
/// deliberately dropped: a form that is not stored only means the first launch compiles, so it
/// never changes what install prints or how it exits. Builds no engine when `stored` is empty.
fn compile_stored<'a>(
    stored: impl IntoIterator<Item = PrecompileItem<'a>>,
    no_precompile: bool,
    project_root: Option<&Path>,
) {
    let items: Vec<PrecompileItem<'_>> = stored.into_iter().collect();
    if items.is_empty() {
        return;
    }
    if let Some(precompiler) = build_precompiler(no_precompile, project_root) {
        let _ = precompiler.precompile_all(&items);
    }
}

/// Fetches the program downloads each payload in `stored` pins for this host
/// ([`super::pinned_programs::fetch_pinned_downloads`]), after it is stored and pinned, printing
/// what each did. Returns each failure with the `name@version` it belongs to.
fn fetch_pinned_for(stored: &[Stored]) -> Vec<(String, CliError)> {
    let mut failures = Vec::new();
    for item in stored {
        let outcome = super::pinned_programs::fetch_pinned_downloads(
            &item.name,
            &item.version,
            &item.payload,
        );
        for line in &outcome.lines {
            capsule_runtime::report_println!("{line}");
        }
        if let Some(failure) = outcome.failure {
            failures.push((format!("{}@{}", item.name, item.version), failure));
        }
    }
    failures
}

/// Prints the pinned downloads that failed, each under the artifact it belongs to.
fn report_pinned_failures(failures: &[(String, CliError)]) {
    capsule_runtime::report_eprintln!();
    capsule_runtime::report_eprintln!(
        "{} pinned download{} failed:",
        failures.len(),
        if failures.len() == 1 { "" } else { "s" }
    );
    for (artifact, error) in failures {
        capsule_runtime::report_eprintln!();
        capsule_runtime::report_eprintln!("  {artifact}");
        for line in error.to_string().lines() {
            capsule_runtime::report_eprintln!("    {line}");
        }
    }
}

/// Keeps the host facts of the `capabilities.shell.allow` binaries of the manifest at
/// `project_root`, as `mur run` without `--workdir` would derive them, so the project's first
/// launch keeps them instead of running each interpreter. Prints one line when at least one is
/// kept. Never fails and never writes to standard error: a manifest that does not load, an
/// unusable home or cache, or a binary that cannot be examined only means fewer entries, which
/// that launch works out itself. Nothing runs under `--no-precompile` or without a project.
fn keep_host_facts(no_precompile: bool, project_root: Option<&Path>) {
    let Some(root) = project_root.filter(|_| !no_precompile) else {
        return;
    };
    let Ok(manifest) = load_runtime_manifest(&resolve_manifest_path(root)) else {
        return;
    };
    let policy = capsule_runtime::capability_policy_from_runtime_manifest(&manifest);
    let Ok(placement) =
        capsule_runtime::runtime_dir_placement(&super::run::workdir_root(root, None))
    else {
        return;
    };
    let kept = capsule_runtime::keep_host_facts(
        &policy.shell_allow,
        &policy.shell_staged_runtime,
        &capsule_runtime::capsule_writable_roots(&placement),
        &capsule_runtime::HostFactsCache::in_murmur_home(),
    )
    .kept;
    if kept > 0 {
        let noun = if kept == 1 { "binary" } else { "binaries" };
        capsule_runtime::report_println!("Kept host facts for {kept} allowlisted {noun}");
    }
}

/// Writes the shared cl100k token table, as `mur precompile` does, unless `--no-precompile`.
fn keep_token_table(no_precompile: bool) {
    if !no_precompile {
        super::precompile::keep_token_table();
    }
}

// ─── spinner helpers (mirrors deploy.rs) ─────────────────────────────────────

fn add_pending(
    multi: &MultiProgress,
    style: &ProgressStyle,
    msg: impl Into<String>,
) -> ProgressBar {
    let pb = multi.add(ProgressBar::new_spinner());
    pb.set_style(style.clone());
    pb.set_message(msg.into());
    pb
}

fn activate_step(pb: &ProgressBar, style: &ProgressStyle, msg: impl Into<String>) {
    pb.set_style(style.clone());
    pb.set_message(msg.into());
    pb.enable_steady_tick(Duration::from_millis(80));
}

fn finish_step(pb: &ProgressBar, style: &ProgressStyle, msg: impl Into<String>) {
    pb.set_style(style.clone());
    pb.finish_with_message(msg.into());
}

fn abandon_step(pb: &ProgressBar, style: &ProgressStyle, msg: impl Into<String>) {
    pb.set_style(style.clone());
    pb.abandon_with_message(msg.into());
}

pub(crate) fn format_bytes(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.0} MB", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.0} KB", n as f64 / 1_000.0)
    } else {
        format!("{n} B")
    }
}

/// What `mur install --json` prints, as its one line on stdout.
#[derive(Debug, Default, Serialize)]
struct InstallReport {
    /// Every artifact this command stored, in install order.
    installed: Vec<InstalledArtifact>,
    /// Every failure, in the order the text report names them.
    failed: Vec<FailedInstall>,
}

/// One stored artifact of an [`InstallReport`].
#[derive(Debug, Serialize)]
struct InstalledArtifact {
    name: String,
    version: String,
    /// `<scope>/<name>@<version>` of the capsule whose pin this is; omitted for anything else.
    #[serde(skip_serializing_if = "Option::is_none")]
    pinned_by: Option<String>,
}

/// One failure of an [`InstallReport`]: the [`CliError`]'s fields, and what it belongs to.
#[derive(Debug, Serialize)]
struct FailedInstall {
    /// `name@version`, the reference as given, a release asset's file name, a roster member or a
    /// capsule's pin; `None` for a refusal of the whole command.
    subject: Option<String>,
    /// `<scope>/<name>@<version>` of the capsule whose pin `subject` is; omitted otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pinned_by: Option<String>,
    stage: FailedStage,
    code: &'static str,
    message: String,
    hint: Option<String>,
}

/// Which step of an install a [`FailedInstall`] failed at.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum FailedStage {
    /// Resolving, fetching, checking or storing the artifact.
    Install,
    /// A program download the stored artifact pins.
    PinnedDownload,
}

impl InstallReport {
    fn fail(&mut self, subject: Option<String>, stage: FailedStage, error: &CliError) {
        self.fail_pinned(subject, None, stage, error);
    }

    fn fail_pinned(
        &mut self,
        subject: Option<String>,
        pinned_by: Option<String>,
        stage: FailedStage,
        error: &CliError,
    ) {
        self.failed.push(FailedInstall {
            subject,
            pinned_by,
            stage,
            code: error.code,
            message: error.message.clone(),
            hint: error.hint.clone(),
        });
    }

    fn stored(&mut self, stored: &[Stored]) {
        self.installed
            .extend(stored.iter().map(|item| InstalledArtifact {
                name: item.name.clone(),
                version: item.version.clone(),
                pinned_by: item.pinned_by.clone(),
            }));
    }

    fn pinned_failed(&mut self, failures: &[(String, CliError)]) {
        for (artifact, error) in failures {
            self.fail(Some(artifact.clone()), FailedStage::PinnedDownload, error);
        }
    }

    /// Records each of `failures` as an install failure.
    fn failed(&mut self, failures: &[Failure]) {
        for failure in failures {
            self.fail_pinned(
                Some(failure.subject.clone()),
                failure.pinned_by.clone(),
                FailedStage::Install,
                &failure.error,
            );
        }
    }

    /// Records the failure of the reference `text`, each failed asset on its own for a `github:`
    /// release and the pin for a capsule a pin refused, and returns the one error that names it.
    fn reference_failed(&mut self, text: &str, error: RefError) -> CliError {
        match error {
            RefError::Whole(error) => {
                self.fail(Some(text.to_string()), FailedStage::Install, &error);
                error
            }
            RefError::Pin(failure) => {
                self.failed(std::slice::from_ref(&failure));
                failure.error
            }
            RefError::Assets { summary, assets } => {
                self.failed(&assets);
                summary
            }
        }
    }
}

/// One subject that failed to install: a release asset, a roster member or a capsule's pin.
struct Failure {
    /// What the report names: an asset's file name or `<scope>/<name>@<version>`.
    subject: String,
    /// `<scope>/<name>@<version>` of the capsule whose pin `subject` is.
    pinned_by: Option<String>,
    error: CliError,
}

impl Failure {
    /// Prints the subject, and the capsule that pins it, with the error indented under them.
    fn print(&self) {
        capsule_runtime::report_eprintln!();
        match &self.pinned_by {
            Some(capsule) => {
                capsule_runtime::report_eprintln!("  {} (pinned by {capsule})", self.subject)
            }
            None => capsule_runtime::report_eprintln!("  {}", self.subject),
        }
        for line in self.error.to_string().lines() {
            capsule_runtime::report_eprintln!("    {line}");
        }
    }
}

/// Why one reference failed to install.
enum RefError {
    Whole(CliError),
    /// A capsule was refused, before anything of it was stored, for one of its pins.
    Pin(Failure),
    /// Assets of a `github:` release failed, each already reported to stderr with its error;
    /// `summary` counts them.
    Assets {
        summary: CliError,
        assets: Vec<Failure>,
    },
}

impl RefError {
    /// The failure of `subject`, or of the pin that refused it.
    fn naming(self, subject: &str) -> Failure {
        match self {
            Self::Pin(failure) => failure,
            Self::Whole(error) | Self::Assets { summary: error, .. } => Failure {
                subject: subject.to_string(),
                pinned_by: None,
                error,
            },
        }
    }
}

impl From<CliError> for RefError {
    fn from(error: CliError) -> Self {
        Self::Whole(error)
    }
}

/// How an install that got under way ended.
enum Ended {
    Installed,
    /// The failures are reported on stderr already; the process exits 1.
    Reported,
    /// One error, which `main` prints.
    Failed(CliError),
}

/// `mur install [<ref>...]`: the manifest's artifacts with no reference, else each reference in
/// the order given. `frozen` holds the manifest install to exactly what `murmur.lock` pins and
/// never writes the lock; clap accepts it only with no reference and no `-g`. With `json`, every
/// human line goes to stderr and stdout carries the [`InstallReport`] alone, printed on every exit
/// but a usage error.
pub(crate) fn run_install(
    artifact_refs: &[String],
    global: bool,
    no_precompile: bool,
    frozen: bool,
    json: bool,
) -> Result<(), CliError> {
    if json {
        capsule_runtime::diagnostic::send_stdout_to_stderr();
    }
    let mut report = InstallReport::default();
    let ended = install(artifact_refs, global, no_precompile, frozen, &mut report).unwrap_or_else(
        |error| {
            report.fail(None, FailedStage::Install, &error);
            Ended::Failed(error)
        },
    );
    if json {
        let mut line = serde_json::to_string(&report)
            .unwrap_or_else(|error| unreachable!("the install report always serializes: {error}"));
        line.push('\n');
        capsule_runtime::diagnostic::document_to_stdout(&line);
    }
    match ended {
        Ended::Installed => Ok(()),
        Ended::Failed(error) => Err(error),
        // The report names every failure, which one `CliError` cannot. All I/O is done.
        Ended::Reported => std::process::exit(1),
    }
}

/// [`run_install`]'s work, recording into `report` what it stored and each failure it reports.
/// An error is a refusal of the whole command, which `report` does not hold yet.
fn install(
    artifact_refs: &[String],
    global: bool,
    no_precompile: bool,
    frozen: bool,
    report: &mut InstallReport,
) -> Result<Ended, CliError> {
    // Refusals that need no store come first, so a refused install creates nothing: every
    // reference is parsed, and the files a no-argument install reads are loaded, before any is
    // installed.
    let mut parsed = artifact_refs
        .iter()
        .map(|text| InstallRef::parse(text))
        .collect::<Result<Vec<_>, _>>()?;
    let mut roster = None;
    let mut has_manifest = true;
    if parsed.is_empty() && !global {
        let root = find_project_root()?;
        let manifest_path = resolve_manifest_path(&root);
        let roster_path = resolve_roster_path(&root);
        has_manifest = manifest_path.exists() || !roster_path.exists();
        if has_manifest {
            load_runtime_manifest(&manifest_path)
                .map_err(|error| manifest_error_naming_installed(error, &root))?;
        }
        if roster_path.exists() {
            roster = Some(load_install_roster(&roster_path)?);
        }
    }
    let (store, project_root) = determine_store(global)?;
    let project_root_path = project_root.as_deref();

    match parsed.len() {
        0 => match (roster, project_root_path) {
            (Some(roster), Some(root)) => Ok(install_root(
                has_manifest.then_some(&project_root),
                (root, &roster),
                &store,
                no_precompile,
                frozen,
                report,
            )),
            _ => install_manifest_deps(&store, &project_root, no_precompile, frozen, report),
        },
        1 => {
            let mut batch = Batch::default();
            let installed = install_single(parsed.remove(0), &store, project_root_path, &mut batch);
            compile_stored(
                batch.stored.iter().map(Stored::item),
                no_precompile,
                project_root_path,
            );
            let mut pinned_failures = fetch_pinned_for(&batch.stored);
            report.stored(&batch.stored);
            if let Err(error) = installed {
                let error = report.reference_failed(&artifact_refs[0], error);
                report.failed(&batch.failures);
                // A release with a failed asset still stored the others, whose downloads can fail.
                report.pinned_failed(&pinned_failures);
                if !batch.failures.is_empty() {
                    capsule_runtime::report_eprintln!("{error}");
                    batch.report_failures("pinned artifacts");
                }
                if !pinned_failures.is_empty() {
                    report_pinned_failures(&pinned_failures);
                }
                print_stored_credential_needs(&batch.stored);
                return Ok(if batch.failures.is_empty() {
                    Ended::Failed(error)
                } else {
                    Ended::Reported
                });
            }
            keep_host_facts(no_precompile, project_root_path);
            keep_token_table(no_precompile);
            report.failed(&batch.failures);
            report.pinned_failed(&pinned_failures);
            if !batch.failures.is_empty() {
                batch.report_failures("pinned artifacts");
                if !pinned_failures.is_empty() {
                    report_pinned_failures(&pinned_failures);
                }
                print_stored_credential_needs(&batch.stored);
                return Ok(Ended::Reported);
            }
            if pinned_failures.len() > 1 {
                report_pinned_failures(&pinned_failures);
            }
            print_stored_credential_needs(&batch.stored);
            Ok(match pinned_failures.len() {
                0 => Ended::Installed,
                1 => Ended::Failed(pinned_failures.remove(0).1),
                _ => Ended::Reported,
            })
        }
        _ => Ok(install_several(
            artifact_refs,
            parsed,
            &store,
            project_root_path,
            no_precompile,
            report,
        )),
    }
}

/// `mur install <ref> <ref>...`: installs each reference in argument order, one after another,
/// then compiles every payload they stored as one batch. A reference that fails does not stop the
/// ones after it; once every other is stored, pinned and compiled, the report names each failed
/// reference, in argument order, then each capsule's pin that failed.
fn install_several(
    artifact_refs: &[String],
    parsed: Vec<InstallRef>,
    store: &LocalRegistry,
    project_root: Option<&Path>,
    no_precompile: bool,
    report: &mut InstallReport,
) -> Ended {
    let mut batch = Batch::default();
    let mut failures = Vec::new();
    for (text, parsed) in artifact_refs.iter().zip(parsed) {
        if let Err(error) = install_single(parsed, store, project_root, &mut batch) {
            failures.push((text, report.reference_failed(text, error)));
        }
    }
    compile_stored(
        batch.stored.iter().map(Stored::item),
        no_precompile,
        project_root,
    );
    let pinned_failures = fetch_pinned_for(&batch.stored);
    report.stored(&batch.stored);
    report.failed(&batch.failures);
    report.pinned_failed(&pinned_failures);
    if failures.len() < artifact_refs.len() {
        keep_host_facts(no_precompile, project_root);
        keep_token_table(no_precompile);
    }
    if failures.is_empty() && batch.failures.is_empty() && pinned_failures.is_empty() {
        print_stored_credential_needs(&batch.stored);
        return Ended::Installed;
    }

    if !failures.is_empty() {
        capsule_runtime::report_eprintln!();
        capsule_runtime::report_eprintln!(
            "{} of {} references failed to install:",
            failures.len(),
            artifact_refs.len()
        );
        for (text, error) in &failures {
            capsule_runtime::report_eprintln!();
            capsule_runtime::report_eprintln!("  {text}");
            for line in error.to_string().lines() {
                capsule_runtime::report_eprintln!("    {line}");
            }
        }
    }
    batch.report_failures("pinned artifacts");
    if !pinned_failures.is_empty() {
        report_pinned_failures(&pinned_failures);
    }
    print_stored_credential_needs(&batch.stored);
    Ended::Reported
}

/// `mur install` with no reference in a project root holding `roster.yaml`: the artifacts of its
/// `murmur.yaml` first when `manifest_root` is given ([`install_manifest_deps`]), then the
/// roster's members and their pins ([`install_roster`]). Each part runs whatever the other ended
/// with.
fn install_root(
    manifest_root: Option<&Option<PathBuf>>,
    (root, roster): (&Path, &Roster),
    store: &LocalRegistry,
    no_precompile: bool,
    frozen: bool,
    report: &mut InstallReport,
) -> Ended {
    let manifest = match manifest_root {
        None => Ended::Installed,
        Some(project_root) => {
            install_manifest_deps(store, project_root, no_precompile, frozen, report)
                .unwrap_or_else(|error| {
                    report.fail(None, FailedStage::Install, &error);
                    Ended::Failed(error)
                })
        }
    };
    let members = install_roster(root, roster, store, no_precompile, report);
    match (manifest, members) {
        (Ended::Installed, members) => members,
        (Ended::Failed(error), Ended::Installed) => Ended::Failed(error),
        (Ended::Failed(error), _) => {
            capsule_runtime::report_eprintln!("{error}");
            Ended::Reported
        }
        (Ended::Reported, _) => Ended::Reported,
    }
}

/// `roster.yaml` at `path`, refused as admission refuses it when it does not load.
fn load_install_roster(path: &Path) -> Result<Roster, CliError> {
    load_roster(path).map_err(|error| {
        let hint = match &error {
            RosterError::Malformed { hint, .. } => hint.clone(),
            RosterError::NotFound { .. } | RosterError::Read { .. } => None,
        };
        CliError::from(capsule_runtime::RosterRefusal::Malformed {
            message: error.to_string(),
            hint,
        })
    })
}

/// The roster part of a no-argument install in `root`: each member that runs an installed
/// capsule, in roster order, then that capsule's pins, all into `store`, the roster folder's
/// store that admission reads, skipping what `report` already lists as installed. A member is held
/// to the entry `root`'s `murmur.lock` has for its version, which is never written. A `source:`
/// member has nothing to install. A member or pin that fails does not stop the others; the report
/// names each.
fn install_roster(
    root: &Path,
    roster: &Roster,
    store: &LocalRegistry,
    no_precompile: bool,
    report: &mut InstallReport,
) -> Ended {
    let lock_path = root.join("murmur.lock");
    let lock = match read_lock_if_any(&lock_path) {
        Ok(lock) => lock,
        Err(error) => {
            report.fail(None, FailedStage::Install, &error);
            return Ended::Failed(error);
        }
    };
    let mut batch = Batch::default();
    batch.listed.extend(
        report
            .installed
            .iter()
            .map(|item| format!("{}@{}", item.name, item.version)),
    );
    // Deduplicated apart from `batch`: a member an earlier part installed still has pins to read.
    let mut members = BTreeSet::new();
    for member in &roster.members {
        let MemberForm::Installed { capsule, version } = &member.form else {
            continue;
        };
        let coordinate = format!("{capsule}@{version}");
        if !members.insert(coordinate.clone()) {
            continue;
        }
        let name = match artifact_name_arg(capsule) {
            Ok(name) => name,
            Err(error) => {
                batch.attempted += 1;
                batch.failures.push(Failure {
                    subject: coordinate,
                    pinned_by: None,
                    error,
                });
                continue;
            }
        };
        batch.attempted += 1;
        let target = Target {
            lock: LockRole::Hold(&lock_path),
            keep_global: true,
            pinned_by: None,
            digest: None,
        };
        match install_unlocked(&name, version, store, target, lock.as_ref(), true) {
            Ok((stored, pins)) => batch.add(stored, pins, store, Some(&lock_path)),
            Err(error) => {
                batch.failures.push(error.naming(&coordinate));
            }
        }
    }
    if batch.attempted == 0 {
        capsule_runtime::report_println!("No installed members in {ROSTER_FILENAME}.");
    }

    compile_stored(
        batch.stored.iter().map(Stored::item),
        no_precompile,
        Some(root),
    );
    keep_token_table(no_precompile);
    let pinned_failures = fetch_pinned_for(&batch.stored);
    report.stored(&batch.stored);
    report.failed(&batch.failures);
    report.pinned_failed(&pinned_failures);
    batch.report_failures("roster members and pinned artifacts");
    if !pinned_failures.is_empty() {
        report_pinned_failures(&pinned_failures);
    }
    print_stored_credential_needs(&batch.stored);
    if batch.failures.is_empty() && pinned_failures.is_empty() {
        Ended::Installed
    } else {
        Ended::Reported
    }
}

/// What one command stored, in install order, and what a capsule's pins or a roster's members
/// brought in that failed.
#[derive(Default)]
struct Batch {
    stored: Vec<Stored>,
    /// Each pin or roster member that failed, in install order.
    failures: Vec<Failure>,
    /// `<scope>/<name>@<version>` of each pin that failed, so a second mention is not tried again.
    tried: BTreeSet<String>,
    /// `<scope>/<name>@<version>` of each artifact an earlier part of the command installed and
    /// reported.
    listed: BTreeSet<String>,
    /// How many pins and members were tried.
    attempted: usize,
}

impl Batch {
    /// Whether this command already stored `name@version`, or tried it as a pin.
    fn has(&self, name: &ArtifactName, version: &str) -> bool {
        let coordinate = format!("{name}@{version}");
        self.stored
            .iter()
            .any(|item| item.name == name.as_str() && item.version == version)
            || self.tried.contains(&coordinate)
            || self.listed.contains(&coordinate)
    }

    /// Adds `stored`, then installs each of the capsule's `pins` into `store`, once per command.
    /// `lock_path` is the lock of the project being installed into, read for the owner ids it
    /// records and never written for a pin; a project install keeps a pin received from a source
    /// in the global store too.
    fn add(
        &mut self,
        stored: Stored,
        pins: Option<CapsulePins>,
        store: &LocalRegistry,
        lock_path: Option<&Path>,
    ) {
        if !self
            .listed
            .contains(&format!("{}@{}", stored.name, stored.version))
        {
            self.stored.push(stored);
        }
        let Some(CapsulePins { capsule, pins }) = pins else {
            return;
        };
        let lock = match lock_path.map(read_lock_if_any).transpose() {
            Ok(lock) => lock.flatten(),
            Err(error) => {
                self.attempted += 1;
                self.failures.push(Failure {
                    subject: capsule,
                    pinned_by: None,
                    error,
                });
                return;
            }
        };
        let mut global = None;
        for pin in pins {
            if self.has(&pin.name, &pin.version) {
                continue;
            }
            self.attempted += 1;
            let coordinate = format!("{}@{}", pin.name, pin.version);
            // A roster's private member resolves its pins from the global store, whatever store
            // the roster itself went to.
            let pin_store = if pin.digest.is_some() {
                match global.get_or_insert_with(LocalRegistry::from_default_home) {
                    Ok(global) => &*global,
                    Err(error) => {
                        self.failures.push(Failure {
                            subject: coordinate,
                            pinned_by: Some(capsule.clone()),
                            error: CliError::new(
                                E_IO_003,
                                format!("the global store ~/.murmur/artifacts: {error}"),
                            ),
                        });
                        continue;
                    }
                }
            } else {
                store
            };
            let target = Target {
                lock: LockRole::Ignore,
                keep_global: lock_path.is_some() && pin.digest.is_none(),
                pinned_by: Some(&capsule),
                digest: pin.digest.as_deref(),
            };
            let installed = install_unlocked(
                &pin.name,
                &pin.version,
                pin_store,
                target,
                lock.as_ref(),
                pin.follow,
            );
            match installed {
                Ok((stored, followed)) => {
                    if followed.is_some() {
                        self.add(stored, followed, store, lock_path);
                    } else {
                        self.stored.push(stored);
                    }
                }
                Err(error) => {
                    self.tried.insert(coordinate.clone());
                    let mut failure = error.naming(&coordinate);
                    failure.pinned_by = Some(capsule.clone());
                    self.failures.push(failure);
                }
            }
        }
    }

    /// The `<K> of <N> <what> failed to install:` report on stderr, naming each failure; nothing
    /// when none failed.
    fn report_failures(&self, what: &str) {
        if self.failures.is_empty() {
            return;
        }
        capsule_runtime::report_eprintln!();
        capsule_runtime::report_eprintln!(
            "{} of {} {what} failed to install:",
            self.failures.len(),
            self.attempted
        );
        for failure in &self.failures {
            failure.print();
        }
    }
}

/// One artifact a package pins: an `artifacts:` entry with no `source:` of a capsule's packed
/// `murmur.yaml`, at the version it lists, or a member of a roster package or one of its private
/// members' pins.
struct Pin {
    name: ArtifactName,
    version: String,
    /// The sha256 a roster's private member's `murmur.lock` records for it. Such a pin is held to
    /// it and installed into the global store.
    digest: Option<String>,
    /// Its own pins are installed too: a roster's published member.
    follow: bool,
}

/// A capsule package an install is storing, and its pins, every scope already allowed.
struct CapsulePins {
    /// `<scope>/<name>@<version>`.
    capsule: String,
    pins: Vec<Pin>,
}

/// The pins of the payload `name@version` whose bytes are `bytes`, in manifest order, when its
/// packed `murmur.yaml` declares `runtime: capsule`; `None` for any other payload. The packed
/// manifest is parsed as `mur run --capsule` parses it, and a capsule's manifest that does not
/// parse is the error that launch would give.
fn capsule_pins(name: &str, version: &str, bytes: &[u8]) -> Result<Option<Vec<Pin>>, CliError> {
    let Ok(yaml) = capsule_runtime::artifact::extract_manifest_yaml(name, version, bytes) else {
        return Ok(None);
    };
    if !Manifest::from_yaml_str(&yaml).is_ok_and(|manifest| manifest.runtime == "capsule") {
        return Ok(None);
    }
    let manifest = murmur_artifact::RuntimeManifest::from_yaml_str(&yaml)
        .map_err(super::runtime_manifest_error_to_cli)?;
    manifest
        .artifacts
        .iter()
        .filter(|artifact| artifact.source.is_none())
        .map(|artifact| {
            Ok(Pin {
                name: artifact
                    .artifact_name()
                    .map_err(|error| CliError::new(E_IO_003, error.to_string()))?,
                version: artifact.version.clone(),
                digest: None,
                follow: false,
            })
        })
        .collect::<Result<Vec<_>, CliError>>()
        .map(Some)
}

/// The pins of the roster package `name@version` whose bytes are `bytes`, read from its summary,
/// which [`check_payload`] has held to its files, in roster order: each published member, whose
/// own pins are followed, and each pin of each private member, held to its member lock's digest.
/// `None` for a payload that is not a roster.
fn roster_pins(name: &str, version: &str, bytes: &[u8]) -> Result<Option<Vec<Pin>>, CliError> {
    let Ok(manifest) = load_manifest_from_artifact_bytes(bytes) else {
        return Ok(None);
    };
    if manifest.runtime != murmur_artifact::ROSTER_RUNTIME {
        return Ok(None);
    }
    let refused = |reason: String| {
        roster_summary_refusal(
            name,
            version,
            &murmur_artifact::RosterSummaryError::Archive(reason),
        )
    };
    let files = murmur_artifact::read_package_files(bytes).map_err(|e| refused(e.to_string()))?;
    let summary: serde_json::Value = files
        .get(murmur_artifact::ROSTER_SUMMARY_FILE)
        .and_then(|text| serde_json::from_slice(text).ok())
        .ok_or_else(|| refused("its summary cannot be read".to_string()))?;
    let text = |value: &serde_json::Value, key: &str| {
        value[key]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| refused(format!("its summary has no string '{key}'")))
    };
    let mut pins = Vec::new();
    let members = summary["roster"]["members"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    for member in &members {
        let (listed, digest, follow) = match member.get("published") {
            Some(published) => (vec![published.clone()], false, true),
            None => (
                member["pins"].as_array().cloned().unwrap_or_default(),
                true,
                false,
            ),
        };
        for pin in &listed {
            pins.push(Pin {
                name: artifact_name_arg(&text(pin, "name")?)?,
                version: text(pin, "version")?,
                digest: if digest {
                    Some(text(pin, "sha256")?)
                } else {
                    None
                },
                follow,
            });
        }
    }
    Ok(Some(pins))
}

/// The refusal of `name@version` for `fit`, or `None` when it fits.
fn fit_refusal(name: &str, version: &str, fit: VersionFit) -> Option<CliError> {
    match fit {
        VersionFit::Fits => None,
        VersionFit::Unserved(mismatched) => Some(level_mismatch(name, version, mismatched)),
        VersionFit::NeedsLaterMur { required, running } => {
            Some(needs_later_mur(name, version, &required, &running))
        }
    }
}

/// What every store path holds a payload's bytes to before anything of it is stored: its
/// `requires.mur` against this mur (`E-REG-020`), and, for a roster, its packed summary against
/// its files (`E-REG-019`).
pub(crate) fn check_payload(name: &str, version: &str, bytes: &[u8]) -> Result<(), CliError> {
    let declared = FitSubject::declared(requires_from_artifact_bytes(bytes));
    if let Some(refusal) = fit_refusal(name, version, version_fit(&declared, served_wit_level())) {
        return Err(refusal);
    }
    let is_roster = load_manifest_from_artifact_bytes(bytes)
        .is_ok_and(|manifest| manifest.runtime == murmur_artifact::ROSTER_RUNTIME);
    if is_roster {
        verify_roster_archive(bytes)
            .map_err(|error| roster_summary_refusal(name, version, &error))?;
    }
    Ok(())
}

/// The bytes `bytes` of `name@version`, which an install is about to store or keep on the terms
/// `target` gives, held to `target`'s digest and to [`check_payload`]; with `follow`, the pins of
/// a capsule or roster ([`checked_pins`]).
fn payload_pins(
    name: &ArtifactName,
    version: &str,
    bytes: &[u8],
    store: &LocalRegistry,
    target: Target<'_>,
    follow: bool,
) -> Result<Option<CapsulePins>, RefError> {
    if let Some(digest) = target.digest {
        let actual = sha256_hex(bytes);
        if actual != digest {
            return Err(CliError::with_hint(
                E_REG_002,
                format!(
                    "{name}@{version} hashes to {actual}, and the murmur.lock of a private member \
                     of {} pins {digest}",
                    target.pinned_by.unwrap_or("the roster")
                ),
                "the bytes the stores or the source hold for this version are not the ones the \
                 roster was built against; ask its publisher to rebuild it, or install the pinned \
                 bytes into the global store",
            )
            .into());
        }
    }
    if follow {
        checked_pins(name, version, bytes, store)
    } else {
        check_payload(name.as_str(), version, bytes)?;
        Ok(None)
    }
}

/// [`check_payload`], then [`capsule_pins`] or [`roster_pins`] of `name@version`, with the scope
/// of every pin outside `local` checked against `registry.scopes.allow`, wherever its bytes would
/// come from, and of a pin that neither `store` nor the global store holds checked as a fetch is
/// ([`Sources::check_scope`]). A refused scope refuses the capsule, naming the pin and the capsule, before anything of it
/// is stored and with no request to that scope.
fn checked_pins(
    name: &ArtifactName,
    version: &str,
    bytes: &[u8],
    store: &LocalRegistry,
) -> Result<Option<CapsulePins>, RefError> {
    check_payload(name.as_str(), version, bytes)?;
    let pins = match capsule_pins(name.as_str(), version, bytes)? {
        Some(pins) => pins,
        None => match roster_pins(name.as_str(), version, bytes)? {
            Some(pins) => pins,
            None => return Ok(None),
        },
    };
    let capsule = format!("{name}@{version}");
    if pins.iter().any(|pin| !pin.name.is_local()) {
        let sources = Sources::load()?;
        let global_store = LocalRegistry::from_default_home().map_err(CliError::from)?;
        for pin in pins.iter().filter(|pin| !pin.name.is_local()) {
            let coordinate = format!("{}@{}", pin.name, pin.version);
            let target = format!("{coordinate} (pinned by {capsule})");
            // A store that cannot read its copy still holds it, and installing it says why.
            let held = [store, &global_store].iter().any(|store| {
                !matches!(
                    store.resolve(&pin.name, &pin.version),
                    Err(RegistryError::NotFound { .. })
                )
            });
            let checked = if held {
                sources.check_held_scope(pin.name.scope(), &target)
            } else {
                sources.check_scope(pin.name.scope(), &target)
            };
            if let Err(error) = checked {
                return Err(RefError::Pin(Failure {
                    subject: coordinate,
                    pinned_by: Some(capsule),
                    error,
                }));
            }
        }
    }
    Ok(Some(CapsulePins { capsule, pins }))
}

/// Installs `name@version` into `store` with no `murmur.lock` entry written: a capsule's pin, or a
/// roster member. Taken from `store` when it already holds it, else copied from the global store,
/// else fetched from its scope's source, with the fit, owner and attestation checks of
/// `mur install <scope>/<name>@<version>`; `lock` is read for the owner ids it records. A `local/`
/// artifact comes from a store or not at all. With `follow`, a capsule's pins are read and their
/// scopes checked before it is stored, and returned for the caller to install.
fn install_unlocked(
    name: &ArtifactName,
    version: &str,
    store: &LocalRegistry,
    target: Target<'_>,
    lock: Option<&MurmurLock>,
    follow: bool,
) -> Result<(Stored, Option<CapsulePins>), RefError> {
    let pins_of = |bytes: &[u8]| payload_pins(name, version, bytes, store, target, follow);
    let global_store = LocalRegistry::from_default_home().map_err(CliError::from)?;
    let in_global = global_store.root() == store.root();
    match store.resolve(name, version) {
        Ok(held) => {
            let label = if in_global {
                "the global store"
            } else {
                "the project store"
            };
            verify_sha256(name.as_str(), version, &held.bytes, &held.sha256)
                .map_err(CliError::from)?;
            let pins = pins_of(&held.bytes)?;
            let stored = keep_held(name, version, held, store, label, target, lock)?;
            return Ok((stored, pins));
        }
        Err(RegistryError::NotFound { .. }) => {}
        Err(error) => return Err(store_error(error, name.as_str(), version).into()),
    }
    if !in_global {
        if let Some(found) = copy_from_global_store(name, version, store, target, lock, follow)? {
            return Ok(found);
        }
    }
    if name.is_local() {
        return Err(local_store_miss(name, Some(version)).into());
    }
    let sources = Sources::load()?;
    let source = sources.source_for(name, Some(version))?;
    let resolved = resolve(
        &*source,
        name,
        Some(version),
        ExplicitVersion::FitChecked,
        lock,
    )
    .map_err(install_resolve_error)?;
    let pins = pins_of(&resolved.bytes)?;
    let stored = install_resolved(store, name, resolved, target)?;
    Ok((stored, pins))
}

/// `name@version` copied from the global store into `store`, held to the fit and its sha256, with
/// a capsule's pins checked first when `follow`; `None` when the global store does not hold it.
fn copy_from_global_store(
    name: &ArtifactName,
    version: &str,
    store: &LocalRegistry,
    target: Target<'_>,
    lock: Option<&MurmurLock>,
    follow: bool,
) -> Result<Option<(Stored, Option<CapsulePins>)>, RefError> {
    let global_store = LocalRegistry::from_default_home().map_err(CliError::from)?;
    let resolved = match global_store.resolve(name, version) {
        Ok(resolved) => resolved,
        Err(RegistryError::NotFound { .. }) => return Ok(None),
        Err(error) => return Err(store_error(error, name.as_str(), version).into()),
    };
    if let Some(refusal) = fit_refusal(
        name.as_str(),
        version,
        version_fit(
            &FitSubject::stored(&resolved.meta, Some(&resolved.bytes)),
            served_wit_level(),
        ),
    ) {
        return Err(refusal.into());
    }
    verify_sha256(name.as_str(), version, &resolved.bytes, &resolved.sha256)
        .map_err(CliError::from)?;
    let pins = payload_pins(name, version, &resolved.bytes, store, target, follow)?;
    let stored =
        install_from_global_store(name, version, resolved, &global_store, store, target, lock)?;
    Ok(Some((stored, pins)))
}

/// `name@version`, which the store it is installed into (`label` in messages) already holds as
/// `held`, kept where it is: held to the fit, the owner id `lock` records, the lock entry
/// `target` holds it to and its stored attestation, and nothing written.
fn keep_held(
    name: &ArtifactName,
    version: &str,
    held: ResolvedArtifact,
    store: &LocalRegistry,
    label: &str,
    target: Target<'_>,
    lock: Option<&MurmurLock>,
) -> Result<Stored, CliError> {
    if let Some(refusal) = fit_refusal(
        name.as_str(),
        version,
        version_fit(
            &FitSubject::stored(&held.meta, Some(&held.bytes)),
            served_wit_level(),
        ),
    ) {
        return Err(refusal);
    }
    let owner_id = held.meta.owner_id;
    check_stored_owner(name, version, label, owner_id, lock)?;
    if let Some(lock_path) = target.lock.path() {
        let pin = LockedSha256::any(&held.sha256);
        check_lock_conflict(lock_path, name.as_str(), version, &pin, LockCheck::PinOnly)?;
    }
    let (state, _) =
        check_stored_attestation(store, label, name, version, &held.sha256, owner_id, lock)?;
    let recorded = recorded_signer(target.lock.path(), name.as_str())?;
    capsule_runtime::report_println!(
        "Installed {name}@{version}, already in {}{}{}",
        store_display(store),
        attested_suffix(&state),
        target.pinned_suffix()
    );
    print_warnings(&attestation_warnings(
        name,
        version,
        label,
        &state,
        recorded.as_deref(),
    ));
    Ok(Stored {
        name: name.to_string(),
        version: version.to_string(),
        payload: held.bytes,
        pinned_by: target.pinned_by.map(str::to_string),
    })
}

/// What `mur install <ref>` names, read from the reference's text alone.
enum InstallRef {
    /// A `.mur.zip` on this filesystem, installed as `local/<packed name>`.
    File(String),
    /// `github:<owner>/<repo>@<tag>`: every `.mur.zip` of that release, in the owner's scope.
    GitHubRelease {
        owner: String,
        repo: String,
        tag: String,
    },
    /// `<scope>/<name>[@<version>]`, resolved through the stores and the scope's source.
    Name {
        name: ArtifactName,
        version: Option<String>,
    },
}

impl InstallRef {
    /// `E-REG-007` for a reference that names an artifact by anything but a full name,
    /// `E-REG-004` for a reserved version, and the reserved-scope refusal of a `github:` owner.
    fn parse(text: &str) -> Result<Self, CliError> {
        if is_local_path(text) {
            return Ok(Self::File(text.to_string()));
        }
        if text.contains(':') {
            let parsed = ArtifactRef::parse(text).map_err(|error| match error {
                ArtifactRefError::Name(error) => artifact_name_error(error),
                other => CliError::new(E_IO_003, other.to_string()),
            })?;
            let ArtifactRef::GitHub { owner, repo, tag } = parsed else {
                return Err(CliError::new(
                    E_IO_003,
                    format!("unsupported artifact reference '{text}'"),
                ));
            };
            // Refused before any request: a reserved scope cannot be claimed by an owner.
            github_scope(&owner, &repo)?;
            return Ok(Self::GitHubRelease { owner, repo, tag });
        }
        let (name, version) = parse_name_ref(text)?;
        Ok(Self::Name {
            name,
            version: version.map(str::to_string),
        })
    }
}

/// Walk up from CWD to the nearest directory holding `murmur.yaml` or `roster.yaml`: a project,
/// or a formation folder.
pub(crate) fn find_project_root() -> Result<PathBuf, CliError> {
    let cwd = std::env::current_dir().map_err(|e| {
        CliError::new(
            E_IO_003,
            format!("failed to determine current directory: {e}"),
        )
    })?;
    let mut current = cwd;
    loop {
        if resolve_manifest_path(&current).exists() || resolve_roster_path(&current).exists() {
            return Ok(current);
        }
        match current.parent() {
            Some(parent) => current = parent.to_path_buf(),
            None => {
                return Err(CliError::with_hint(
                    E_IO_001,
                    format!(
                        "no project root found (no {MANIFEST_FILENAME} or {ROSTER_FILENAME} in \
                         current or parent directories)"
                    ),
                    "use `mur install -g <ref>` to install into the global store instead",
                ));
            }
        }
    }
}

/// Returns (store, project_root). project_root is None when global=true. Creates nothing: the
/// store's first write creates its directory, so an install refused before it leaves the project
/// as it was.
fn determine_store(global: bool) -> Result<(LocalRegistry, Option<PathBuf>), CliError> {
    if global {
        let store = LocalRegistry::from_default_home().map_err(CliError::from)?;
        Ok((store, None))
    } else {
        let project_root = find_project_root()?;
        let store_path = project_root.join(".murmur").join("artifacts");
        Ok((LocalRegistry::new(store_path), Some(project_root)))
    }
}

/// Installs the one reference `parsed` into `store`, printing an `Installed` line for each
/// payload it stores and adding that payload, and the pins of a capsule, to `batch` for the caller
/// to compile.
fn install_single(
    parsed: InstallRef,
    store: &LocalRegistry,
    project_root: Option<&Path>,
    batch: &mut Batch,
) -> Result<(), RefError> {
    let lock_path = project_root.map(|r| r.join("murmur.lock"));
    let (name, version) = match parsed {
        InstallRef::File(path) => {
            let (stored, pins) = install_from_local_file(&path, store, lock_path.as_deref())?;
            batch.add(stored, pins, store, lock_path.as_deref());
            return Ok(());
        }
        InstallRef::GitHubRelease { owner, repo, tag } => {
            return install_github_release(&owner, &repo, &tag, store, lock_path.as_deref(), batch);
        }
        InstallRef::Name { name, version } => (name, version),
    };
    let version = version.as_deref();
    let lock = match &lock_path {
        Some(lock_path) => read_lock_if_any(lock_path)?,
        None => None,
    };

    // scope/name@version — the global store first, the scope's source on a miss
    if let Some(version) = version {
        if let Some((stored, pins)) = copy_from_global_store(
            &name,
            version,
            store,
            Target::named(lock_path.as_deref()),
            lock.as_ref(),
            true,
        )? {
            batch.add(stored, pins, store, lock_path.as_deref());
            return Ok(());
        }
        if name.is_local() {
            return Err(local_store_miss(&name, Some(version)).into());
        }
    }

    let sources = Sources::load()?;
    let source = sources.source_for(&name, version)?;
    let resolved = resolve(
        &*source,
        &name,
        version,
        ExplicitVersion::FitChecked,
        lock.as_ref(),
    )
    .map_err(install_resolve_error)?;
    let pins = checked_pins(&name, &resolved.version, &resolved.bytes, store)?;
    let stored = install_resolved(store, &name, resolved, Target::named(lock_path.as_deref()))?;
    batch.add(stored, pins, store, lock_path.as_deref());
    Ok(())
}

/// Copy `name@version`, which `global_store` holds as `resolved`, into `store` with its
/// attestation, and pin it when `target` pins. No source is contacted; the owner id the stored
/// payload records is checked against `lock`, and the stored attestation is verified offline. A
/// pinning lock takes no version it does not already pin; a holding lock only the bytes it pins
/// for this version.
fn install_from_global_store(
    name: &ArtifactName,
    version: &str,
    resolved: ResolvedArtifact,
    global_store: &LocalRegistry,
    store: &LocalRegistry,
    target: Target<'_>,
    lock: Option<&MurmurLock>,
) -> Result<Stored, CliError> {
    verify_sha256(name.as_str(), version, &resolved.bytes, &resolved.sha256)
        .map_err(CliError::from)?;
    check_stored_owner(
        name,
        version,
        "the global store",
        resolved.meta.owner_id,
        lock,
    )?;
    let pin = LockedSha256::any(&resolved.sha256);
    match target.lock {
        LockRole::Pin(lock_path) => check_lock_conflict(
            lock_path,
            name.as_str(),
            version,
            &pin,
            LockCheck::VersionAndPin,
        )?,
        LockRole::Hold(lock_path) => {
            check_lock_conflict(lock_path, name.as_str(), version, &pin, LockCheck::PinOnly)?
        }
        LockRole::Ignore => {}
    }
    let owner_id = resolved.meta.owner_id;
    let (state, bundle) = check_stored_attestation(
        global_store,
        "the global store",
        name,
        version,
        &resolved.sha256,
        owner_id,
        lock,
    )?;
    let recorded = lock
        .and_then(|lock| lock.artifact_for(name.as_str()))
        .and_then(|entry| entry.signer.clone());
    store
        .store_installed_attested(
            resolved.meta,
            &resolved.bytes,
            &resolved.sha256,
            bundle.as_deref(),
        )
        .map_err(|error| store_error(error, name.as_str(), version))?;
    if let LockRole::Pin(lock_path) = target.lock {
        if let Some(adoption) = upsert_lock_entry(
            lock_path,
            name.as_str(),
            version,
            pin,
            owner_id,
            state.signer(),
            None,
        )? {
            capsule_runtime::report_println!("{adoption}");
        }
    }

    let display = store_display(store);
    capsule_runtime::report_println!(
        "Installed {name}@{version} \u{2192} {display}/{}/{}/{version}/{}-{version}.mur.zip{}{}",
        name.scope(),
        name.name(),
        name.name(),
        attested_suffix(&state),
        target.pinned_suffix()
    );
    print_warnings(&attestation_warnings(
        name,
        version,
        "the global store",
        &state,
        recorded.as_deref(),
    ));
    Ok(Stored {
        name: name.to_string(),
        version: version.to_string(),
        payload: resolved.bytes,
        pinned_by: target.pinned_by.map(str::to_string),
    })
}

/// `mur install` with no reference: every artifact `murmur.yaml` declares, at the version it
/// declares.
///
/// An entry of `murmur.lock` whose version the manifest changed is replaced, and announced with an
/// `Updated murmur.lock:` line; every other entry stays as it was. Under `frozen` the install
/// takes only what the lock pins, refusing a missing lock, a missing entry or a changed version
/// before anything is fetched, and the lock is never written.
fn install_manifest_deps(
    store: &LocalRegistry,
    project_root: &Option<PathBuf>,
    no_precompile: bool,
    frozen: bool,
    report: &mut InstallReport,
) -> Result<Ended, CliError> {
    let root = match project_root {
        Some(r) => r.clone(),
        None => find_project_root()?,
    };
    let lock_path = root.join("murmur.lock");
    // A lock this build cannot read is refused before anything is fetched or stored.
    let lock = read_lock_if_any(&lock_path)?;

    let manifest_path = resolve_manifest_path(&root);
    let runtime_manifest = load_runtime_manifest(&manifest_path)
        .map_err(|error| manifest_error_naming_installed(error, &root))?;

    // The artifacts to install, by the full name each resolves under; inline-source entries are
    // skipped, and the manifest parser has already refused any other form.
    let artifacts: Vec<_> = runtime_manifest
        .artifacts
        .iter()
        .filter(|a| a.source.is_none())
        .collect();
    let full_names = artifacts
        .iter()
        .map(|a| {
            a.artifact_name()
                .map_err(|error| CliError::new(E_IO_003, error.to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;

    if artifacts.is_empty() {
        capsule_runtime::report_println!("No artifacts in manifest.");
        return Ok(Ended::Installed);
    }
    let check = if frozen {
        check_frozen_lock(lock.as_ref(), &lock_path, &full_names, &artifacts)?;
        LockCheck::Frozen
    } else {
        LockCheck::PinOnly
    };

    let global_store = LocalRegistry::from_default_home().map_err(CliError::from)?;
    let sources = Sources::load()?;

    // Pre-check which artifacts are already in the project store.
    let cached_flags: Vec<bool> = artifacts
        .iter()
        .zip(&full_names)
        .map(|(a, name)| store.artifact_path_for(name, &a.version).exists())
        .collect();

    // Where each artifact comes from, and every owner id that decides whether it may, settled
    // before anything is fetched or written.
    let held: Vec<Result<Held, CliError>> = artifacts
        .par_iter()
        .zip(&full_names)
        .map(|(a, name)| held_payload(name, &a.version, store, &global_store))
        .zip(&full_names)
        .zip(&artifacts)
        .map(|((held, name), a)| locked_payload(held, name, &a.version, lock.as_ref(), &sources))
        .collect();
    check_owners(&full_names, &artifacts, &held, &sources, lock.as_ref())?;
    check_fits(&full_names, &artifacts, &held, &sources)?;

    // ── Progress styles (matches deploy.rs exactly) ───────────────────────────
    let multi = MultiProgress::new();
    let tick_chars = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏", " "];

    let pending_style = ProgressStyle::with_template("  {msg}").expect("valid style");
    let spinner_style = ProgressStyle::with_template("  {spinner:.cyan} {msg}")
        .expect("valid style")
        .tick_strings(tick_chars);
    let done_style = ProgressStyle::with_template("  {msg}").expect("valid style");

    let pending_l2 = ProgressStyle::with_template("      {msg}").expect("valid style");
    let spinner_l2 = ProgressStyle::with_template("      {spinner:.cyan} {msg}")
        .expect("valid style")
        .tick_strings(tick_chars);
    let download_l2 = ProgressStyle::with_template(
        "      {spinner:.cyan} {msg}  {bytes}/{total_bytes}  [{bar:12.cyan/dim}]",
    )
    .expect("valid style")
    .tick_strings(tick_chars)
    .progress_chars("█▒░");
    let done_l2 = ProgressStyle::with_template("      {msg}").expect("valid style");

    // ── Create ALL spinners upfront (pending) ─────────────────────────────────
    let n = artifacts.len();
    let s = |n: usize| if n == 1 { "" } else { "s" };

    let cached_count_pre = cached_flags.iter().filter(|&&c| c).count();
    let fetch_count_pre = n - cached_count_pre;
    let dl_hint = if fetch_count_pre == 0 {
        "  all cached".to_string()
    } else if cached_count_pre == 0 {
        format!("  {} to fetch", fetch_count_pre)
    } else {
        format!("  {}↓  {} cached", fetch_count_pre, cached_count_pre)
    };
    let header_pb = add_pending(
        &multi,
        &pending_style,
        format!(
            "{} ↓ {} artifact{}{}",
            style("·").dim(),
            n,
            s(n),
            style(&dl_hint).dim()
        ),
    );

    let spinners: Vec<ProgressBar> = artifacts
        .iter()
        .map(|a| {
            add_pending(
                &multi,
                &pending_l2,
                format!("{} ↓ {}@{}", style("·").dim(), a.name, a.version),
            )
        })
        .collect();

    // ── Activate header, then parallel-install all artifacts ─────────────────
    activate_step(
        &header_pb,
        &spinner_style,
        format!("↓ {} artifact{}", n, s(n)),
    );

    let results: Vec<Result<FetchOutcome, CliError>> = held
        .into_par_iter()
        .enumerate()
        .map(|(i, held)| {
            let artifact = artifacts[i];
            let pb = &spinners[i];
            let is_cached = cached_flags[i];
            let use_download_bar = !is_cached;

            if use_download_bar {
                pb.set_style(download_l2.clone());
                pb.set_message(format!("↓ {}@{}", artifact.name, artifact.version));
                pb.enable_steady_tick(Duration::from_millis(80));
                crate::source::github::push_download_progress(pb.clone());
            } else {
                activate_step(
                    pb,
                    &spinner_l2,
                    format!("↓ {}@{}", artifact.name, artifact.version),
                );
            }

            let result = fetch_and_store(
                &full_names[i],
                artifact.version.as_str(),
                held,
                &sources,
                lock.as_ref(),
                store,
                &global_store,
                check,
            );

            if use_download_bar {
                crate::source::github::pop_download_progress();
            }

            match &result {
                Ok(outcome) => {
                    let info = if is_cached {
                        "cached".to_string()
                    } else {
                        format_bytes(outcome.bytes_len)
                    };
                    finish_step(
                        pb,
                        &done_l2,
                        format!(
                            "{} ↓ {}@{}  {info}",
                            style("✓").green().bold(),
                            artifact.name,
                            artifact.version
                        ),
                    );
                }
                Err(_) => {
                    abandon_step(
                        pb,
                        &done_l2,
                        format!(
                            "{} ↓ {}@{}  failed",
                            style("✗").red().bold(),
                            artifact.name,
                            artifact.version
                        ),
                    );
                }
            }
            result
        })
        .collect();

    // Collapse level-2 bars, then finish the group header with summary.
    for pb in &spinners {
        multi.remove(pb);
    }

    // Partition by artifact index instead of `.collect::<Result<_, _>>()`: collecting into a
    // Result short-circuits on the first Err, throwing away every other failure *and* every
    // success — including successes whose bytes are already on disk but whose murmur.lock
    // entry would then never be written (`mur run` later fails with E-RUN-003).
    let mut successes: Vec<(usize, FetchOutcome)> = Vec::new();
    let mut failures: Vec<(usize, FailedStage, CliError)> = Vec::new();
    for (i, result) in results.into_iter().enumerate() {
        match result {
            Ok(outcome) => successes.push((i, outcome)),
            Err(err) => failures.push((i, FailedStage::Install, err)),
        }
    }
    // Recorded before the lock write: stored artifacts stay stored when it refuses.
    report
        .installed
        .extend(successes.iter().map(|(i, _)| InstalledArtifact {
            name: full_names[*i].to_string(),
            version: artifacts[*i].version.clone(),
            pinned_by: None,
        }));

    // Upsert murmur.lock sequentially (not inside the parallel fetch loop) so concurrent
    // fetches never race on the same lockfile write. Every success is pinned regardless of
    // how many other artifacts failed; `--frozen` pins nothing. Each entry whose version the
    // manifest moved gets its `Updated` line, judged against the lock as it was read above.
    let mut lock_changes = Vec::new();
    for (_, outcome) in successes.iter().filter(|_| !frozen) {
        if let Some(LockUpsert {
            name,
            version,
            sha256,
            owner_id,
            signer,
            download,
        }) = &outcome.lock_upsert
        {
            let previous = lock
                .as_ref()
                .and_then(|lock| lock.artifact_for(name))
                .map(|entry| entry.resolved_version.as_str())
                .filter(|previous| previous != version);
            let adoption = upsert_lock_entry(
                &lock_path,
                name,
                version,
                sha256.clone(),
                *owner_id,
                signer.as_deref(),
                download.clone(),
            )?;
            if let Some(previous) = previous {
                lock_changes.push(format!(
                    "Updated murmur.lock: {name} {previous} \u{2192} {version}"
                ));
            }
            lock_changes.extend(adoption);
        }
    }

    // After the lock is written, so an interrupted compile never costs a pin, and for the cached
    // artifacts too, so forms a new `mur` build keys differently are filled in. The header
    // spinner keeps ticking meanwhile.
    compile_stored(
        successes.iter().map(|(i, outcome)| PrecompileItem {
            name: &artifacts[*i].name,
            version: &artifacts[*i].version,
            payload: &outcome.payload,
        }),
        no_precompile,
        Some(&root),
    );
    keep_token_table(no_precompile);

    // Each stored tool's pinned program downloads, after the lock is written, cached artifacts
    // included: a present store entry costs a verification and no request. A failed download is
    // reported under its artifact, which stays stored and pinned so the next install retries it.
    // The lines wait for the header spinner to finish.
    let mut pinned_lines = Vec::new();
    for (i, outcome) in &successes {
        let pinned = super::pinned_programs::fetch_pinned_downloads(
            &artifacts[*i].name,
            &artifacts[*i].version,
            &outcome.payload,
        );
        pinned_lines.extend(pinned.lines);
        if let Some(failure) = pinned.failure {
            failures.push((*i, FailedStage::PinnedDownload, failure));
        }
    }
    failures.sort_by_key(|(i, _, _)| *i);
    for (i, stage, error) in &failures {
        let artifact = artifacts[*i];
        report.fail(
            Some(format!("{}@{}", artifact.name, artifact.version)),
            *stage,
            error,
        );
    }

    // Byte/cache accounting covers the successes only — a failed artifact contributed no
    // bytes and is neither "fetched" nor "cached".
    let fetched_bytes: u64 = successes
        .iter()
        .filter(|(i, _)| !cached_flags[*i])
        .map(|(_, o)| o.bytes_len)
        .sum();
    let cached_n = successes.iter().filter(|(i, _)| cached_flags[*i]).count();
    let summary_tail = install_summary_tail(successes.len(), cached_n, fetched_bytes);
    // Who published each payload, once the bars are finished: a line per verified attestation,
    // the warnings to stderr.
    let attested_lines: Vec<String> = successes
        .iter()
        .filter_map(|(i, outcome)| {
            outcome.attestation.signer().map(|signer| {
                format!(
                    "{}@{} attested by {signer}",
                    full_names[*i], artifacts[*i].version
                )
            })
        })
        .collect();
    let attestation_warning_lines: Vec<String> = successes
        .iter()
        .flat_map(|(_, outcome)| outcome.warnings.iter().cloned())
        .collect();

    if failures.is_empty() {
        finish_step(
            &header_pb,
            &done_style,
            format!("{} ↓ {}", style("✓").green().bold(), summary_tail),
        );
        print_lines(&attested_lines);
        print_warnings(&attestation_warning_lines);
        print_lock_changes(&lock_changes);
        print_lines(&pinned_lines);
        keep_host_facts(no_precompile, Some(&root));
        print_manifest_credential_needs(&successes, &full_names, &artifacts);
        return Ok(Ended::Installed);
    }

    abandon_step(
        &header_pb,
        &done_style,
        format!("{} ↓ artifacts  failed", style("✗").red().bold()),
    );
    print_lines(&attested_lines);
    print_warnings(&attestation_warning_lines);
    print_lock_changes(&lock_changes);
    print_lines(&pinned_lines);
    if !successes.is_empty() {
        keep_host_facts(no_precompile, Some(&root));
    }

    // Plain report lines rather than indicatif bar text: MultiProgress writes nothing at all
    // when stderr is not a terminal, so bar messages are cosmetic-only and would make the
    // failure report invisible in CI logs and pipes.
    capsule_runtime::report_eprintln!();
    capsule_runtime::report_eprintln!(
        "{} of {} artifact{} failed to install:",
        failures.len(),
        n,
        s(n)
    );
    for (i, _, err) in &failures {
        let artifact = artifacts[*i];
        capsule_runtime::report_eprintln!();
        capsule_runtime::report_eprintln!("  {}@{}", artifact.name, artifact.version);
        // CliError's Display renders `error[CODE]: message` plus its hint line; keep every
        // failure's full text, indented under the artifact that produced it.
        for line in err.to_string().lines() {
            capsule_runtime::report_eprintln!("    {line}");
        }
    }
    if !successes.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("installed {summary_tail}");
    }
    print_manifest_credential_needs(&successes, &full_names, &artifacts);
    Ok(Ended::Reported)
}

/// Prints the credential block of each artifact in `successes` that declares one
/// ([`super::credential_needs::print_credential_needs`]), in manifest order: `successes` holds
/// indexes into `full_names` and `artifacts`, ascending.
fn print_manifest_credential_needs(
    successes: &[(usize, FetchOutcome)],
    full_names: &[ArtifactName],
    artifacts: &[&murmur_artifact::RuntimeArtifact],
) {
    super::credential_needs::print_credential_needs(successes.iter().map(|(i, outcome)| {
        (
            full_names[*i].as_str(),
            artifacts[*i].version.as_str(),
            &outcome.payload[..],
        )
    }));
}

fn print_lines(lines: &[String]) {
    for line in lines {
        capsule_runtime::report_println!("{line}");
    }
}

/// Render the shared `{count} artifact{s}  {bytes-or-cache-note}` tail used by both the
/// green indicatif roll-up and the plain-text success roll-up, over an artifact subset.
fn install_summary_tail(count: usize, cached_n: usize, fetched_bytes: u64) -> String {
    let s = if count == 1 { "" } else { "s" };
    if cached_n == count {
        format!("{count} artifact{s}  all cached")
    } else {
        let note = if cached_n > 0 {
            format!("  {cached_n} cached")
        } else {
            String::new()
        };
        format!("{count} artifact{s}  {}{note}", format_bytes(fetched_bytes))
    }
}

/// Result of a single [`fetch_and_store`] call: the byte length of the installed artifact,
/// plus the entry to upsert into `murmur.lock` once every parallel fetch has completed. Set for
/// store-held and source-served artifacts alike so every install path pins the lockfile.
struct FetchOutcome {
    bytes_len: u64,
    lock_upsert: Option<LockUpsert>,
    /// The payload bytes written to the store, which are the bytes precompiled.
    payload: bytes::Bytes,
    /// What the payload's attestation proved.
    attestation: AttestationState,
    /// The attestation warning lines to print once the progress bars are finished.
    warnings: Vec<String>,
}

/// One `murmur.lock` entry a [`fetch_and_store`] pins.
struct LockUpsert {
    name: String,
    version: String,
    sha256: LockedSha256,
    owner_id: Option<u64>,
    /// The signer of a verified attestation; `None` clears the entry's `signer`.
    signer: Option<String>,
    /// Where a source's payload was downloaded; `None` leaves the entry's `download` as it is.
    download: Option<LockedDownload>,
}

impl FetchOutcome {
    /// The outcome of pinning `payload` as `name@version` with `attestation`, its warnings judged
    /// against the signer `lock` records for `name`.
    #[allow(clippy::too_many_arguments)]
    fn pinned(
        name: &ArtifactName,
        version: &str,
        sha256: LockedSha256,
        owner_id: Option<u64>,
        payload: bytes::Bytes,
        attestation: AttestationState,
        origin: &str,
        lock: Option<&MurmurLock>,
        download: Option<LockedDownload>,
    ) -> Self {
        let recorded = lock
            .and_then(|lock| lock.artifact_for(name.as_str()))
            .and_then(|entry| entry.signer.as_deref());
        let warnings = attestation_warnings(name, version, origin, &attestation, recorded);
        Self {
            bytes_len: payload.len() as u64,
            lock_upsert: Some(LockUpsert {
                name: name.to_string(),
                version: version.to_string(),
                sha256,
                owner_id,
                signer: attestation.signer().map(str::to_string),
                download,
            }),
            payload,
            attestation,
            warnings,
        }
    }
}

/// Where a declared artifact's payload is: already in the project store, in the global store, or
/// in neither, so its scope's source serves it, either by the asset its `murmur.lock` entry
/// recorded or by a lookup of the source's index.
enum Held {
    Project(ResolvedArtifact),
    Global(ResolvedArtifact),
    Locked(LockedAsset),
    Source,
}

/// A payload the source of its scope serves by the asset its `murmur.lock` entry recorded.
struct LockedAsset {
    source: std::sync::Arc<dyn ArtifactSource>,
    download: LockedDownload,
    /// The owner id the lock entry records.
    owner_id: Option<u64>,
}

/// `held` as [`Held::Locked`] when it is [`Held::Source`] and `lock`'s entry for `name` pins
/// `version` with a recorded download location whose source is the one `sources` serves `name`'s
/// scope from; otherwise `held` unchanged. An entry that pins a `signer` also needs the bundle's
/// asset recorded: without it only a lookup finds the bundle. Makes no request.
fn locked_payload(
    held: Result<Held, CliError>,
    name: &ArtifactName,
    version: &str,
    lock: Option<&MurmurLock>,
    sources: &Sources,
) -> Result<Held, CliError> {
    let held = held?;
    if !matches!(held, Held::Source) || name.is_local() {
        return Ok(held);
    }
    let Some(entry) = lock
        .and_then(|lock| lock.artifact_for(name.as_str()))
        .filter(|entry| entry.resolved_version == version)
    else {
        return Ok(held);
    };
    let Some(download) = &entry.download else {
        return Ok(held);
    };
    if entry.signer.is_some() && download.attestation_asset_id.is_none() {
        return Ok(held);
    }
    match sources.source_for(name, Some(version)) {
        Ok(source) if source.label() == download.source => Ok(Held::Locked(LockedAsset {
            source,
            download: download.clone(),
            owner_id: entry.owner_id,
        })),
        _ => Ok(held),
    }
}

/// Look `name@version` up in the project store, then the global store. Reads no source.
fn held_payload(
    name: &ArtifactName,
    version: &str,
    store: &LocalRegistry,
    global_store: &LocalRegistry,
) -> Result<Held, CliError> {
    // What the project store holds already — an artifact installed from a file, notably, which no
    // other place has — is pinned where it is.
    if let Ok(held) = store.resolve(name, version) {
        verify_sha256(name.as_str(), version, &held.bytes, &held.sha256).map_err(CliError::from)?;
        return Ok(Held::Project(held));
    }
    match global_store.resolve(name, version) {
        Ok(resolved) => {
            verify_sha256(name.as_str(), version, &resolved.bytes, &resolved.sha256)
                .map_err(CliError::from)?;
            Ok(Held::Global(resolved))
        }
        Err(RegistryError::NotFound { .. }) if name.is_local() => {
            Err(local_store_miss(name, Some(version)))
        }
        Err(RegistryError::NotFound { .. }) => Ok(Held::Source),
        Err(error) => Err(store_error(error, name.as_str(), version)),
    }
}

/// `E-REG-010` for the whole install when a stored payload, or the source a missing one would come
/// from, has an owner id `lock` (or the built-in `murmur` owner) does not hold its scope to. Asks
/// each scope's source for its owner once; a source that does not answer is left for its
/// artifacts' own fetch to report.
fn check_owners(
    names: &[ArtifactName],
    artifacts: &[&murmur_artifact::RuntimeArtifact],
    held: &[Result<Held, CliError>],
    sources: &Sources,
    lock: Option<&MurmurLock>,
) -> Result<(), CliError> {
    let mut asked = std::collections::BTreeSet::new();
    for ((name, artifact), held) in names.iter().zip(artifacts).zip(held) {
        match held {
            Ok(Held::Project(held)) => check_stored_owner(
                name,
                &artifact.version,
                "the project store",
                held.meta.owner_id,
                lock,
            )?,
            Ok(Held::Global(held)) => check_stored_owner(
                name,
                &artifact.version,
                "the global store",
                held.meta.owner_id,
                lock,
            )?,
            Ok(Held::Locked(locked)) => {
                sources.check_scope(name.scope(), &format!("{name}@{}", artifact.version))?;
                check_stored_owner(
                    name,
                    &artifact.version,
                    &locked.download.source,
                    locked.owner_id,
                    lock,
                )?;
            }
            Ok(Held::Source) => {
                if !name.is_local() {
                    sources.check_scope(name.scope(), &format!("{name}@{}", artifact.version))?;
                }
                if !asked.insert(name.scope().to_string()) {
                    continue;
                }
                let Some(source) = sources.for_scope(name.scope()) else {
                    continue;
                };
                if let Ok(owner_id) = source.owner_id() {
                    check_owner(
                        &*source,
                        owner_id,
                        lock,
                        &format!("{name}@{}", artifact.version),
                    )
                    .map_err(CliError::from)?;
                }
            }
            Err(_) => {}
        }
    }
    Ok(())
}

/// `E-WIT-LEVEL-001` for the whole install when a pinned version does not fit the WIT level this
/// mur serves, wherever its payload would come from: a store's payload is read for its contracts,
/// and a source's index for the version's interfaces, before anything is fetched or written. A
/// version a source's index cannot be read for is left for its own fetch to report.
fn check_fits(
    names: &[ArtifactName],
    artifacts: &[&murmur_artifact::RuntimeArtifact],
    held: &[Result<Held, CliError>],
    sources: &Sources,
) -> Result<(), CliError> {
    for ((name, artifact), held) in names.iter().zip(artifacts).zip(held) {
        match held {
            Ok(Held::Project(held) | Held::Global(held)) => {
                let subject = FitSubject::stored(&held.meta, Some(&held.bytes));
                let fit = version_fit(&subject, served_wit_level());
                if let Some(refusal) = fit_refusal(name.as_str(), &artifact.version, fit) {
                    return Err(refusal);
                }
            }
            Ok(Held::Source) => {
                let Some(source) = sources.for_scope(name.scope()) else {
                    continue;
                };
                let Ok(published) = source.index() else {
                    continue;
                };
                let Some(listed) = published
                    .index
                    .artifacts
                    .iter()
                    .find(|listed| listed.name == name.name())
                else {
                    continue;
                };
                let Some(version) = select_version(listed, &artifact.version) else {
                    continue;
                };
                match version_fit(&FitSubject::indexed(version), served_wit_level()) {
                    VersionFit::Unserved(mismatched) => {
                        return Err(index_level_mismatch(
                            name.as_str(),
                            &artifact.version,
                            mismatched,
                            source.label(),
                            newest_fitting(listed).map(|fits| fits.version.as_str()),
                        ));
                    }
                    VersionFit::NeedsLaterMur { required, running } => {
                        return Err(needs_later_mur(
                            name.as_str(),
                            &artifact.version,
                            &required,
                            &running,
                        ));
                    }
                    VersionFit::Fits => {}
                }
            }
            // Read from the payload once it is fetched: the index is not asked for.
            Ok(Held::Locked(_)) | Err(_) => {}
        }
    }
    Ok(())
}

/// Pin one artifact `store` already holds, or copy it from the global store, or fetch it from its
/// scope's source, and write it to `store`. Each payload is held to its entry in `lock` as `check`
/// says before it is stored.
#[allow(clippy::too_many_arguments)]
fn fetch_and_store(
    name: &ArtifactName,
    version: &str,
    held: Result<Held, CliError>,
    sources: &Sources,
    lock: Option<&MurmurLock>,
    store: &LocalRegistry,
    global_store: &LocalRegistry,
    check: LockCheck,
) -> Result<FetchOutcome, CliError> {
    match held? {
        Held::Project(held) => {
            let pin = LockedSha256::any(&held.sha256);
            check_lock_entry(lock, name.as_str(), version, &pin, check)?;
            let (state, _) = check_stored_attestation(
                store,
                "the project store",
                name,
                version,
                &held.sha256,
                held.meta.owner_id,
                lock,
            )?;
            Ok(FetchOutcome::pinned(
                name,
                version,
                pin,
                held.meta.owner_id,
                held.bytes,
                state,
                "the project store",
                lock,
                None,
            ))
        }
        Held::Global(resolved) => {
            let pin = LockedSha256::any(&resolved.sha256);
            check_lock_entry(lock, name.as_str(), version, &pin, check)?;
            let owner_id = resolved.meta.owner_id;
            let (state, bundle) = check_stored_attestation(
                global_store,
                "the global store",
                name,
                version,
                &resolved.sha256,
                owner_id,
                lock,
            )?;
            store
                .store_installed_attested(
                    resolved.meta,
                    &resolved.bytes,
                    &resolved.sha256,
                    bundle.as_deref(),
                )
                .map_err(|error| store_error(error, name.as_str(), version))?;
            Ok(FetchOutcome::pinned(
                name,
                version,
                pin,
                owner_id,
                resolved.bytes,
                state,
                "the global store",
                lock,
                None,
            ))
        }
        Held::Locked(locked) => fetch_locked(name, version, locked, sources, lock, store, check),
        Held::Source => fetch_from_source(name, version, sources, lock, store, check),
    }
}

/// `mur pins set`: `artifact`, which `murmur.yaml` declares and whose `version` is the one asked
/// for, found in the project store, the global store or its scope's source, held to the fit, the
/// owner id and its sha256 as `mur install` holds it, and stored in `store` when it was not there.
/// Returns `lock` with the artifact's entry pinned to it, and the lines to print once it is
/// written. Nothing of `murmur.yaml` or `murmur.lock` is written.
pub(crate) fn pin_exact(
    artifact: &murmur_artifact::RuntimeArtifact,
    store: &LocalRegistry,
    lock: Option<&MurmurLock>,
) -> Result<(MurmurLock, Vec<String>), CliError> {
    let name = artifact_name_arg(&artifact.name)?;
    let version = artifact.version.as_str();
    let global_store = LocalRegistry::from_default_home().map_err(CliError::from)?;
    let sources = Sources::load()?;
    let held = vec![held_payload(&name, version, store, &global_store)
        .and_then(|held| locked_payload(Ok(held), &name, version, lock, &sources))];
    let names = [name.clone()];
    let artifacts = [artifact];
    check_owners(&names, &artifacts, &held, &sources, lock)?;
    check_fits(&names, &artifacts, &held, &sources)?;
    let held = held.into_iter().next().expect("one artifact, one answer")?;
    let outcome = fetch_and_store(
        &name,
        version,
        Ok(held),
        &sources,
        lock,
        store,
        &global_store,
        LockCheck::PinOnly,
    )?;
    let mut lines = outcome.warnings;
    let mut pinned = lock.cloned().unwrap_or_else(|| MurmurLock {
        lock_version: LOCK_VERSION,
        artifacts: Vec::new(),
    });
    if let Some(upsert) = outcome.lock_upsert {
        lines.extend(pin_in_lock(
            &mut pinned,
            &upsert.name,
            &upsert.version,
            upsert.sha256,
            upsert.owner_id,
            upsert.signer.as_deref(),
            upsert.download,
        ));
    }
    Ok((pinned, lines))
}

/// Look `name@version` up in its scope's source, fetch it, and write it to `store` and the global
/// store ([`keep_in_global_store`]), held to its entry in `lock` as `check` says before anything is
/// stored.
fn fetch_from_source(
    name: &ArtifactName,
    version: &str,
    sources: &Sources,
    lock: Option<&MurmurLock>,
    store: &LocalRegistry,
    check: LockCheck,
) -> Result<FetchOutcome, CliError> {
    let source = sources.source_for(name, Some(version))?;
    let resolved = resolve(
        &*source,
        name,
        Some(version),
        ExplicitVersion::FitChecked,
        lock,
    )
    .map_err(install_resolve_error)?;
    let meta = source_meta(name, version, &resolved.manifest, Some(resolved.owner_id));
    let pin = LockedSha256::any(&resolved.sha256);
    check_lock_entry(lock, name.as_str(), version, &pin, check)?;
    let kept = store_received(
        store,
        meta,
        &resolved.bytes,
        &resolved.sha256,
        resolved.bundle.as_deref(),
    )?;
    let mut outcome = FetchOutcome::pinned(
        name,
        version,
        pin,
        Some(resolved.owner_id),
        resolved.bytes,
        resolved.attestation,
        &resolved.source,
        lock,
        resolved.download,
    );
    outcome.warnings.extend(kept);
    Ok(outcome)
}

/// Write a payload a source served to `store` and keep a copy in the global store, returning the
/// warning lines of a copy the global store did not take.
fn store_received(
    store: &LocalRegistry,
    meta: ArtifactMeta,
    bytes: &[u8],
    sha256: &str,
    bundle: Option<&[u8]>,
) -> Result<Vec<String>, CliError> {
    store
        .store_installed_attested(meta.clone(), bytes, sha256, bundle)
        .map_err(|error| store_error(error, meta.name.as_str(), &meta.version))?;
    Ok(keep_in_global_store(store, &meta, bytes, sha256, bundle))
}

/// Fetch `name@version` by the asset its `murmur.lock` entry recorded, with no lookup of the
/// source's repository, releases or index, and write it to `store` and the global store.
///
/// Checked in order, before anything is stored: the bytes against the entry's pin (`E-REG-005`),
/// the packed `name:` and `version:`, the fit to the WIT level this mur serves, and the
/// attestation the entry recorded, fetched by its own asset id and verified offline against the
/// pin and the owner id the scope is held to. A payload or bundle asset the source no longer holds
/// falls back to [`fetch_from_source`]; any other failure to answer is the error the lookup gives
/// for it.
fn fetch_locked(
    name: &ArtifactName,
    version: &str,
    locked: LockedAsset,
    sources: &Sources,
    lock: Option<&MurmurLock>,
    store: &LocalRegistry,
    check: LockCheck,
) -> Result<FetchOutcome, CliError> {
    let LockedAsset {
        source,
        download,
        owner_id,
    } = locked;
    let target = format!("{name}@{version}");
    let unanswered = |error: SourceError| {
        install_resolve_error(Box::new(ResolveError::Unanswered {
            source: download.source.clone(),
            target: target.clone(),
            error,
        }))
    };
    let bytes = match source.fetch_asset(download.asset_id, true) {
        Ok(bytes) => bytes,
        Err(SourceError::NotFound(_)) => {
            return fetch_from_source(name, version, sources, lock, store, check)
        }
        Err(error) => return Err(unanswered(error)),
    };

    let sha256 = sha256_hex(&bytes);
    let pin = LockedSha256::any(&sha256);
    check_lock_entry(lock, name.as_str(), version, &pin, check)?;

    let manifest = packed_manifest(
        &bytes,
        name,
        version,
        &download.source,
        &target,
        &download.file,
    )
    .map_err(install_resolve_error)?;
    let meta = source_meta(name, version, &manifest, owner_id);
    if let Some(refusal) = fit_refusal(
        name.as_str(),
        version,
        version_fit(&FitSubject::stored(&meta, Some(&bytes)), served_wit_level()),
    ) {
        return Err(refusal);
    }

    let bundle = match download.attestation_asset_id {
        None => None,
        Some(asset_id) => match source.fetch_asset(asset_id, false) {
            Ok(bundle) => Some(bundle),
            // A bundle uploaded again has a new id: reading the old one as absent would drop a
            // pinned signer the release still attests.
            Err(SourceError::NotFound(_)) => {
                return fetch_from_source(name, version, sources, lock, store, check)
            }
            Err(error) => return Err(unanswered(error)),
        },
    };
    let attestation = match &bundle {
        None => AttestationState::Absent,
        Some(bundle) => {
            let expected = Expected {
                sha256: &sha256,
                owner_id: stored_owner_expectation(name, owner_id, lock),
                repo: None,
            };
            attestation::assess(Some(bundle), &expected, attestation::trusted_root()?)
                .map_err(|reason| attestation::refusal(&target, &download.source, &reason))?
        }
    };
    let bundle = bundle.filter(|_| matches!(attestation, AttestationState::Verified { .. }));

    let kept = store_received(store, meta, &bytes, &sha256, bundle.as_deref())?;
    let mut outcome = FetchOutcome::pinned(
        name,
        version,
        pin,
        owner_id,
        bytes,
        attestation,
        &download.source,
        lock,
        Some(download.clone()),
    );
    outcome.warnings.extend(kept);
    Ok(outcome)
}

/// Install a `.mur.zip` sitting on this filesystem into `store`, as `local/<packed name>`, and pin
/// it in the project's `murmur.lock` when `lock_path` is given. Returns the pins of a capsule
/// package, every scope already checked, for the caller to install.
///
/// A file can claim no other scope: a scope says whose artifact it is, and nothing in a file on
/// disk shows that it came from the owner it would name.
fn install_from_local_file(
    path_str: &str,
    store: &LocalRegistry,
    lock_path: Option<&Path>,
) -> Result<(Stored, Option<CapsulePins>), RefError> {
    let bytes = std::fs::read(path_str)
        .map_err(|e| CliError::new(E_IO_003, format!("failed to read {path_str}: {e}")))?;

    let manifest = load_manifest_from_artifact_bytes(&bytes).map_err(|error| {
        native_payload_refusal(&error, LOCAL_SCOPE, &bytes).unwrap_or_else(|| {
            CliError::new(
                E_IO_003,
                format!("{path_str} is not a valid .mur.zip: {error}"),
            )
        })
    })?;

    let name = ArtifactName::from_parts(LOCAL_SCOPE, &manifest.name).map_err(|error| {
        CliError::new(
            E_IO_003,
            format!("{path_str} declares a name that cannot be installed: {error}"),
        )
    })?;
    let pins = checked_pins(&name, &manifest.version, &bytes, store)?;
    let sha256 = sha256_hex(&bytes);
    let meta = ArtifactMeta {
        name: name.clone(),
        version: manifest.version.clone(),
        runtime: manifest.registry_runtime(),
        artifact_runtime: manifest.runtime.clone(),
        description: None,
        tags: Vec::new(),
        wit_contracts: None,
        owner_id: None,
        built_at_level: None,
    };
    let pin = LockedSha256::any(&sha256);
    store
        .store_installed_overwrite(meta, &bytes, &sha256)
        .map_err(|error| store_error(error, name.as_str(), &manifest.version))?;
    if let Some(lock_path) = lock_path {
        if let Some(adoption) = upsert_lock_entry(
            lock_path,
            name.as_str(),
            &manifest.version,
            pin,
            None,
            None,
            None,
        )? {
            capsule_runtime::report_println!("{adoption}");
        }
    }

    capsule_runtime::report_println!("Installed {name}@{} from {path_str}", manifest.version);
    Ok((
        Stored {
            name: name.to_string(),
            version: manifest.version,
            payload: bytes.into(),
            pinned_by: None,
        },
        pins,
    ))
}

fn is_local_path(s: &str) -> bool {
    s.starts_with("./")
        || s.starts_with("../")
        || s.starts_with('/')
        || (s.contains('/') && s.ends_with(".mur.zip"))
}

/// `<scope>/<name>[@<version>]`. The name is refused with `E-REG-007` when it is not a full name,
/// and a reserved version with `E-REG-004`: the index lists no such version, and leaving the
/// version out already asks for the newest that fits.
fn parse_name_ref(input: &str) -> Result<(ArtifactName, Option<&str>), CliError> {
    let mut segments = input.split('@');
    let name = segments.next().unwrap_or_default();
    let version = segments.next();
    if name.is_empty() || version == Some("") || segments.next().is_some() {
        return Err(CliError::new(
            E_IO_003,
            "artifact reference must be in the format <scope/name[@version]>",
        ));
    }
    let name = artifact_name_arg(name)?;
    if let Some(version) = version {
        if is_reserved_version(version) {
            return Err(CliError::with_hint(
                E_REG_004,
                format!("version '{version}' is reserved and names no single version of {name}"),
                format!(
                    "omit the version to install the newest version that fits this mur: mur \
                     install {name}"
                ),
            ));
        }
    }
    Ok((name, version))
}

fn store_display(store: &LocalRegistry) -> String {
    let root = store.root();
    if let Ok(home) = std::env::var("HOME") {
        let home = Path::new(&home);
        if let Ok(rel) = root.strip_prefix(home) {
            return format!("~/{}", rel.display());
        }
    }
    root.display().to_string()
}

#[cfg(test)]
mod tests {
    use murmur_artifact::{LockOrigin, LockedSha256, MurmurLock, LOCK_VERSION};

    use super::{check_lock_entry, LockCheck, CHANGED_BYTES_HINT};

    fn pinned_lock() -> MurmurLock {
        let mut lock = MurmurLock {
            lock_version: LOCK_VERSION,
            artifacts: Vec::new(),
        };
        lock.upsert(
            "ana/tool",
            "1.0.0",
            LockedSha256::any("pinned-hash"),
            LockOrigin::Operator,
        );
        lock
    }

    /// Each lock check against an entry pinning `ana/tool@1.0.0` at `pinned-hash`.
    #[test]
    fn each_lock_check_refuses_only_what_it_holds_the_entry_to() {
        let lock = pinned_lock();
        let check = |version: &str, hash: &str, mode: LockCheck| {
            check_lock_entry(
                Some(&lock),
                "ana/tool",
                version,
                &LockedSha256::any(hash),
                mode,
            )
            .err()
        };
        let all = [
            LockCheck::VersionAndPin,
            LockCheck::PinOnly,
            LockCheck::Frozen,
        ];

        for mode in all {
            assert!(check("1.0.0", "pinned-hash", mode).is_none(), "{mode:?}");
            let changed = check("1.0.0", "other-hash", mode).unwrap();
            assert_eq!(changed.code, "E-REG-005");
            assert_eq!(
                changed.message,
                "murmur.lock conflict for 'ana/tool': 'ana/tool' is pinned at sha256 pinned-hash, \
                 but other-hash was resolved"
            );
            assert_eq!(changed.hint.as_deref(), Some(CHANGED_BYTES_HINT));
            assert!(
                check_lock_entry(None, "ana/tool", "2.0.0", &LockedSha256::any("x"), mode).is_ok()
            );
        }

        assert!(check("1.1.0", "new-hash", LockCheck::PinOnly).is_none());
        let moved = check("1.1.0", "new-hash", LockCheck::VersionAndPin).unwrap();
        assert_eq!(
            moved.message,
            "murmur.lock conflict for 'ana/tool': pinned ana/tool@1.0.0, but ana/tool@1.1.0 was \
             resolved"
        );
        assert_eq!(
            moved.hint.as_deref(),
            Some("to move ana/tool to 1.1.0, change its version in murmur.yaml and run `mur install`")
        );
        let frozen = check("1.1.0", "new-hash", LockCheck::Frozen).unwrap();
        assert_eq!(frozen.message, moved.message);
        assert_eq!(
            frozen.hint.as_deref(),
            Some(
                "--frozen does not change murmur.lock; run `mur install` without --frozen to take \
                 1.1.0"
            )
        );
    }
}
