//! A gateway credential: the value an artifact's credential gateway attaches to each of that
//! artifact's keyed requests, and where it comes from.
//!
//! A `${NAME}` in an artifact entry's `gateway.api_key` is looked up at staging, first in the global config's
//! `credentials:` map and then in the launching environment — unless the manifest's
//! `control.secrets` lists `NAME`, in which case neither is consulted and the value is whatever a
//! controller has injected over the control surface, read from memory on every keyed request. A value from the config stays
//! re-readable for the whole session: every keyed request reads `credentials.NAME` from the file
//! and compares it with the value last read, so a key replaced by `mur config set -g` or by any
//! editor, in place or by rename, reaches a running capsule on the next request that reads the
//! file after the write. File metadata never decides whether to read: a same-size in-place write
//! can leave inode, size and timestamps as they were. A value from the environment or written
//! literally in the manifest is read once. An injected credential with no value held refuses its
//! artifact's keyed requests locally, and nothing reaches the upstream; so does a `${NAME}` the
//! operator marked `gateway.required: false` that no source held at launch, for the whole session.
//!
//! The credentials file is read by the runtime itself; no guest, tool or shell subprocess is handed
//! its path or its contents. Nothing here writes a value, a hash of one, its length or any prefix to
//! the trace, stderr, an error or `Debug` output.

use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use murmur_artifact::ApiKeyReference;
use serde::Deserialize;

use crate::{
    control_plane::InjectedSecrets,
    errors::RuntimeError,
    murmur_home::FileStamp,
    oauth_config::OAuthCredential,
    oauth_token::{OAuthReach, OAuthToken, OAuthUnavailable, E_RUN_069},
    trace::ResourceTraceAppender,
};

/// The diagnostic code a session fails with when the provider keeps rejecting its credential.
pub(crate) const E_RUN_027: &str = "E-RUN-027";

/// The code of a tool call's keyed request refused because its `control.secrets` credential has
/// no injected value.
pub(crate) const E_RUN_071: &str = "E-RUN-071";

/// The code of a tool call's keyed request whose `401` stood: the re-read found the same value,
/// or the one resend with a new value was rejected too.
pub(crate) const E_RUN_072: &str = "E-RUN-072";

/// Why one keyed request was refused because of its gateway credential: the code an `artifact`
/// frame carries as `code`, and the credential's name as the `gateway_credential` event writes
/// it. Never carries a value.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct CredentialRefusal {
    /// [`E_RUN_069`] for an OAuth credential with no usable access token or an unresolved
    /// optional one, [`E_RUN_071`] for an injected credential with no value, [`E_RUN_072`] for a
    /// standing `401`.
    pub(crate) code: &'static str,
    /// [`CredentialSource::credential_name`]: `None`, serialized as `null`, for a key written
    /// literally in the manifest.
    pub(crate) credential: Option<String>,
}

/// One tool call's record of the last keyed request its own store had refused, written by
/// [`crate::credential_gateway::CredentialGateway::send_for_call`] and read when the call ends.
///
/// Belongs to the call, never to the shared [`GatewayCredential`], so two calls of one tool in
/// flight never see each other's refusal. Clones share the record.
#[derive(Debug, Clone, Default)]
pub(crate) struct CredentialRefusalSlot(Arc<Mutex<Option<CredentialRefusal>>>);

impl CredentialRefusalSlot {
    /// Records `refusal`, replacing an earlier one: the last refused request wins.
    pub(crate) fn record(&self, refusal: CredentialRefusal) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(refusal);
    }

    /// The last refusal recorded, leaving none.
    pub(crate) fn take(&self) -> Option<CredentialRefusal> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

/// What [`GatewayCredential::redact`] puts where a credential value stood.
pub(crate) const REDACTED: &str = crate::secret_mask::MARKER;

/// Where a gateway credential comes from. Carries names and paths, never a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialSource {
    /// `credentials.<name>` in the global config file at `path`. Read before every keyed request.
    Config { path: PathBuf, name: String },
    /// The launching environment's variable `name`. Read once at launch.
    Environment { name: String },
    /// A literal `gateway.api_key` in the manifest. Read once at launch.
    ManifestLiteral,
    /// A `control.secrets` name, supplied by a controller over the control surface and held in
    /// memory only. Read before every keyed request.
    Injected { name: String },
    /// `oauth.<name>` in the global config: an access token minted at `token_host` from the
    /// refresh token in the state file at `state_path`, which is read before every keyed request.
    OAuth {
        name: String,
        state_path: PathBuf,
        token_host: String,
    },
    /// A `${name}` the operator marked `gateway.required: false` that resolved at launch from
    /// none of its sources. `config_path` is the global config looked in, when there was one.
    /// Holds no value and is never re-read: every keyed request is refused locally.
    Unresolved {
        name: String,
        config_path: Option<PathBuf>,
    },
}

impl CredentialSource {
    /// Names the source of `artifact`'s credential for an operator, without the value.
    pub fn label(&self, artifact: &str) -> String {
        match self {
            Self::Config { path, name } => {
                format!("credentials.{name} in {}", path.display())
            }
            Self::Environment { name } => {
                format!("from the environment variable {name}, which is read once at launch")
            }
            Self::ManifestLiteral => format!(
                "written literally as gateway.api_key on artifact '{artifact}' in murmur.yaml, \
                 which is read once at launch"
            ),
            Self::Injected { name } => format!(
                "{name}, injected by a controller over the control surface and held in memory only"
            ),
            Self::OAuth {
                name,
                state_path,
                token_host,
            } => format!(
                "oauth.{name}, refreshed at {token_host}, state in {}",
                state_path.display()
            ),
            Self::Unresolved { name, config_path } => format!(
                "{name}, optional and found at launch nowhere it was looked for ({})",
                places_looked(name, config_path.as_deref())
            ),
        }
    }

    /// The value of `session_start.credential_source`, `session_start.gateways[].credential_source`
    /// and the `source` of an `inference_credential` or `gateway_credential` event.
    pub fn trace_name(&self) -> &'static str {
        match self {
            Self::Config { .. } => "config",
            Self::Environment { .. } => "environment",
            Self::ManifestLiteral => "manifest",
            Self::Injected { .. } => "injected",
            Self::OAuth { .. } => "oauth",
            Self::Unresolved { .. } => UNRESOLVED,
        }
    }

    /// The credential name `${NAME}` referenced, or `None` for a manifest literal.
    pub fn credential_name(&self) -> Option<&str> {
        match self {
            Self::Config { name, .. }
            | Self::Environment { name }
            | Self::Injected { name }
            | Self::OAuth { name, .. }
            | Self::Unresolved { name, .. } => Some(name),
            Self::ManifestLiteral => None,
        }
    }
}

/// [`CredentialSource::trace_name`] of an optional credential found nowhere at launch.
const UNRESOLVED: &str = "unresolved";

/// Every place a `${name}` that `stage` found nowhere was looked for, in lookup order, for an
/// operator: `oauth.NAME` and `credentials.NAME` in the global config at `config_path` (or in the
/// global config, when there is none), then the environment variable.
pub(crate) fn places_looked(name: &str, config_path: Option<&Path>) -> String {
    let config = config_path.map_or_else(
        || "the global config".to_string(),
        |path| path.display().to_string(),
    );
    format!("oauth.{name} and credentials.{name} in {config}, and the environment variable {name}")
}

/// One keyed gateway's credential as `--explain-scope` and `session_start.effective_grants`
/// report it: `ScopeReport::gateway_credentials`. Names and sources only, never a value.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct GatewayCredentialReport {
    /// The artifact's full name, as the manifest wrote it.
    pub artifact: String,
    /// The `${NAME}` its `gateway.api_key` references; `null` for a key written literally.
    pub credential: Option<String>,
    /// `gateway.required` as the operator wrote it, `true` when absent.
    pub required: bool,
    /// Where the credential resolves from at launch: `injected`, `oauth`, `config`,
    /// `environment`, `manifest`, or `unresolved` when it is found nowhere.
    pub source: &'static str,
    /// Whether the entry is an `inference.alternates` driver other than the configured one, whose
    /// missing key stages its choice unavailable rather than refusing. Worded in the text report
    /// only.
    #[serde(skip)]
    pub alternate: bool,
}

