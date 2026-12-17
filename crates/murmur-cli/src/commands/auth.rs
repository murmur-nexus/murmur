//! `mur auth`: write an OAuth credential's `oauth.NAME` entry in `~/.murmur/config.yaml`, sign in
//! to it, see whether it is signed in, and sign out.
//!
//! `configure` writes a whole entry in one [`save_mur_config`] write, after the entry and the
//! section it lands in have passed the loader's checks, so no reader of the config sees an entry
//! that is half written.
//!
//! A sign in ends in `~/.murmur/oauth/NAME.json`, written through
//! [`capsule_runtime::oauth_state`] under the lock the runtime's refresh takes, so a running `mur`
//! picks it up on its next keyed request. `login` runs the authorization code grant with PKCE
//! (S256) on a loopback port of `127.0.0.1`; `import` stores a refresh token read from stdin.
//!
//! `login --artifact <scope>/<name>` first adopts the sign-in an installed artifact's packed
//! `auth:` block declares on an `oauth2` method with `supplied_by: gateway`: it writes `oauth.NAME`
//! from it when the config has no such entry, and never changes an entry that exists. The runtime
//! still reads the credential from the config alone.
//!
//! No token, authorization code, PKCE verifier or `state` is printed, put in an error or written
//! anywhere but the state file. The one exception is the authorize URL `login` prints, which
//! carries `state` because the browser must: it is single use and dies with the listener. The
//! verifier, the code, both tokens and the client secret are registered with
//! [`capsule_runtime::secret_mask`] as soon as they exist.

use std::{
    collections::BTreeMap,
    io::{Read as _, Write as _},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use capsule_runtime::{
    oauth_config::{self, is_valid_oauth_name, OAuthCredential},
    oauth_state::{self, AccessToken, SignIn, SignInState},
};
use clap::Subcommand;
use murmur_artifact::{
    compare_versions, load_manifest_yaml_from_artifact_bytes, parse_auth, AuthMethod,
    LocalRegistry, OAuthSignIn, Registry as _, RegistryError,
};
use ring::rand::SecureRandom as _;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use url::Url;

use crate::{
    config::{
        is_valid_credential_name, load_mur_config_if_exists, mur_config_path, oauth_credentials,
        save_mur_config, MurConfig,
    },
    error::{
        oauth_refusal_to_cli, CliError, E_AUTH_001, E_AUTH_002, E_AUTH_003, E_AUTH_004, E_AUTH_005,
        E_AUTH_006, E_AUTH_007, E_AUTH_008, E_IO_003,
    },
    stores::FallbackRegistry,
};

use super::{config_cmd::oauth_section, search::terminal_text};

/// The longest refresh token `import` takes, after one trailing line end is removed.
const MAX_IMPORT: u64 = 16 * 1024;

/// The most `configure --stdin` reads.
const MAX_CONFIGURE_STDIN: u64 = 64 * 1024;

/// The keys of an `oauth.NAME` entry, in the order `configure` writes them.
const ENTRY_KEYS: [&str; 6] = [
    "token_url",
    "client_id",
    "client_secret",
    "scopes",
    "authorize_url",
    "authorize_params",
];

/// The path of the redirect URI on the loopback listener.
const CALLBACK_PATH: &str = "/callback";

/// A callback connection that has not sent a whole request head within this long is dropped.
const HEAD_DEADLINE: Duration = Duration::from_secs(10);

/// A callback request head longer than this is dropped.
const MAX_HEAD: usize = 8 * 1024;

/// How often the listener is polled for a connection while no request has decided the login.
const ACCEPT_POLL: Duration = Duration::from_millis(50);

/// The token request's deadlines: to connect, and for the whole request.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const TOKEN_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The most of the token endpoint's answer that is read.
const MAX_TOKEN_RESPONSE: u64 = 64 * 1024;

#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    /// Write a whole oauth.NAME entry into ~/.murmur/config.yaml in one write, from the flags or
    /// from one JSON object on stdin. Never prints a value
    Configure {
        /// Credential name: the NAME of the oauth.NAME entry to write
        name: String,
        /// Token endpoint: https, or http to localhost, 127.0.0.0/8 or ::1. Required
        #[arg(long, value_name = "URL")]
        token_url: Option<String>,
        /// The client id the provider gave when you registered an app with it. Required
        #[arg(long, value_name = "ID")]
        client_id: Option<String>,
        /// The credential that holds the client secret, as NAME or ${NAME}: written as
        /// client_secret: ${NAME}; the secret stays under credentials.NAME or in the environment
        #[arg(long, value_name = "CREDENTIAL")]
        client_secret_ref: Option<String>,
        /// A scope to request; repeat for each
        #[arg(long = "scope", value_name = "SCOPE")]
        scopes: Vec<String>,
        /// The provider's sign-in page, for mur auth login
        #[arg(long, value_name = "URL")]
        authorize_url: Option<String>,
        /// An extra query parameter of the authorize request; repeat for each
        #[arg(long = "authorize-param", value_name = "KEY=VALUE")]
        authorize_params: Vec<String>,
        /// Read the entry from stdin: one JSON object with the keys token_url, client_id and
        /// optionally client_secret ("${NAME}"), scopes, authorize_url and authorize_params
        #[arg(long, conflicts_with_all = [
            "token_url", "client_id", "client_secret_ref", "scopes", "authorize_url",
            "authorize_params",
        ])]
        stdin: bool,
        /// Replace an existing oauth.NAME entry whole; fields not given are removed
        #[arg(long)]
        force: bool,
        /// Print one JSON object: {"name", "replaced", "config"}
        #[arg(long)]
        json: bool,
    },
    /// Store a refresh token for an oauth: credential, read from stdin (echo off on a terminal).
    /// The runtime mints an access token from it on first use
    Import {
        /// Credential name: an oauth.NAME entry in ~/.murmur/config.yaml
        name: String,
    },
    /// Sign in in a browser: authorization code with PKCE on a loopback port of 127.0.0.1. Stores
    /// the refresh and access tokens and prints only that sign in worked and the scopes granted
    Login {
        /// Credential name: an oauth.NAME entry in ~/.murmur/config.yaml with an authorize_url
        name: String,
        /// Print the sign-in URL without opening a browser
        #[arg(long)]
        no_browser: bool,
        /// Port on 127.0.0.1 the redirect comes back to (default: any free port)
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Seconds to wait for the redirect
        #[arg(long, value_name = "SECONDS", default_value_t = 300,
              value_parser = clap::value_parser!(u64).range(1..))]
        timeout: u64,
        /// Installed artifact whose auth: block declares this credential with supplied_by:
        /// gateway. With no oauth.NAME entry, writes one from that declaration and --client-id;
        /// an existing entry is used as it is. Looked up in the project store, then the global
        /// store; without @VERSION, the highest version installed
        #[arg(long, value_name = "SCOPE/NAME[@VERSION]")]
        artifact: Option<String>,
        /// The client id the provider gave when you registered an app with it. Needed with
        /// --artifact when there is no oauth.NAME entry yet
        #[arg(long, value_name = "ID", requires = "artifact")]
        client_id: Option<String>,
    },
    /// Show whether each oauth: credential is signed in, its scopes and whether its access token
    /// is fresh. Never prints a token
    Status {
        /// Credential name (default: every oauth: entry)
        name: Option<String>,
        /// Print one JSON object, {"credentials": [...]}: per credential its name, state, reason,
        /// access, fresh, expires_at, refreshed_at and scopes
        #[arg(long)]
        json: bool,
    },
    /// Delete ~/.murmur/oauth/NAME.json. Leaves the config as it is and does not revoke the grant
    /// at the provider
    Logout {
        /// Credential name
        name: String,
    },
}

