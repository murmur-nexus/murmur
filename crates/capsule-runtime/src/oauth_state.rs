//! The sign-in state of an OAuth credential: `<murmur home>/oauth/<NAME>.json` and the lock file
//! `<NAME>.lock` beside it. The one place that reads, writes and removes the file: the runtime's
//! refresh ([`crate::oauth_token`]) and `mur auth` both go through it.
//!
//! The file is a JSON object, owner-only (`0600`) in an owner-only (`0700`) directory:
//!
//! | Key | Type | Meaning |
//! |---|---|---|
//! | `refresh_token` | string | Required and non-empty: the grant the access token is minted from |
//! | `access_token` | string | The token a keyed request carries; absent until one is minted |
//! | `expires_at` | Unix seconds | When `access_token` expires; absent when the provider gave no lifetime |
//! | `refreshed_at` | Unix seconds | When the last access token was obtained |
//! | `needs_sign_in` | bool | Set by the runtime when the provider refused the refresh token |
//! | `scopes` | list of strings | The scopes the provider granted at sign in |
//!
//! Every other top-level key is kept on every rewrite the runtime makes. A writer holds an
//! exclusive `flock` on `<NAME>.lock`, which is created owner-only and never removed, and replaces
//! the file whole by a rename ([`crate::murmur_home::write_private_file`]).
//!
//! No type here holds a token in its `Debug` output, and every token read or stored is registered
//! with [`crate::secret_mask`].

use std::{
    fs::File,
    io::Read as _,
    os::unix::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde_json::{Map, Value};

use crate::oauth_config::is_valid_oauth_name;

/// The directory under the murmur home that holds every state and lock file.
pub const OAUTH_DIR: &str = "oauth";

/// An access token expiring this close to now is refreshed before it is sent.
pub const REFRESH_AHEAD: Duration = Duration::from_secs(60);

/// How often, and for how long, a writer tries to take the lock file another holder has.
pub const LOCK_POLL: Duration = Duration::from_millis(50);
pub const LOCK_WAIT: Duration = Duration::from_secs(45);

/// The most of a state file that is read; a longer one is `unparseable`.
const MAX_STATE_FILE: u64 = 1024 * 1024;

/// `<murmur_home>/oauth/<name>.json`, or `None` when `name` is not a credential name
/// ([`is_valid_oauth_name`]), so no path is ever built from one.
pub fn state_path(murmur_home: &Path, name: &str) -> Option<PathBuf> {
    is_valid_oauth_name(name).then(|| murmur_home.join(OAUTH_DIR).join(format!("{name}.json")))
}

/// The lock file beside the state file at `state_path`.
pub(crate) fn lock_path(state_path: &Path) -> PathBuf {
    state_path.with_extension("lock")
}

/// A completed sign in, as [`store`] writes it.
pub struct SignIn {
    pub refresh_token: String,
    pub access_token: Option<String>,
    /// Unix seconds; `None` when the provider gave no lifetime.
    pub expires_at: Option<i64>,
    /// The scopes granted; `None` writes no `scopes` key.
    pub scopes: Option<Vec<String>>,
}

impl std::fmt::Debug for SignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignIn")
            .field("refresh_token", &"<redacted>")
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "<redacted>"),
            )
            .field("expires_at", &self.expires_at)
            .field("scopes", &self.scopes)
            .finish()
    }
}

/// Why [`store`] or [`remove`] could not finish. Names paths and reasons, never a token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateError {
    /// The name is not a credential name.
    InvalidName,
    /// The murmur home or its `oauth/` directory could not be created or held owner-only.
    Directory(String),
    /// The lock file could not be opened (`lock_unavailable`), or another holder kept it past
    /// [`LOCK_WAIT`] (`lock_timeout`).
    Lock(&'static str),
    /// The state file could not be written or removed.
    Write(String),
}

impl std::fmt::Display for StateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidName => write!(f, "not a credential name"),
            Self::Directory(reason) => write!(f, "the oauth directory cannot be used: {reason}"),
            Self::Lock("lock_timeout") => write!(
                f,
                "another mur kept the lock file for more than {} s",
                LOCK_WAIT.as_secs()
            ),
            Self::Lock(_) => write!(f, "the lock file cannot be opened or locked"),
            Self::Write(reason) => write!(f, "{reason}"),
        }
    }
}

impl std::error::Error for StateError {}