/// The drivers `inference.alternates` names other than the configured `transport: http` driver:
/// those whose gateway credential found nowhere stages a choice unavailable instead of refusing
/// the launch. Empty off `transport: http`.
pub fn alternate_drivers(
    inference: Option<&murmur_artifact::InferenceConfig>,
) -> std::collections::HashSet<&str> {
    let Some(inference) = inference.filter(|inference| inference.transport == "http") else {
        return std::collections::HashSet::new();
    };
    let configured = inference
        .driver
        .as_ref()
        .map(|driver| driver.artifact.as_str());
    inference
        .alternates
        .iter()
        .map(|alternate| alternate.driver.as_str())
        .filter(|driver| Some(*driver) != configured)
        .collect()
}

/// The `Gateway credentials` block of `--explain-scope`'s text, one line per row; empty when no
/// entry has a keyed gateway.
pub(crate) fn render_gateway_credentials(rows: &[GatewayCredentialReport]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let mut out = String::from("\nGateway credentials\n");
    for row in rows {
        let credential = row.credential.as_deref().unwrap_or("<literal api_key>");
        let required = if row.required { "required" } else { "optional" };
        let consequence = match (row.source, row.required, row.alternate) {
            (UNRESOLVED, false, _) => {
                "; found nowhere, so its keyed requests fail with E-RUN-069 (W-RUN-024)"
            }
            (UNRESOLVED, true, true) => {
                "; found nowhere, so its driver choice is unavailable (W-RUN-003)"
            }
            (UNRESOLVED, true, false) => {
                "; found nowhere, so `mur run` refuses to launch with E-MAN-003"
            }
            _ => "",
        };
        out.push_str(&format!(
            "  {}: {credential} ({required}) -> {}{consequence}\n",
            row.artifact, row.source
        ));
    }
    out
}

/// One row per artifact whose `gateway:` has an `api_key`, in `entries` order, each naming the
/// source [`GatewayCredential::stage`] would take: a `control.secrets` name, then `oauth.NAME`,
/// then a non-empty `credentials.NAME` in `credentials_file`, then a non-empty environment
/// variable. Each of `entries` is an artifact's full name, its gateway, and whether it is one of
/// [`alternate_drivers`].
///
/// Presence checks only: no value is read into the report. `mur run --explain-scope` and staging
/// both build `effective_grants.gateway_credentials` here, so the two stay the same object.
#[must_use]
pub fn gateway_credential_reports<'a>(
    entries: impl IntoIterator<Item = (&'a str, &'a murmur_artifact::ArtifactGateway, bool)>,
    control: Option<&murmur_artifact::ControlConfig>,
    credentials_file: Option<&Path>,
) -> Vec<GatewayCredentialReport> {
    entries
        .into_iter()
        .filter_map(|(artifact, gateway, alternate)| {
            let reference = gateway.api_key.as_ref()?;
            let (credential, source) = match reference {
                ApiKeyReference::Literal(_) => (None, "manifest"),
                ApiKeyReference::Environment(name) => {
                    let source = if control.is_some_and(|control| control.declares_secret(name)) {
                        "injected"
                    } else if credentials_file.is_some_and(|path| config_holds_oauth(path, name)) {
                        "oauth"
                    } else if credentials_file
                        .is_some_and(|path| config_holds_credential(path, name))
                    {
                        "config"
                    } else if std::env::var(name).is_ok_and(|value| !value.is_empty()) {
                        "environment"
                    } else {
                        UNRESOLVED
                    };
                    (Some(name.clone()), source)
                }
            };
            Some(GatewayCredentialReport {
                artifact: artifact.to_string(),
                credential,
                required: gateway.required,
                source,
                alternate,
            })
        })
        .collect()
}

/// A provider rejection still waiting for the agent loop or a hook's `run-inference` to report it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CredentialRejection {
    pub(crate) status: u16,
    /// Whether the rejected request was the one resend made after a re-read found a new value.
    pub(crate) retried: bool,
}

/// How one call's keyed request had its credential refused, kept in that call's own record so its
/// failure is reported from what happened to it, whatever another call in flight met.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallRefusal {
    /// The provider answered with `status` and no different value was left to resend.
    Rejected(CredentialRejection),
    /// Refused before sending, for want of a value: the OAuth credential's reason it had no usable
    /// token, or `None` for an injected or unresolved credential.
    Unsent(Option<OAuthUnavailable>),
}