pub fn run_auth(command: &AuthCommand) -> Result<(), CliError> {
    match command {
        AuthCommand::Configure {
            name,
            token_url,
            client_id,
            client_secret_ref,
            scopes,
            authorize_url,
            authorize_params,
            stdin,
            force,
            json,
        } => {
            let name = checked_name(name)?;
            let entry = if *stdin {
                stdin_entry(name)?
            } else {
                flag_entry(
                    name,
                    EntryFlags {
                        token_url: token_url.as_deref(),
                        client_id: client_id.as_deref(),
                        client_secret_ref: client_secret_ref.as_deref(),
                        scopes,
                        authorize_url: authorize_url.as_deref(),
                        authorize_params,
                    },
                )?
            };
            run_configure(name, entry, *force, *json)
        }
        AuthCommand::Import { name } => run_import(name),
        AuthCommand::Login {
            name,
            no_browser,
            port,
            timeout,
            artifact,
            client_id,
        } => {
            let name = checked_name(name)?;
            if let Some(artifact) = artifact {
                adopt_declaration(name, artifact, client_id.as_deref())?;
            }
            run_login(name, *no_browser, *port, *timeout)
        }
        AuthCommand::Status { name, json } => run_status(name.as_deref(), *json),
        AuthCommand::Logout { name } => run_logout(name),
    }
}

fn link(code: &str) -> String {
    murmur_artifact::diagnostic_link(code)
}

/// `name` when it is a credential name; `E-AUTH-001` otherwise, before any path is built from it.
/// The name is not echoed: a token pasted in its place must not reach the terminal.
fn checked_name(name: &str) -> Result<&str, CliError> {
    if is_valid_oauth_name(name) {
        return Ok(name);
    }
    Err(CliError::with_hint(
        E_AUTH_001,
        "the name given is not a credential name",
        format!(
            "give the NAME of an oauth.NAME entry in ~/.murmur/config.yaml: an upper-case letter, \
             then upper-case letters, digits and _ — see {}",
            link("E-AUTH-001")
        ),
    ))
}

/// The global config and its `oauth:` entries, refused with `E-CFG-007` as `mur run` refuses a
/// malformed section.
fn load_oauth() -> Result<(MurConfig, BTreeMap<String, OAuthCredential>), CliError> {
    let config = load_mur_config_if_exists()?.unwrap_or_default();
    let entries = oauth_credentials(&config)?;
    Ok((config, entries))
}

/// `oauth.<name>`, or `E-AUTH-001` naming the `mur config set -g` lines that add it.
fn configured<'a>(
    entries: &'a BTreeMap<String, OAuthCredential>,
    name: &str,
) -> Result<&'a OAuthCredential, CliError> {
    entries.get(name).ok_or_else(|| {
        CliError::with_hint(
            E_AUTH_001,
            format!("~/.murmur/config.yaml has no oauth.{name} entry"),
            format!(
                "add one with `mur config set -g oauth.{name}.token_url <url>` and `mur config set \
                 -g oauth.{name}.client_id <id>` — see {}",
                link("E-AUTH-001")
            ),
        )
    })
}

/// `~/.murmur`, beside the global config.
fn murmur_home() -> Result<PathBuf, CliError> {
    let mut path = mur_config_path()?;
    path.pop();
    Ok(path)
}

fn state_failure(name: &str, error: &oauth_state::StateError) -> CliError {
    CliError::new(
        E_IO_003,
        format!("~/.murmur/oauth/{name}.json could not be changed: {error}"),
    )
}

// ── configure ────────────────────────────────────────────────────────────────

/// The field flags of `configure`, as given.
struct EntryFlags<'a> {
    token_url: Option<&'a str>,
    client_id: Option<&'a str>,
    client_secret_ref: Option<&'a str>,
    scopes: &'a [String],
    authorize_url: Option<&'a str>,
    authorize_params: &'a [String],
}

/// `E-AUTH-007`: `what` is why the input is not one whole `oauth.name` entry. `what` never holds
/// a value the caller gave.
fn not_an_entry(name: &str, what: &str) -> CliError {
    CliError::with_hint(
        E_AUTH_007,
        format!("{what}; nothing was written"),
        format!(
            "give `mur auth configure {name}` at least --token-url and --client-id, and the client \
             secret only as the name of a credential (--client-secret-ref NAME) that holds it \
             under credentials.NAME or in the environment; or pipe one JSON object with those \
             keys into --stdin — see {}",
            link("E-AUTH-007")
        ),
    )
}

/// The entry the field flags describe, keys in [`ENTRY_KEYS`] order, absent ones left out.
/// `--client-secret-ref` is registered with the mask before anything looks at it; a credential
/// name becomes `${NAME}` and anything else is kept as given for [`run_configure`]'s check to
/// refuse. `--authorize-param` splits at its first `=`; one without `=`, or a key given twice, is
/// `E-AUTH-007`.
fn flag_entry(name: &str, flags: EntryFlags<'_>) -> Result<serde_norway::Mapping, CliError> {
    use serde_norway::Value as Yaml;
    let text = |value: &str| Yaml::String(value.to_string());
    let mut entry = serde_norway::Mapping::new();
    if let Some(token_url) = flags.token_url {
        entry.insert(text("token_url"), text(token_url));
    }
    if let Some(client_id) = flags.client_id {
        entry.insert(text("client_id"), text(client_id));
    }
    if let Some(reference) = flags.client_secret_ref {
        capsule_runtime::secret_mask::register(reference);
        let value = if is_valid_credential_name(reference) {
            format!("${{{reference}}}")
        } else {
            reference.to_string()
        };
        entry.insert(text("client_secret"), Yaml::String(value));
    }
    if !flags.scopes.is_empty() {
        entry.insert(
            text("scopes"),
            Yaml::Sequence(flags.scopes.iter().map(|scope| text(scope)).collect()),
        );
    }
    if let Some(authorize_url) = flags.authorize_url {
        entry.insert(text("authorize_url"), text(authorize_url));
    }
    if !flags.authorize_params.is_empty() {
        let mut params = serde_norway::Mapping::new();
        for param in flags.authorize_params {
            let Some((key, value)) = param.split_once('=') else {
                return Err(not_an_entry(
                    name,
                    &format!(
                        "oauth.{name}.authorize_params: an --authorize-param is not KEY=VALUE"
                    ),
                ));
            };
            if params.insert(text(key), text(value)).is_some() {
                return Err(not_an_entry(
                    name,
                    &format!(
                        "oauth.{name}.authorize_params.{}: --authorize-param gives this key more \
                         than once",
                        key.escape_debug()
                    ),
                ));
            }
        }
        entry.insert(text("authorize_params"), Yaml::Mapping(params));
    }
    Ok(entry)
}

