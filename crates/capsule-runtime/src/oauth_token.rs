//! An OAuth access token kept fresh for a credential gateway.
//!
//! A credential declared under `oauth.NAME` in `~/.murmur/config.yaml` is keyed with an access
//! token the runtime mints from a refresh token held in `~/.murmur/oauth/NAME.json`. Every keyed
//! request reads that state file; nothing held in memory overrides it, except the tokens of a
//! refresh whose rewrite of the file failed. A token that is missing, or expires within
//! [`REFRESH_AHEAD`], is refreshed before the request is sent, and a `401` forces one refresh.
//!
//! One [`OAuthToken`] exists per state file per process ([`OAuthToken::shared`]), so every
//! capsule of the process naming the same credential awaits the same refresh. Separate processes
//! serialise on `NAME.lock` beside the state file with `flock`, and a process that waited uses
//! the token the other one wrote.
//!
//! The token request is a form `POST` to the entry's `token_url` with `grant_type=refresh_token`,
//! sent through the runtime's own wasi-http client: no redirect is followed, at most
//! [`MAX_TOKEN_RESPONSE`] bytes of response are read, and nothing of the response but
//! `access_token`, `expires_in`, `refresh_token` and `error` is looked at.
//!
//! Every token is registered with [`crate::secret_mask`] before it leaves this module. No error,
//! event, log line or `Debug` output here carries a token, its length, a hash or a prefix of one.

use std::{
    collections::HashMap,
    fs::File,
    io::Read,
    os::unix::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use bytes::Bytes;
use http::{header, Method, StatusCode};
use http_body_util::{BodyExt, Full};
use serde_json::{Map, Value};
use wasmtime_wasi_http::{Error as WasiHttpError, RequestOptions};

use crate::{gateway_credential::CredentialChange, oauth_config::OAuthCredential};

/// The diagnostic code a keyed request fails with when an OAuth credential has no usable access
/// token.
pub(crate) const E_RUN_069: &str = "E-RUN-069";

/// The directory under the murmur home that holds every state and lock file.
pub(crate) const OAUTH_DIR: &str = "oauth";

/// An access token expiring this close to now is refreshed before it is sent.
pub(crate) const REFRESH_AHEAD: Duration = Duration::from_secs(60);

/// The wait after a first failed refresh; each further failure with the same refresh token
/// doubles it, up to [`BACKOFF_MAX`].
pub(crate) const BACKOFF_FIRST: Duration = Duration::from_secs(5);
pub(crate) const BACKOFF_MAX: Duration = Duration::from_secs(300);

/// How often, and for how long, a refresh tries to take the lock file another holder has.
pub(crate) const LOCK_POLL: Duration = Duration::from_millis(50);
pub(crate) const LOCK_WAIT: Duration = Duration::from_secs(45);

/// The token request's deadlines: to connect, to the first response byte, between body bytes,
/// and for the whole request.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const BETWEEN_BYTES_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const TOKEN_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The most response body the token request reads; more is the failure `too_large`.
pub(crate) const MAX_TOKEN_RESPONSE: usize = 64 * 1024;

/// The most of a state file that is read; a longer one is `unparseable`.
const MAX_STATE_FILE: u64 = 1024 * 1024;

/// RFC 6749 §5.2 error codes recorded as the failure reason when a token endpoint names one.
/// `invalid_grant` is not among them: it means the refresh token is dead, which is
/// [`OAuthUnavailable::NeedsSignIn`].
const TOKEN_ERRORS: [&str; 5] = [
    "invalid_request",
    "invalid_client",
    "unauthorized_client",
    "unsupported_grant_type",
    "invalid_scope",
];

/// Why an OAuth credential has no access token a request can carry. Carries reasons, never a
/// token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OAuthUnavailable {
    /// The state file does not hold a grant the runtime may use. `reason` is one of `missing`,
    /// `unreadable`, `unparseable`, `no_refresh_token`, `flagged`, `invalid_grant`, `reachable`.
    NeedsSignIn { reason: &'static str },
    /// The last refresh failed with `reason` and no access token that is still valid is held.
    /// No new attempt is made before `retry_at`, unless the state file's refresh token changes.
    TokenEndpointFailed {
        reason: &'static str,
        retry_at: SystemTime,
    },
}

impl OAuthUnavailable {
    /// What a refused request is told, without the code: names the credential, the artifact and
    /// what to do. `token_host` is the token endpoint's authority.
    pub(crate) fn describe(&self, name: &str, artifact: &str, token_host: &str) -> String {
        match self {
            Self::NeedsSignIn { reason } => format!(
                "OAuth credential {name} of artifact '{artifact}' is not signed in ({reason}): run \
                 `mur auth login {name}`, or, until that command exists, `mur auth import {name}`; \
                 nothing was sent upstream"
            ),
            Self::TokenEndpointFailed { reason, retry_at } => {
                let wait = retry_at
                    .duration_since(SystemTime::now())
                    .unwrap_or_default()
                    .as_secs();
                format!(
                    "OAuth credential {name} of artifact '{artifact}' has no valid access token: \
                     its refresh at {token_host} failed ({reason}), and the next attempt is \
                     allowed in {wait} s; nothing was sent upstream"
                )
            }
        }
    }

    /// What the operator does about it.
    pub(crate) fn hint(&self, name: &str, token_host: &str) -> String {
        match self {
            Self::NeedsSignIn { .. } => format!(
                "sign in again with `mur auth login {name}`, or, until that command exists, \
                 `mur auth import {name}`; or write ~/.murmur/oauth/{name}.json by hand with the \
                 new refresh token, at mode 0600"
            ),
            Self::TokenEndpointFailed { .. } => format!(
                "check that {token_host} answers and that oauth.{name} in ~/.murmur/config.yaml \
                 names the right token_url, client_id and client_secret; a running capsule \
                 retries after the backoff, or at once when ~/.murmur/oauth/{name}.json changes"
            ),
        }
    }
}

/// A token a request can carry, and how it was obtained.
pub(crate) struct Obtained {
    pub(crate) token: String,
    /// The trigger of the refresh this call made itself: `missing`, `expiring` or `rejection`.
    pub(crate) refreshed: Option<&'static str>,
    /// Whether this call waited on a refresh another holder made, and took its token.
    pub(crate) picked_up: bool,
}

impl std::fmt::Debug for Obtained {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Obtained")
            .field("token", &"<redacted>")
            .field("refreshed", &self.refreshed)
            .field("picked_up", &self.picked_up)
            .finish()
    }
}

/// What [`OAuthToken::obtain`] did: the token or why there is none, and the events of the
/// refresh this call made (`refreshed`, `refresh_token_rotated`, `refresh_failed`), in order.
#[derive(Debug)]
pub(crate) struct OAuthOutcome {
    pub(crate) result: Result<Obtained, OAuthUnavailable>,
    pub(crate) events: Vec<CredentialChange>,
}

/// Where the capsule a credential belongs to can write, so a state directory it reaches is
/// refused. One per gateway credential: capsules sharing an [`OAuthToken`] reach different places.
#[derive(Debug, Clone, Default)]
pub(crate) struct OAuthReach {
    roots: Vec<PathBuf>,
    /// Set when staging could not hold the state directory owner-only: `reachable` or
    /// `unreadable`.
    staged_refusal: Option<&'static str>,
}

impl OAuthReach {
    pub(crate) fn new(roots: Vec<PathBuf>, staged_refusal: Option<&'static str>) -> Self {
        Self {
            roots,
            staged_refusal,
        }
    }

