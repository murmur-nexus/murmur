use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use capsule_runtime::served_wit_level;
use murmur_artifact::{
    compare_versions, version_fit, ArtifactIndex, ArtifactIndexError, ArtifactMeta,
    AuthRequirement, FitSubject, LocalRegistry, Registry, VersionFit, MAP_FACTS_URL,
};

use crate::{
    config,
    error::{CliError, E_IDX_002, E_IO_003, SUPERSEDED_INDEX_HINT},
    source::scope_policy::ScopePolicy,
    stores::installed_contracts,
};

/// What `mur search` reads with no `--index` and no `registry.index_url`: MAP's index, which lists
/// the artifacts of every scope MAP has found. `registry.index_url` in
/// `~/.murmur/config.yaml` replaces it, and `--index` replaces both for one command.
pub const DEFAULT_SEARCH_INDEX_URL: &str = MAP_FACTS_URL;

/// One artifact as `mur search` lists it, from an index or from the global store.
struct SearchEntry {
    /// `<scope>/<name>`.
    full_name: String,
    runtime: String,
    description: Option<String>,
    tags: Vec<String>,
    /// The index entry's `auth.requirement`; `None` when it declares none, and always for an
    /// entry from the global store.
    auth: Option<AuthRequirement>,
    /// Newest first, each with its fit for this `mur` on this host.
    versions: Vec<(String, VersionFit)>,
}

impl SearchEntry {
    fn newest_fitting(&self) -> Option<&str> {
        self.versions
            .iter()
            .find(|(_, fit)| *fit == VersionFit::Fits)
            .map(|(version, _)| version.as_str())
    }

    /// The line under the table saying why the newest version is not the one listed, or `None`
    /// when it is.
    fn note(&self) -> Option<String> {
        let (version, fit) = self.versions.first()?;
        crate::source::fit_note(&self.full_name, version, fit)
    }

    fn matches(&self, query_lower: &str) -> bool {
        self.full_name.to_lowercase().contains(query_lower)
            || self
                .description
                .as_deref()
                .is_some_and(|d| d.to_lowercase().contains(query_lower))
            || self
                .tags
                .iter()
                .any(|t| t.to_lowercase().contains(query_lower))
    }
}

// ── Entry point ───────────────────────────────────────────────────────────────