/// The entry in one JSON object read from stdin, at most [`MAX_CONFIGURE_STDIN`]: its keys in
/// [`ENTRY_KEYS`] order, then any other key for [`run_configure`]'s check to refuse. A string
/// `client_secret` is registered with the mask before anything looks at it. `E-AUTH-007` for
/// input that is too long, not JSON (naming only the line and column) or not an object.
fn stdin_entry(name: &str) -> Result<serde_norway::Mapping, CliError> {
    let mut raw = Vec::new();
    std::io::stdin()
        .lock()
        .take(MAX_CONFIGURE_STDIN + 1)
        .read_to_end(&mut raw)
        .map_err(|error| {
            CliError::new(
                E_IO_003,
                format!("mur auth configure could not read standard input: {error}"),
            )
        })?;
    if raw.len() as u64 > MAX_CONFIGURE_STDIN {
        return Err(not_an_entry(name, "standard input holds more than 64 KiB"));
    }
    let json = serde_json::from_slice::<Value>(&raw).map_err(|error| {
        not_an_entry(
            name,
            &format!(
                "standard input is not JSON (line {}, column {})",
                error.line(),
                error.column()
            ),
        )
    })?;
    let Value::Object(mut object) = json else {
        return Err(not_an_entry(name, "standard input is not one JSON object"));
    };
    if let Some(Value::String(secret)) = object.get("client_secret") {
        capsule_runtime::secret_mask::register(secret);
    }
    let mut entry = serde_norway::Mapping::new();
    let mut ordered: Vec<(String, Value)> = ENTRY_KEYS
        .iter()
        .filter_map(|key| object.remove_entry(*key))
        .collect();
    ordered.extend(object);
    for (key, value) in ordered {
        let value = serde_norway::to_value(&value).map_err(|_| {
            not_an_entry(
                name,
                &format!(
                    "oauth.{name}.{}: standard input holds a value YAML cannot hold",
                    key.escape_debug()
                ),
            )
        })?;
        entry.insert(serde_norway::Value::String(key), value);
    }
    Ok(entry)
}

/// Writes `entry` as `oauth.name` in `~/.murmur/config.yaml`, in exactly one [`save_mur_config`]
/// call made after every check:
///
/// 1. the entry alone passes the loader's rule (`E-AUTH-007` naming the field, never the value);
/// 2. the file reads (`E-IO-003`) and its `oauth:` is a map, null or absent (`E-CFG-007`);
/// 3. there is no `oauth.name` yet, or `force` (`E-AUTH-008`); `force` replaces the whole entry,
///    malformed or not, in its place;
/// 4. the section with the entry in place passes the loader's check, so every reader loads the
///    file written (`E-CFG-007` naming another malformed entry).
///
/// On any refusal the file is left as it was. The output names the entry and the file, never a
/// value.
fn run_configure(
    name: &str,
    entry: serde_norway::Mapping,
    force: bool,
    json: bool,
) -> Result<(), CliError> {
    use serde_norway::Value as Yaml;
    let key = Yaml::String(name.to_string());
    let alone = serde_norway::Mapping::from_iter([(key.clone(), Yaml::Mapping(entry.clone()))]);
    oauth_config::parse_oauth_section(Some(&Yaml::Mapping(alone)))
        .map_err(|refusal| not_an_entry(name, &refusal.to_string()))?;
    // A null field reads as absent; it is left out of the file.
    let entry = Yaml::Mapping(
        entry
            .into_iter()
            .filter(|(_, value)| !value.is_null())
            .collect(),
    );

    let mut config = load_mur_config_if_exists()?.unwrap_or_default();
    let path = mur_config_path()?;
    let Some(section) = oauth_section(&mut config) else {
        return Err(oauth_refusal_to_cli(
            &path,
            &oauth_config::OAuthRefusal {
                name: None,
                field: None,
                reason: "is not a map, so mur auth configure cannot write an entry into it"
                    .to_string(),
            },
        ));
    };
    let replaced = section.contains_key(&key);
    if replaced && !force {
        return Err(CliError::with_hint(
            E_AUTH_008,
            format!("~/.murmur/config.yaml already has an oauth.{name} entry; nothing was written"),
            format!(
                "add --force to replace the whole entry with the one given, or change one field \
                 with `mur config set -g oauth.{name}.<field> <value>` — see {}",
                link("E-AUTH-008")
            ),
        ));
    }
    section.insert(key, entry);
    oauth_credentials(&config)?;
    save_mur_config(&config)?;

    if json {
        let report = ConfigureReport {
            name,
            replaced,
            config: &path.to_string_lossy(),
        };
        let text =
            serde_json::to_string_pretty(&report).expect("a configure report always serializes");
        capsule_runtime::report_println!("{text}");
    } else if replaced {
        capsule_runtime::report_println!("Replaced oauth.{name} in ~/.murmur/config.yaml");
    } else {
        capsule_runtime::report_println!("Wrote oauth.{name} to ~/.murmur/config.yaml");
    }
    Ok(())
}

/// The `mur auth configure --json` object.
#[derive(Serialize)]
struct ConfigureReport<'a> {
    name: &'a str,
    replaced: bool,
    /// The absolute path of the global config written.
    config: &'a str,
}

// ── import ───────────────────────────────────────────────────────────────────

fn run_import(name: &str) -> Result<(), CliError> {
    let name = checked_name(name)?;
    let (_, entries) = load_oauth()?;
    configured(&entries, name)?;
    let raw = super::control::read_secret(&format!("refresh token for {name}"), MAX_IMPORT + 3)?;
    let refresh_token = import_token(raw)?;
    oauth_state::store(
        &murmur_home()?,
        name,
        &SignIn {
            refresh_token,
            access_token: None,
            expires_at: None,
            scopes: None,
        },
    )
    .map_err(|error| state_failure(name, &error))?;
    capsule_runtime::report_println!(
        "Stored a refresh token for {name} in ~/.murmur/oauth/{name}.json; mur mints an access \
         token from it on first use"
    );
    Ok(())
}