/// Replaces `name`'s state file with `sign_in`, under its lock: the whole file, so no key of the
/// old one (`needs_sign_in` included) survives. Creates the murmur home and `oauth/` owner-only
/// when missing, and narrows a wider `oauth/` keeping its files. Waits at most [`LOCK_WAIT`] for
/// a refresh in progress. Returns the state file's path.
pub fn store(murmur_home: &Path, name: &str, sign_in: &SignIn) -> Result<PathBuf, StateError> {
    let path = state_path(murmur_home, name).ok_or(StateError::InvalidName)?;
    crate::secret_mask::register(&sign_in.refresh_token);
    if let Some(token) = &sign_in.access_token {
        crate::secret_mask::register(token);
    }
    crate::murmur_home::ensure_murmur_home_at(murmur_home).map_err(StateError::Directory)?;
    crate::murmur_home::narrowed_subdir(murmur_home, OAUTH_DIR, true, |_| false).ok_or_else(
        || StateError::Directory(format!("{} is not an owner-only directory", OAUTH_DIR)),
    )?;

    let mut keys = Map::new();
    keys.insert(
        "refresh_token".into(),
        Value::String(sign_in.refresh_token.clone()),
    );
    if let Some(token) = &sign_in.access_token {
        keys.insert("access_token".into(), Value::String(token.clone()));
        if let Some(at) = sign_in.expires_at {
            keys.insert("expires_at".into(), Value::from(at));
        }
        keys.insert("refreshed_at".into(), Value::from(now_unix()));
    }
    if let Some(scopes) = &sign_in.scopes {
        keys.insert(
            "scopes".into(),
            Value::Array(scopes.iter().cloned().map(Value::String).collect()),
        );
    }
    let _lock = lock_blocking(&lock_path(&path))?;
    write_keys(&path, keys).map_err(StateError::Write)?;
    Ok(path)
}

/// Removes `name`'s state file under its lock and leaves the lock file. `Ok(false)` when there
/// was no state file; nothing is created then.
pub fn remove(murmur_home: &Path, name: &str) -> Result<bool, StateError> {
    let path = state_path(murmur_home, name).ok_or(StateError::InvalidName)?;
    // Only a missing file is "not signed in": one that cannot be examined may still be there.
    if let Err(error) = std::fs::symlink_metadata(&path) {
        return match error.kind() {
            std::io::ErrorKind::NotFound => Ok(false),
            _ => Err(StateError::Write(format!(
                "{} could not be examined: {error}",
                path.display()
            ))),
        };
    }
    let _lock = lock_blocking(&lock_path(&path))?;
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(StateError::Write(format!(
            "{} could not be removed: {error}",
            path.display()
        ))),
    }
}

/// What a state file says about a credential, with no token in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInState {
    /// No state file.
    NotSignedIn,
    /// A state file the runtime refuses, and why: not owner-only, a symbolic link, unparseable,
    /// or without a refresh token.
    NotUsable(String),
    /// The runtime marked the file `needs_sign_in`: the provider refused its refresh token.
    NeedsSignIn,
    SignedIn(SignedIn),
}

/// A usable state file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedIn {
    pub access: AccessToken,
    pub expires_at: Option<i64>,
    pub refreshed_at: Option<i64>,
    /// The file's `scopes`, when it holds a list of strings.
    pub scopes: Option<Vec<String>>,
}

/// The state of a signed-in credential's access token at the time it was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessToken {
    /// No access token: the runtime mints one on first use.
    None,
    /// Expires more than [`REFRESH_AHEAD`] from now.
    Fresh,
    /// Expires within [`REFRESH_AHEAD`] of now, or has expired: refreshed before its next use.
    Expiring,
    /// No `expires_at`: used until the provider refuses it.
    ExpiryUnknown,
}

/// Reads `name`'s state file as the runtime would, at time `now` (Unix seconds). Every token in it
/// is registered with the mask; none is returned. An invalid name reads as
/// [`SignInState::NotSignedIn`] without touching the disk.
pub fn read(murmur_home: &Path, name: &str, now: i64) -> SignInState {
    let Some(path) = state_path(murmur_home, name) else {
        return SignInState::NotSignedIn;
    };
    let keys = match read_object(&path) {
        Ok(keys) => keys,
        Err(Unread::Missing) => return SignInState::NotSignedIn,
        Err(Unread::Unreadable(reason) | Unread::Unparseable(reason)) => {
            return SignInState::NotUsable(reason)
        }
    };
    register_tokens(&keys);
    if keys.get("needs_sign_in") == Some(&Value::Bool(true)) {
        return SignInState::NeedsSignIn;
    }
    if !matches!(keys.get("refresh_token"), Some(Value::String(token)) if !token.is_empty()) {
        return SignInState::NotUsable("it holds no refresh token".to_string());
    }
    let has_access =
        matches!(keys.get("access_token"), Some(Value::String(token)) if !token.is_empty());
    let expires_at = keys.get("expires_at").and_then(unix_seconds);
    let access = match (has_access, expires_at) {
        (false, _) => AccessToken::None,
        (true, None) => AccessToken::ExpiryUnknown,
        (true, Some(at)) if expiring(at, now) => AccessToken::Expiring,
        (true, Some(_)) => AccessToken::Fresh,
    };
    let scopes = match keys.get("scopes") {
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| item.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>(),
        _ => None,
    };
    SignInState::SignedIn(SignedIn {
        access,
        expires_at,
        refreshed_at: keys.get("refreshed_at").and_then(unix_seconds),
        scopes,
    })
}

