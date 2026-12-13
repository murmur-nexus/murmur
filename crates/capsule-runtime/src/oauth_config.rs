//! The `oauth:` section of `~/.murmur/config.yaml`: how each named credential would be obtained
//! over OAuth.
//!
//! Each key is a credential name, the `NAME` a manifest's `gateway.api_key: ${NAME}` uses, and
//! each value an entry with `token_url`, `client_id`, an optional `client_secret` and optional
//! `scopes`. `client_secret` is a `${NAME}` reference only; the secret itself lives under
//! `credentials:` or in the environment.
//!
//! Pure: no file, network, environment or credential read. A caller hands over the section as a
//! parsed YAML value, so a file another reader refuses still yields it:
//!
//! ```ignore
//! let file: serde_norway::Value = serde_norway::from_str(&raw)?;
//! let entry = oauth_config::oauth_credential(file.get("oauth"), "GOOGLE_CALENDAR_TOKEN")?;
//! ```
//!
//! A refusal ([`OAuthRefusal`]) names the entry and the field, never a value from the entry.

use std::collections::BTreeMap;
use std::fmt;

use serde_norway::Value;
use url::{Host, Url};

/// The keys an entry may hold.
const ENTRY_KEYS: [&str; 4] = ["token_url", "client_id", "client_secret", "scopes"];

/// One checked `oauth.<NAME>` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthCredential {
    /// The entry's key: the credential name a manifest's `gateway.api_key: ${NAME}` uses.
    pub name: String,
    /// `https`, or `http` to a loopback host; no user info, query or fragment.
    pub token_url: Url,
    pub client_id: String,
    /// The credential name `client_secret: ${NAME}` refers to (`GOOGLE_CLIENT_SECRET`), never a
    /// value and never the `${…}` text. `None` when the entry has no `client_secret`.
    pub client_secret: Option<String>,
    /// Empty when `scopes` is absent, null or `[]`.
    pub scopes: Vec<String>,
}

/// Why the `oauth:` section, or one entry of it, cannot be used. Displays as
/// `oauth.<NAME>.<field>: <reason>`, `oauth.<NAME>: <reason>` with no field, or
/// `oauth: <reason>` with no name. `reason` never holds a value from the entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthRefusal {
    /// The entry's key as written, when the refusal is about one entry and the key is a string.
    pub name: Option<String>,
    /// The key inside the entry (`token_url`, `scopes[0]`, an unknown key as written).
    pub field: Option<String>,
    pub reason: String,
}

impl fmt::Display for OAuthRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.name, &self.field) {
            (Some(name), Some(field)) => write!(
                f,
                "oauth.{}.{}: {}",
                name.escape_debug(),
                field.escape_debug(),
                self.reason
            ),
            (Some(name), None) => write!(f, "oauth.{}: {}", name.escape_debug(), self.reason),
            (None, _) => write!(f, "oauth: {}", self.reason),
        }
    }
}

impl std::error::Error for OAuthRefusal {}

/// Checks the whole `oauth:` section, entries in the mapping's order, and returns the first
/// refusal. `None` (no key) and a null section are an empty map.
pub fn parse_oauth_section(
    section: Option<&Value>,
) -> Result<BTreeMap<String, OAuthCredential>, OAuthRefusal> {
    let entries = match section {
        None | Some(Value::Null) => return Ok(BTreeMap::new()),
        Some(Value::Mapping(entries)) => entries,
        Some(other) => {
            return Err(OAuthRefusal {
                name: None,
                field: None,
                reason: format!(
                    "the section must be a map of credential names to entries, not {}",
                    kind(other)
                ),
            })
        }
    };
    let mut credentials = BTreeMap::new();
    for (key, value) in entries {
        let Value::String(name) = key else {
            return Err(OAuthRefusal {
                name: None,
                field: None,
                reason: format!("an entry name must be a credential name, not {}", kind(key)),
            });
        };
        let credential = parse_entry(name, value)?;
        credentials.insert(name.clone(), credential);
    }
    Ok(credentials)
}

/// The entry named `name`, after checking the whole section as [`parse_oauth_section`] does, so a
/// malformed sibling refuses too. `Ok(None)` when the section has no such entry.
pub fn oauth_credential(
    section: Option<&Value>,
    name: &str,
) -> Result<Option<OAuthCredential>, OAuthRefusal> {
    Ok(parse_oauth_section(section)?.remove(name))
}

/// Whether `name` can name an `oauth:` entry: `^[A-Z][A-Z0-9_]*$`.
pub fn is_valid_oauth_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|first| first.is_ascii_uppercase())
        && chars.all(|ch| ch == '_' || ch.is_ascii_uppercase() || ch.is_ascii_digit())
}