/// What an `inference_credential` or `gateway_credential` trace event records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CredentialChange {
    /// A re-read found a different value. `trigger` is `"file_changed"` or `"rejection"`.
    Rotated { trigger: &'static str },
    /// The provider answered a request carrying the credential with `status`.
    Rejected { status: u16, retried: bool },
    /// The config could not supply a value, and the last good one stays in use; or, for an
    /// injected credential, no controller has injected one (`not_injected`) and keyed requests are
    /// refused.
    Unreadable { reason: &'static str },
    /// An OAuth credential minted a new access token. `trigger` is `"missing"`, `"expiring"` or
    /// `"rejection"`.
    Refreshed { trigger: &'static str },
    /// The token endpoint handed out a new refresh token, saved in the state file.
    RefreshTokenRotated,
    /// An OAuth refresh failed with `reason`.
    RefreshFailed { reason: &'static str },
    /// An OAuth credential is not signed in, for `reason`; its keyed requests are refused.
    NeedsSignIn { reason: &'static str },
}

/// The only part of the config file this module reads.
#[derive(Deserialize)]
struct CredentialsFile {
    #[serde(default)]
    credentials: BTreeMap<String, String>,
}

enum EntryRead {
    Value(String),
    /// One of `missing`, `unreadable`, `unparseable`, `no_entry`, `empty_entry`.
    Unreadable(&'static str),
}

/// Opens `path`, stamps the open handle and reads `credentials.<name>` from it, so the stamp and
/// the value describe the same file even when it is replaced mid-read. The stamp is `None` for a
/// file that could not be opened or stat'd.
fn read_entry(path: &Path, name: &str) -> (Option<FileStamp>, EntryRead) {
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return (None, EntryRead::Unreadable("missing"))
        }
        Err(_) => return (None, EntryRead::Unreadable("unreadable")),
    };
    let stamp = file
        .metadata()
        .ok()
        .map(|metadata| FileStamp::of(&metadata));
    let mut text = String::new();
    if file.read_to_string(&mut text).is_err() {
        return (stamp, EntryRead::Unreadable("unreadable"));
    }
    let Ok(parsed) = serde_norway::from_str::<CredentialsFile>(&text) else {
        return (stamp, EntryRead::Unreadable("unparseable"));
    };
    let read = match parsed.credentials.get(name) {
        None => EntryRead::Unreadable("no_entry"),
        Some(value) if value.trim().is_empty() => EntryRead::Unreadable("empty_entry"),
        Some(value) => EntryRead::Value(value.clone()),
    };
    (stamp, read)
}

/// Whether the config file at `path` holds a well-formed `oauth.<name>` entry. Reads nothing of
/// any value.
pub(crate) fn config_holds_oauth(path: &Path, name: &str) -> bool {
    read_config_text(path)
        .and_then(|text| serde_norway::from_str::<serde_norway::Value>(&text).ok())
        .is_some_and(|file| {
            matches!(
                crate::oauth_config::oauth_credential(file.get("oauth"), name),
                Ok(Some(_))
            )
        })
}

/// A non-empty `credentials.<name>` from the config file at `path`, read now.
pub(crate) fn read_config_credential(path: &Path, name: &str) -> Option<String> {
    match read_entry(path, name).1 {
        EntryRead::Value(value) => Some(value),
        EntryRead::Unreadable(_) => None,
    }
}

/// The whole text of the config file at `path`, or `None` when it cannot be opened or read as
/// UTF-8. For [`crate::secret_mask::register_config_credentials`], which registers every value
/// beneath `credentials:` whatever its shape.
pub(crate) fn read_config_text(path: &Path) -> Option<String> {
    let mut text = String::new();
    fs::File::open(path).ok()?.read_to_string(&mut text).ok()?;
    Some(text)
}

/// Whether the config file at `path` holds a non-empty `credentials.<name>`. Reads nothing else,
/// and returns nothing of the value.
pub(crate) fn config_holds_credential(path: &Path, name: &str) -> bool {
    matches!(read_entry(path, name).1, EntryRead::Value(_))
}

/// The global config's `oauth:` entries for one staging, and where their state files live.
pub(crate) struct OAuthStaging {
    entries: BTreeMap<String, OAuthCredential>,
    config_path: Option<PathBuf>,
    /// The murmur home, `None` when it cannot be held: every entry is then not signed in.
    murmur_home: Option<PathBuf>,
    /// The capsule's writable roots: a state directory one of them reaches is never used.
    writable_roots: Vec<PathBuf>,
}

impl OAuthStaging {
    /// No `oauth:` entry: every credential resolves from its other sources.
    pub(crate) fn none() -> Self {
        Self {
            entries: BTreeMap::new(),
            config_path: None,
            murmur_home: None,
            writable_roots: Vec::new(),
        }
    }

    /// The `oauth:` section of the global config at `config_path`, read once. A file that is
    /// missing or not YAML has no entries; the credential lookup reports it on its own terms. A
    /// malformed section refuses, naming the entry and field, never a value.
    pub(crate) fn read(
        config_path: Option<&Path>,
        murmur_home: Option<PathBuf>,
        writable_roots: Vec<PathBuf>,
    ) -> Result<Self, RuntimeError> {
        let Some(path) = config_path else {
            return Ok(Self::none());
        };
        let section = read_config_text(path)
            .and_then(|text| serde_norway::from_str::<serde_norway::Value>(&text).ok())
            .and_then(|file| file.get("oauth").cloned());
        let entries = crate::oauth_config::parse_oauth_section(section.as_ref())
            .map_err(|refusal| RuntimeError::Runtime(format!("{}: {refusal}", path.display())))?;
        Ok(Self {
            entries,
            config_path: Some(path.to_path_buf()),
            murmur_home,
            writable_roots,
        })
    }

    /// The shared token source for `entry`, with its state directory created owner-only in the
    /// murmur home. A directory that cannot be held, or that the capsule reaches, leaves the
    /// credential not signed in (`reachable` or `unreadable`) rather than refusing the launch.
    fn token(&self, entry: &OAuthCredential) -> (Arc<OAuthToken>, OAuthReach) {
        let reaches = |path: &Path| {
            self.writable_roots
                .iter()
                .any(|root| crate::murmur_home::reachable_from(path, root))
        };
        // Never emptied: the refresh tokens here cannot be minted again.
        let held = self.murmur_home.as_deref().and_then(|home| {
            crate::murmur_home::narrowed_subdir(home, crate::oauth_state::OAUTH_DIR, true, reaches)
        });
        let state_dir = match (&held, &self.murmur_home) {
            (Some((dir, _)), _) => dir.clone(),
            (None, Some(home)) => home.join(crate::oauth_state::OAUTH_DIR),
            (None, None) => PathBuf::from(crate::oauth_state::OAUTH_DIR),
        };
        let refusal = held.is_none().then(|| {
            let reachable = self
                .murmur_home
                .as_deref()
                .is_some_and(|home| reaches(home) || reaches(&state_dir));
            if reachable {
                "reachable"
            } else {
                "unreadable"
            }
        });
        let token = OAuthToken::shared(entry.clone(), self.config_path.clone(), &state_dir);
        (token, OAuthReach::new(self.writable_roots.clone(), refusal))
    }
}

/// [`CredentialChange::Unreadable`]'s reason for an injected credential with no value held.
pub(crate) const NOT_INJECTED: &str = "not_injected";

struct CredentialState {
    /// The last good value. Never cleared: an unreadable source keeps it. Always empty for an
    /// injected credential, whose value stays in its store.
    value: String,
    /// The file state and reason an `unreadable` event was last written for, so a broken file read
    /// on every request is reported once. `None` after a read that yielded a value. The stamp
    /// identifies a state of the file for this and never decides whether to read.
    unreadable_reported_for: Option<(Option<FileStamp>, &'static str)>,
    pending_rejection: Option<CredentialRejection>,
    /// Why the last keyed request of an OAuth credential was refused locally, until a request
    /// carries a token again or the failure report takes it.
    pending_refusal: Option<OAuthUnavailable>,
    /// Whether `needs_sign_in` was written for the current period with no usable token.
    sign_in_reported: bool,
}

/// Which trace event a credential's changes are written as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CredentialEvent {
    /// `inference_credential`: the configured inference driver's credential.
    Inference,
    /// `gateway_credential`: any other artifact's, carrying the artifact's name.
    Gateway,
}

/// One artifact's credential for one session, shared by its gateway and, for the inference
/// driver, the code that reports a rejection.
pub(crate) struct GatewayCredential {
    /// The artifact whose `gateway.api_key` this is.
    artifact: String,
    source: CredentialSource,
    /// The store an [`CredentialSource::Injected`] credential reads; `None` for every other source.
    injected: Option<Arc<InjectedSecrets>>,
    /// The token source an [`CredentialSource::OAuth`] credential reads, and where its capsule
    /// writes; `None` for every other source.
    oauth: Option<(Arc<OAuthToken>, OAuthReach)>,
    state: Mutex<CredentialState>,
    /// The session trace's `O_APPEND` handle and the event changes are written as, set once the
    /// trace is open. Events are written only when it is set.
    trace: OnceLock<(Arc<ResourceTraceAppender>, CredentialEvent)>,
    #[cfg(test)]
    reads: std::sync::atomic::AtomicUsize,
    /// Every change [`Self::write_event`] was asked to write, trace or no trace.
    #[cfg(test)]
    pub(crate) events: Mutex<Vec<CredentialChange>>,
}

impl std::fmt::Debug for GatewayCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayCredential")
            .field("artifact", &self.artifact)
            .field("source", &self.source)
            .field("value", &"<redacted>")
            .finish()
    }
}

impl GatewayCredential {
    /// Resolves `artifact`'s `reference` in precedence order: a non-empty `credentials.<NAME>` in
    /// `credentials_file`, then a non-empty environment variable `NAME`. A literal is used as is.
    ///
    /// Refuses with [`RuntimeError::GatewayCredentialNotFound`] when neither place holds a
    /// `${NAME}`.
    ///
    /// A value found in `credentials_file` prints `W-SEC-028` when the handle it was read through
    /// reports a mode granting any group or other bit. Re-reads during the session never do.
    pub(crate) fn resolve(
        artifact: &str,
        reference: &ApiKeyReference,
        credentials_file: Option<&Path>,
    ) -> Result<Self, RuntimeError> {
        let name = match reference {
            ApiKeyReference::Literal(value) => {
                return Ok(Self::new(
                    artifact,
                    CredentialSource::ManifestLiteral,
                    value.clone(),
                ))
            }
            ApiKeyReference::Environment(name) => name,
        };
        if let Some(path) = credentials_file {
            let (stamp, read) = read_entry(path, name);
            if let EntryRead::Value(value) = read {
                if let Some(stamp) = stamp {
                    crate::murmur_home::warn_on_wide_credential_file(path, name, stamp.mode);
                }
                let credential = Self::new(
                    artifact,
                    CredentialSource::Config {
                        path: path.to_path_buf(),
                        name: name.clone(),
                    },
                    value,
                );
                credential.count_read();
                return Ok(credential);
            }
        }
        match std::env::var(name) {
            Ok(value) if !value.is_empty() => Ok(Self::new(
                artifact,
                CredentialSource::Environment { name: name.clone() },
                value,
            )),
            _ => Err(RuntimeError::GatewayCredentialNotFound {
                artifact: artifact.to_string(),
                variable: name.clone(),
                credentials_file: credentials_file.map(Path::to_path_buf),
            }),
        }
    }

    /// `artifact`'s credential `name`, supplied by a controller into `secrets` and read from it on
    /// every keyed request. Consults neither the config nor the environment, so a stale value in
    /// either can never stand in for the controller's.
    pub(crate) fn injected(artifact: &str, name: &str, secrets: Arc<InjectedSecrets>) -> Self {
        let mut credential = Self::new(
            artifact,
            CredentialSource::Injected {
                name: name.to_string(),
            },
            String::new(),
        );
        credential.injected = Some(secrets);
        credential
    }

    /// `artifact`'s optional credential `name`, found at launch in none of its sources. Holds no
    /// value, so [`Self::current`] gives none and every keyed request is refused locally with
    /// `E-RUN-069`. `config_path` is the global config that was looked in, named in the refusal.
    pub(crate) fn unresolved(artifact: &str, name: &str, config_path: Option<&Path>) -> Self {
        Self::new(
            artifact,
            CredentialSource::Unresolved {
                name: name.to_string(),
                config_path: config_path.map(Path::to_path_buf),
            },
            String::new(),
        )
    }

    /// `artifact`'s credential `oauth.<NAME>`, whose access token `token` keeps fresh from its
    /// state file. `reach` is where the artifact's capsule can write, so a state directory it
    /// reaches is refused. Nothing is read until the first keyed request.
    pub(crate) fn oauth(artifact: &str, token: Arc<OAuthToken>, reach: OAuthReach) -> Self {
        let mut credential = Self::new(
            artifact,
            CredentialSource::OAuth {
                name: token.name().to_string(),
                state_path: token.state_path().to_path_buf(),
                token_host: token.token_host().to_string(),
            },
            String::new(),
        );
        credential.oauth = Some((token, reach));
        credential
    }

    /// `artifact`'s credential for `reference`, from the first source that has it: a controller's
    /// injected value when `injected` declares `NAME`; else `oauth.NAME` when `oauth` holds that
    /// entry; else [`Self::resolve`] (`credentials.NAME`, then the environment).
    pub(crate) fn stage(
        artifact: &str,
        reference: &ApiKeyReference,
        injected: Option<&Arc<InjectedSecrets>>,
        oauth: &OAuthStaging,
        credentials_file: Option<&Path>,
    ) -> Result<Self, RuntimeError> {
        if let ApiKeyReference::Environment(name) = reference {
            if let Some(secrets) = injected.filter(|secrets| secrets.declares(name)) {
                return Ok(Self::injected(artifact, name, Arc::clone(secrets)));
            }
            if let Some(entry) = oauth.entries.get(name) {
                let (token, reach) = oauth.token(entry);
                return Ok(Self::oauth(artifact, token, reach));
            }
        }
        Self::resolve(artifact, reference, credentials_file)
    }

    fn new(artifact: &str, source: CredentialSource, value: String) -> Self {
        crate::secret_mask::register(&value);
        Self {
            artifact: artifact.to_string(),
            source,
            injected: None,
            oauth: None,
            state: Mutex::new(CredentialState {
                value,
                unreadable_reported_for: None,
                pending_rejection: None,
                pending_refusal: None,
                sign_in_reported: false,
            }),
            trace: OnceLock::new(),
            #[cfg(test)]
            reads: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            events: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn source(&self) -> &CredentialSource {
        &self.source
    }

    /// The source named for an operator, without the value.
    pub(crate) fn label(&self) -> String {
        self.source.label(&self.artifact)
    }

    /// Hands the credential the session trace's appender and the event its changes are written
    /// as. A second call is ignored.
    pub(crate) fn attach_trace(&self, trace: Arc<ResourceTraceAppender>, event: CredentialEvent) {
        let _ = self.trace.set((trace, event));
    }

    /// The value to attach to the next request. For a config source, reads `credentials.NAME` from
    /// the file on every call; a value different from the last one read replaces it. An unreadable
    /// file or entry keeps the last value read.
    ///
    /// `None` for an injected credential with no value held, an OAuth credential with no usable
    /// access token, and an unresolved one: the caller sends nothing.
    pub(crate) async fn current(&self) -> Option<String> {
        self.refresh(false).await
    }

    /// Reads a config or injected source again after the provider rejected `sent`, since it may
    /// have changed after the rejected request read it. A different config value is recorded
    /// with the trigger `"rejection"`. An OAuth credential refreshes, unless its state file
    /// already holds a token other than `sent`.
    pub(crate) async fn reread_after_rejection(&self, sent: &str) -> Option<String> {
        if self.oauth.is_some() {
            return self.refresh_oauth(Some(sent)).await;
        }
        self.refresh(true).await
    }

    /// The OAuth access token a request carries now, refreshing it first when it is missing,
    /// expiring or `rejected`. `None` refuses the request locally, and the reason stays pending
    /// for [`Self::local_refusal_message`] and [`Self::report_rejection`].
    async fn refresh_oauth(&self, rejected: Option<&str>) -> Option<String> {
        let (token, reach) = self.oauth.as_ref()?;
        let outcome = token.obtain(reach, rejected).await;
        let mut events = outcome.events;
        let value = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match outcome.result {
                Ok(obtained) => {
                    let changed = !state.value.is_empty() && state.value != obtained.token;
                    if obtained.refreshed.is_none() && (obtained.picked_up || changed) {
                        events.push(CredentialChange::Rotated {
                            trigger: "file_changed",
                        });
                    }
                    state.value = obtained.token.clone();
                    state.pending_refusal = None;
                    state.sign_in_reported = false;
                    Some(obtained.token)
                }
                Err(unavailable) => {
                    if let OAuthUnavailable::NeedsSignIn { reason } = unavailable {
                        if !state.sign_in_reported {
                            state.sign_in_reported = true;
                            events.push(CredentialChange::NeedsSignIn { reason });
                        }
                    }
                    state.pending_refusal = Some(unavailable);
                    None
                }
            }
        };
        for change in events {
            match change {
                CredentialChange::NeedsSignIn { reason } => crate::runtime_err!(
                    "[capsule-runtime] warning: the gateway credential of artifact '{}' is {} and \
                     is not signed in ({reason}); its keyed requests are refused until it is",
                    self.artifact,
                    self.label()
                ),
                CredentialChange::RefreshFailed { reason } => crate::runtime_err!(
                    "[capsule-runtime] warning: the gateway credential of artifact '{}' is {} and \
                     its refresh failed ({reason})",
                    self.artifact,
                    self.label()
                ),
                _ => {}
            }
            self.write_event(change).await;
        }
        value
    }

    async fn refresh(&self, after_rejection: bool) -> Option<String> {
        if self.oauth.is_some() {
            return self.refresh_oauth(None).await;
        }
        let (value, change) = self.refresh_locked(after_rejection);
        if let Some(change) = change {
            if let CredentialChange::Unreadable { reason } = change {
                if self.injected.is_some() {
                    crate::runtime_err!(
                        "[capsule-runtime] warning: the gateway credential of artifact '{}' is {} \
                         and no controller has injected it; its keyed requests are refused until \
                         one does",
                        self.artifact,
                        self.label()
                    );
                } else {
                    crate::runtime_err!(
                        "[capsule-runtime] warning: the gateway credential of artifact '{}' {} \
                         could not be read ({reason}); the value read before stays in use",
                        self.artifact,
                        self.label()
                    );
                }
            }
            self.write_event(change).await;
        }
        value
    }

    fn refresh_locked(&self, after_rejection: bool) -> (Option<String>, Option<CredentialChange>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let (Some(secrets), CredentialSource::Injected { name }) = (&self.injected, &self.source)
        {
            self.count_read();
            return match secrets.value(name) {
                Some(value) => {
                    state.unreadable_reported_for = None;
                    (Some(value), None)
                }
                // Reported once per period with no value, which a controller's forget reopens.
                None if state.unreadable_reported_for.is_some() => (None, None),
                None => {
                    state.unreadable_reported_for = Some((None, NOT_INJECTED));
                    (
                        None,
                        Some(CredentialChange::Unreadable {
                            reason: NOT_INJECTED,
                        }),
                    )
                }
            };
        }
        let (path, name) = match &self.source {
            CredentialSource::Config { path, name } => (path, name),
            CredentialSource::Unresolved { .. } => return (None, None),
            _ => return (Some(state.value.clone()), None),
        };
        // The read happens under the lock, so concurrent requests take values in file order.
        self.count_read();
        let (stamp, read) = read_entry(path, name);
        let change = match read {
            EntryRead::Value(value) => {
                state.unreadable_reported_for = None;
                if value == state.value {
                    None
                } else {
                    // The old value stays registered: records written before the rotation may
                    // be followed by output still echoing it.
                    crate::secret_mask::register(&value);
                    state.value = value;
                    Some(CredentialChange::Rotated {
                        trigger: if after_rejection {
                            "rejection"
                        } else {
                            "file_changed"
                        },
                    })
                }
            }
            EntryRead::Unreadable(reason) => {
                if state.unreadable_reported_for == Some((stamp, reason)) {
                    None
                } else {
                    state.unreadable_reported_for = Some((stamp, reason));
                    Some(CredentialChange::Unreadable { reason })
                }
            }
        };
        (Some(state.value.clone()), change)
    }

    /// Records that the provider rejected a request carrying this credential, for the failure
    /// report to pick up, and writes the `rejected` event. Returns the rejection, for the call's
    /// own record.
    pub(crate) async fn record_rejection(&self, status: u16, retried: bool) -> CredentialRejection {
        let rejection = CredentialRejection { status, retried };
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_rejection = Some(rejection);
        self.write_event(CredentialChange::Rejected { status, retried })
            .await;
        rejection
    }

    /// The refusal of a keyed request [`Self::current`] just gave no value for, as the call's own
    /// record keeps it.
    pub(crate) fn unsent_refusal(&self) -> CallRefusal {
        CallRefusal::Unsent(self.oauth.as_ref().and(self.pending_refusal()))
    }

    /// Forgets a pending rejection once a later request carrying the credential was accepted, so
    /// an unrelated driver error is not reported as a credential failure.
    pub(crate) fn clear_rejection(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.pending_rejection = None;
        state.pending_refusal = None;
    }

    /// Whether a rejection, or an OAuth credential's local refusal, is waiting to be reported,
    /// without taking it.
    #[cfg(test)]
    pub(crate) fn rejection_pending(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.pending_rejection.is_some() || state.pending_refusal.is_some()
    }

    #[cfg(test)]
    pub(crate) fn take_rejection(&self) -> Option<CredentialRejection> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_rejection
            .take()
    }

    /// The failure message for `rejection`, without the code.
    pub(crate) fn rejection_message(&self, rejection: CredentialRejection) -> String {
        let mut message = format!(
            "the provider rejected the inference credential {} (HTTP {})",
            self.label(),
            rejection.status
        );
        if rejection.retried {
            message.push_str(
                "; the credential was re-read after the first rejection and its new value was \
                 rejected too",
            );
        }
        message
    }

    /// `text` with every occurrence of the value this credential attaches replaced by
    /// [`REDACTED`]: the injected secret's current value for an injected credential, the last
    /// value read for every other source. Reads no source, so it records nothing and rotates
    /// nothing. An empty or absent value redacts nothing.
    pub(crate) fn redact(&self, text: &str) -> String {
        let value = match (&self.injected, &self.source) {
            (Some(secrets), CredentialSource::Injected { name }) => secrets.value(name),
            _ => Some(
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .value
                    .clone(),
            ),
        };
        match value.filter(|value| !value.is_empty()) {
            Some(value) => text.replace(&value, REDACTED),
            None => text.to_string(),
        }
    }

    /// The message a keyed request refused locally carries back to the guest: for want of an
    /// injected value, or, for an OAuth credential, of a usable access token, or for an optional
    /// credential found nowhere at launch (both `E-RUN-069`). Names the credential and never a
    /// value.
    pub(crate) fn local_refusal_message(&self) -> String {
        if let CredentialSource::Unresolved { name, config_path } = &self.source {
            return format!(
                "{E_RUN_069}: gateway credential {name} of artifact '{}' is optional \
                 (gateway.required: false) and was found at launch nowhere it was looked for ({}), \
                 so nothing was sent upstream; store the key and relaunch the capsule to use it — \
                 see {}",
                self.artifact,
                places_looked(name, config_path.as_deref()),
                murmur_artifact::diagnostic_link("E-RUN-069")
            );
        }
        let name = self.source.credential_name().unwrap_or("<NAME>");
        if let Some(unavailable) = self.pending_refusal() {
            return format!(
                "{E_RUN_069}: {} — see {}",
                self.describe_refusal(unavailable),
                murmur_artifact::diagnostic_link("E-RUN-069")
            );
        }
        format!(
            "gateway credential {name} of artifact '{}' has not been injected: no controller has \
             supplied it over the control surface, so nothing was sent upstream",
            self.artifact
        )
    }

    /// The refusal of a keyed request [`Self::current`] gave no value for. Only an OAuth or
    /// unresolved credential ([`E_RUN_069`]) and an injected one ([`E_RUN_071`]) ever give none.
    pub(crate) fn local_refusal(&self) -> CredentialRefusal {
        CredentialRefusal {
            code: if self.oauth.is_some()
                || matches!(self.source, CredentialSource::Unresolved { .. })
            {
                E_RUN_069
            } else {
                E_RUN_071
            },
            credential: self.source.credential_name().map(str::to_string),
        }
    }

    /// The refusal of a keyed request whose `401` stood, as [`Self::record_rejection`] records it.
    pub(crate) fn standing_rejection(&self) -> CredentialRefusal {
        CredentialRefusal {
            code: E_RUN_072,
            credential: self.source.credential_name().map(str::to_string),
        }
    }

    fn pending_refusal(&self) -> Option<OAuthUnavailable> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_refusal
    }

    fn describe_refusal(&self, unavailable: OAuthUnavailable) -> String {
        let name = self.source.credential_name().unwrap_or("<NAME>");
        let host = self
            .oauth
            .as_ref()
            .map_or("", |(token, _)| token.token_host());
        unavailable.describe(name, &self.artifact, host)
    }

    /// What the operator does about a rejection from this source.
    pub(crate) fn rejection_hint(&self) -> String {
        match &self.source {
            CredentialSource::Config { name, .. } => format!(
                "replace it with `mur config set -g credentials.{name} <key>`; running capsules \
                 use it on their next call"
            ),
            CredentialSource::Injected { name } => format!(
                "inject a valid value with `mur control secret {name}`; the gateway uses it on its \
                 next request"
            ),
            CredentialSource::OAuth { name, .. } => format!(
                "sign in again with `mur auth login {name}`, or pipe a refresh token into `mur \
                 auth import {name}`; the gateway uses the new grant on its next request"
            ),
            other => {
                let name = other.credential_name().unwrap_or("<NAME>");
                format!(
                    "this capsule reads its key only at launch; restart it with a valid key, or \
                     store the key with `mur config set -g credentials.{name} <key>`"
                )
            }
        }
    }

    /// Takes a pending rejection and, when there was one, prints `E-RUN-027` and its hint to
    /// stderr and returns the message for `out/result.txt`.
    ///
    /// An OAuth credential's pending local refusal is reported in its place, as `E-RUN-069`.
    pub(crate) fn report_rejection(&self) -> Option<String> {
        let refusal = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match (state.pending_refusal, state.pending_rejection) {
                (Some(unavailable), _) => CallRefusal::Unsent(Some(unavailable)),
                (None, Some(rejection)) => CallRefusal::Rejected(rejection),
                (None, None) => return None,
            }
        };
        self.report_refusal(refusal)
    }

    /// Prints `refusal`, one call's own, as `E-RUN-027` (a provider rejection) or `E-RUN-069` (an
    /// OAuth credential with no usable token) with its hint, to stderr, and returns the message
    /// for `out/result.txt`; `None` for a refusal with nothing to report, a missing injected value
    /// the call's own error already names. Clears what is pending, as it has been reported.
    pub(crate) fn report_refusal(&self, refusal: CallRefusal) -> Option<String> {
        self.clear_rejection();
        match refusal {
            CallRefusal::Unsent(None) => None,
            CallRefusal::Unsent(Some(unavailable)) => {
                let message = self.describe_refusal(unavailable);
                let name = self.source.credential_name().unwrap_or("<NAME>");
                let host = self
                    .oauth
                    .as_ref()
                    .map_or("", |(token, _)| token.token_host());
                crate::runtime_err!("error[{E_RUN_069}]: {message}");
                crate::runtime_err!(
                    "  hint: {} — see {}",
                    unavailable.hint(name, host),
                    murmur_artifact::diagnostic_link("E-RUN-069")
                );
                Some(message)
            }
            CallRefusal::Rejected(rejection) => {
                let message = self.rejection_message(rejection);
                crate::runtime_err!("error[{E_RUN_027}]: {message}");
                crate::runtime_err!("  hint: {}", self.rejection_hint());
                Some(message)
            }
        }
    }

    async fn write_event(&self, change: CredentialChange) {
        #[cfg(test)]
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(change);
        let Some((trace, event)) = self.trace.get() else {
            return;
        };
        let (source, credential) = (self.source.trace_name(), self.source.credential_name());
        match event {
            CredentialEvent::Inference => {
                trace
                    .write_inference_credential(source, credential, change)
                    .await
            }
            CredentialEvent::Gateway => {
                trace
                    .write_gateway_credential(&self.artifact, source, credential, change)
                    .await
            }
        }
    }

    fn count_read(&self) {
        #[cfg(test)]
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(test)]
#[allow(clippy::print_stdout, clippy::print_stderr)]
mod tests {
    use std::{os::unix::fs::MetadataExt, sync::atomic::Ordering};