/// The refresh token in `raw`, stdin with one line end removed: one non-empty run of UTF-8 with
/// no whitespace or control character, at most [`MAX_IMPORT`] bytes. Registered with the mask
/// before it is checked. `E-AUTH-005` otherwise, never quoting the input.
fn import_token(raw: Vec<u8>) -> Result<String, CliError> {
    let refuse = |what: &str| {
        CliError::with_hint(
            E_AUTH_005,
            format!("mur auth import read {what}, not one refresh token; nothing was stored"),
            format!(
                "pipe exactly one refresh token, with at most one line end after it, as in \
                 `printf '%s\\n' \"$TOKEN\" | mur auth import NAME` — see {}",
                link("E-AUTH-005")
            ),
        )
    };
    if raw.len() as u64 > MAX_IMPORT {
        return Err(refuse("more than 16 KiB"));
    }
    let token = String::from_utf8(raw).map_err(|_| refuse("bytes that are not UTF-8"))?;
    capsule_runtime::secret_mask::register(&token);
    if token.is_empty() {
        return Err(refuse("nothing"));
    }
    if token.chars().any(char::is_control) {
        return Err(refuse("a control character"));
    }
    if token.chars().any(char::is_whitespace) {
        return Err(refuse("whitespace"));
    }
    Ok(token)
}

// ── login --artifact ─────────────────────────────────────────────────────────

/// What `--artifact` found: the artifact's full name, the index of the method in its `auth:`
/// block, the method's sign-in fields and its scopes.
struct Declaration {
    artifact: String,
    index: usize,
    sign_in: OAuthSignIn,
    scopes: Vec<String>,
}

/// `E-AUTH-006`: `artifact` cannot supply a declaration for `name`, because of `lacks`. `lacks` may
/// quote text out of the artifact's manifest, so it goes through [`terminal_text`] whole.
fn no_declaration(name: &str, artifact: &str, lacks: &str) -> CliError {
    CliError::with_hint(
        E_AUTH_006,
        format!(
            "{} cannot supply oauth.{name}: {}; nothing was written",
            terminal_text(artifact),
            terminal_text(lacks)
        ),
        format!(
            "--artifact needs an installed artifact whose auth: block has an oauth2 method with \
             credential: {name} and supplied_by: gateway; or write the entry yourself with `mur \
             config set -g oauth.{name}.<field> <value>` and run `mur auth login {name}` — see {}",
            link("E-AUTH-006")
        ),
    )
}

/// The installed artifact `artifact` (`<scope>/<name>[@<version>]`) resolves to, from the
/// current directory's project store, then the global store, as `mur run` resolves one: at the
/// given version or, without one, the highest version either store holds by semver. Then its
/// packed `auth:` block's first `oauth2` method with `credential: name` and `supplied_by:
/// gateway`. `E-AUTH-006` when there is none; `E-REG-007` when `artifact` is not a full name.
fn find_declaration(name: &str, artifact: &str) -> Result<Declaration, CliError> {
    let (full_name, version) = match artifact.split_once('@') {
        Some((full_name, version)) => (full_name, Some(version)),
        None => (artifact, None),
    };
    let artifact_name = crate::error::artifact_name_arg(full_name)?;
    let shown = artifact_name.to_string();
    let missing = |lacks: &str| no_declaration(name, &shown, lacks);
    let project_dir = std::env::current_dir().map_err(CliError::from)?;
    let registry = FallbackRegistry {
        primary: LocalRegistry::new(project_dir.join(".murmur").join("artifacts")),
        secondary: LocalRegistry::from_default_home().map_err(CliError::from)?,
    };
    let version = match version {
        Some(version) => version.to_string(),
        None => registry
            .list_stored()
            .map_err(|error| missing(&format!("the artifact stores could not be read: {error}")))?
            .into_iter()
            .filter(|meta| meta.name == artifact_name)
            .map(|meta| meta.version)
            .max_by(|left, right| compare_versions(left, right))
            .ok_or_else(|| missing("it is not installed in the project or the global store"))?,
    };
    let resolved = registry
        .resolve(&artifact_name, &version)
        .map_err(|error| match error {
            RegistryError::NotFound { .. } => missing(&format!(
                "version {version} is not installed in the project or the global store"
            )),
            other => missing(&format!("it could not be read from the store: {other}")),
        })?;
    let shown = format!("{artifact_name}@{}", resolved.meta.version);
    let missing = |lacks: &str| no_declaration(name, &shown, lacks);
    let manifest_yaml = load_manifest_yaml_from_artifact_bytes(&resolved.bytes)
        .map_err(|_| missing("its packed murmur.yaml cannot be read"))?;
    let auth = parse_auth(&manifest_yaml)
        .map_err(|error| missing(&format!("its auth: block is malformed: {error}")))?
        .ok_or_else(|| missing("its murmur.yaml has no auth: block"))?;
    auth.methods
        .iter()
        .enumerate()
        .find_map(|(index, method)| match method {
            AuthMethod::OAuth2 {
                credential,
                scopes,
                sign_in: Some(sign_in),
                ..
            } if credential == name => Some(Declaration {
                artifact: artifact_name.to_string(),
                index,
                sign_in: sign_in.clone(),
                scopes: scopes.clone().unwrap_or_default(),
            }),
            _ => None,
        })
        .ok_or_else(|| {
            missing(&format!(
                "its auth: block has no oauth2 method with credential: {name} and supplied_by: \
                 gateway"
            ))
        })
}

