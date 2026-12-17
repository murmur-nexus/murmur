use murmur_artifact::{
    load_runtime_manifest, resolve_manifest_path, ArtifactMeta, LocalRegistry, MurmurLock, Registry,
};
use serde::Serialize;

use crate::{commands::install::find_project_root, error::CliError};

// ── Entry point ───────────────────────────────────────────────────────────────

pub(crate) fn run_list(
    global: bool,
    all: bool,
    contract: Option<&str>,
    json: bool,
) -> Result<(), CliError> {
    if json {
        return run_list_json(global, all, contract);
    }
    if all {
        return run_list_all(contract);
    }

    let store = resolve_store(global)?;
    let index = store.list_index().map_err(CliError::from)?;
    let index = filter_by_contract(index, contract);

    if index.is_empty() {
        capsule_runtime::report_println!("No artifacts found.");
        return Ok(());
    }

    print_artifact_table(&index, contract);
    Ok(())
}

// ── Store resolution ──────────────────────────────────────────────────────────

/// Returns the project store when inside a project dir, global store otherwise.
/// With `global = true`, always returns the global store.
fn resolve_store(global: bool) -> Result<LocalRegistry, CliError> {
    resolve_labelled_store(global).map(|(store, _)| store)
}

/// [`resolve_store`]'s choice, with the label of the store it chose.
fn resolve_labelled_store(global: bool) -> Result<(LocalRegistry, StoreLabel), CliError> {
    let global_store = || {
        LocalRegistry::from_default_home()
            .map(|store| (store, StoreLabel::Global))
            .map_err(CliError::from)
    };
    if global {
        return global_store();
    }
    match find_project_root() {
        Ok(root) => Ok((
            LocalRegistry::new(root.join(".murmur").join("artifacts")),
            StoreLabel::Project,
        )),
        Err(_) => global_store(),
    }
}

// ── --contract: filtering on a recorded WIT interface ─────────────────────────

/// The recorded interface names of `meta` starting with `prefix`.
///
/// Both directions count: a version bump renames the interface for an artifact that imports it
/// exactly as it does for one that exports it.
fn contract_matches(meta: &ArtifactMeta, prefix: &str) -> Vec<String> {
    meta.wit_contracts
        .as_ref()
        .map(|contracts| contracts.matching_prefix(prefix))
        .unwrap_or_default()
}

fn filter_by_contract(index: Vec<ArtifactMeta>, contract: Option<&str>) -> Vec<ArtifactMeta> {
    match contract {
        None => index,
        Some(prefix) => index
            .into_iter()
            .filter(|meta| !contract_matches(meta, prefix).is_empty())
            .collect(),
    }
}

fn format_contracts(meta: &ArtifactMeta, prefix: &str) -> String {
    contract_matches(meta, prefix).join(", ")
}

// ── --all: both stores with STORE column ─────────────────────────────────────

fn run_list_all(contract: Option<&str>) -> Result<(), CliError> {
    let mut entries: Vec<(String, ArtifactMeta)> = Vec::new();

    // Project store first (if we're in a project).
    if let Ok(root) = find_project_root() {
        let store = LocalRegistry::new(root.join(".murmur").join("artifacts"));
        if let Ok(mut index) = store.list_index() {
            index.sort_by(|a, b| a.name.cmp(&b.name).then(a.version.cmp(&b.version)));
            for meta in filter_by_contract(index, contract) {
                entries.push(("project".to_string(), meta));
            }
        }
    }

    // Global store second.
    let global_store = LocalRegistry::from_default_home().map_err(CliError::from)?;
    let mut global_index = global_store.list_index().map_err(CliError::from)?;
    global_index.sort_by(|a, b| a.name.cmp(&b.name).then(a.version.cmp(&b.version)));
    for meta in filter_by_contract(global_index, contract) {
        entries.push(("global".to_string(), meta));
    }

    if entries.is_empty() {
        capsule_runtime::report_println!("No artifacts found.");
        return Ok(());
    }

    print_artifact_table_scoped(&entries, contract);
    Ok(())
}