/// Where `--index` reads the artifact index from.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum IndexSource<'a> {
    /// `local`: the global store's own listing.
    GlobalStore,
    /// A value starting `http://` or `https://`.
    Url(&'a str),
    /// Any other value: a file path, relative to the working directory or absolute.
    File(&'a str),
}

impl<'a> IndexSource<'a> {
    pub(crate) fn parse(value: &'a str) -> Self {
        if value == "local" {
            Self::GlobalStore
        } else if value.starts_with("http://") || value.starts_with("https://") {
            Self::Url(value)
        } else {
            Self::File(value)
        }
    }
}

pub(crate) fn run_search(query: &str, index: Option<&str>, limit: usize) -> Result<(), CliError> {
    // A store listing names what is installed already; an index names what a source would fetch,
    // which `registry.scopes.allow` decides.
    let policy = match index.map(IndexSource::parse) {
        Some(IndexSource::GlobalStore) => None,
        _ => Some(ScopePolicy::load()?),
    };
    let entries = match index.map(IndexSource::parse) {
        Some(IndexSource::GlobalStore) => scan_local()?,
        Some(IndexSource::File(path)) => search_entries(path, &read_text_file(path)?)?,
        Some(IndexSource::Url(url)) => search_entries(url, &fetch_remote(url)?)?,
        None => {
            let url = resolve_index_url()?;
            search_entries(&url, &fetch_remote(&url)?)?
        }
    };

    let query_lower = query.to_lowercase();
    let matches: Vec<&SearchEntry> = entries
        .iter()
        .filter(|entry| entry.matches(&query_lower))
        .take(limit)
        .collect();

    if matches.is_empty() {
        capsule_runtime::report_println!("No results found.");
        return Ok(());
    }

    print_results(&matches, policy.as_ref());
    Ok(())
}

// ── Index sources ─────────────────────────────────────────────────────────────

fn resolve_index_url() -> Result<String, CliError> {
    let config = config::load_effective_mur_config()?;
    Ok(config
        .registry
        .index_url
        .unwrap_or_else(|| DEFAULT_SEARCH_INDEX_URL.to_string()))
}

/// `E-IDX-002` for an index read from `source` (a path or URL) that this `mur` cannot use.
pub(crate) fn index_error(source: &str, error: ArtifactIndexError) -> CliError {
    let message = format!("artifact index {source} {error}");
    match error {
        ArtifactIndexError::Superseded(_) => {
            CliError::with_hint(E_IDX_002, message, SUPERSEDED_INDEX_HINT)
        }
        _ => CliError::new(E_IDX_002, message),
    }
}

/// Read an index from a file: `E-IO-003` when it cannot be read, `E-IDX-002` when it is
/// not an index this `mur` reads.
pub(crate) fn read_index_file(path: &str) -> Result<ArtifactIndex, CliError> {
    read_index_file_verbatim(path).map(|(index, _)| index)
}

/// [`read_index_file`], also returning the file's text exactly as read.
pub(crate) fn read_index_file_verbatim(path: &str) -> Result<(ArtifactIndex, String), CliError> {
    let raw = read_text_file(path)?;
    let index = ArtifactIndex::from_json(&raw).map_err(|error| index_error(path, error))?;
    Ok((index, raw))
}

/// The text of the index file at `path`, or `E-IO-003`.
fn read_text_file(path: &str) -> Result<String, CliError> {
    std::fs::read_to_string(path).map_err(|e| {
        CliError::new(
            E_IO_003,
            format!("failed to read artifact index from {path}: {e}"),
        )
    })
}

/// The text of the index at `url`, or `E-IO-003`.
fn fetch_remote(url: &str) -> Result<String, CliError> {
    fetch_index_text(url, Duration::from_secs(30)).map_err(|reason| {
        CliError::new(
            E_IO_003,
            format!("failed to fetch artifact index from {url}: {reason}"),
        )
    })
}

/// The search entries of the index `raw`, read from `source` (a path or URL), or `E-IDX-002`.
fn search_entries(source: &str, raw: &str) -> Result<Vec<SearchEntry>, CliError> {
    ArtifactIndex::from_json(raw)
        .map(index_entries)
        .map_err(|error| index_error(source, error))
}

/// The body of a GET of `url` within `timeout`, or why there is none: the request failed, the
/// status is not 2xx, or the body is not text.
pub(crate) fn fetch_index_text(url: &str, timeout: Duration) -> Result<String, String> {
    let client = crate::http::blocking_agent(timeout);
    let mut response = client.get(url).call().map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    response
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())
}

fn index_entries(index: ArtifactIndex) -> Vec<SearchEntry> {
    index
        .artifacts
        .into_iter()
        .map(|artifact| SearchEntry {
            full_name: artifact.full_name(),
            versions: artifact
                .versions
                .iter()
                .map(|v| {
                    let fit = version_fit(&FitSubject::indexed(v), served_wit_level());
                    (v.version.clone(), fit)
                })
                .collect(),
            runtime: artifact.kind,
            description: Some(artifact.description).filter(|text| !text.is_empty()),
            tags: artifact.tags,
            auth: artifact.auth,
        })
        .collect()
}

/// The global store as search entries, one per full name. A version's interfaces are the ones
/// `mur doctor` reads for it.
fn scan_local() -> Result<Vec<SearchEntry>, CliError> {
    let registry = LocalRegistry::from_default_home().map_err(CliError::from)?;
    let mut by_name: BTreeMap<String, Vec<ArtifactMeta>> = BTreeMap::new();
    for meta in registry.list_index().map_err(CliError::from)? {
        by_name.entry(meta.name.to_string()).or_default().push(meta);
    }

    Ok(by_name
        .into_iter()
        .map(|(full_name, mut metas)| {
            metas.sort_by(|a, b| compare_versions(&b.version, &a.version));
            let versions = metas
                .iter()
                .map(|meta| {
                    let subject = FitSubject::component(
                        installed_contracts(&registry, meta).unwrap_or_default(),
                    );
                    let fit = version_fit(&subject, served_wit_level());
                    (meta.version.clone(), fit)
                })
                .collect();
            let newest = metas.swap_remove(0);
            SearchEntry {
                full_name,
                runtime: newest.artifact_runtime,
                description: newest.description,
                tags: newest.tags,
                auth: None,
                versions,
            }
        })
        .collect())
}