    use super::*;

    const OLD: &str = "unit-credential-old-marker";
    const NEW: &str = "unit-credential-new-marker";
    const NAME: &str = "UNIT_CREDENTIAL_KEY";

    fn write_config(path: &Path, value: &str) {
        fs::write(
            path,
            format!("registry:\n  default: official\ncredentials:\n  {NAME}: {value}\n"),
        )
        .unwrap();
    }

    /// Replaces the file by rename, as `mur config set` does.
    fn replace_config(path: &Path, value: &str) {
        let tmp = path.with_file_name(".config.yaml.tmp");
        write_config(&tmp, value);
        fs::rename(tmp, path).unwrap();
    }

    fn config_credential(dir: &tempfile::TempDir) -> (PathBuf, GatewayCredential) {
        let path = dir.path().join("config.yaml");
        write_config(&path, OLD);
        let credential = GatewayCredential::resolve(
            "driver",
            &ApiKeyReference::Environment(NAME.to_string()),
            Some(&path),
        )
        .unwrap();
        (path, credential)
    }

    fn reads(credential: &GatewayCredential) -> usize {
        credential.reads.load(Ordering::SeqCst)
    }

    /// Overwrites the file's bytes from offset 0 without truncating or renaming, as an editor that
    /// saves in place does, and asserts inode and length are unchanged.
    fn overwrite_in_place(path: &Path, value: &str) {
        let before = fs::metadata(path).unwrap();
        let text = fs::read_to_string(path).unwrap().replace(OLD, value);
        let mut file = fs::OpenOptions::new().write(true).open(path).unwrap();
        std::io::Write::write_all(&mut file, text.as_bytes()).unwrap();
        drop(file);
        let after = fs::metadata(path).unwrap();
        assert_eq!(
            (before.dev(), before.ino(), before.len()),
            (after.dev(), after.ino(), after.len())
        );
    }