    fn refusal(&self, state_dir: &Path) -> Option<&'static str> {
        if self.staged_refusal.is_some() {
            return self.staged_refusal;
        }
        // A missing directory is a missing state file, not a reachable one.
        let exists = std::fs::symlink_metadata(state_dir).is_ok();
        (exists
            && self
                .roots
                .iter()
                .any(|root| crate::murmur_home::reachable_from(state_dir, root)))
        .then_some("reachable")
    }
}

/// The state file as read: every key as written, and the ones the runtime uses.
struct StateFile {
    keys: Map<String, Value>,
    /// The refresh token as the file holds it.
    file_refresh_token: String,
    /// The refresh token to refresh with: the file's, or one a refresh whose rewrite failed
    /// holds in memory.
    refresh_token: String,
    access_token: Option<String>,
    expires_at: Option<i64>,
}

impl StateFile {
    /// Why this state calls for a refresh before a request, or `None` when its token is usable.
    /// `rejected` is the token a `401` answered, which is never usable again.
    fn refresh_trigger(&self, rejected: Option<&str>, now: i64) -> Option<&'static str> {
        let Some(token) = self.access_token.as_deref() else {
            return Some("missing");
        };
        if rejected == Some(token) {
            return Some("rejection");
        }
        let ahead = REFRESH_AHEAD.as_secs() as i64;
        match self.expires_at {
            Some(expires_at) if expires_at.saturating_sub(now) <= ahead => Some("expiring"),
            _ => None,
        }
    }

    /// The access token, when it has not expired or its expiry is unknown.
    fn still_valid(&self, now: i64) -> Option<String> {
        let token = self.access_token.clone()?;
        match self.expires_at {
            Some(expires_at) if expires_at <= now => None,
            _ => Some(token),
        }
    }
}

/// Tokens a refresh minted but could not write to the state file, used while the file still
/// holds the refresh token they were minted from.
struct Unsaved {
    file_refresh_token: String,
    refresh_token: String,
    access_token: String,
    expires_at: Option<i64>,
}

#[derive(Default)]
struct Backoff {
    /// The refresh token the last failure happened with.
    failed_with: Option<String>,
    current: Duration,
    retry_at: Option<(Instant, SystemTime)>,
    reason: &'static str,
    /// A refresh token the endpoint answered `invalid_grant` for, refused even when the
    /// state file could not be marked.
    refused: Option<String>,
}

/// One OAuth credential's token source, shared by every gateway credential of the process that
/// names its state file.
pub(crate) struct OAuthToken {
    credential: OAuthCredential,
    /// The global config, where `client_secret`'s `credentials.<NAME>` is read at refresh time.
    config_path: Option<PathBuf>,
    state_path: PathBuf,
    lock_path: PathBuf,
    /// `token_url`'s host, with its port when one was written.
    token_host: String,
    refresh_guard: tokio::sync::Mutex<()>,
    backoff: Mutex<Backoff>,
    unsaved: Mutex<Option<Unsaved>>,
    #[cfg(test)]
    token_requests: std::sync::atomic::AtomicUsize,
    /// Calls that reached the refresh guard, so a test can wait until two are queued on it.
    #[cfg(test)]
    guard_entries: std::sync::atomic::AtomicUsize,
    /// `flock` attempts that found the lock file held.
    #[cfg(test)]
    lock_contended: std::sync::atomic::AtomicUsize,
}

impl std::fmt::Debug for OAuthToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthToken")
            .field("name", &self.credential.name)
            .field("token_host", &self.token_host)
            .field("state_path", &self.state_path)
            .field("tokens", &"<redacted>")
            .finish()
    }
}

/// Every live [`OAuthToken`] of the process, by state path.
fn registry() -> &'static Mutex<HashMap<PathBuf, Weak<OAuthToken>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, Weak<OAuthToken>>>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

impl OAuthToken {
    /// A handle of its own on `<state_dir>/<NAME>.json`. [`Self::shared`] is what staging uses.
    pub(crate) fn new(
        credential: OAuthCredential,
        config_path: Option<PathBuf>,
        state_dir: &Path,
    ) -> Self {
        let token_url = &credential.token_url;
        let host = token_url.host_str().unwrap_or_default();
        let token_host = match token_url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_string(),
        };
        Self {
            state_path: state_dir.join(format!("{}.json", credential.name)),
            lock_path: state_dir.join(format!("{}.lock", credential.name)),
            credential,
            config_path,
            token_host,
            refresh_guard: tokio::sync::Mutex::new(()),
            backoff: Mutex::new(Backoff::default()),
            unsaved: Mutex::new(None),
            #[cfg(test)]
            token_requests: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            guard_entries: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            lock_contended: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// The process's handle on `<state_dir>/<NAME>.json`: the live one when its entry is the
    /// same, a new one, registered, otherwise.
    pub(crate) fn shared(
        credential: OAuthCredential,
        config_path: Option<PathBuf>,
        state_dir: &Path,
    ) -> Arc<Self> {
        let candidate = Self::new(credential, config_path, state_dir);
        let mut registry = registry().lock().unwrap_or_else(|e| e.into_inner());
        registry.retain(|_, token| token.strong_count() > 0);
        if let Some(live) = registry
            .get(&candidate.state_path)
            .and_then(Weak::upgrade)
            .filter(|live| {
                live.credential == candidate.credential && live.config_path == candidate.config_path
            })
        {
            return live;
        }
        let token = Arc::new(candidate);
        registry.insert(token.state_path.clone(), Arc::downgrade(&token));
        token
    }

    pub(crate) fn name(&self) -> &str {
        &self.credential.name
    }

    pub(crate) fn state_path(&self) -> &Path {
        &self.state_path
    }

    pub(crate) fn token_host(&self) -> &str {
        &self.token_host
    }

    #[cfg(test)]
    pub(crate) fn token_requests(&self) -> usize {
        self.token_requests
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The access token a request carries now, refreshing first when the state file holds none,
    /// or one that expires within [`REFRESH_AHEAD`], or the one `rejected` names.
    ///
    /// A refresh runs as a task of its own and finishes even when the caller is dropped: a token
    /// endpoint that rotates has already spent the old refresh token, so the new one must reach
    /// the state file.
    pub(crate) async fn obtain(
        self: &Arc<Self>,
        reach: &OAuthReach,
        rejected: Option<&str>,
    ) -> OAuthOutcome {
        let done = |result| OAuthOutcome {
            result,
            events: Vec::new(),
        };
        let read = match self.read(reach) {
            Ok(read) => read,
            Err(unavailable) => return done(Err(unavailable)),
        };
        if read.refresh_trigger(rejected, now_unix()).is_none() {
            return done(Ok(Obtained {
                token: read.access_token.unwrap_or_default(),
                refreshed: None,
                picked_up: false,
            }));
        }
        let token = Arc::clone(self);
        let reach = reach.clone();
        let rejected = rejected.map(str::to_string);
        let refresh = tokio::spawn(async move {
            let mut events = Vec::new();
            let result = token
                .refresh_held(&reach, rejected.as_deref(), read, &mut events)
                .await;
            OAuthOutcome { result, events }
        });
        // Nothing aborts the task, so a join error is its panic.
        refresh
            .await
            .unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))
    }