/// Whether an access token expiring at `expires_at` is due a refresh at `now`.
pub(crate) fn expiring(expires_at: i64, now: i64) -> bool {
    expires_at.saturating_sub(now) <= REFRESH_AHEAD.as_secs() as i64
}

/// The client secret a `client_secret: ${NAME}` reference names, read now: `credentials.NAME` in
/// the global config at `config_path`, then the environment variable `NAME`. Registered with the
/// mask. `None` when neither holds a non-empty value.
pub fn client_secret(config_path: Option<&Path>, name: &str) -> Option<String> {
    let secret = config_path
        .and_then(|path| crate::gateway_credential::read_config_credential(path, name))
        .or_else(|| std::env::var(name).ok().filter(|value| !value.is_empty()))?;
    crate::secret_mask::register(&secret);
    Some(secret)
}

fn register_tokens(keys: &Map<String, Value>) {
    for key in ["refresh_token", "access_token"] {
        if let Some(Value::String(token)) = keys.get(key) {
            crate::secret_mask::register(token);
        }
    }
}

/// Why a state file was not read: absent, unreadable (the runtime's `unreadable`) or not a JSON
/// object (`unparseable`), each with the reason `mur auth status` shows.
enum Unread {
    Missing,
    Unreadable(String),
    Unparseable(String),
}

fn read_object(path: &Path) -> Result<Map<String, Value>, Unread> {
    use crate::owner_only_file::Unusable;

    let file = match crate::owner_only_file::open(path) {
        Ok(Some(file)) => file,
        Ok(None) => return Err(Unread::Missing),
        Err(unusable) => {
            return Err(Unread::Unreadable(match unusable {
                Unusable::SymbolicLink => "it is a symbolic link".to_string(),
                Unusable::NotRegular => "it is not a regular file".to_string(),
                Unusable::ForeignOwner { .. } => "it belongs to another user".to_string(),
                Unusable::OpenMode(mode) => {
                    format!("its mode is {mode:04o}, and only an owner-only (0600) file is read")
                }
                Unusable::Io(error) => format!("it cannot be read: {error}"),
            }))
        }
    };
    let mut text = Vec::new();
    file.take(MAX_STATE_FILE + 1)
        .read_to_end(&mut text)
        .map_err(|error| Unread::Unreadable(format!("it cannot be read: {error}")))?;
    if text.len() as u64 > MAX_STATE_FILE {
        return Err(Unread::Unparseable("it is over 1 MiB".to_string()));
    }
    match serde_json::from_slice(&text) {
        Ok(Value::Object(keys)) => Ok(keys),
        _ => Err(Unread::Unparseable("it is not a JSON object".to_string())),
    }
}

/// The state file's object, or why there is none: `missing`, `unreadable` or `unparseable`, the
/// runtime's reasons.
pub(crate) fn read_keys(path: &Path) -> Result<Map<String, Value>, &'static str> {
    match read_object(path) {
        Ok(keys) => Ok(keys),
        Err(Unread::Missing) => Err("missing"),
        Err(Unread::Unreadable(_)) => Err("unreadable"),
        Err(Unread::Unparseable(_)) => Err("unparseable"),
    }
}

/// Replaces the state file at `path` with `keys`, owner-only, by a rename. The caller holds the
/// lock.
pub(crate) fn write_keys(path: &Path, keys: Map<String, Value>) -> Result<(), String> {
    let bytes =
        serde_json::to_vec_pretty(&Value::Object(keys)).map_err(|error| error.to_string())?;
    crate::murmur_home::write_private_file(path, &bytes)
}

/// Opens `path` for locking, creating it owner-only when absent. Follows no symlink.
pub(crate) fn open_lock(path: &Path) -> std::io::Result<File> {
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

/// One attempt at the exclusive lock on `file`: `Ok(true)` when taken, `Ok(false)` when another
/// holder has it, `Err("lock_unavailable")` on any other failure.
pub(crate) fn try_lock(file: &File) -> Result<bool, &'static str> {
    match rustix::fs::flock(file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(true),
        Err(rustix::io::Errno::WOULDBLOCK | rustix::io::Errno::INTR) => Ok(false),
        Err(_) => Err("lock_unavailable"),
    }
}

/// Opens and exclusively locks `path`, polling every [`LOCK_POLL`] for up to [`LOCK_WAIT`] on this
/// thread. The lock is held until the file is dropped.
fn lock_blocking(path: &Path) -> Result<File, StateError> {
    let file = open_lock(path).map_err(|_| StateError::Lock("lock_unavailable"))?;
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        if try_lock(&file).map_err(StateError::Lock)? {
            return Ok(file);
        }
        if Instant::now() >= deadline {
            return Err(StateError::Lock("lock_timeout"));
        }
        std::thread::sleep(LOCK_POLL);
    }
}

/// A count of seconds written as a JSON integer, a float or a decimal string; never negative.
pub fn unix_seconds(value: &Value) -> Option<i64> {
    let seconds = match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|seconds| seconds as i64)),
        Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }?;
    Some(seconds.max(0))
}

/// Now, in Unix seconds.
pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}