    /// Any metadata check that skips the read makes this fail: on kernels with multigrain
    /// timestamps a test cannot write a stamp-identical edit, so the read count stands in for it.
    #[tokio::test]
    async fn gateway_credential_every_call_reads_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let (_, credential) = config_credential(&dir);
        assert_eq!(credential.source().trace_name(), "config");
        for _ in 0..5 {
            assert_eq!(credential.current().await.unwrap(), OLD);
        }
        assert_eq!(reads(&credential), 6);
        assert_eq!(credential.refresh_locked(false).1, None);
        assert_eq!(reads(&credential), 7);
    }

    /// The resolved value joins the process-wide mask, and a re-read that finds a new value adds
    /// it while the old one stays.
    #[tokio::test]
    async fn gateway_credential_rotation_keeps_old_and_new_values_masked() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(crate::secret_mask::mask_text(OLD), OLD);
        let (path, credential) = config_credential(&dir);
        assert_eq!(crate::secret_mask::mask_text(OLD), REDACTED);
        assert_eq!(crate::secret_mask::mask_text(NEW), NEW);
        replace_config(&path, NEW);
        assert_eq!(credential.current().await.unwrap(), NEW);
        assert_eq!(
            crate::secret_mask::mask_text(&format!("{OLD} {NEW}")),
            format!("{REDACTED} {REDACTED}")
        );
    }

    /// Environment and literal values are registered when they are resolved.
    #[tokio::test]
    async fn gateway_credential_environment_and_literal_values_join_the_mask() {
        let literal = format!("{NEW}-literal");
        GatewayCredential::resolve("tool", &ApiKeyReference::Literal(literal.clone()), None)
            .unwrap();
        assert_eq!(crate::secret_mask::mask_text(&literal), REDACTED);
        let name = "UNIT_CREDENTIAL_MASK_ENV_KEY";
        let from_env = format!("{OLD}-environment");
        std::env::set_var(name, &from_env);
        GatewayCredential::resolve("tool", &ApiKeyReference::Environment(name.into()), None)
            .unwrap();
        assert_eq!(crate::secret_mask::mask_text(&from_env), REDACTED);
    }

    #[test]
    fn redacted_is_the_masking_marker() {
        assert!(std::ptr::eq(REDACTED, crate::secret_mask::MARKER));
    }

    #[tokio::test]
    async fn gateway_credential_rename_replace_is_seen_on_the_next_call() {
        let dir = tempfile::tempdir().unwrap();
        let (path, credential) = config_credential(&dir);
        assert_eq!(credential.current().await.unwrap(), OLD);
        replace_config(&path, NEW);
        assert_eq!(credential.current().await.unwrap(), NEW);
        assert_eq!(credential.current().await.unwrap(), NEW);
        assert_eq!(reads(&credential), 4);
    }

    #[tokio::test]
    async fn gateway_credential_in_place_write_of_a_different_size_is_seen_on_the_next_call() {
        let dir = tempfile::tempdir().unwrap();
        let (path, credential) = config_credential(&dir);
        write_config(&path, &format!("{NEW}-longer"));
        assert_eq!(credential.current().await.unwrap(), format!("{NEW}-longer"));
        assert_eq!(reads(&credential), 2);
    }

    #[tokio::test]
    async fn gateway_credential_same_size_in_place_edit_is_seen_on_the_next_call() {
        let dir = tempfile::tempdir().unwrap();
        let (path, credential) = config_credential(&dir);
        assert_eq!(OLD.len(), NEW.len());
        assert_eq!(credential.current().await.unwrap(), OLD);
        overwrite_in_place(&path, NEW);
        assert_eq!(
            credential.refresh_locked(false).1,
            Some(CredentialChange::Rotated {
                trigger: "file_changed"
            })
        );
        assert_eq!(credential.current().await.unwrap(), NEW);
    }

    /// An editor that truncates and then writes can be read between the two.
    #[tokio::test]
    async fn gateway_credential_torn_read_keeps_the_last_good_value_then_rotates() {
        let dir = tempfile::tempdir().unwrap();
        let (path, credential) = config_credential(&dir);
        fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), 0);
        let (value, change) = credential.refresh_locked(false);
        assert_eq!(value.as_deref(), Some(OLD));
        assert!(
            matches!(change, Some(CredentialChange::Unreadable { .. })),
            "{change:?}"
        );
        assert_eq!(
            credential.refresh_locked(false),
            (Some(OLD.to_string()), None)
        );
        assert_eq!(credential.current().await.unwrap(), OLD);
        assert_eq!(reads(&credential), 4);

        write_config(&path, NEW);
        assert_eq!(
            credential.refresh_locked(false),
            (
                Some(NEW.to_string()),
                Some(CredentialChange::Rotated {
                    trigger: "file_changed"
                })
            )
        );
        assert_eq!(credential.current().await.unwrap(), NEW);
        assert_eq!(reads(&credential), 6);
    }

    #[tokio::test]
    async fn gateway_credential_read_cost() {
        const CALLS: u32 = 10_000;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        let filler = "x".repeat(200);
        let mut text = format!(
            "registry:\n  default: official\n  url: https://registry.example.invalid/v1\n\
             inference:\n  endpoint: https://api.example.invalid/v1\n  model: test-model\n\
             credentials:\n  {NAME}: {OLD}-{filler}\n"
        );
        for index in 1..10 {
            text.push_str(&format!("  OTHER_KEY_{index}: other-{index}-{filler}\n"));
        }
        assert!(text.len() >= 2048, "{}", text.len());
        fs::write(&path, text).unwrap();
        let credential = GatewayCredential::resolve(
            "driver",
            &ApiKeyReference::Environment(NAME.to_string()),
            Some(&path),
        )
        .unwrap();

        let started = std::time::Instant::now();
        for _ in 0..CALLS {
            credential.current().await.unwrap();
        }
        let mean = started.elapsed() / CALLS;
        println!(
            "mean current() cost: {} µs over {CALLS} calls",
            mean.as_micros()
        );
        assert_eq!(reads(&credential), CALLS as usize + 1);
        assert!(mean < std::time::Duration::from_millis(5), "{mean:?}");
    }

    #[tokio::test]
    async fn gateway_credential_unreadable_source_keeps_the_last_good_value() {
        let dir = tempfile::tempdir().unwrap();
        let (path, credential) = config_credential(&dir);
        let unreadable = |credential: &GatewayCredential, after_rejection| {
            credential.refresh_locked(after_rejection).1
        };

        fs::remove_file(&path).unwrap();
        assert_eq!(
            unreadable(&credential, false),
            Some(CredentialChange::Unreadable { reason: "missing" })
        );
        // One missing file is reported once, whether or not a rejection forced the read.
        assert_eq!(unreadable(&credential, false), None);
        assert_eq!(unreadable(&credential, true), None);
        assert_eq!(credential.current().await.unwrap(), OLD);

        // A symlink to itself fails to open with a reason other than `missing`, and the file state
        // is unavailable either way: the different reason alone is reported again.
        std::os::unix::fs::symlink(&path, &path).unwrap();
        assert_eq!(
            unreadable(&credential, false),
            Some(CredentialChange::Unreadable {
                reason: "unreadable"
            })
        );
        assert_eq!(unreadable(&credential, false), None);
        fs::remove_file(&path).unwrap();

        fs::write(&path, "credentials: [\n").unwrap();
        assert_eq!(
            unreadable(&credential, false),
            Some(CredentialChange::Unreadable {
                reason: "unparseable"
            })
        );
        assert_eq!(unreadable(&credential, false), None);

        replace_config(&path, "\"\"");
        assert_eq!(
            unreadable(&credential, false),
            Some(CredentialChange::Unreadable {
                reason: "empty_entry"
            })
        );

        let tmp = path.with_file_name(".config.yaml.tmp");
        fs::write(&tmp, "credentials:\n  OTHER_KEY: x\n").unwrap();
        fs::rename(&tmp, &path).unwrap();
        assert_eq!(
            unreadable(&credential, false),
            Some(CredentialChange::Unreadable { reason: "no_entry" })
        );
        assert_eq!(credential.current().await.unwrap(), OLD);

        replace_config(&path, NEW);
        assert_eq!(
            unreadable(&credential, false),
            Some(CredentialChange::Rotated {
                trigger: "file_changed"
            })
        );
        assert_eq!(credential.current().await.unwrap(), NEW);

        // A read that yielded a value resets the dedupe, so a failure seen before is reported again.
        fs::remove_file(&path).unwrap();
        assert_eq!(
            unreadable(&credential, false),
            Some(CredentialChange::Unreadable { reason: "missing" })
        );
    }

    #[tokio::test]
    async fn gateway_credential_environment_and_literal_sources_never_touch_the_filesystem() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        write_config(&path, OLD);
        let variable = "UNIT_CREDENTIAL_ENVIRONMENT_ONLY_KEY";
        // The variable name is unique to this test, so no other test reads or writes it.
        std::env::set_var(variable, NEW);
        let environment = GatewayCredential::resolve(
            "driver",
            &ApiKeyReference::Environment(variable.to_string()),
            Some(&path),
        )
        .unwrap();
        std::env::remove_var(variable);
        assert_eq!(
            environment.source(),
            &CredentialSource::Environment {
                name: variable.to_string()
            }
        );

        let literal = GatewayCredential::resolve(
            "driver",
            &ApiKeyReference::Literal(OLD.to_string()),
            Some(&path),
        )
        .unwrap();
        assert_eq!(literal.source(), &CredentialSource::ManifestLiteral);

        fs::remove_file(&path).unwrap();
        for (credential, value) in [(&environment, NEW), (&literal, OLD)] {
            assert_eq!(credential.current().await.unwrap(), value);
            assert_eq!(
                credential.reread_after_rejection(value).await.unwrap(),
                value
            );
            assert_eq!(reads(credential), 0);
        }
    }

    #[test]
    fn gateway_credential_config_wins_over_the_environment_and_absence_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        write_config(&path, OLD);
        // `NAME` is set by this test alone.
        std::env::set_var(NAME, NEW);
        let credential = GatewayCredential::resolve(
            "driver",
            &ApiKeyReference::Environment(NAME.to_string()),
            Some(&path),
        );
        std::env::remove_var(NAME);
        assert_eq!(
            credential.unwrap().source(),
            &CredentialSource::Config {
                path: path.clone(),
                name: NAME.to_string()
            }
        );

        let missing = "UNIT_CREDENTIAL_NOWHERE_KEY";
        let err = GatewayCredential::resolve(
            "driver",
            &ApiKeyReference::Environment(missing.to_string()),
            Some(&path),
        )
        .unwrap_err();
        let message = err.to_string();
        assert!(
            message.contains(&format!("credentials.{missing}")),
            "{message}"
        );
        assert!(message.contains(&path.display().to_string()), "{message}");
        assert!(message.contains("environment variable"), "{message}");

        // Staged with the config's `oauth:` section read: none, or an entry for another name,
        // leaves `NAME` on `credentials.NAME`, and no state directory is created.
        let home = dir.path().join(".murmur");
        std::fs::create_dir(&home).unwrap();
        for oauth in [
            String::new(),
            "oauth:\n  OTHER:\n    token_url: http://127.0.0.1:9/token\n    client_id: unit\n"
                .to_string(),
        ] {
            fs::write(&path, format!("credentials:\n  {NAME}: {OLD}\n{oauth}")).unwrap();
            let staging = OAuthStaging::read(Some(&path), Some(home.clone()), Vec::new()).unwrap();
            let credential = GatewayCredential::stage(
                "driver",
                &ApiKeyReference::Environment(NAME.to_string()),
                None,
                &staging,
                Some(&path),
            )
            .unwrap();
            assert_eq!(
                credential.source(),
                &CredentialSource::Config {
                    path: path.clone(),
                    name: NAME.to_string()
                },
                "{oauth}"
            );
            assert!(!home.join("oauth").exists(), "{oauth}");
        }
    }

    /// `control.secrets` wins over `oauth.NAME`, which wins over `credentials.NAME` and the
    /// environment; an OAuth source stages without a state file.
    #[test]
    fn oauth_source_precedence() {
        const PRECEDENCE: &str = "UNIT_OAUTH_PRECEDENCE_KEY";
        // Set by this test alone, for the row that holds every source.
        std::env::set_var(PRECEDENCE, NEW);
        for (row, oauth, credentials, injected, expected) in [
            ("everything", true, true, false, "oauth"),
            ("injected", true, true, true, "injected"),
            ("oauth alone", true, false, false, "oauth"),
            ("credentials alone", false, true, false, "config"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join(".murmur");
            std::fs::create_dir(&home).unwrap();
            let path = home.join("config.yaml");
            let mut text = String::new();
            if credentials {
                text.push_str(&format!("credentials:\n  {PRECEDENCE}: {OLD}\n"));
            }
            if oauth {
                text.push_str(&format!(
                    "oauth:\n  {PRECEDENCE}:\n    token_url: http://127.0.0.1:9/token\n    \
                     client_id: unit\n"
                ));
            }
            fs::write(&path, text).unwrap();
            let secrets =
                injected.then(|| Arc::new(InjectedSecrets::new(&[PRECEDENCE.to_string()])));
            let staging = OAuthStaging::read(Some(&path), Some(home.clone()), Vec::new()).unwrap();
            let credential = GatewayCredential::stage(
                "driver",
                &ApiKeyReference::Environment(PRECEDENCE.to_string()),
                secrets.as_ref(),
                &staging,
                Some(&path),
            )
            .unwrap();
            assert_eq!(credential.source().trace_name(), expected, "{row}");
            assert_eq!(
                credential.source().credential_name(),
                Some(PRECEDENCE),
                "{row}"
            );
            // Only an OAuth source holds the state directory; nothing reads a state file yet.
            assert_eq!(home.join("oauth").is_dir(), expected == "oauth", "{row}");
            assert!(!home
                .join("oauth")
                .join(format!("{PRECEDENCE}.json"))
                .exists());
        }
        std::env::remove_var(PRECEDENCE);
    }

    #[tokio::test]
    async fn gateway_credential_rejection_is_taken_once_and_names_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let (path, credential) = config_credential(&dir);
        assert_eq!(credential.take_rejection(), None);
        credential.record_rejection(401, true).await;
        let rejection = credential.take_rejection().unwrap();
        assert_eq!(
            rejection,
            CredentialRejection {
                status: 401,
                retried: true
            }
        );
        assert_eq!(credential.take_rejection(), None);
        let message = credential.rejection_message(rejection);
        assert!(
            message.contains(&format!("credentials.{NAME}")),
            "{message}"
        );
        assert!(message.contains(&path.display().to_string()), "{message}");
        assert!(message.contains("HTTP 401"), "{message}");

        credential.record_rejection(401, false).await;
        credential.clear_rejection();
        assert_eq!(credential.take_rejection(), None);
    }

    #[tokio::test]
    async fn gateway_credential_debug_and_labels_carry_no_value() {
        let dir = tempfile::tempdir().unwrap();
        let (path, credential) = config_credential(&dir);
        replace_config(&path, NEW);
        credential.current().await.unwrap();
        let literal =
            GatewayCredential::resolve("driver", &ApiKeyReference::Literal(OLD.to_string()), None)
                .unwrap();
        // An OAuth credential that attached a token from its state file, then was refused once
        // the file was flagged.
        let state_dir = dir.path().join("oauth");
        crate::murmur_home::hold_private_dir(&state_dir).unwrap();
        let state_path = state_dir.join(format!("{NAME}.json"));
        // Values of their own: `OLD` and `NEW` are already masked as config values above.
        let state = |extra: &str| {
            format!(
                "{{\"refresh_token\":\"{NEW}-refresh\",\"access_token\":\"{OLD}-access\"{extra}}}"
            )
        };
        crate::murmur_home::write_private_file(&state_path, state("").as_bytes()).unwrap();
        let entry = OAuthCredential {
            name: NAME.to_string(),
            token_url: url::Url::parse("http://127.0.0.1:9/token").unwrap(),
            client_id: "unit".to_string(),
            client_secret: None,
            scopes: Vec::new(),
            authorize_url: None,
            authorize_params: Default::default(),
        };
        let oauth = GatewayCredential::oauth(
            "driver",
            Arc::new(OAuthToken::new(entry, None, &state_dir)),
            OAuthReach::default(),
        );
        assert_eq!(oauth.current().await, Some(format!("{OLD}-access")));
        crate::murmur_home::write_private_file(
            &state_path,
            state(",\"needs_sign_in\":true").as_bytes(),
        )
        .unwrap();
        assert_eq!(oauth.current().await, None);
        assert_eq!(oauth.source().trace_name(), "oauth");
        assert!(oauth
            .label()
            .starts_with(&format!("oauth.{NAME}, refreshed at 127.0.0.1:9")));
        for token in [format!("{OLD}-access"), format!("{NEW}-refresh")] {
            assert_eq!(crate::secret_mask::mask_text(&token), REDACTED);
        }
        let refusal = oauth.local_refusal_message();
        assert!(
            refusal.contains(&format!("mur auth login {NAME}")),
            "{refusal}"
        );
        for credential in [&credential, &literal, &oauth] {
            let rejection = CredentialRejection {
                status: 401,
                retried: true,
            };
            for text in [
                format!("{credential:?}"),
                credential.label(),
                credential.rejection_message(rejection),
                credential.rejection_hint(),
                credential.local_refusal_message(),
            ] {
                assert!(!text.contains(OLD) && !text.contains(NEW), "{text}");
            }
        }
        assert!(oauth
            .report_rejection()
            .is_some_and(|message| !message.contains(OLD)));
    }

    #[test]
    fn gateway_credential_labels_name_the_artifact_and_field() {
        let literal = GatewayCredential::resolve(
            "web-search",
            &ApiKeyReference::Literal(OLD.to_string()),
            None,
        )
        .unwrap();
        assert_eq!(
            literal.label(),
            "written literally as gateway.api_key on artifact 'web-search' in murmur.yaml, which \
             is read once at launch"
        );
        let missing = GatewayCredential::resolve(
            "web-search",
            &ApiKeyReference::Environment("UNIT_GATEWAY_NOWHERE_KEY".to_string()),
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(
            missing.contains("gateway.api_key on artifact 'web-search'"),
            "{missing}"
        );
        assert!(missing.contains("${UNIT_GATEWAY_NOWHERE_KEY}"), "{missing}");
    }

    fn injected_credential() -> (Arc<InjectedSecrets>, GatewayCredential) {
        let secrets = Arc::new(InjectedSecrets::new(&[NAME.to_string()]));
        let credential = GatewayCredential::injected("card-api", NAME, Arc::clone(&secrets));
        (secrets, credential)
    }

    /// An injected credential never consults the config or the environment, even when both hold
    /// a value under its name.
    #[tokio::test]
    async fn gateway_credential_injected_ignores_config_and_environment() {
        let dir = tempfile::tempdir().unwrap();
        write_config(&dir.path().join("config.yaml"), OLD);
        let (_, credential) = injected_credential();
        assert_eq!(credential.source().trace_name(), "injected");
        assert_eq!(credential.source().credential_name(), Some(NAME));
        assert_eq!(credential.current().await, None);
        assert!(credential.label().contains("injected by a controller"));
        assert!(credential
            .rejection_hint()
            .contains(&format!("mur control secret {NAME}")));
        assert!(credential.local_refusal_message().contains(NAME));
    }

    /// The code is what a tool call's `artifact` frame carries beside the credential's name.
    #[tokio::test]
    async fn gateway_credential_unresolved_refuses_as_e_run_069() {
        let credential = GatewayCredential::unresolved("card-api", NAME, None);
        assert_eq!(credential.current().await, None);
        let refusal = credential.local_refusal();
        assert_eq!(refusal.code, E_RUN_069);
        assert_eq!(refusal.credential.as_deref(), Some(NAME));
    }

    /// `not_injected` is reported once per period with no value: once before the first
    /// injection, and once more after a forget.
    #[tokio::test]
    async fn gateway_credential_injected_reports_not_injected_once_per_unset_period() {
        let (secrets, credential) = injected_credential();
        let unreadable = Some(CredentialChange::Unreadable {
            reason: NOT_INJECTED,
        });
        assert_eq!(credential.refresh_locked(false), (None, unreadable));
        assert_eq!(credential.refresh_locked(false), (None, None));

        crate::control_plane::tests_support::set(&secrets, NAME, NEW);
        assert_eq!(
            credential.refresh_locked(false),
            (Some(NEW.to_string()), None)
        );
        crate::control_plane::tests_support::forget(&secrets, NAME);
        assert_eq!(credential.refresh_locked(false), (None, unreadable));
        assert_eq!(credential.refresh_locked(false), (None, None));
    }

    #[test]
    fn redact_replaces_every_occurrence_of_the_held_value() {
        let dir = tempfile::tempdir().unwrap();
        let (_, credential) = config_credential(&dir);
        let text = format!("Incorrect API key provided: {OLD}. x-api-key: {OLD}");
        let redacted = credential.redact(&text);
        assert_eq!(
            redacted,
            "Incorrect API key provided: [redacted]. x-api-key: [redacted]"
        );
        let reads = credential.reads.load(Ordering::SeqCst);
        credential.redact(&text);
        assert_eq!(
            credential.reads.load(Ordering::SeqCst),
            reads,
            "redaction reads no source"
        );
    }

    #[test]
    fn redact_uses_the_injected_value_and_redacts_nothing_without_one() {
        let (secrets, credential) = injected_credential();
        let text = format!("echo {NEW} and {NEW}");
        assert_eq!(
            credential.redact(&text),
            text,
            "nothing held, nothing redacted"
        );
        crate::control_plane::tests_support::set(&secrets, NAME, NEW);
        assert_eq!(credential.redact(&text), "echo [redacted] and [redacted]");
    }

    #[test]
    fn redact_with_an_empty_value_changes_nothing() {
        let credential =
            GatewayCredential::new("driver", CredentialSource::ManifestLiteral, String::new());
        assert_eq!(credential.redact("unchanged text"), "unchanged text");
    }
}