    /// Refreshes under the in-process guard and the lock file, unless the holder waited on
    /// already did. `read` is the state that called for the refresh.
    async fn refresh_held(
        &self,
        reach: &OAuthReach,
        rejected: Option<&str>,
        read: StateFile,
        events: &mut Vec<CredentialChange>,
    ) -> Result<Obtained, OAuthUnavailable> {
        #[cfg(test)]
        self.guard_entries
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _guard = self.refresh_guard.lock().await;
        let lock = match self.take_lock().await {
            Ok(lock) => lock,
            Err(reason) => return self.failed(&read, reason, events),
        };
        // Another holder, in this process or another, may have refreshed while this one waited.
        let state = self.read(reach)?;
        let Some(trigger) = state.refresh_trigger(rejected, now_unix()) else {
            return Ok(Obtained {
                picked_up: state.access_token != read.access_token,
                token: state.access_token.unwrap_or_default(),
                refreshed: None,
            });
        };
        if let Some((reason, retry_at)) = self.backing_off(&state.refresh_token) {
            return Self::fall_back(&state, reason, retry_at);
        }
        let refreshed = self.refresh(&state, trigger, events).await;
        drop(lock);
        refreshed
    }

    /// The state file, read now. Every token in it is registered with the mask.
    fn read(&self, reach: &OAuthReach) -> Result<StateFile, OAuthUnavailable> {
        let refuse = |reason| OAuthUnavailable::NeedsSignIn { reason };
        if let Some(reason) = self.state_path.parent().and_then(|dir| reach.refusal(dir)) {
            return Err(refuse(reason));
        }
        let keys = self.read_keys().map_err(refuse)?;
        // Registered before any check can refuse the file, so a token in a flagged file is masked.
        for key in ["refresh_token", "access_token"] {
            if let Some(Value::String(token)) = keys.get(key) {
                crate::secret_mask::register(token);
            }
        }
        if keys.get("needs_sign_in") == Some(&Value::Bool(true)) {
            return Err(refuse("flagged"));
        }
        let refresh_token = match keys.get("refresh_token") {
            Some(Value::String(token)) if !token.is_empty() => token.clone(),
            _ => return Err(refuse("no_refresh_token")),
        };
        if self.lock_backoff().refused.as_deref() == Some(refresh_token.as_str()) {
            return Err(refuse("invalid_grant"));
        }
        let access_token = match keys.get("access_token") {
            Some(Value::String(token)) if !token.is_empty() => Some(token.clone()),
            _ => None,
        };
        let expires_at = keys.get("expires_at").and_then(unix_seconds);
        let mut state = StateFile {
            keys,
            file_refresh_token: refresh_token.clone(),
            refresh_token,
            access_token,
            expires_at,
        };
        let mut unsaved = self.unsaved.lock().unwrap_or_else(|e| e.into_inner());
        match unsaved.as_ref() {
            Some(held) if held.file_refresh_token == state.file_refresh_token => {
                state.refresh_token = held.refresh_token.clone();
                state.access_token = Some(held.access_token.clone());
                state.expires_at = held.expires_at;
            }
            // The file was replaced since: what it holds now wins.
            Some(_) => *unsaved = None,
            None => {}
        }
        Ok(state)
    }