// ── Output ────────────────────────────────────────────────────────────────────

/// The table, then a line for each listed version that does not fit and for each scope `policy`
/// refuses.
fn print_results(entries: &[&SearchEntry], policy: Option<&ScopePolicy>) {
    const H_NAME: &str = "NAME";
    const H_VERSION: &str = "VERSION";
    const H_RUNTIME: &str = "RUNTIME";
    const H_AUTH: &str = "AUTH";
    const H_DESC: &str = "DESCRIPTION";
    const NONE: &str = "\u{2014}";

    let rows: Vec<[String; 5]> = entries
        .iter()
        .map(|e| {
            [
                e.full_name.as_str(),
                e.newest_fitting().unwrap_or(NONE),
                e.runtime.as_str(),
                e.auth.map(AuthRequirement::as_str).unwrap_or(NONE),
                e.description.as_deref().unwrap_or(NONE),
            ]
            .map(terminal_text)
        })
        .collect();
    let width = |column: usize, header: &str| {
        rows.iter()
            .map(|row| row[column].chars().count())
            .max()
            .unwrap_or(0)
            .max(header.len())
    };
    let nw = width(0, H_NAME);
    let vw = width(1, H_VERSION);
    let rw = width(2, H_RUNTIME);
    let aw = width(3, H_AUTH);

    capsule_runtime::report_println!(
        "{H_NAME:<nw$}  {H_VERSION:<vw$}  {H_RUNTIME:<rw$}  {H_AUTH:<aw$}  {H_DESC}"
    );
    for [name, version, runtime, auth, desc] in &rows {
        capsule_runtime::report_println!(
            "{name:<nw$}  {version:<vw$}  {runtime:<rw$}  {auth:<aw$}  {desc}"
        );
    }

    let mut notes: Vec<String> = entries.iter().filter_map(|e| e.note()).collect();
    if let Some(policy) = policy {
        let refused: BTreeSet<&str> = entries
            .iter()
            .filter_map(|e| e.full_name.split_once('/').map(|(scope, _)| scope))
            .filter(|scope| !policy.allows(scope))
            .collect();
        notes.extend(refused.into_iter().map(|scope| {
            format!("{scope}: not in registry.scopes.allow, so `mur install` refuses its artifacts")
        }));
    }
    if !notes.is_empty() {
        capsule_runtime::report_println!();
        for note in notes {
            capsule_runtime::report_println!("{}", terminal_text(&note));
        }
    }
}