fn parse_entry(name: &str, value: &Value) -> Result<OAuthCredential, OAuthRefusal> {
    let refuse = |field: Option<&str>, reason: String| OAuthRefusal {
        name: Some(name.to_string()),
        field: field.map(str::to_string),
        reason,
    };
    if !is_valid_oauth_name(name) {
        return Err(refuse(
            None,
            "an entry name must be a credential name: an upper-case letter, then upper-case \
             letters, digits and _"
                .to_string(),
        ));
    }
    let Value::Mapping(fields) = value else {
        return Err(refuse(
            None,
            format!(
                "the entry must be a map holding token_url and client_id, not {}",
                kind(value)
            ),
        ));
    };
    for key in fields.keys() {
        match key {
            Value::String(key) if ENTRY_KEYS.contains(&key.as_str()) => {}
            Value::String(key) => {
                return Err(refuse(
                    Some(key),
                    format!("unknown key; an entry holds {} only", ENTRY_KEYS.join(", ")),
                ))
            }
            other => {
                return Err(refuse(
                    None,
                    format!("an entry's keys must be strings, not {}", kind(other)),
                ))
            }
        }
    }
    let field = |key: &str| fields.get(key).filter(|value| !value.is_null());

    let token_url =
        token_url(field("token_url")).map_err(|reason| refuse(Some("token_url"), reason))?;
    let client_id =
        client_id(field("client_id")).map_err(|reason| refuse(Some("client_id"), reason))?;
    let client_secret = match field("client_secret") {
        None => None,
        Some(value) => Some(
            secret_reference(value)
                .ok_or_else(|| {
                    refuse(
                        Some("client_secret"),
                        "must be a ${NAME} reference to a credential, never the secret itself"
                            .to_string(),
                    )
                })?
                .to_string(),
        ),
    };
    let scopes = match field("scopes") {
        None => Vec::new(),
        Some(Value::Sequence(items)) => {
            let mut scopes = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                let scope = scope(item).map_err(|reason| OAuthRefusal {
                    name: Some(name.to_string()),
                    field: Some(format!("scopes[{index}]")),
                    reason,
                })?;
                scopes.push(scope);
            }
            scopes
        }
        Some(other) => {
            return Err(refuse(
                Some("scopes"),
                format!("must be a list of scope strings, not {}", kind(other)),
            ))
        }
    };
    Ok(OAuthCredential {
        name: name.to_string(),
        token_url,
        client_id,
        client_secret,
        scopes,
    })
}

fn token_url(value: Option<&Value>) -> Result<Url, String> {
    let raw = match value {
        None => return Err("is required".to_string()),
        Some(Value::String(raw)) => raw,
        Some(other) => return Err(format!("must be a URL string, not {}", kind(other))),
    };
    // `Url::parse` strips tabs and newlines and trims spaces without a word, so a URL that
    // differs from what was written would otherwise pass.
    if raw.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
        return Err("holds whitespace or a control character".to_string());
    }
    let url = Url::parse(raw).map_err(|error| format!("is not a URL: {error}"))?;
    let loopback = match url.host() {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => {
            return Err(
                "must be an https URL; http is accepted only for localhost, 127.0.0.0/8 or ::1"
                    .to_string(),
            )
        }
    }
    if url.host().is_none() {
        return Err("has no host".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("must not hold a user name or password".to_string());
    }
    if url.query().is_some() {
        return Err("must not hold a query (`?`)".to_string());
    }
    if url.fragment().is_some() {
        return Err("must not hold a fragment (`#`)".to_string());
    }
    Ok(url)
}

fn client_id(value: Option<&Value>) -> Result<String, String> {
    match value {
        None => Err("is required".to_string()),
        Some(Value::String(id)) if id.trim().is_empty() => Err("is empty".to_string()),
        Some(Value::String(id)) if id.chars().any(char::is_control) => {
            Err("holds a control character".to_string())
        }
        Some(Value::String(id)) => Ok(id.clone()),
        Some(Value::Number(_)) => {
            Err("must be a string, not a number: quote it so YAML keeps it as written".to_string())
        }
        Some(other) => Err(format!("must be a string, not {}", kind(other))),
    }
}

/// `NAME` from a value that is exactly `${NAME}` with `NAME` in `[A-Z_][A-Z0-9_]*`.
fn secret_reference(value: &Value) -> Option<&str> {
    let name = value.as_str()?.strip_prefix("${")?.strip_suffix('}')?;
    let mut chars = name.chars();
    let first = chars.next()?;
    ((first == '_' || first.is_ascii_uppercase())
        && chars.all(|ch| ch == '_' || ch.is_ascii_uppercase() || ch.is_ascii_digit()))
    .then_some(name)
}

fn scope(item: &Value) -> Result<String, String> {
    match item {
        Value::String(scope) if scope.is_empty() => Err("is empty".to_string()),
        Value::String(scope)
            if scope
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control()) =>
        {
            Err(
                "holds whitespace or a control character; write each scope as its own item"
                    .to_string(),
            )
        }
        Value::String(scope) => Ok(scope.clone()),
        other => Err(format!("must be a string, not {}", kind(other))),
    }
}

/// What a YAML value is, for a refusal that must not quote it.
fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Sequence(_) => "a list",
        Value::Mapping(_) => "a map",
        Value::Tagged(_) => "a tagged value",
    }
}