    /// The state file's object, or why there is none: `missing`, `unreadable` or `unparseable`.
    fn read_keys(&self) -> Result<Map<String, Value>, &'static str> {
        let file = match crate::owner_only_file::open(&self.state_path) {
            Ok(Some(file)) => file,
            Ok(None) => return Err("missing"),
            Err(_) => return Err("unreadable"),
        };
        let mut text = Vec::new();
        file.take(MAX_STATE_FILE + 1)
            .read_to_end(&mut text)
            .map_err(|_| "unreadable")?;
        if text.len() as u64 > MAX_STATE_FILE {
            return Err("unparseable");
        }
        match serde_json::from_slice(&text) {
            Ok(Value::Object(keys)) => Ok(keys),
            _ => Err("unparseable"),
        }
    }

    /// Replaces the state file with `keys`, owner-only, by a rename.
    fn write_keys(&self, keys: Map<String, Value>) -> Result<(), String> {
        let bytes =
            serde_json::to_vec_pretty(&Value::Object(keys)).map_err(|error| error.to_string())?;
        crate::murmur_home::write_private_file(&self.state_path, &bytes)
    }

    fn lock_backoff(&self) -> std::sync::MutexGuard<'_, Backoff> {
        self.backoff.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Opens, creating it owner-only when absent, and exclusively locks `<NAME>.lock`, polling
    /// every [`LOCK_POLL`] for up to [`LOCK_WAIT`]. The lock is held until the file is dropped.
    async fn take_lock(&self) -> Result<File, &'static str> {
        let file = open_lock(&self.lock_path).map_err(|_| "lock_unavailable")?;
        let deadline = Instant::now() + LOCK_WAIT;
        loop {
            match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => return Ok(file),
                Err(rustix::io::Errno::WOULDBLOCK | rustix::io::Errno::INTR) => {
                    #[cfg(test)]
                    self.lock_contended
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                Err(_) => return Err("lock_unavailable"),
            }
            if Instant::now() >= deadline {
                return Err("lock_timeout");
            }
            tokio::time::sleep(LOCK_POLL).await;
        }
    }

    /// The backoff's reason and end, while a failure with `refresh_token` holds the next attempt
    /// back.
    fn backing_off(&self, refresh_token: &str) -> Option<(&'static str, SystemTime)> {
        let backoff = self.lock_backoff();
        let (until, wall) = backoff.retry_at?;
        (backoff.failed_with.as_deref() == Some(refresh_token) && Instant::now() < until)
            .then_some((backoff.reason, wall))
    }

    /// Records a failed attempt with `state`'s refresh token: the first waits [`BACKOFF_FIRST`],
    /// each further one with the same token twice the last, up to [`BACKOFF_MAX`].
    fn back_off(&self, refresh_token: &str, reason: &'static str) -> SystemTime {
        let mut backoff = self.lock_backoff();
        backoff.current = if backoff.failed_with.as_deref() == Some(refresh_token) {
            (backoff.current * 2).clamp(BACKOFF_FIRST, BACKOFF_MAX)
        } else {
            BACKOFF_FIRST
        };
        backoff.failed_with = Some(refresh_token.to_string());
        backoff.reason = reason;
        let wall = SystemTime::now() + backoff.current;
        backoff.retry_at = Some((Instant::now() + backoff.current, wall));
        wall
    }

    fn failed(
        &self,
        state: &StateFile,
        reason: &'static str,
        events: &mut Vec<CredentialChange>,
    ) -> Result<Obtained, OAuthUnavailable> {
        events.push(CredentialChange::RefreshFailed { reason });
        let retry_at = self.back_off(&state.refresh_token, reason);
        Self::fall_back(state, reason, retry_at)
    }

    /// After a failure: the access token held, while it has not expired, or the refusal.
    fn fall_back(
        state: &StateFile,
        reason: &'static str,
        retry_at: SystemTime,
    ) -> Result<Obtained, OAuthUnavailable> {
        match state.still_valid(now_unix()) {
            Some(token) => Ok(Obtained {
                token,
                refreshed: None,
                picked_up: false,
            }),
            None => Err(OAuthUnavailable::TokenEndpointFailed { reason, retry_at }),
        }
    }

    /// The client secret `client_secret: ${NAME}` names, read now: `credentials.NAME` in the
    /// global config, then the environment.
    fn client_secret(&self, name: &str) -> Option<String> {
        let secret = self
            .config_path
            .as_deref()
            .and_then(|path| crate::gateway_credential::read_config_credential(path, name))
            .or_else(|| std::env::var(name).ok().filter(|value| !value.is_empty()))?;
        crate::secret_mask::register(&secret);
        Some(secret)
    }

    async fn refresh(
        &self,
        state: &StateFile,
        trigger: &'static str,
        events: &mut Vec<CredentialChange>,
    ) -> Result<Obtained, OAuthUnavailable> {
        let secret = match &self.credential.client_secret {
            Some(name) => match self.client_secret(name) {
                Some(secret) => Some(secret),
                None => return self.failed(state, "client_secret_missing", events),
            },
            None => None,
        };
        #[cfg(test)]
        self.token_requests
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let reply = tokio::time::timeout(
            TOKEN_REQUEST_TIMEOUT,
            self.post(&state.refresh_token, secret.as_deref()),
        )
        .await
        .unwrap_or(Err("timeout"));
        match reply.map(|(status, body)| classify(status, &body)) {
            Ok(TokenReply::Granted {
                access_token,
                expires_in,
                refresh_token,
            }) => Ok(self.granted(
                state,
                trigger,
                access_token,
                expires_in,
                refresh_token,
                events,
            )),
            Ok(TokenReply::InvalidGrant) => {
                events.push(CredentialChange::RefreshFailed {
                    reason: "invalid_grant",
                });
                self.mark_needs_sign_in(state);
                Err(OAuthUnavailable::NeedsSignIn {
                    reason: "invalid_grant",
                })
            }
            Ok(TokenReply::Failed(reason)) | Err(reason) => self.failed(state, reason, events),
        }
    }

    /// Saves a granted token, then hands it out. A rotated refresh token is registered with the
    /// mask and written in the same rename, before the new access token is used.
    fn granted(
        &self,
        state: &StateFile,
        trigger: &'static str,
        access_token: String,
        expires_in: Option<i64>,
        refresh_token: Option<String>,
        events: &mut Vec<CredentialChange>,
    ) -> Obtained {
        crate::secret_mask::register(&access_token);
        let rotated = refresh_token.filter(|new| !new.is_empty() && *new != state.refresh_token);
        if let Some(rotated) = &rotated {
            crate::secret_mask::register(rotated);
        }
        *self.lock_backoff() = Backoff::default();
        events.push(CredentialChange::Refreshed { trigger });
        if rotated.is_some() {
            events.push(CredentialChange::RefreshTokenRotated);
        }

        let now = now_unix();
        let expires_at = expires_in.map(|seconds| now.saturating_add(seconds));
        let mut keys = state.keys.clone();
        keys.insert("access_token".into(), Value::String(access_token.clone()));
        match expires_at {
            Some(at) => keys.insert("expires_at".into(), Value::from(at)),
            None => keys.remove("expires_at"),
        };
        keys.insert("refreshed_at".into(), Value::from(now));
        let refresh_token = rotated.unwrap_or_else(|| state.refresh_token.clone());
        keys.insert("refresh_token".into(), Value::String(refresh_token.clone()));
        keys.remove("needs_sign_in");
        let written = self.write_keys(keys);
        let mut unsaved = self.unsaved.lock().unwrap_or_else(|e| e.into_inner());
        match written {
            Ok(()) => *unsaved = None,
            Err(_) => {
                *unsaved = Some(Unsaved {
                    file_refresh_token: state.file_refresh_token.clone(),
                    refresh_token,
                    access_token: access_token.clone(),
                    expires_at,
                });
                events.push(CredentialChange::RefreshFailed {
                    reason: "state_write_failed",
                });
                crate::runtime_err!(
                    "[capsule-runtime] warning: OAuth credential {} was refreshed, but {} could \
                     not be rewritten; this process uses the new tokens until it exits, and the \
                     next process refreshes from the file again",
                    self.credential.name,
                    self.state_path.display()
                );
            }
        }
        Obtained {
            token: access_token,
            refreshed: Some(trigger),
            picked_up: false,
        }
    }

    /// Marks the state file `needs_sign_in` and drops its access token, unless its refresh token
    /// is no longer the one refused: someone signed in meanwhile.
    fn mark_needs_sign_in(&self, state: &StateFile) {
        self.lock_backoff().refused = Some(state.refresh_token.clone());
        *self.unsaved.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let Ok(mut keys) = self.read_keys() else {
            return;
        };
        if keys.get("refresh_token").and_then(Value::as_str) != Some(&state.file_refresh_token) {
            return;
        }
        keys.remove("access_token");
        keys.insert("needs_sign_in".into(), Value::Bool(true));
        // Unwritable: the in-memory `refused` set above still keeps the token unused.
        let _ = self.write_keys(keys);
    }

    /// Sends the refresh request and reads its answer: the status and at most
    /// [`MAX_TOKEN_RESPONSE`] bytes of body, or the failure's reason.
    async fn post(
        &self,
        refresh_token: &str,
        client_secret: Option<&str>,
    ) -> Result<(StatusCode, Vec<u8>), &'static str> {
        // Built whole before any `await`: the serializer is not `Send`.
        let form = {
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            form.append_pair("grant_type", "refresh_token")
                .append_pair("refresh_token", refresh_token)
                .append_pair("client_id", &self.credential.client_id);
            if let Some(secret) = client_secret {
                form.append_pair("client_secret", secret);
            }
            form.finish()
        };
        let request = http::Request::builder()
            .method(Method::POST)
            .uri(self.credential.token_url.as_str())
            .header(header::HOST, &self.token_host)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::ACCEPT, "application/json")
            .body(
                Full::new(Bytes::from(form))
                    .map_err(|never| match never {})
                    .boxed_unsync(),
            )
            .map_err(|_| "connection")?;
        let options = RequestOptions {
            connect_timeout: Some(CONNECT_TIMEOUT),
            first_byte_timeout: Some(FIRST_BYTE_TIMEOUT),
            between_bytes_timeout: Some(BETWEEN_BYTES_TIMEOUT),
        };
        let (response, io) = crate::credential_gateway::send_direct(request, Some(options))
            .await
            .map_err(|error| connection_reason(&error))?;
        let io = tokio::spawn(Box::into_pin(io));
        let status = response.status();
        if status.is_redirection() {
            io.abort();
            return Err("redirect");
        }
        let mut body = response.into_body();
        let mut bytes = Vec::new();
        let read = async {
            while let Some(frame) = body.frame().await {
                let frame = frame.map_err(|error| connection_reason(&error))?;
                if let Ok(data) = frame.into_data() {
                    if bytes.len() + data.len() > MAX_TOKEN_RESPONSE {
                        return Err("too_large");
                    }
                    bytes.extend_from_slice(&data);
                }
            }
            Ok(())
        }
        .await;
        io.abort();
        read.map(|()| (status, bytes))
    }
}

/// Opens `path` for locking, creating it owner-only when absent. Follows no symlink.
fn open_lock(path: &Path) -> std::io::Result<File> {
    for _ in 0..2 {
        match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => return Ok(file),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // Of two racing creators one links the file and the other opens it.
                crate::owner_only_file::create(path, b"")?;
            }
            Err(error) => return Err(error),
        }
    }
    Err(std::io::ErrorKind::NotFound.into())
}

fn connection_reason(error: &WasiHttpError) -> &'static str {
    match error {
        WasiHttpError::ConnectionTimeout
        | WasiHttpError::ConnectionReadTimeout
        | WasiHttpError::ConnectionWriteTimeout
        | WasiHttpError::HttpResponseTimeout => "timeout",
        _ => "connection",
    }
}