// ── --json: what the project runs with, and what is only installed ─────────

/// `mur list --json`: a stable interface. Keys keep their names, types and meanings and serialize
/// in declaration order; a key may be added, never removed or renamed.
#[derive(Debug, Serialize)]
struct ArtifactListing {
    /// The rows the table would print, then one row per declared entry no listed row matches.
    artifacts: Vec<ListedArtifact>,
}

/// One row of [`ArtifactListing`]. Every key is written on every row.
#[derive(Debug, PartialEq, Serialize)]
struct ListedArtifact {
    /// The full `<scope>/<name>`.
    name: String,
    /// The stored version of an installed row; the version the project resolves the entry to
    /// for a row that is not installed.
    version: String,
    /// The role: the table's `RUNTIME` value, or the manifest entry's `runtime:`.
    runtime: String,
    /// The store holding the row; `None` when no listed store holds it.
    store: Option<StoreLabel>,
    installed: bool,
    /// The project's `artifacts:` names this artifact and resolves it to this version.
    declared: bool,
    /// The declaring entry's local `source:` path as written.
    source: Option<String>,
    /// The `description:` of the artifact's own packed `murmur.yaml`, trailing whitespace trimmed.
    description: Option<String>,
    /// The top-level `capabilities:` block of the artifact's own packed `murmur.yaml`: what the
    /// artifact says it needs, never what a capsule grants it.
    declared_capabilities: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum StoreLabel {
    Project,
    Global,
}

/// What an installed payload's own packed `murmur.yaml` says about itself.
#[derive(Debug, Clone, Default, PartialEq)]
struct PackedManifest {
    description: Option<String>,
    capabilities: Option<serde_json::Value>,
}

/// A row the table would print, with its store and its packed manifest read.
#[derive(Debug, Clone)]
struct InstalledRow {
    store: StoreLabel,
    name: String,
    version: String,
    runtime: String,
    packed: PackedManifest,
}

/// One `artifacts:` entry of the project manifest, at the version the project resolves it to.
#[derive(Debug, Clone)]
struct DeclaredEntry {
    name: String,
    version: String,
    runtime: String,
    source: Option<String>,
}

impl DeclaredEntry {
    /// The entry at `lock`'s pin when `lock` pins `name`, else at `manifest_version`: the
    /// version staging resolves it to.
    fn resolved(
        name: String,
        manifest_version: String,
        runtime: String,
        source: Option<String>,
        lock: Option<&MurmurLock>,
    ) -> Self {
        let version = lock
            .and_then(|lock| lock.artifact_for(&name))
            .map_or(manifest_version, |pin| pin.resolved_version.clone());
        Self {
            name,
            version,
            runtime,
            source,
        }
    }
}

fn run_list_json(global: bool, all: bool, contract: Option<&str>) -> Result<(), CliError> {
    let project_root = find_project_root().ok();
    let declared = match &project_root {
        Some(root) => declared_entries(root)?,
        None => Vec::new(),
    };

    let mut installed = Vec::new();
    if all {
        if let Some(root) = &project_root {
            let store = LocalRegistry::new(root.join(".murmur").join("artifacts"));
            if let Ok(mut index) = store.list_index() {
                index.sort_by(|a, b| a.name.cmp(&b.name).then(a.version.cmp(&b.version)));
                push_installed(&mut installed, &store, StoreLabel::Project, index, contract);
            }
        }
        let store = LocalRegistry::from_default_home().map_err(CliError::from)?;
        let mut index = store.list_index().map_err(CliError::from)?;
        index.sort_by(|a, b| a.name.cmp(&b.name).then(a.version.cmp(&b.version)));
        push_installed(&mut installed, &store, StoreLabel::Global, index, contract);
    } else {
        let (store, label) = resolve_labelled_store(global)?;
        let index = store.list_index().map_err(CliError::from)?;
        push_installed(&mut installed, &store, label, index, contract);
    }

    let listing = ArtifactListing {
        artifacts: listed_artifacts(installed, &declared, contract.is_some()),
    };
    capsule_runtime::report_println!(
        "{}",
        serde_json::to_string_pretty(&listing)
            .expect("a listing of strings, booleans and JSON values always serializes")
    );
    Ok(())
}

/// The project's `artifacts:` entries, each at the `murmur.lock` pin when the lock pins its name,
/// else at its `version:`. Refuses as `mur run` does on a manifest or lock it cannot read.
fn declared_entries(root: &std::path::Path) -> Result<Vec<DeclaredEntry>, CliError> {
    let manifest = load_runtime_manifest(&resolve_manifest_path(root))
        .map_err(|error| super::manifest_error_naming_installed(error, root))?;
    let lock = super::read_optional_lockfile(root)?;
    Ok(manifest
        .artifacts
        .into_iter()
        .map(|artifact| {
            DeclaredEntry::resolved(
                artifact.name,
                artifact.version,
                artifact.runtime.as_str().to_string(),
                artifact.source,
                lock.as_ref(),
            )
        })
        .collect())
}

fn push_installed(
    rows: &mut Vec<InstalledRow>,
    store: &LocalRegistry,
    label: StoreLabel,
    index: Vec<ArtifactMeta>,
    contract: Option<&str>,
) {
    for meta in filter_by_contract(index, contract) {
        rows.push(InstalledRow {
            store: label,
            packed: packed_manifest(store, &meta),
            name: meta.name.to_string(),
            version: meta.version,
            runtime: meta.artifact_runtime,
        });
    }
}

/// The description and capabilities block `meta`'s stored payload declares in its own
/// `murmur.yaml`. Both are `None` when the payload or its manifest cannot be read.
fn packed_manifest(store: &LocalRegistry, meta: &ArtifactMeta) -> PackedManifest {
    let Some(manifest) = store
        .resolve(&meta.name, &meta.version)
        .ok()
        .and_then(|resolved| {
            murmur_artifact::load_manifest_yaml_from_artifact_bytes(&resolved.bytes).ok()
        })
        .and_then(|yaml| serde_norway::from_str::<serde_norway::Value>(&yaml).ok())
    else {
        return PackedManifest::default();
    };
    PackedManifest {
        description: manifest
            .get("description")
            .and_then(serde_norway::Value::as_str)
            .map(|text| text.trim_end().to_string()),
        capabilities: manifest
            .get("capabilities")
            .filter(|block| !block.is_null())
            .and_then(|block| serde_json::to_value(block).ok()),
    }
}

/// The `--json` rows: `installed` in the order given, each `declared` when an entry of `declared`
/// has its name and resolved version, then one row per entry no installed row matched, in
/// manifest order. With `contract_filtered`, those last rows are left out: a payload that is not
/// installed has no recorded interfaces to match.
fn listed_artifacts(
    installed: Vec<InstalledRow>,
    declared: &[DeclaredEntry],
    contract_filtered: bool,
) -> Vec<ListedArtifact> {
    let matching = |row: &InstalledRow| {
        declared
            .iter()
            .find(|entry| entry.name == row.name && entry.version == row.version)
    };
    let unmatched: Vec<&DeclaredEntry> = if contract_filtered {
        Vec::new()
    } else {
        declared
            .iter()
            .filter(|entry| {
                !installed
                    .iter()
                    .any(|row| entry.name == row.name && entry.version == row.version)
            })
            .collect()
    };

    let mut rows: Vec<ListedArtifact> = installed
        .iter()
        .map(|row| {
            let entry = matching(row);
            ListedArtifact {
                name: row.name.clone(),
                version: row.version.clone(),
                runtime: row.runtime.clone(),
                store: Some(row.store),
                installed: true,
                declared: entry.is_some(),
                source: entry.and_then(|entry| entry.source.clone()),
                description: row.packed.description.clone(),
                declared_capabilities: row.packed.capabilities.clone(),
            }
        })
        .collect();
    rows.extend(unmatched.into_iter().map(|entry| ListedArtifact {
        name: entry.name.clone(),
        version: entry.version.clone(),
        runtime: entry.runtime.clone(),
        store: None,
        installed: false,
        declared: true,
        source: entry.source.clone(),
        description: None,
        declared_capabilities: None,
    }));
    rows
}

// ── Table formatting ──────────────────────────────────────────────────────────

const H_CONTRACTS: &str = "CONTRACTS";

pub(crate) fn print_artifact_table(index: &[ArtifactMeta], contract: Option<&str>) {
    const H_NAME: &str = "NAME";
    const H_VERSION: &str = "VERSION";
    const H_RUNTIME: &str = "RUNTIME";

    let nw = index
        .iter()
        .map(|m| m.name.as_str().len())
        .max()
        .unwrap_or(0)
        .max(H_NAME.len());
    let vw = index
        .iter()
        .map(|m| m.version.len())
        .max()
        .unwrap_or(0)
        .max(H_VERSION.len());
    let rw = index
        .iter()
        .map(|m| m.artifact_runtime.len())
        .max()
        .unwrap_or(0)
        .max(H_RUNTIME.len());

    let Some(prefix) = contract else {
        capsule_runtime::report_println!("{H_NAME:<nw$}  {H_VERSION:<vw$}  {H_RUNTIME}");
        for meta in index {
            capsule_runtime::report_println!(
                "{name:<nw$}  {version:<vw$}  {runtime}",
                name = meta.name,
                version = meta.version,
                runtime = meta.artifact_runtime,
            );
        }
        return;
    };

    capsule_runtime::report_println!(
        "{H_NAME:<nw$}  {H_VERSION:<vw$}  {H_RUNTIME:<rw$}  {H_CONTRACTS}"
    );
    for meta in index {
        capsule_runtime::report_println!(
            "{name:<nw$}  {version:<vw$}  {runtime:<rw$}  {contracts}",
            name = meta.name,
            version = meta.version,
            runtime = meta.artifact_runtime,
            contracts = format_contracts(meta, prefix),
        );
    }
}

fn print_artifact_table_scoped(entries: &[(String, ArtifactMeta)], contract: Option<&str>) {
    const H_STORE: &str = "STORE";
    const H_NAME: &str = "NAME";
    const H_VERSION: &str = "VERSION";
    const H_RUNTIME: &str = "RUNTIME";

    let sw = entries
        .iter()
        .map(|(s, _)| s.len())
        .max()
        .unwrap_or(0)
        .max(H_STORE.len());
    let nw = entries
        .iter()
        .map(|(_, m)| m.name.as_str().len())
        .max()
        .unwrap_or(0)
        .max(H_NAME.len());
    let vw = entries
        .iter()
        .map(|(_, m)| m.version.len())
        .max()
        .unwrap_or(0)
        .max(H_VERSION.len());
    let rw = entries
        .iter()
        .map(|(_, m)| m.artifact_runtime.len())
        .max()
        .unwrap_or(0)
        .max(H_RUNTIME.len());

    let Some(prefix) = contract else {
        capsule_runtime::report_println!(
            "{H_STORE:<sw$}  {H_NAME:<nw$}  {H_VERSION:<vw$}  {H_RUNTIME}"
        );
        for (scope, meta) in entries {
            capsule_runtime::report_println!(
                "{scope:<sw$}  {name:<nw$}  {version:<vw$}  {runtime}",
                name = meta.name,
                version = meta.version,
                runtime = meta.artifact_runtime,
            );
        }
        return;
    };

    capsule_runtime::report_println!(
        "{H_STORE:<sw$}  {H_NAME:<nw$}  {H_VERSION:<vw$}  {H_RUNTIME:<rw$}  {H_CONTRACTS}"
    );
    for (scope, meta) in entries {
        capsule_runtime::report_println!(
            "{scope:<sw$}  {name:<nw$}  {version:<vw$}  {runtime:<rw$}  {contracts}",
            name = meta.name,
            version = meta.version,
            runtime = meta.artifact_runtime,
            contracts = format_contracts(meta, prefix),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed(store: StoreLabel, name: &str, version: &str) -> InstalledRow {
        InstalledRow {
            store,
            name: name.to_string(),
            version: version.to_string(),
            runtime: "tool".to_string(),
            packed: PackedManifest::default(),
        }
    }

    fn declared(name: &str, version: &str, runtime: &str, source: Option<&str>) -> DeclaredEntry {
        DeclaredEntry {
            name: name.to_string(),
            version: version.to_string(),
            runtime: runtime.to_string(),
            source: source.map(str::to_string),
        }
    }

    /// `(name, version, store, installed, declared, source)` of each row, in order.
    type Row = (
        &'static str,
        &'static str,
        Option<StoreLabel>,
        bool,
        bool,
        Option<&'static str>,
    );

    /// What a case is, the installed rows, the declared entries, whether `--contract` is given,
    /// and the rows expected.
    type Case = (
        &'static str,
        Vec<InstalledRow>,
        Vec<DeclaredEntry>,
        bool,
        Vec<Row>,
    );

    #[test]
    fn listed_artifacts_mark_declared_by_name_and_resolved_version() {
        use StoreLabel::{Global, Project};
        let lock_pin = |name: &str, manifest_version: &str, pinned: &str| {
            let lock = murmur_artifact::MurmurLock {
                lock_version: murmur_artifact::LOCK_VERSION,
                artifacts: vec![murmur_artifact::LockedArtifact {
                    name: name.to_string(),
                    resolved_version: pinned.to_string(),
                    sha256: murmur_artifact::LockedSha256::any("ab".repeat(32)),
                    origin: murmur_artifact::LockOrigin::Operator,
                    owner_id: None,
                    signer: None,
                }],
            };
            DeclaredEntry::resolved(
                name.to_string(),
                manifest_version.to_string(),
                "tool".to_string(),
                None,
                Some(&lock),
            )
        };
        let cases: Vec<Case> = vec![
            (
                "a lock pin overrides the manifest version",
                vec![
                    installed(Project, "local/a", "1.0.0"),
                    installed(Project, "local/a", "1.1.0"),
                ],
                vec![lock_pin("local/a", "1.0.0", "1.1.0")],
                false,
                vec![
                    ("local/a", "1.0.0", Some(Project), true, false, None),
                    ("local/a", "1.1.0", Some(Project), true, true, None),
                ],
            ),
            (
                "a second installed version of a declared name is not declared",
                vec![
                    installed(Global, "local/a", "1.0.0"),
                    installed(Global, "local/a", "2.0.0"),
                ],
                vec![declared("local/a", "2.0.0", "tool", None)],
                false,
                vec![
                    ("local/a", "1.0.0", Some(Global), true, false, None),
                    ("local/a", "2.0.0", Some(Global), true, true, None),
                ],
            ),
            (
                "unmatched entries follow in manifest order, a source carried",
                vec![installed(Project, "local/b", "1.0.0")],
                vec![
                    declared("local/z", "3.0.0", "hook", None),
                    declared("local/b", "1.0.0", "tool", Some("tools/b")),
                    declared("local/a", "1.0.0", "skill", Some("skills/a")),
                ],
                false,
                vec![
                    (
                        "local/b",
                        "1.0.0",
                        Some(Project),
                        true,
                        true,
                        Some("tools/b"),
                    ),
                    ("local/z", "3.0.0", None, false, true, None),
                    ("local/a", "1.0.0", None, false, true, Some("skills/a")),
                ],
            ),
            (
                "--contract drops the rows that are not installed",
                vec![installed(Global, "local/b", "1.0.0")],
                vec![
                    declared("local/b", "1.0.0", "tool", None),
                    declared("local/z", "3.0.0", "hook", None),
                ],
                true,
                vec![("local/b", "1.0.0", Some(Global), true, true, None)],
            ),
        ];

        for (case, rows, entries, contract_filtered, expected) in cases {
            let listed = listed_artifacts(rows, &entries, contract_filtered);
            let got: Vec<_> = listed
                .iter()
                .map(|row| {
                    (
                        row.name.as_str(),
                        row.version.as_str(),
                        row.store,
                        row.installed,
                        row.declared,
                        row.source.as_deref(),
                    )
                })
                .collect();
            assert_eq!(got, expected, "{case}");
        }
    }
}