/// `text` with every control character a space: an index's text and a packed manifest's are
/// written by their publishers, and an escape sequence or line break in either would act on the
/// terminal or break the layout it is printed in.
pub(crate) fn terminal_text(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use murmur_artifact::{AuthRequirement, VersionFit};

    use super::{search_entries, terminal_text, IndexSource, DEFAULT_SEARCH_INDEX_URL};

    #[test]
    fn the_default_index_is_maps() {
        assert_eq!(
            DEFAULT_SEARCH_INDEX_URL,
            "https://map.murmur.nexus/facts.json"
        );
    }

    #[test]
    fn an_index_lists_each_artifact_under_its_full_name_with_every_version() {
        let sha = "a".repeat(64);
        let index = format!(
            r#"{{"schema": 1, "generated_at": "2026-12-02T05:00:29Z", "artifacts": [
            {{"scope": "ana", "name": "tool-x", "kind": "tool", "description": "Does x.",
             "tags": ["x"], "version": "0.3.0", "release": "v3", "sha256": "{sha}",
             "exports": [], "imports": ["murmur:nope/run@9.0.0"],
             "previous_versions": [
               {{"version": "0.2.0", "release": "v2", "sha256": "{sha}", "exports": [],
                "imports": []}}
             ]}}
        ]}}"#
        );
        let entries = search_entries("facts.json", &index).unwrap();
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.full_name, "ana/tool-x");
        assert_eq!(entry.runtime, "tool");
        let versions: Vec<&str> = entry.versions.iter().map(|(v, _)| v.as_str()).collect();
        assert_eq!(versions, ["0.3.0", "0.2.0"]);
        assert!(matches!(entry.versions[0].1, VersionFit::Unserved(_)));
        assert_eq!(entry.newest_fitting(), Some("0.2.0"));
        assert!(entry.matches("does x"));
    }

    #[test]
    fn auth_reads_as_declared_or_not_at_all() {
        let cases: [(&str, Option<AuthRequirement>); 11] = [
            (
                r#"{"requirement": "required"}"#,
                Some(AuthRequirement::Required),
            ),
            (
                r#"{"requirement": "optional"}"#,
                Some(AuthRequirement::Optional),
            ),
            (
                r#"{"requirement": "none"}"#,
                Some(AuthRequirement::NoneNeeded),
            ),
            ("", None),
            (r#""required""#, None),
            (r#"["required"]"#, None),
            ("{}", None),
            (r#"{"requirement": 7}"#, None),
            (r#"{"requirement": "Required"}"#, None),
            (r#"{"requirement": "mandatory"}"#, None),
            (r#"{"requirement": "required\u001b[2J"}"#, None),
        ];
        let sha = "a".repeat(64);
        let artifacts: Vec<String> = cases
            .iter()
            .enumerate()
            .map(|(i, (auth, _))| {
                let auth = if auth.is_empty() {
                    String::new()
                } else {
                    format!(r#""auth": {auth},"#)
                };
                format!(
                    r#"{{"scope": "ana", "name": "tool-{i}", "kind": "tool", "description": "",
                    "tags": [], {auth} "version": "0.1.0", "release": "v1", "sha256": "{sha}",
                    "exports": [], "imports": [], "previous_versions": []}}"#
                )
            })
            .collect();
        let index = format!(r#"{{"schema": 1, "artifacts": [{}]}}"#, artifacts.join(","));
        let entries = match search_entries("facts.json", &index) {
            Ok(entries) => entries,
            Err(error) => panic!("{}", error.message),
        };
        for (i, (auth, expected)) in cases.iter().enumerate() {
            assert_eq!(entries[i].full_name, format!("ana/tool-{i}"));
            assert_eq!(entries[i].auth, *expected, "auth: {auth}");
        }
    }

    #[test]
    fn anything_but_a_schema_1_index_is_e_idx_002() {
        for bad in [
            "{",
            r#"{"schema": 7, "artifacts": []}"#,
            r#"{"schema": 1}"#,
            r#"{"schema_version": 2, "scope": "ana", "artifacts": []}"#,
        ] {
            let error = match search_entries("i.json", bad) {
                Ok(_) => panic!("{bad} must be refused"),
                Err(error) => error,
            };
            assert_eq!(error.code, crate::error::E_IDX_002, "{bad}");
            assert!(
                error.message.starts_with("artifact index i.json "),
                "{}",
                error.message
            );
        }
    }

    #[test]
    fn a_control_character_never_reaches_the_terminal() {
        assert_eq!(terminal_text("a\x1b[2Jb\nc"), "a [2Jb c");
    }

    #[test]
    fn local_names_the_global_store() {
        assert_eq!(IndexSource::parse("local"), IndexSource::GlobalStore);
    }

    #[test]
    fn an_http_or_https_value_is_a_url() {
        for url in [
            "http://127.0.0.1:8080/artifacts-index.json",
            "https://example.com/artifacts-index.json",
        ] {
            assert_eq!(IndexSource::parse(url), IndexSource::Url(url));
        }
    }

    #[test]
    fn any_other_value_is_a_file_path() {
        for path in [
            "./artifacts-index.json",
            "artifacts-index.json",
            "../index/artifacts-index.json",
            "/abs/artifacts-index.json",
            "localhost/artifacts-index.json",
        ] {
            assert_eq!(IndexSource::parse(path), IndexSource::File(path));
        }
    }
}