/// `--artifact`: adopts the artifact's declaration for `name` before the sign in. An existing
/// `oauth.name` is used as it is and never changed; `client_id`, when given, must equal its
/// `client_id` (`E-AUTH-001`). Without an entry, writes one from the declaration and `client_id`
/// (`E-AUTH-001` when it is absent or refused), checked by the loader's own rule first
/// (`E-AUTH-006` naming the declared field it refuses), in one [`save_mur_config`] write, which
/// keeps every setting [`MurConfig`] models and drops comments.
fn adopt_declaration(name: &str, artifact: &str, client_id: Option<&str>) -> Result<(), CliError> {
    let (mut config, entries) = load_oauth()?;
    let declaration = find_declaration(name, artifact)?;
    let artifact = terminal_text(&declaration.artifact);
    if let Some(entry) = entries.get(name) {
        if client_id.is_some_and(|client_id| client_id != entry.client_id) {
            return Err(CliError::with_hint(
                E_AUTH_001,
                format!(
                    "--client-id differs from oauth.{name}.client_id in ~/.murmur/config.yaml, \
                     which --artifact never changes; nothing was written"
                ),
                format!(
                    "leave --client-id out to sign in with the entry as it is, or change it with \
                     `mur config set -g oauth.{name}.client_id <client id>` — see {}",
                    link("E-AUTH-001")
                ),
            ));
        }
        capsule_runtime::report_eprintln!(
            "Using the existing oauth.{name} entry in ~/.murmur/config.yaml; {artifact}'s \
             declaration was not written"
        );
        return Ok(());
    }
    let Some(client_id) = client_id else {
        return Err(CliError::with_hint(
            E_AUTH_001,
            format!(
                "~/.murmur/config.yaml has no oauth.{name} entry, and the client id it needs is \
                 missing; it comes from registering an app with the provider"
            ),
            format!(
                "register an app with the provider, then run `mur auth login {name} --artifact \
                 {artifact} --client-id <client id>` — see {}",
                link("E-AUTH-001")
            ),
        ));
    };
    let client_id = oauth_config::client_id_field(client_id).map_err(|reason| {
        CliError::with_hint(
            E_AUTH_001,
            format!("--client-id {reason}; nothing was written"),
            format!(
                "give the client id the provider gave when you registered the app — see {}",
                link("E-AUTH-001")
            ),
        )
    })?;

    let fields = declared_entry(&declaration, &client_id);
    let entry = serde_norway::Mapping::from_iter(fields.iter().map(|(key, value)| {
        (
            serde_norway::Value::String((*key).to_string()),
            value.clone(),
        )
    }));
    let Some(section) = oauth_section(&mut config) else {
        unreachable!("oauth_credentials accepted the section, so it is a map, null or absent");
    };
    section.insert(
        serde_norway::Value::String(name.to_string()),
        serde_norway::Value::Mapping(entry),
    );
    oauth_config::oauth_credential(config.oauth.as_ref(), name).map_err(|refusal| {
        let field = refusal.field.as_deref().unwrap_or_default();
        no_declaration(
            name,
            &declaration.artifact,
            &format!(
                "it declares auth.methods[{}].{field}, which an oauth: entry does not accept: {}",
                declaration.index, refusal.reason
            ),
        )
    })?;
    save_mur_config(&config)?;

    capsule_runtime::report_eprintln!(
        "Wrote oauth.{name} to ~/.murmur/config.yaml from {artifact}'s auth: block:"
    );
    for (key, value) in &fields {
        match value {
            serde_norway::Value::Mapping(params) => {
                for (param, value) in params {
                    capsule_runtime::report_eprintln!(
                        "  oauth.{name}.{key}.{}: {}",
                        terminal_text(param.as_str().unwrap_or_default()),
                        terminal_text(value.as_str().unwrap_or_default())
                    );
                }
            }
            serde_norway::Value::Sequence(items) => {
                let items: Vec<&str> = items.iter().filter_map(|item| item.as_str()).collect();
                capsule_runtime::report_eprintln!(
                    "  oauth.{name}.{key}: {}",
                    terminal_text(&items.join(","))
                );
            }
            other => capsule_runtime::report_eprintln!(
                "  oauth.{name}.{key}: {}",
                terminal_text(other.as_str().unwrap_or_default())
            ),
        }
    }
    Ok(())
}

/// The `oauth.NAME` entry `--artifact` writes, keys in the order written: `token_url`,
/// `authorize_url`, `authorize_params` (omitted when empty), `scopes` (omitted when none),
/// `client_id`. No `client_secret`: a provider that wants one gets it from the operator.
fn declared_entry(
    declaration: &Declaration,
    client_id: &str,
) -> Vec<(&'static str, serde_norway::Value)> {
    use serde_norway::Value as Yaml;
    let sign_in = &declaration.sign_in;
    let mut fields = vec![
        ("token_url", Yaml::String(sign_in.token_url.clone())),
        ("authorize_url", Yaml::String(sign_in.authorize_url.clone())),
    ];
    if !sign_in.authorize_params.is_empty() {
        fields.push((
            "authorize_params",
            Yaml::Mapping(
                sign_in
                    .authorize_params
                    .iter()
                    .map(|(key, value)| (Yaml::String(key.clone()), Yaml::String(value.clone())))
                    .collect(),
            ),
        ));
    }
    if !declaration.scopes.is_empty() {
        fields.push((
            "scopes",
            Yaml::Sequence(
                declaration
                    .scopes
                    .iter()
                    .cloned()
                    .map(Yaml::String)
                    .collect(),
            ),
        ));
    }
    fields.push(("client_id", Yaml::String(client_id.to_string())));
    fields
}

// ── login ────────────────────────────────────────────────────────────────────

/// One login's `state` and PKCE pair. `state` is not registered with the mask: the authorize URL
/// printed for the browser carries it.
struct Pkce {
    state: String,
    verifier: String,
    challenge: String,
}

impl Pkce {
    /// 32 random bytes each for `state` and the verifier, base64url without padding; the
    /// challenge is base64url(SHA-256(verifier)).
    fn new() -> Result<Self, CliError> {
        let random = ring::rand::SystemRandom::new();
        let draw = || {
            let mut bytes = [0u8; 32];
            random.fill(&mut bytes).map_err(|_| {
                CliError::new(
                    E_IO_003,
                    "mur auth login could not draw random bytes from the system",
                )
            })?;
            Ok::<_, CliError>(URL_SAFE_NO_PAD.encode(bytes))
        };
        let state = draw()?;
        let verifier = draw()?;
        capsule_runtime::secret_mask::register(&verifier);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        Ok(Self {
            state,
            verifier,
            challenge,
        })
    }
}

/// The tokens a sign in obtained.
struct Granted {
    access_token: String,
    refresh_token: String,
    expires_at: Option<i64>,
    /// The `scope` the provider answered with; `None` when it gave none.
    scopes: Option<Vec<String>>,
}

fn run_login(name: &str, no_browser: bool, port: u16, timeout: u64) -> Result<(), CliError> {
    let (_, entries) = load_oauth()?;
    let entry = configured(&entries, name)?;
    let Some(authorize_url) = &entry.authorize_url else {
        return Err(CliError::with_hint(
            E_AUTH_001,
            format!(
                "oauth.{name} has no authorize_url, the page mur auth login sends the browser to"
            ),
            format!(
                "set it with `mur config set -g oauth.{name}.authorize_url <url>`, or sign in \
                 another way and pipe the refresh token into `mur auth import {name}` — see {}",
                link("E-AUTH-001")
            ),
        ));
    };
    let client_secret = match &entry.client_secret {
        None => None,
        Some(reference) => Some(
            oauth_state::client_secret(Some(&mur_config_path()?), reference).ok_or_else(|| {
                CliError::with_hint(
                    E_AUTH_001,
                    format!(
                        "oauth.{name}.client_secret names {reference}, which is set neither as \
                         credentials.{reference} in ~/.murmur/config.yaml nor in the environment"
                    ),
                    format!(
                        "set it with `mur config set -g credentials.{reference} <secret>`, or \
                         export {reference} — see {}",
                        link("E-AUTH-001")
                    ),
                )
            })?,
        ),
    };

    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|error| {
        CliError::with_hint(
            E_IO_003,
            format!("mur auth login could not listen on 127.0.0.1:{port}: {error}"),
            "give another --port, or leave it out to take any free port",
        )
    })?;
    let port = listener
        .local_addr()
        .map_err(|error| CliError::new(E_IO_003, format!("the listener has no address: {error}")))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
    let pkce = Pkce::new()?;
    let url = authorize_request(entry, authorize_url, &redirect_uri, &pkce);

    capsule_runtime::report_eprintln!(
        "To sign in to {name}, open this URL in a browser that reaches 127.0.0.1:{port} (from \
         another machine, over `ssh -L {port}:127.0.0.1:{port}`); waiting {timeout} s:"
    );
    capsule_runtime::report_eprintln!("{url}");
    if !no_browser && can_open_browser() {
        open_browser(url.as_str());
    }

    let deadline = Instant::now() + Duration::from_secs(timeout);
    let (mut connection, head) = wait_for_callback(listener, deadline, name, timeout)?;
    let outcome = callback_code(&head, &pkce.state, name)
        .and_then(|code| {
            exchange(
                entry,
                &code,
                &redirect_uri,
                &pkce.verifier,
                client_secret.as_deref(),
            )
        })
        .and_then(|granted| {
            let scopes = granted
                .scopes
                .clone()
                .unwrap_or_else(|| entry.scopes.clone());
            oauth_state::store(
                &murmur_home()?,
                name,
                &SignIn {
                    refresh_token: granted.refresh_token.clone(),
                    access_token: Some(granted.access_token.clone()),
                    expires_at: granted.expires_at,
                    scopes: Some(scopes),
                },
            )
            .map_err(|error| state_failure(name, &error))?;
            Ok(granted)
        });
    answer_callback(&mut connection, name, outcome.as_ref().err());
    let granted = outcome?;

    let scopes = match &granted.scopes {
        Some(scopes) if scopes.is_empty() => "none".to_string(),
        Some(scopes) => scopes.join(" "),
        None if entry.scopes.is_empty() => "none requested".to_string(),
        None => format!("{} (as requested)", entry.scopes.join(" ")),
    };
    capsule_runtime::report_println!("Signed in to {name}. Scopes granted: {scopes}");
    Ok(())
}