enum TokenReply {
    Granted {
        access_token: String,
        expires_in: Option<i64>,
        refresh_token: Option<String>,
    },
    InvalidGrant,
    Failed(&'static str),
}

/// What a token endpoint's answer means. Reads `access_token`, `expires_in` and `refresh_token`
/// of a success and `error` of a failure; never `error_description` or anything else.
fn classify(status: StatusCode, body: &[u8]) -> TokenReply {
    let json = serde_json::from_slice::<Value>(body).ok();
    if status.is_success() {
        let Some(Value::Object(fields)) = json else {
            return TokenReply::Failed("unparseable_response");
        };
        return match fields.get("access_token") {
            Some(Value::String(token)) if !token.is_empty() => TokenReply::Granted {
                access_token: token.clone(),
                expires_in: fields.get("expires_in").and_then(unix_seconds),
                refresh_token: fields
                    .get("refresh_token")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            },
            _ => TokenReply::Failed("no_access_token"),
        };
    }
    let error = json
        .as_ref()
        .and_then(|json| json.get("error"))
        .and_then(Value::as_str);
    if matches!(status.as_u16(), 400 | 401) && error == Some("invalid_grant") {
        return TokenReply::InvalidGrant;
    }
    TokenReply::Failed(
        error
            .and_then(|error| TOKEN_ERRORS.into_iter().find(|known| *known == error))
            .unwrap_or("http_status"),
    )
}

/// A count of seconds written as a JSON integer, a float or a decimal string; never negative.
fn unix_seconds(value: &Value) -> Option<i64> {
    let seconds = match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|seconds| seconds as i64)),
        Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }?;
    Some(seconds.max(0))
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        io::Write as _,
        net::{TcpListener, TcpStream},
        os::unix::fs::PermissionsExt as _,
        sync::{atomic::Ordering, Condvar},
    };

    use murmur_artifact::UpstreamAuth;
    use serde_json::json;

    use super::*;
    use crate::{
        credential_gateway::{CredentialGateway, GatewayMetering},
        gateway_credential::{CredentialRejection, CredentialSource, GatewayCredential},
    };

    const NAME: &str = "UNIT_OAUTH_TOKEN";
    const SECRET_NAME: &str = "UNIT_OAUTH_CLIENT_SECRET";
    const SECRET: &str = "oauth-unit-client-secret-marker";
    const CLIENT_ID: &str = "unit-client-id";
    const OLD: &str = "oauth-unit-access-old-marker";
    const NEW: &str = "oauth-unit-access-new-marker";
    const REFRESH: &str = "oauth-unit-refresh-first-marker";
    const ROTATED: &str = "oauth-unit-refresh-rotated-marker";
    const DEADLINE: Duration = Duration::from_secs(20);

    // ── loopback servers ───────────────────────────────────────────────────

    struct Recorded {
        head: String,
        body: Vec<u8>,
    }

    impl Recorded {
        fn header(&self, name: &str) -> Option<String> {
            self.head.lines().find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case(name)
                    .then(|| value.trim().to_string())
            })
        }

        fn form(&self) -> BTreeMap<String, String> {
            url::form_urlencoded::parse(&self.body)
                .into_owned()
                .collect()
        }
    }

    /// What a server writes back: a whole response, or nothing before closing.
    enum Answer {
        Raw(Vec<u8>),
        Close,
    }

    fn reply(status: u16, body: &str) -> Answer {
        reply_with(status, "", body)
    }

    fn reply_with(status: u16, extra_headers: &str, body: &str) -> Answer {
        Answer::Raw(
            format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
                 {extra_headers}connection: close\r\n\r\n{body}",
                body.len()
            )
            .into_bytes(),
        )
    }

    type Handler = dyn Fn(usize, &Recorded) -> Answer + Send + Sync;

    /// A token endpoint's fixed answer, for a table row.
    type Answering = Box<dyn Fn() -> Answer + Send + Sync>;

    /// A loopback HTTP/1.1 server that records each request before `handler` answers it, so a
    /// handler that blocks leaves its request visible.
    struct Server {
        endpoint: String,
        requests: Arc<Mutex<Vec<Recorded>>>,
    }

    impl Server {
        fn start(handler: impl Fn(usize, &Recorded) -> Answer + Send + Sync + 'static) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let requests = Arc::new(Mutex::new(Vec::new()));
            let handler: Arc<Handler> = Arc::new(handler);
            let recorded = Arc::clone(&requests);
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let (recorded, handler) = (Arc::clone(&recorded), Arc::clone(&handler));
                    std::thread::spawn(move || serve(stream, &recorded, &*handler));
                }
            });
            Self { endpoint, requests }
        }

        fn count(&self) -> usize {
            self.requests.lock().unwrap().len()
        }

        fn wait_for(&self, count: usize) {
            let deadline = Instant::now() + DEADLINE;
            while self.count() < count {
                assert!(Instant::now() < deadline, "{count} requests never arrived");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn bearers(&self) -> Vec<String> {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .filter_map(|request| request.header("authorization"))
                .collect()
        }
    }

    fn serve(mut stream: TcpStream, recorded: &Mutex<Vec<Recorded>>, handler: &Handler) {
        stream.set_read_timeout(Some(DEADLINE)).unwrap();
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            if stream.read(&mut byte).unwrap_or(0) != 1 {
                return;
            }
            head.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let length = head
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())?
            })
            .unwrap_or(0);
        let mut body = vec![0u8; length];
        if stream.read_exact(&mut body).is_err() {
            return;
        }
        let request = Recorded { head, body };
        let index = {
            let mut recorded = recorded.lock().unwrap();
            recorded.push(Recorded {
                head: request.head.clone(),
                body: request.body.clone(),
            });
            recorded.len() - 1
        };
        if let Answer::Raw(bytes) = handler(index, &request) {
            let _ = stream.write_all(&bytes);
        }
    }

    fn granted(access: &str, refresh: Option<&str>, expires_in: Option<u64>) -> Answer {
        let mut body = json!({"access_token": access, "token_type": "Bearer"});
        if let Some(refresh) = refresh {
            body["refresh_token"] = json!(refresh);
        }
        if let Some(expires_in) = expires_in {
            body["expires_in"] = json!(expires_in);
        }
        reply(200, &body.to_string())
    }

    fn upstream_ok() -> Server {
        Server::start(|_, _| reply(200, "{}"))
    }

    /// A gate a handler blocks on until the test opens it, with a deadline.
    #[derive(Clone, Default)]
    struct Gate(Arc<(Mutex<bool>, Condvar)>);

    impl Gate {
        fn wait(&self) {
            let (open, changed) = &*self.0;
            let guard = open.lock().unwrap();
            let (_guard, timeout) = changed
                .wait_timeout_while(guard, DEADLINE, |open| !*open)
                .unwrap();
            assert!(!timeout.timed_out(), "the gate was never opened");
        }

        fn open(&self) {
            *self.0 .0.lock().unwrap() = true;
            self.0 .1.notify_all();
        }
    }

    async fn wait_until(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + DEADLINE;
        while !done() {
            assert!(Instant::now() < deadline, "{what} never happened");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    // ── state and gateways ─────────────────────────────────────────────────

    struct Home {
        _dir: tempfile::TempDir,
        home: PathBuf,
        state_dir: PathBuf,
        config: PathBuf,
    }

    impl Home {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join(".murmur");
            crate::murmur_home::hold_private_dir(&home).unwrap();
            let state_dir = home.join(OAUTH_DIR);
            crate::murmur_home::hold_private_dir(&state_dir).unwrap();
            let config = home.join("config.yaml");
            std::fs::write(
                &config,
                format!("credentials:\n  {SECRET_NAME}: {SECRET}\n"),
            )
            .unwrap();
            std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
            Self {
                _dir: dir,
                home,
                state_dir,
                config,
            }
        }

        fn state_path(&self) -> PathBuf {
            self.state_dir.join(format!("{NAME}.json"))
        }

        fn write_state(&self, state: &Value) {
            crate::murmur_home::write_private_file(
                &self.state_path(),
                &serde_json::to_vec(state).unwrap(),
            )
            .unwrap();
        }

        fn state(&self) -> Value {
            serde_json::from_slice(&std::fs::read(self.state_path()).unwrap()).unwrap()
        }

        /// Every file under the state directory with its contents and mode.
        fn snapshot(&self) -> Vec<(String, Vec<u8>, u32)> {
            let mut files: Vec<_> = std::fs::read_dir(&self.state_dir)
                .unwrap()
                .flatten()
                .map(|entry| {
                    let path = entry.path();
                    let mode = std::fs::symlink_metadata(&path)
                        .unwrap()
                        .permissions()
                        .mode();
                    let bytes = std::fs::read(&path).unwrap_or_default();
                    (
                        entry.file_name().to_string_lossy().into_owned(),
                        bytes,
                        mode,
                    )
                })
                .collect();
            files.sort();
            files
        }

        fn entry(&self, token_endpoint: &str, secret: bool) -> OAuthCredential {
            OAuthCredential {
                name: NAME.to_string(),
                token_url: url::Url::parse(&format!("{token_endpoint}/token")).unwrap(),
                client_id: CLIENT_ID.to_string(),
                client_secret: secret.then(|| SECRET_NAME.to_string()),
                scopes: Vec::new(),
            }
        }

        fn token(&self, token_endpoint: &str, secret: bool) -> Arc<OAuthToken> {
            OAuthToken::shared(
                self.entry(token_endpoint, secret),
                Some(self.config.clone()),
                &self.state_dir,
            )
        }
    }

    fn expiring_in(seconds: i64) -> i64 {
        now_unix() + seconds
    }

    fn oauth_credential(artifact: &str, token: Arc<OAuthToken>) -> Arc<GatewayCredential> {
        Arc::new(GatewayCredential::oauth(
            artifact,
            token,
            OAuthReach::default(),
        ))
    }

    fn gateway(upstream: &Server, credential: &Arc<GatewayCredential>) -> Arc<CredentialGateway> {
        Arc::new(
            CredentialGateway::new(
                "tool",
                &upstream.endpoint,
                UpstreamAuth {
                    header: "Authorization".to_string(),
                    value: "Bearer {key}".to_string(),
                },
                Some(Arc::clone(credential)),
                GatewayMetering::Unmetered,
            )
            .unwrap(),
        )
    }

    /// One guest request through the gateway: the upstream's status, or the local refusal.
    async fn send(gateway: &Arc<CredentialGateway>) -> Result<u16, String> {
        let request = http::Request::builder()
            .method("POST")
            .uri("http://127.0.0.1:9/v1/probe")
            .header(header::HOST, "127.0.0.1:9")
            .body(
                Full::new(Bytes::from_static(b"{}"))
                    .map_err(|never| match never {})
                    .boxed_unsync(),
            )
            .unwrap();
        match Arc::clone(gateway).send(request, None).await {
            Ok((response, _io)) => Ok(response.status().as_u16()),
            Err(WasiHttpError::InternalError(Some(message))) => Err(message),
            Err(error) => Err(format!("{error:?}")),
        }
    }

    fn events(credential: &GatewayCredential) -> Vec<CredentialChange> {
        credential.events.lock().unwrap().clone()
    }

    fn bearer(token: &str) -> String {
        format!("Bearer {token}")
    }

    // ── tests ──────────────────────────────────────────────────────────────

    /// A token far from expiry is sent without a refresh; a token expiring within 60 s, or none
    /// at all, is refreshed by one form post first, and the state file is rewritten owner-only
    /// with its other keys kept.
    #[tokio::test(flavor = "multi_thread")]
    async fn fresh_token_is_sent_and_expiring_token_refreshes_first() {
        for (row, access, expires_at, secret, trigger) in [
            ("fresh", Some(OLD), Some(3600), false, None),
            ("expiring", Some(OLD), Some(30), true, Some("expiring")),
            ("missing", None, None, false, Some("missing")),
        ] {
            let home = Home::new();
            let mut state = json!({"refresh_token": REFRESH, "note": "kept as written"});
            if let Some(access) = access {
                state["access_token"] = json!(access);
            }
            if let Some(seconds) = expires_at {
                state["expires_at"] = json!(expiring_in(seconds));
            }
            home.write_state(&state);
            let endpoint = Server::start(|_, _| granted(NEW, None, Some(3600)));
            let upstream = upstream_ok();
            let token = home.token(&endpoint.endpoint, secret);
            let credential = oauth_credential("tool", Arc::clone(&token));

            assert_eq!(
                send(&gateway(&upstream, &credential)).await,
                Ok(200),
                "{row}"
            );

            let refreshed = trigger.is_some();
            assert_eq!(endpoint.count(), usize::from(refreshed), "{row}");
            let expected = if refreshed { NEW } else { OLD };
            assert_eq!(upstream.bearers(), vec![bearer(expected)], "{row}");
            let changes = events(&credential);
            match trigger {
                Some(trigger) => {
                    assert_eq!(
                        changes,
                        vec![CredentialChange::Refreshed { trigger }],
                        "{row}"
                    );
                    let request = &endpoint.requests.lock().unwrap()[0];
                    assert!(request.head.starts_with("POST /token "), "{row}");
                    assert_eq!(
                        request.header("content-type").as_deref(),
                        Some("application/x-www-form-urlencoded"),
                        "{row}"
                    );
                    let mut form = BTreeMap::from([
                        ("grant_type".to_string(), "refresh_token".to_string()),
                        ("refresh_token".to_string(), REFRESH.to_string()),
                        ("client_id".to_string(), CLIENT_ID.to_string()),
                    ]);
                    if secret {
                        form.insert("client_secret".to_string(), SECRET.to_string());
                    }
                    assert_eq!(request.form(), form, "{row}");

                    let saved = home.state();
                    assert_eq!(saved["access_token"], NEW, "{row}");
                    assert_eq!(saved["refresh_token"], REFRESH, "{row}");
                    assert_eq!(saved["note"], "kept as written", "{row}");
                    assert!(
                        saved["expires_at"].as_i64().unwrap() > now_unix() + 3000,
                        "{row}"
                    );
                    assert!(saved["refreshed_at"].as_i64().is_some(), "{row}");
                    assert_eq!(
                        crate::murmur_home::mode_of(&home.state_path()),
                        0o600,
                        "{row}"
                    );
                    assert_eq!(
                        crate::secret_mask::mask_text(NEW),
                        crate::secret_mask::MARKER
                    );
                }
                None => assert!(changes.is_empty(), "{row}: {changes:?}"),
            }
        }
    }

    /// A `401` makes one token request and the existing resend path one resend with the new
    /// token; a `401` to that resend is the recorded rejection.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_401_refreshes_once_and_resends_once() {
        for (row, statuses, final_status, rejection) in [
            ("cured", [401, 200], 200, None),
            (
                "persistent",
                [401, 401],
                401,
                Some(CredentialRejection {
                    status: 401,
                    retried: true,
                }),
            ),
        ] {
            let home = Home::new();
            home.write_state(&json!({
                "refresh_token": REFRESH,
                "access_token": OLD,
                "expires_at": expiring_in(3600),
            }));
            let endpoint = Server::start(|_, _| granted(NEW, None, Some(3600)));
            let upstream = Server::start(move |index, _| reply(statuses[index.min(1)], "{}"));
            let credential = oauth_credential("tool", home.token(&endpoint.endpoint, false));

            assert_eq!(
                send(&gateway(&upstream, &credential)).await,
                Ok(final_status),
                "{row}"
            );
            assert_eq!(endpoint.count(), 1, "{row}");
            assert_eq!(upstream.bearers(), vec![bearer(OLD), bearer(NEW)], "{row}");
            assert_eq!(credential.take_rejection(), rejection, "{row}");
            assert_eq!(
                events(&credential)[0],
                CredentialChange::Refreshed {
                    trigger: "rejection"
                },
                "{row}"
            );
        }
    }

    /// Two capsules naming one credential in one process share one handle, and the second awaits
    /// the first's refresh and uses its token.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_capsules_in_one_process_await_one_refresh() {
        let home = Home::new();
        home.write_state(&json!({"refresh_token": REFRESH}));
        let gate = Gate::default();
        let held = gate.clone();
        let endpoint = Server::start(move |_, _| {
            held.wait();
            granted(NEW, None, Some(3600))
        });
        let upstream = upstream_ok();
        let token = home.token(&endpoint.endpoint, false);
        let other = home.token(&endpoint.endpoint, false);
        assert!(Arc::ptr_eq(&token, &other), "one handle per state file");
        let first = oauth_credential("tool-a", token);
        let second = oauth_credential("tool-b", other);
        let sends = [&first, &second].map(|credential| {
            let gateway = gateway(&upstream, credential);
            tokio::spawn(async move { send(&gateway).await })
        });
        let shared = home.token(&endpoint.endpoint, false);
        wait_until("both requests queued on the refresh", || {
            shared.guard_entries.load(Ordering::SeqCst) == 2
        })
        .await;
        gate.open();
        for sent in sends {
            assert_eq!(sent.await.unwrap(), Ok(200));
        }

        assert_eq!(endpoint.count(), 1);
        assert_eq!(upstream.bearers(), vec![bearer(NEW), bearer(NEW)]);
        let mut changes = [events(&first), events(&second)];
        changes.sort_by_key(|changes| format!("{changes:?}"));
        assert_eq!(
            changes,
            [
                vec![CredentialChange::Refreshed { trigger: "missing" }],
                vec![CredentialChange::Rotated {
                    trigger: "file_changed"
                }],
            ]
        );
    }

    /// Two handles on one state file, as two processes hold, serialise on the lock file: the one
    /// that waited uses the token the other wrote.
    #[tokio::test(flavor = "multi_thread")]
    async fn separate_handles_serialise_on_the_lock_file() {
        let home = Home::new();
        home.write_state(&json!({"refresh_token": REFRESH}));
        let gate = Gate::default();
        let held = gate.clone();
        let endpoint = Server::start(move |_, _| {
            held.wait();
            granted(NEW, None, Some(3600))
        });
        let upstream = upstream_ok();
        let handle = |()| {
            Arc::new(OAuthToken::new(
                home.entry(&endpoint.endpoint, false),
                None,
                &home.state_dir,
            ))
        };
        let (first_token, second_token) = (handle(()), handle(()));
        let first = oauth_credential("tool", Arc::clone(&first_token));
        let second = oauth_credential("tool", Arc::clone(&second_token));

        let first_gateway = gateway(&upstream, &first);
        let first_send = tokio::spawn(async move { send(&first_gateway).await });
        endpoint.wait_for(1);
        let second_gateway = gateway(&upstream, &second);
        let second_send = tokio::spawn(async move { send(&second_gateway).await });
        wait_until("the second handle found the lock held", || {
            second_token.lock_contended.load(Ordering::SeqCst) >= 1
        })
        .await;
        gate.open();
        assert_eq!(first_send.await.unwrap(), Ok(200));
        assert_eq!(second_send.await.unwrap(), Ok(200));

        assert_eq!(endpoint.count(), 1);
        assert_eq!(
            first_token.token_requests() + second_token.token_requests(),
            1
        );
        assert_eq!(upstream.bearers(), vec![bearer(NEW), bearer(NEW)]);
        assert_eq!(
            events(&second),
            vec![CredentialChange::Rotated {
                trigger: "file_changed"
            }]
        );
        let lock = home.state_dir.join(format!("{NAME}.lock"));
        assert_eq!(crate::murmur_home::mode_of(&lock), 0o600);
    }

    /// A rotated refresh token is in the state file before the new access token reaches the
    /// upstream, both new tokens are masked, and a dropped request does not lose a rotation.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_rotated_refresh_token_is_saved_before_use() {
        let home = Home::new();
        home.write_state(&json!({"refresh_token": REFRESH, "access_token": OLD, "expires_at": 1}));
        let endpoint = Server::start(|_, _| granted(NEW, Some(ROTATED), None));
        let state_path = home.state_path();
        let seen = Arc::new(Mutex::new(None::<Value>));
        let saw = Arc::clone(&seen);
        let upstream = Server::start(move |_, request| {
            if request.header("authorization") == Some(bearer(NEW)) {
                *saw.lock().unwrap() =
                    Some(serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap());
            }
            reply(200, "{}")
        });
        let credential = oauth_credential("tool", home.token(&endpoint.endpoint, false));

        assert_eq!(send(&gateway(&upstream, &credential)).await, Ok(200));
        let saved = seen
            .lock()
            .unwrap()
            .clone()
            .expect("the new bearer arrived");
        assert_eq!(saved["refresh_token"], ROTATED);
        assert_eq!(saved["access_token"], NEW);
        assert!(
            saved.get("expires_at").is_none(),
            "no expires_in, no expiry"
        );
        assert_eq!(
            events(&credential),
            vec![
                CredentialChange::Refreshed {
                    trigger: "expiring"
                },
                CredentialChange::RefreshTokenRotated,
            ]
        );
        for token in [NEW, ROTATED, REFRESH, OLD] {
            assert_eq!(
                crate::secret_mask::mask_text(token),
                crate::secret_mask::MARKER
            );
        }

        // A request dropped while the endpoint answers: the rotation is saved all the same.
        let home = Home::new();
        home.write_state(&json!({"refresh_token": REFRESH}));
        let gate = Gate::default();
        let held = gate.clone();
        let endpoint = Server::start(move |_, _| {
            held.wait();
            granted(NEW, Some(ROTATED), None)
        });
        let credential = oauth_credential("tool", home.token(&endpoint.endpoint, false));
        let keyed = gateway(&upstream_ok(), &credential);
        let sent = tokio::spawn(async move { send(&keyed).await });
        endpoint.wait_for(1);
        sent.abort();
        assert!(sent.await.unwrap_err().is_cancelled());
        gate.open();
        wait_until("the dropped request's rotation was saved", || {
            home.state()["refresh_token"] == ROTATED
        })
        .await;
    }

    /// `invalid_grant` marks the state file, fails every request locally with `E-RUN-069`
    /// naming what to run, and makes no second token request; a replaced file signs back in.
    #[tokio::test(flavor = "multi_thread")]
    async fn invalid_grant_fails_locally_and_never_loops() {
        let home = Home::new();
        home.write_state(&json!({"refresh_token": REFRESH, "access_token": ""}));
        let endpoint = Server::start(|index, _| match index {
            0 => reply(
                400,
                r#"{"error":"invalid_grant","error_description":"expired"}"#,
            ),
            _ => granted(NEW, None, Some(3600)),
        });
        let upstream = upstream_ok();
        let credential = oauth_credential("tool", home.token(&endpoint.endpoint, false));
        let keyed = gateway(&upstream, &credential);

        for _ in 0..3 {
            let message = send(&keyed).await.unwrap_err();
            for part in [
                E_RUN_069.to_string(),
                NAME.to_string(),
                format!("mur auth login {NAME}"),
                format!("mur auth import {NAME}"),
            ] {
                assert!(message.contains(&part), "{part}: {message}");
            }
        }
        assert_eq!(endpoint.count(), 1);
        assert_eq!(upstream.count(), 0);
        let saved = home.state();
        assert_eq!(saved["needs_sign_in"], true);
        assert!(saved.get("access_token").is_none());
        assert_eq!(
            events(&credential),
            vec![
                CredentialChange::RefreshFailed {
                    reason: "invalid_grant"
                },
                CredentialChange::NeedsSignIn {
                    reason: "invalid_grant"
                },
            ]
        );
        assert!(credential.rejection_pending());

        home.write_state(&json!({"refresh_token": ROTATED}));
        assert_eq!(send(&keyed).await, Ok(200));
        assert_eq!(endpoint.count(), 2);
        assert_eq!(upstream.bearers(), vec![bearer(NEW)]);
        assert!(!credential.rejection_pending());
    }

    /// A failed refresh keeps a still-valid token in use and makes no second attempt inside the
    /// backoff; with an expired token the request fails locally, naming the reason.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_transient_failure_keeps_the_working_token_and_backs_off() {
        let elsewhere = TcpListener::bind("127.0.0.1:0").unwrap();
        elsewhere.set_nonblocking(true).unwrap();
        let location = format!("http://{}/stolen", elsewhere.local_addr().unwrap());
        let huge = format!("{{\"access_token\":\"{}\"}}", "a".repeat(70 * 1024));
        let rows: Vec<(&str, Answering)> = vec![
            ("http_status", Box::new(|| reply(503, "{}"))),
            ("connection", Box::new(|| Answer::Close)),
            ("too_large", Box::new(move || reply(200, &huge))),
            (
                "no_access_token",
                Box::new(|| reply(200, r#"{"token_type":"Bearer"}"#)),
            ),
            (
                "redirect",
                Box::new(move || reply_with(307, &format!("location: {location}\r\n"), "{}")),
            ),
        ];
        for (reason, answer) in rows {
            let answer: Arc<dyn Fn() -> Answer + Send + Sync> = Arc::from(answer);
            // Still valid, but inside the refresh window: refreshed, and kept when that fails.
            let home = Home::new();
            home.write_state(&json!({
                "refresh_token": REFRESH,
                "access_token": OLD,
                "expires_at": expiring_in(30),
            }));
            let answering = Arc::clone(&answer);
            let endpoint = Server::start(move |_, _| answering());
            let upstream = upstream_ok();
            let credential = oauth_credential("tool", home.token(&endpoint.endpoint, false));
            let keyed = gateway(&upstream, &credential);
            assert_eq!(send(&keyed).await, Ok(200), "{reason}");
            assert_eq!(send(&keyed).await, Ok(200), "{reason}");
            assert_eq!(
                endpoint.count(),
                1,
                "{reason}: no attempt inside the backoff"
            );
            assert_eq!(
                upstream.bearers(),
                vec![bearer(OLD), bearer(OLD)],
                "{reason}"
            );
            assert_eq!(
                events(&credential),
                vec![CredentialChange::RefreshFailed { reason }],
                "{reason}"
            );
            assert_eq!(home.state()["access_token"], OLD, "{reason}");

            // Already expired: nothing to fall back on.
            let home = Home::new();
            home.write_state(&json!({
                "refresh_token": REFRESH,
                "access_token": OLD,
                "expires_at": expiring_in(-10),
            }));
            let answering = Arc::clone(&answer);
            let endpoint = Server::start(move |_, _| answering());
            let upstream = upstream_ok();
            let credential = oauth_credential("tool", home.token(&endpoint.endpoint, false));
            let message = send(&gateway(&upstream, &credential)).await.unwrap_err();
            assert!(message.contains(E_RUN_069), "{reason}: {message}");
            assert!(message.contains(reason), "{reason}: {message}");
            assert!(message.contains(NAME), "{reason}: {message}");
            assert_eq!(endpoint.count(), 1, "{reason}");
            assert_eq!(upstream.count(), 0, "{reason}");
            assert!(
                !message.contains(OLD) && !message.contains(REFRESH),
                "{message}"
            );
        }
        assert!(
            elsewhere.accept().is_err(),
            "the redirect target must receive no connection"
        );
    }

    /// A state file that is missing, open to others, a symlink, not JSON or without a refresh
    /// token, or a state directory the capsule can write, is not signed in: the request fails
    /// locally, nothing is requested of either server, and no file changes.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_missing_or_broken_state_file_is_not_signed_in() {
        let valid = json!({"refresh_token": REFRESH, "access_token": OLD, "expires_at": 1});
        for reason in [
            "missing",
            "open_mode",
            "symlink",
            "unparseable",
            "no_refresh_token",
            "reachable",
        ] {
            let home = Home::new();
            let path = home.state_path();
            let expected = match reason {
                "missing" => "missing",
                "open_mode" => {
                    home.write_state(&valid);
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
                        .unwrap();
                    "unreadable"
                }
                "symlink" => {
                    let target = home.state_dir.join("elsewhere.json");
                    crate::murmur_home::write_private_file(&target, valid.to_string().as_bytes())
                        .unwrap();
                    std::os::unix::fs::symlink(&target, &path).unwrap();
                    "unreadable"
                }
                "unparseable" => {
                    crate::murmur_home::write_private_file(&path, b"{").unwrap();
                    "unparseable"
                }
                "no_refresh_token" => {
                    home.write_state(&json!({"access_token": OLD}));
                    "no_refresh_token"
                }
                _ => {
                    home.write_state(&valid);
                    "reachable"
                }
            };
            let endpoint = Server::start(|_, _| granted(NEW, None, Some(3600)));
            let upstream = upstream_ok();
            let before = home.snapshot();
            let credential = if reason == "reachable" {
                // The capsule writes the directory holding the murmur home.
                let config = home.home.join("staging-config.yaml");
                std::fs::write(
                    &config,
                    format!(
                        "oauth:\n  {NAME}:\n    token_url: {}/token\n    client_id: {CLIENT_ID}\n",
                        endpoint.endpoint
                    ),
                )
                .unwrap();
                let staging = crate::gateway_credential::OAuthStaging::read(
                    Some(&config),
                    Some(home.home.clone()),
                    vec![home.home.parent().unwrap().to_path_buf()],
                )
                .unwrap();
                let credential = GatewayCredential::stage(
                    "tool",
                    &murmur_artifact::ApiKeyReference::Environment(NAME.to_string()),
                    None,
                    &staging,
                    Some(&config),
                )
                .unwrap();
                assert!(matches!(
                    credential.source(),
                    CredentialSource::OAuth { .. }
                ));
                Arc::new(credential)
            } else {
                oauth_credential("tool", home.token(&endpoint.endpoint, false))
            };

            let message = send(&gateway(&upstream, &credential)).await.unwrap_err();
            assert!(message.contains(E_RUN_069), "{reason}: {message}");
            assert!(
                message.contains(&format!("mur auth login {NAME}")),
                "{message}"
            );
            assert_eq!(
                events(&credential),
                vec![CredentialChange::NeedsSignIn { reason: expected }],
                "{reason}"
            );
            assert_eq!((endpoint.count(), upstream.count()), (0, 0), "{reason}");
            assert_eq!(home.snapshot(), before, "{reason}: no file changed");
        }
    }
}