/// `authorize_url` with the authorization request's parameters, then every `authorize_params`
/// pair.
fn authorize_request(
    entry: &OAuthCredential,
    authorize_url: &Url,
    redirect_uri: &str,
    pkce: &Pkce,
) -> Url {
    let mut url = authorize_url.clone();
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", &entry.client_id)
            .append_pair("redirect_uri", redirect_uri);
        if !entry.scopes.is_empty() {
            query.append_pair("scope", &entry.scopes.join(" "));
        }
        query
            .append_pair("state", &pkce.state)
            .append_pair("code_challenge", &pkce.challenge)
            .append_pair("code_challenge_method", "S256");
        for (key, value) in &entry.authorize_params {
            query.append_pair(key, value);
        }
    }
    url
}

/// Whether this host can open a browser: macOS, or Linux with a display.
fn can_open_browser() -> bool {
    cfg!(target_os = "macos")
        || ["DISPLAY", "WAYLAND_DISPLAY"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

/// Starts `open` (macOS) or `xdg-open` with `target`, a URL or a file path, as its one argument,
/// no shell, stdio closed. A failure is ignored: every caller prints where the target is. The
/// opener is reaped on a thread of its own and never waited for.
pub(crate) fn open_browser(target: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if let Ok(mut child) = Command::new(opener)
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || child.wait());
    }
}

/// Accepts connections until `deadline`, reading each one's request head on a thread of its own,
/// and returns the first connection that sent a whole head, with the head. The listener is
/// dropped as soon as one has, so a later connection is refused. A connection that sends no
/// whole head within [`HEAD_DEADLINE`], or more than [`MAX_HEAD`] of one, is dropped and does not
/// count.
fn wait_for_callback(
    listener: TcpListener,
    deadline: Instant,
    name: &str,
    timeout: u64,
) -> Result<(TcpStream, Vec<u8>), CliError> {
    let listen_failure = |error: std::io::Error| {
        CliError::new(
            E_IO_003,
            format!("mur auth login stopped listening for the redirect: {error}"),
        )
    };
    listener.set_nonblocking(true).map_err(listen_failure)?;
    let (sender, receiver) = mpsc::channel();
    loop {
        loop {
            match listener.accept() {
                Ok((connection, _)) => {
                    let sender = sender.clone();
                    std::thread::spawn(move || {
                        if let Some(head) = read_head(&connection) {
                            let _ = sender.send((connection, head));
                        }
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::Interrupted | std::io::ErrorKind::ConnectionAborted
                    ) => {}
                Err(error) => return Err(listen_failure(error)),
            }
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(CliError::with_hint(
                E_AUTH_003,
                format!("no sign-in redirect for {name} arrived within {timeout} s"),
                format!(
                    "run `mur auth login {name}` again and open the URL it prints before it \
                     times out, or give a longer --timeout — see {}",
                    link("E-AUTH-003")
                ),
            ));
        }
        if let Ok(decided) = receiver.recv_timeout(ACCEPT_POLL.min(left)) {
            drop(listener);
            return Ok(decided);
        }
    }
}

/// The request head `connection` sends, without its final blank line; `None` when it sends no
/// whole head within [`HEAD_DEADLINE`] or a longer one than [`MAX_HEAD`].
fn read_head(mut connection: &TcpStream) -> Option<Vec<u8>> {
    // An accepted socket inherits the listener's non-blocking mode on some systems.
    connection.set_nonblocking(false).ok()?;
    let deadline = Instant::now() + HEAD_DEADLINE;
    let mut head = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        if let Some(end) = head.windows(4).position(|window| window == b"\r\n\r\n") {
            if end + 4 > MAX_HEAD {
                return None;
            }
            head.truncate(end);
            return Some(head);
        }
        if head.len() >= MAX_HEAD {
            return None;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        connection.set_read_timeout(Some(left)).ok()?;
        match connection.read(&mut chunk) {
            Ok(0) => return None,
            Ok(read) => head.extend_from_slice(&chunk[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

/// Equal without an early exit, so the time taken does not tell how much of a guess matched.
fn same_bytes(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && std::hint::black_box(
            left.iter()
                .zip(right)
                .fold(0u8, |differ, (a, b)| differ | (a ^ b)),
        ) == 0
}

/// Whether `code` may be shown: an OAuth error code in `[A-Za-z0-9_.-]{1,64}`.
fn showable_error_code(code: &str) -> bool {
    (1..=64).contains(&code.len())
        && code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

/// The authorization code the callback `head` carries, once the request is `GET /callback` with
/// exactly one `state`, equal to `state`. `E-AUTH-002` for any other request; `E-AUTH-004` for an
/// `error` parameter, or no code or more than one. The code is registered with the mask.
fn callback_code(head: &[u8], state: &str, name: &str) -> Result<String, CliError> {
    let refuse = |what: &str| {
        CliError::with_hint(
            E_AUTH_002,
            format!("the sign-in redirect for {name} failed the check: {what}"),
            format!(
                "run `mur auth login {name}` again and finish the sign in in the browser it \
                 prints the URL for; a redirect is accepted only from that sign in — see {}",
                link("E-AUTH-002")
            ),
        )
    };
    let text = std::str::from_utf8(head).map_err(|_| refuse("its request is not text"))?;
    let request_line = text.split("\r\n").next().unwrap_or_default();
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(refuse("its request is not HTTP"));
    };
    if !version.starts_with("HTTP/1.") {
        return Err(refuse("its request is not HTTP/1"));
    }
    if method != "GET" {
        return Err(refuse("its method is not GET"));
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != CALLBACK_PATH {
        return Err(refuse("its path is not /callback"));
    }
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    let values = |key: &str| -> Vec<&str> {
        pairs
            .iter()
            .filter(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
            .collect()
    };
    let codes = values("code");
    for code in &codes {
        capsule_runtime::secret_mask::register(code);
    }
    match values("state").as_slice() {
        [sent] if same_bytes(sent.as_bytes(), state.as_bytes()) => {}
        [] => return Err(refuse("it carries no state")),
        [_] => return Err(refuse("its state is not the one this sign in sent")),
        _ => return Err(refuse("it carries more than one state")),
    }
    let provider = |what: String| {
        CliError::with_hint(
            E_AUTH_004,
            format!("the provider did not complete the sign in for {name}: {what}"),
            format!(
                "check oauth.{name} in ~/.murmur/config.yaml and the account you signed in with, \
                 then run `mur auth login {name}` again — see {}",
                link("E-AUTH-004")
            ),
        )
    };
    if let Some(error) = values("error").first() {
        return Err(provider(if showable_error_code(error) {
            format!("the redirect carries the error {error}")
        } else {
            "the redirect carries an error".to_string()
        }));
    }
    match codes.as_slice() {
        [code] if !code.is_empty() => Ok((*code).to_string()),
        [] | [_] => Err(provider(
            "the redirect carries no authorization code".to_string(),
        )),
        _ => Err(provider(
            "the redirect carries more than one authorization code".to_string(),
        )),
    }
}

/// Exchanges `code` at the entry's `token_url`: a form `POST`, no redirect followed, at most
/// [`MAX_TOKEN_RESPONSE`] read, within [`CONNECT_TIMEOUT`] and [`TOKEN_REQUEST_TIMEOUT`]. Both
/// tokens are registered with the mask when parsed. `E-AUTH-004` naming the endpoint's host and
/// the reason when the answer is not a grant with an access and a refresh token.
fn exchange(
    entry: &OAuthCredential,
    code: &str,
    redirect_uri: &str,
    verifier: &str,
    client_secret: Option<&str>,
) -> Result<Granted, CliError> {
    let name = &entry.name;
    let host = match (entry.token_url.host_str(), entry.token_url.port()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.to_string(),
        (None, _) => String::new(),
    };
    let refused = |reason: String, hint: String| {
        CliError::with_hint(
            E_AUTH_004,
            format!(
                "the token endpoint at {host} did not complete the sign in for {name}: {reason}"
            ),
            format!("{hint} — see {}", link("E-AUTH-004")),
        )
    };
    let check_entry = format!(
        "check oauth.{name}'s token_url, client_id and client_secret in ~/.murmur/config.yaml, \
         then run `mur auth login {name}` again"
    );

    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", entry.client_id.as_str()),
        ("code_verifier", verifier),
    ];
    if let Some(secret) = client_secret {
        form.push(("client_secret", secret));
    }
    let mut config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_global(Some(TOKEN_REQUEST_TIMEOUT));
    // An `http` token URL is loopback: a proxy named in the environment would receive the code
    // and the client secret in the clear.
    if entry.token_url.scheme() == "http" {
        config = config.proxy(None);
    }
    let agent: ureq::Agent = config.build().into();
    let response = agent
        .post(entry.token_url.as_str())
        .header("accept", "application/json")
        .send_form(form)
        .map_err(|error| {
            let reason = match &error {
                ureq::Error::Timeout(_) => "it could not be reached in time".to_string(),
                ureq::Error::Io(io) => format!("it could not be reached ({})", io.kind()),
                _ => "it could not be reached".to_string(),
            };
            refused(reason, check_entry.clone())
        })?;
    let status = response.status().as_u16();
    let body = response
        .into_body()
        .with_config()
        .limit(MAX_TOKEN_RESPONSE)
        .read_to_vec()
        .map_err(|error| {
            let reason = match error {
                ureq::Error::BodyExceedsLimit(_) => "its answer is over 64 KiB".to_string(),
                _ => "its answer could not be read".to_string(),
            };
            refused(reason, check_entry.clone())
        })?;
    let json = serde_json::from_slice::<Value>(&body).ok();
    let field = |key: &str| {
        json.as_ref()
            .and_then(|json| json.get(key))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let access_token = field("access_token");
    let refresh_token = field("refresh_token");
    for token in [access_token, refresh_token].into_iter().flatten() {
        capsule_runtime::secret_mask::register(token);
    }
    if !(200..300).contains(&status) {
        let reason = match field("error").filter(|code| showable_error_code(code)) {
            Some(code) => format!("it answered HTTP {status} with the error {code}"),
            None => format!("it answered HTTP {status}"),
        };
        return Err(refused(reason, check_entry));
    }
    let Some(access_token) = access_token else {
        return Err(refused(
            "its answer holds no access token".to_string(),
            check_entry,
        ));
    };
    let Some(refresh_token) = refresh_token else {
        return Err(refused(
            "its answer holds no refresh token, so mur could not renew the access token"
                .to_string(),
            format!(
                "many providers send a refresh token only when the authorize request asks for \
                 one: for Google, run `mur config set -g oauth.{name}.authorize_params.access_type \
                 offline` and `mur config set -g oauth.{name}.authorize_params.prompt consent`, \
                 then `mur auth login {name}` again"
            ),
        ));
    };
    let now = oauth_state::now_unix();
    let expires_at = json
        .as_ref()
        .and_then(|json| json.get("expires_in"))
        .and_then(oauth_state::unix_seconds)
        .map(|seconds| now.saturating_add(seconds));
    // Scopes are printed to the terminal: one holding a control character is dropped.
    let scopes = field("scope").map(|scope| {
        scope
            .split_whitespace()
            .filter_map(|item| oauth_config::scope_item(item).ok())
            .collect()
    });
    Ok(Granted {
        access_token: access_token.to_string(),
        refresh_token: refresh_token.to_string(),
        expires_at,
        scopes,
    })
}

/// Answers the held callback connection: `200` and a page saying the sign in finished, or `400`
/// and one saying why it failed. The page holds no code, token, verifier or state, and the answer
/// no `Access-Control-*` header. A failure to write is ignored: the terminal says what happened.
fn answer_callback(connection: &mut TcpStream, name: &str, failure: Option<&CliError>) {
    let (status, text) = match failure {
        None => (
            "200 OK",
            format!("Sign in for {name} finished; you can close this tab."),
        ),
        Some(error) => (
            "400 Bad Request",
            format!(
                "Sign in for {name} failed: {}",
                html_escape(&capsule_runtime::secret_mask::mask_text(&error.message))
            ),
        ),
    };
    let page = format!(
        "<!doctype html>\n<html><head><meta charset=\"utf-8\"><title>mur auth login</title></head>\
         <body><p>{text}</p></body></html>\n"
    );
    let _ = write!(
        connection,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: \
         no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: \
         {}\r\n\r\n{page}",
        page.len()
    );
    let _ = connection.flush();
    let _ = connection.shutdown(std::net::Shutdown::Write);
}

fn html_escape(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '&' => "&amp;".to_string(),
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '"' => "&quot;".to_string(),
            '\'' => "&#39;".to_string(),
            other => other.to_string(),
        })
        .collect()
}

// ── status ───────────────────────────────────────────────────────────────────

fn run_status(name: Option<&str>, json: bool) -> Result<(), CliError> {
    let name = name.map(checked_name).transpose()?;
    let (config, entries) = load_oauth()?;
    let home = murmur_home()?;
    let now = oauth_state::now_unix();
    let names: Vec<&str> = match name {
        Some(name) => vec![configured(&entries, name)?.name.as_str()],
        // In the order the file lists them, which the checked map does not keep.
        None => config
            .oauth
            .as_ref()
            .and_then(serde_norway::Value::as_mapping)
            .into_iter()
            .flat_map(|section| section.keys())
            .filter_map(serde_norway::Value::as_str)
            .filter(|name| entries.contains_key(*name))
            .collect(),
    };
    if json {
        let states: Vec<SignInState> = names
            .iter()
            .map(|name| oauth_state::read(&home, name, now))
            .collect();
        let report = StatusReport {
            credentials: names
                .iter()
                .zip(&states)
                .map(|(name, state)| CredentialStatus::new(name, state))
                .collect(),
        };
        let text =
            serde_json::to_string_pretty(&report).expect("a status report always serializes");
        capsule_runtime::report_println!("{text}");
        return Ok(());
    }
    if names.is_empty() {
        capsule_runtime::report_println!(
            "No OAuth credential is configured: ~/.murmur/config.yaml has no oauth: entry"
        );
        return Ok(());
    }
    let blocks: Vec<String> = names
        .iter()
        .map(|name| {
            let state = oauth_state::read(&home, name, now);
            status_lines(&entries[*name], &state, now).join("\n")
        })
        .collect();
    capsule_runtime::report_println!("{}", blocks.join("\n\n"));
    Ok(())
}

/// The `mur auth status --json` object.
#[derive(Serialize)]
struct StatusReport<'a> {
    credentials: Vec<CredentialStatus<'a>>,
}

/// One credential in `mur auth status --json`: every key is written for every state, `null` when
/// it does not apply. Built from the entry name and [`SignInState`] only, which hold no token.
#[derive(Serialize)]
struct CredentialStatus<'a> {
    name: &'a str,
    state: &'static str,
    reason: Option<&'a str>,
    access: Option<&'static str>,
    fresh: bool,
    expires_at: Option<i64>,
    refreshed_at: Option<i64>,
    scopes: Option<&'a [String]>,
}

impl<'a> CredentialStatus<'a> {
    fn new(name: &'a str, state: &'a SignInState) -> Self {
        let bare = |label: &'static str| Self {
            name,
            state: label,
            reason: None,
            access: None,
            fresh: false,
            expires_at: None,
            refreshed_at: None,
            scopes: None,
        };
        match state {
            SignInState::NotSignedIn => bare("not_signed_in"),
            SignInState::NotUsable(reason) => Self {
                reason: Some(reason.as_str()),
                ..bare("not_usable")
            },
            SignInState::NeedsSignIn => bare("needs_sign_in"),
            SignInState::SignedIn(signed_in) => Self {
                access: Some(match signed_in.access {
                    AccessToken::None => "none",
                    AccessToken::Fresh => "fresh",
                    AccessToken::Expiring => "expiring",
                    AccessToken::ExpiryUnknown => "expiry_unknown",
                }),
                fresh: matches!(signed_in.access, AccessToken::Fresh),
                expires_at: signed_in.expires_at,
                refreshed_at: signed_in.refreshed_at,
                scopes: signed_in.scopes.as_deref(),
                ..bare("signed_in")
            },
        }
    }
}

/// One credential's status block: the name and its state, then indented detail lines.
fn status_lines(entry: &OAuthCredential, state: &SignInState, now: i64) -> Vec<String> {
    let name = &entry.name;
    let sign_in = format!(
        "  run `mur auth login {name}`, or pipe a refresh token into `mur auth import {name}`"
    );
    let signed_in = match state {
        SignInState::NotSignedIn => return vec![format!("{name}  not signed in"), sign_in],
        SignInState::NotUsable(reason) => {
            return vec![
                format!("{name}  not usable: ~/.murmur/oauth/{name}.json {reason}"),
                sign_in,
            ]
        }
        SignInState::NeedsSignIn => {
            return vec![
                format!("{name}  needs sign in: the provider refused the refresh token"),
                sign_in,
            ]
        }
        SignInState::SignedIn(signed_in) => signed_in,
    };
    let scopes = match &signed_in.scopes {
        Some(scopes) if !scopes.is_empty() => scopes.join(" "),
        _ if !entry.scopes.is_empty() => format!("{} (configured)", entry.scopes.join(" ")),
        _ => "none".to_string(),
    };
    let access = match (signed_in.access, signed_in.expires_at) {
        (AccessToken::None, _) => "none yet; minted on first use".to_string(),
        (AccessToken::Fresh, Some(at)) => {
            format!("fresh, expires {} ({})", utc_minute(at), relative(at - now))
        }
        (AccessToken::Expiring, _) => "expired or expiring; refreshed on next use".to_string(),
        (AccessToken::ExpiryUnknown | AccessToken::Fresh, _) => {
            "expiry unknown; used until the provider refuses it".to_string()
        }
    };
    let mut lines = vec![
        format!("{name}  signed in"),
        format!("  scopes        {scopes}"),
        format!("  access token  {access}"),
    ];
    if let Some(at) = signed_in.refreshed_at {
        lines.push(format!("  refreshed     {}", utc_minute(at)));
    }
    lines
}

/// `at` (Unix seconds) as `YYYY-MM-DD HH:MM UTC`.
fn utc_minute(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0)
        .map(|time| time.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| "an unknown time".to_string())
}

/// `seconds` from now as `in 58 min`, `in 3 h` or `in 2 days`.
fn relative(seconds: i64) -> String {
    let minutes = seconds / 60;
    match minutes {
        ..=0 => "in under a minute".to_string(),
        1..=119 => format!("in {minutes} min"),
        120..=2879 => format!("in {} h", minutes / 60),
        _ => format!("in {} days", minutes / 1440),
    }
}

// ── logout ───────────────────────────────────────────────────────────────────

fn run_logout(name: &str) -> Result<(), CliError> {
    let name = checked_name(name)?;
    load_oauth()?;
    let removed =
        oauth_state::remove(&murmur_home()?, name).map_err(|error| state_failure(name, &error))?;
    if removed {
        capsule_runtime::report_println!(
            "Signed out of {name}: removed ~/.murmur/oauth/{name}.json. The grant at the provider \
             is not revoked; revoke it in your account there to end it"
        );
    } else {
        capsule_runtime::report_println!(
            "{name} was not signed in: no ~/.murmur/oauth/{name}.json"
        );
    }
    Ok(())
}
