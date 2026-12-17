//! Who may call the A2A door: the tokens a capsule declaring `network.authentication` mints at
//! launch, the check every gated request passes, and the refusals it answers with.
//!
//! **A token is a pure bearer token.** It is a [`crate::mac_token`] token of the family
//! [`DOOR_TOKEN_TAG`], sealed with one session's [`MintKey`] and bound to nothing, so holding it is
//! the whole of what a caller must do. That is what lets a standard A2A client given a token call
//! the door. Its payload is `{"credential": "<name>", "scopes": [...]}`, and sealing is
//! deterministic, so one key always mints the same token per credential.
//!
//! **The key's lifetime is the tokens' lifetime.** A session's key is generated in memory and
//! never written anywhere, so its tokens die with it and a restart mints new ones — unless the
//! session was started with `mur run --door-key-file <path>`: then [`MintKey::load_or_create`]
//! reads the key from that file (creating it on the first launch), the file is the only place the
//! key is written, and every launch with the same file mints the same tokens. There is no
//! revocation list: dropping the key, or removing its file, revokes every token.
//!
//! **The operator token always exists.** It holds every scope in [`DOOR_SCOPES`]. Each credential
//! the manifest declares mints one more token, carrying exactly that credential's scopes, so a
//! declared credential exists to hand out less than the operator token.
//!
//! **Verification order is fixed: header → MAC → payload.** A refusal never says why a token was
//! not accepted, so the door cannot be used as an oracle.
//!
//! **A formation member's door also takes formation tokens.** A door built with a
//! [`FormationVerifier`] lets in a [`crate::formation_credentials`] token issued to it as the
//! credential `member:<caller>`, with exactly [`FORMATION_CALL_SCOPES`]. A genuine token issued for
//! another member's door is `403 not_permitted`; any other token of that family is the same `401`
//! as any other invalid token. A door with no verifier refuses every formation token as invalid.
//!
//! **A scope limits methods; the credential limits tasks.** The operator token reaches every task
//! of the session, as every caller of a public door does. Any other token reaches only the tasks a
//! request carrying its credential started, through every method that names or lists a task:
//! `GetTask`, `ListTasks`, `CancelTask`, `SubscribeToTask`, a message's `taskId` and its
//! `referenceTaskIds`. A task it does not reach is answered as one the session never held.
//! `murmur.WatchSession` and `murmur.StopSession` are the session's own methods, and reach every
//! task whatever the credential holding them started. [`crate::identity::TaskCaller`] states the
//! rule.
//!
//! A token reaches no guest, no trace, no log, no error body and no `Debug` output. [`DoorToken`]
//! implements neither `Display` nor `Serialize`, and [`DoorToken::expose`] is the one way to read
//! it.

use murmur_artifact::{
    security_warning_link, NetworkAuthentication, RuntimeManifest, DOOR_SCOPES,
    OPERATOR_CREDENTIAL, W_SEC_032,
};
use serde_json::{json, Value};

use crate::formation_credentials::{
    FormationRefusal, FormationVerifier, FORMATION_CALL_SCOPES, FORMATION_CREDENTIAL_PREFIX,
    FORMATION_TOKEN_TAG,
};
use crate::mac_token::{self, MintKey};
use crate::resource_plane::ResourceResponse;

/// The version tag of a door token.
pub const DOOR_TOKEN_TAG: &str = "mdt1";

/// The MAC domain of a door token. Distinct from every other family's, so no other token this
/// process mints can verify at the door.
pub const DOOR_TOKEN_DOMAIN: &[u8] = b"murmur-door-token-v1";

/// The environment variable `mur cancel` and `mur watch` read a door token from when the capsule is
/// named by `--url` rather than by session address.
pub const DOOR_TOKEN_ENV: &str = "MURMUR_DOOR_TOKEN";

/// The scope that reaches the operator resource plane under `/resources/files`.
pub const RESOURCES_FILES_SCOPE: &str = "resources/files";

/// The scheme name in `Authorization`, matched without regard to case.
const BEARER_SCHEME: &str = "bearer";

// ── Tokens ────────────────────────────────────────────────────────────────────

/// One door token's text.
///
/// `Debug` prints `DoorToken(<redacted>)`. There is no `Display` and no `Serialize`, so the text
/// reaches a log line, a trace event or an error body by no route but [`Self::expose`].
#[derive(Clone, PartialEq, Eq)]
pub struct DoorToken(String);

impl DoorToken {
    pub fn new(token: String) -> Self {
        Self(token)
    }

    /// The token text, for an `Authorization` header, the running record, or `mur token`'s output.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for DoorToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DoorToken(<redacted>)")
    }
}

/// The `Authorization` header value that presents `token`.
pub fn bearer_header(token: &DoorToken) -> String {
    format!("Bearer {}", token.expose())
}

/// The token an `Authorization` header value presents under the `Bearer` scheme, or `None` for
/// any other shape. The scheme is matched without regard to case (RFC 7235); the token is returned
/// as sent, because every token murmur mints is case-sensitive base64url.
pub(crate) fn bearer_token(authorization: &str) -> Option<&str> {
    let (scheme, token) = authorization
        .trim()
        .split_once(|c: char| c.is_ascii_whitespace())?;
    scheme
        .eq_ignore_ascii_case(BEARER_SCHEME)
        .then(|| token.trim())
}

// ── Minting and verifying ─────────────────────────────────────────────────────

/// One session's door key and the tokens minted with it, and — for a formation member — what its
/// door checks a formation token with.
pub struct DoorAuth {
    key: MintKey,
    /// Operator first, then the declared credentials in name order.
    tokens: Vec<(String, DoorToken)>,
    formation: Option<FormationVerifier>,
}

impl std::fmt::Debug for DoorAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DoorAuth")
            .field(
                "credentials",
                &self
                    .tokens
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>(),
            )
            .field("formation", &self.formation)
            .finish_non_exhaustive()
    }
}

impl DoorAuth {
    /// Generates this session's key and mints its tokens with it, as [`Self::with_key`] does.
    ///
    /// The `Err` is the operating system refusing randomness, and carries no key material.
    pub fn mint(authentication: &NetworkAuthentication) -> Result<Self, String> {
        Ok(Self::with_key(MintKey::generate()?, authentication))
    }

    /// Mints, with `key`, the operator token, holding every scope in [`DOOR_SCOPES`], and one
    /// token per declared credential with exactly its scopes. The same key and declaration always
    /// give the same tokens. `key` becomes this session's one door key.
    pub fn with_key(key: MintKey, authentication: &NetworkAuthentication) -> Self {
        let operator_scopes: Vec<String> = DOOR_SCOPES.iter().map(|s| s.to_string()).collect();
        let mut tokens = vec![(
            OPERATOR_CREDENTIAL.to_string(),
            seal(&key, OPERATOR_CREDENTIAL, &operator_scopes),
        )];
        for credential in &authentication.credentials {
            tokens.push((
                credential.name.clone(),
                seal(&key, &credential.name, &credential.scopes),
            ));
        }
        Self {
            key,
            tokens,
            formation: None,
        }
    }

    /// This door, also taking formation tokens issued to the member `verifier` names.
    pub fn with_formation(mut self, verifier: FormationVerifier) -> Self {
        self.formation = Some(verifier);
        self
    }

    /// The token holding every scope.
    pub fn operator_token(&self) -> &DoorToken {
        &self.tokens[0].1
    }

    /// Every token this session minted, operator first, then the declared credentials by name.
    pub fn tokens(&self) -> &[(String, DoorToken)] {
        &self.tokens
    }

    /// The grant `authorization_headers` present: every `Authorization` header value on the
    /// request, as sent.
    ///
    /// No header is [`AuthRefusal::Missing`]. More than one, a scheme other than `Bearer`, a token
    /// this key did not seal, and a payload naming a scope outside [`DOOR_SCOPES`] are all
    /// [`AuthRefusal::Invalid`], indistinguishably. So is a formation token that does not verify,
    /// and every formation token at a door with no verifier. A genuine formation token issued for
    /// another door is [`AuthRefusal::NotPermitted`].
    pub fn verify(&self, authorization_headers: &[&str]) -> Result<DoorGrant, AuthRefusal> {
        let header = match authorization_headers {
            [] => return Err(AuthRefusal::Missing),
            [header] => header,
            _ => return Err(AuthRefusal::Invalid),
        };
        let token = bearer_token(header).ok_or(AuthRefusal::Invalid)?;
        if token.split('.').next() == Some(FORMATION_TOKEN_TAG) {
            return self.verify_formation(token);
        }
        let payload = mac_token::open(&self.key, DOOR_TOKEN_TAG, DOOR_TOKEN_DOMAIN, token, &[])
            .map_err(|_| AuthRefusal::Invalid)?;
        let payload: Value = serde_json::from_slice(&payload).map_err(|_| AuthRefusal::Invalid)?;
        let credential = payload["credential"]
            .as_str()
            .ok_or(AuthRefusal::Invalid)?
            .to_string();
        let scopes = payload["scopes"]
            .as_array()
            .ok_or(AuthRefusal::Invalid)?
            .iter()
            .map(|scope| {
                scope
                    .as_str()
                    .filter(|scope| DOOR_SCOPES.contains(scope))
                    .map(str::to_string)
                    .ok_or(AuthRefusal::Invalid)
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(DoorGrant {
            credential,
            scopes,
            formation_caller: None,
        })
    }

    fn verify_formation(&self, token: &str) -> Result<DoorGrant, AuthRefusal> {
        let verifier = self.formation.as_ref().ok_or(AuthRefusal::Invalid)?;
        match verifier.verify(token) {
            Ok(caller) => Ok(DoorGrant {
                credential: format!("{FORMATION_CREDENTIAL_PREFIX}{}", caller.from()),
                scopes: FORMATION_CALL_SCOPES
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
                formation_caller: Some(caller.from().to_string()),
            }),
            Err(FormationRefusal::Invalid) => Err(AuthRefusal::Invalid),
            Err(FormationRefusal::NotPermitted { caller }) => {
                Err(AuthRefusal::NotPermitted { caller })
            }
        }
    }
}

fn seal(key: &MintKey, credential: &str, scopes: &[String]) -> DoorToken {
    let payload = json!({"credential": credential, "scopes": scopes});
    DoorToken(mac_token::seal(
        key,
        DOOR_TOKEN_TAG,
        DOOR_TOKEN_DOMAIN,
        payload.to_string().as_bytes(),
        &[],
    ))
}

/// What a verified token reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoorGrant {
    credential: String,
    scopes: Vec<String>,
    /// The member a formation token was issued to, for a grant from one.
    formation_caller: Option<String>,
}

impl DoorGrant {
    /// The credential the token was minted for: `operator`, a declared name, or `member:<name>`
    /// for a formation token.
    pub fn credential(&self) -> &str {
        &self.credential
    }

    /// The calling member's roster name when this grant came from a formation token, and `None`
    /// for every door token.
    pub fn formation_caller(&self) -> Option<&str> {
        self.formation_caller.as_deref()
    }

    /// Whether the token carries `scope`.
    pub fn allows(&self, scope: &str) -> bool {
        self.scopes.iter().any(|held| held == scope)
    }

    /// `Ok` when the token carries `scope`, and the `403` refusal naming both otherwise.
    pub fn require(&self, scope: &str) -> Result<(), AuthRefusal> {
        if self.allows(scope) {
            Ok(())
        } else {
            Err(AuthRefusal::InsufficientScope {
                credential: self.credential.clone(),
                scope: scope.to_string(),
            })
        }
    }
}

/// Why the door refused a request before looking at what it asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthRefusal {
    /// No `Authorization` header.
    Missing,
    /// An `Authorization` header that does not present a token this session minted, for any
    /// reason at all.
    Invalid,
    /// A valid token whose credential does not carry the scope the request needs.
    InsufficientScope { credential: String, scope: String },
    /// A genuine formation token issued for another member's door: `caller` is a member of this
    /// formation that the roster does not let call this one.
    NotPermitted { caller: String },
}

impl AuthRefusal {
    pub fn status(&self) -> u16 {
        match self {
            AuthRefusal::Missing | AuthRefusal::Invalid => 401,
            AuthRefusal::InsufficientScope { .. } | AuthRefusal::NotPermitted { .. } => 403,
        }
    }

    /// The body's `error` code.
    pub fn code(&self) -> &'static str {
        match self {
            AuthRefusal::Missing => "unauthenticated",
            AuthRefusal::Invalid => "invalid_token",
            AuthRefusal::InsufficientScope { .. } => "insufficient_scope",
            AuthRefusal::NotPermitted { .. } => "not_permitted",
        }
    }

    /// The `www-authenticate` challenge, in RFC 6750's terms, for a door whose realm is `realm`.
    pub fn challenge(&self, realm: &str) -> String {
        match self {
            AuthRefusal::Missing => format!("Bearer realm=\"{realm}\""),
            AuthRefusal::Invalid => format!("Bearer realm=\"{realm}\", error=\"invalid_token\""),
            AuthRefusal::InsufficientScope { scope, .. } => {
                format!("Bearer realm=\"{realm}\", error=\"insufficient_scope\", scope=\"{scope}\"")
            }
            AuthRefusal::NotPermitted { .. } => {
                format!("Bearer realm=\"{realm}\", error=\"insufficient_scope\"")
            }
        }
    }

    /// The body's `message`. The `403`s name the credential or the member that presented the
    /// token, and go only to its holder; neither `401` says why. `not_permitted` names nothing
    /// else — not this member, not the one the token was issued for.
    pub fn message(&self) -> String {
        match self {
            AuthRefusal::Missing => "this door takes a token this capsule's runtime minted, as \
                                     Authorization: Bearer <token>"
                .to_string(),
            AuthRefusal::Invalid => {
                "the Authorization header does not present a token this session minted".to_string()
            }
            AuthRefusal::InsufficientScope { credential, scope } => {
                format!("credential '{credential}' does not reach {scope}")
            }
            AuthRefusal::NotPermitted { caller } => {
                format!("member '{caller}' may not call this capsule")
            }
        }
    }

    /// The refusal as an HTTP response: status, challenge, and the
    /// `{"error": <code>, "message": <sentence>}` body the resource plane also answers with.
    pub fn response(&self, realm: &str) -> ResourceResponse {
        let body = json!({"error": self.code(), "message": self.message()});
        ResourceResponse::framed(
            self.status(),
            vec![
                ("content-type".to_string(), "application/json".to_string()),
                ("www-authenticate".to_string(), self.challenge(realm)),
            ],
            serde_json::to_vec(&body).unwrap_or_default(),
        )
    }
}

// ── The public-door warning ───────────────────────────────────────────────────

/// Whether a `--bind` address keeps the door on this host: an IPv4 address in `127.0.0.0/8`,
/// `::1`, or `localhost`. Every other address, `0.0.0.0` and `::` among them, and every other
/// hostname, exposes it.
pub fn is_loopback_bind(addr: &str) -> bool {
    let addr = addr.trim();
    if addr.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let bare = addr
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(addr);
    match bare.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => v4.is_loopback(),
        Ok(std::net::IpAddr::V6(v6)) => v6 == std::net::Ipv6Addr::LOCALHOST,
        Err(_) => false,
    }
}

/// How the door is reachable off this host.
#[derive(Debug, Clone, Copy)]
pub enum DoorExposure<'a> {
    /// `mur run --bind <addr>` with a non-loopback address.
    Bound(&'a str),
    /// `mur deploy`, which publishes the loopback-bound port at this URL.
    Published(&'a str),
}

impl DoorExposure<'_> {
    fn phrase(&self) -> String {
        match self {
            DoorExposure::Bound(addr) => format!("bound to {addr}"),
            DoorExposure::Published(url) => format!("published at {url}"),
        }
    }
}

/// What a public door hands any caller, read from the manifest alone so that every surface
/// renders the same line for the same manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicDoorDisclosure {
    pub methods: Vec<&'static str>,
    pub tools: Vec<String>,
    pub shell: bool,
    pub network: bool,
    pub planes: Vec<&'static str>,
}

impl PublicDoorDisclosure {
    /// The disclosure of `manifest`'s door: the methods served under its
    /// `lifecycle.task_acceptance`, its LLM-visible artifacts, whether it grants shell and network
    /// egress, and its declared planes.
    pub fn of(manifest: &RuntimeManifest) -> Self {
        let acceptance = manifest
            .lifecycle
            .as_ref()
            .map(|lifecycle| lifecycle.task_acceptance.clone())
            .unwrap_or_default();
        let capabilities = manifest.capabilities.as_ref();
        let exports = manifest.exports.as_ref();
        let planes = [
            (exports.is_some_and(|e| e.files.is_some()), "files"),
            (
                exports.is_some_and(|e| e.peer_files.is_some()),
                "peer_files",
            ),
        ]
        .into_iter()
        .filter_map(|(declared, name)| declared.then_some(name))
        .collect();
        Self {
            methods: crate::identity::served_methods(&acceptance, false),
            tools: manifest
                .artifacts
                .iter()
                .filter(|artifact| artifact.runtime.is_llm_visible())
                .map(|artifact| artifact.name.clone())
                .collect(),
            shell: capabilities
                .and_then(|c| c.shell.as_ref())
                .is_some_and(|shell| !shell.allow.is_empty()),
            network: capabilities
                .and_then(|c| c.network.as_ref())
                .is_some_and(|network| !network.allow.is_empty()),
            planes,
        }
    }
}

/// The one `W-SEC-032` line.
pub fn render_public_door_warning(
    exposure: DoorExposure<'_>,
    disclosure: &PublicDoorDisclosure,
) -> String {
    format!(
        "warning[{W_SEC_032}]: the door is {} and network.authentication is not declared — any \
         caller that reaches it can call {}, and the agent card publishes to any A2A client the \
         session id, tools [{}], shell: {}, network: {} and planes [{}] ({})",
        exposure.phrase(),
        disclosure.methods.join(", "),
        disclosure.tools.join(", "),
        disclosure.shell,
        disclosure.network,
        disclosure.planes.join(", "),
        security_warning_link(W_SEC_032),
    )
}

/// The `W-SEC-032` line for `manifest` exposed as `exposure`, or `None` when the manifest declares
/// `network.authentication` or serves no door at all (no `inference:` block).
pub fn public_door_warning(
    manifest: &RuntimeManifest,
    exposure: DoorExposure<'_>,
) -> Option<String> {
    let authenticated = manifest
        .network
        .as_ref()
        .is_some_and(|network| network.authentication.is_some());
    if authenticated || manifest.inference.is_none() {
        return None;
    }
    Some(render_public_door_warning(
        exposure,
        &PublicDoorDisclosure::of(manifest),
    ))
}

/// The `W-SEC-032` line for `mur run --bind <bind_addr>` and `mur doctor --bind <bind_addr>`, or
/// `None` for a loopback bind.
pub fn public_door_bind_warning(manifest: &RuntimeManifest, bind_addr: &str) -> Option<String> {
    if is_loopback_bind(bind_addr) {
        return None;
    }
    public_door_warning(manifest, DoorExposure::Bound(bind_addr))
}

/// The one-line posture `mur doctor` prints for the door: `public (no network.authentication)`,
/// or `bearer — operator, <name> (<scopes>), …`.
pub fn door_posture(manifest: &RuntimeManifest) -> String {
    match manifest
        .network
        .as_ref()
        .and_then(|network| network.authentication.as_ref())
    {
        None => "door: public (no network.authentication)".to_string(),
        Some(authentication) => {
            let mut credentials = vec![OPERATOR_CREDENTIAL.to_string()];
            credentials.extend(authentication.credentials.iter().map(|credential| {
                format!("{} ({})", credential.name, credential.scopes.join(", "))
            }));
            format!("door: bearer — {}", credentials.join(", "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use murmur_artifact::{AuthenticationScheme, DoorCredential};

    fn authentication() -> NetworkAuthentication {
        NetworkAuthentication {
            scheme: AuthenticationScheme::Bearer,
            credentials: vec![
                DoorCredential {
                    name: "reader".to_string(),
                    scopes: vec!["resources/files".to_string()],
                },
                DoorCredential {
                    name: "watcher".to_string(),
                    scopes: vec!["GetTask".to_string(), "murmur.WatchSession".to_string()],
                },
            ],
        }
    }

    fn header(token: &DoorToken) -> String {
        bearer_header(token)
    }

    #[test]
    fn door_auth_mints_operator_first_then_declared_credentials_by_name() {
        let auth = DoorAuth::mint(&authentication()).unwrap();
        let names: Vec<&str> = auth.tokens().iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["operator", "reader", "watcher"]);
        assert_eq!(auth.operator_token(), &auth.tokens()[0].1);
        for (_, token) in auth.tokens() {
            assert!(token.expose().starts_with("mdt1."), "{}", token.expose());
        }
    }

    /// A key file mints the same tokens at every launch, and they verify at each other; a file
    /// that cannot hold the key is refused naming why; without a file every launch mints anew.
    #[test]
    fn door_auth_from_a_key_file_mints_the_same_tokens_at_every_launch() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("door.key");
        let launch =
            || DoorAuth::with_key(MintKey::load_or_create(&path).unwrap(), &authentication());

        let first = launch();
        let metadata = std::fs::metadata(&path).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        assert_eq!(metadata.len(), 32);
        let second = launch();
        assert_eq!(first.tokens(), second.tokens());
        for (name, token) in first.tokens() {
            assert_eq!(second.verify(&[&header(token)]).unwrap().credential(), name);
        }
        for (_, token) in second.tokens() {
            assert!(first.verify(&[&header(token)]).is_ok());
        }

        let unusable = |row: &str, setup: &dyn Fn(&std::path::Path), reason: &str| {
            let path = dir.path().join(row);
            setup(&path);
            let refusal = MintKey::load_or_create(&path).unwrap_err();
            assert!(refusal.reason.contains(reason), "{row}: {refusal:?}");
            let named = format!("{}{}", refusal.reason, refusal.fix);
            assert!(
                named.contains(&path.display().to_string()),
                "{row}: {refusal:?}"
            );
        };
        unusable(
            "group-readable",
            &|path| {
                std::fs::write(path, [7u8; 32]).unwrap();
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
            },
            "0644",
        );
        unusable(
            "short",
            &|path| {
                std::fs::write(path, [7u8; 31]).unwrap();
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
            },
            "31 bytes",
        );
        unusable(
            "directory",
            &|path| std::fs::create_dir(path).unwrap(),
            "not a regular file",
        );
        unusable(
            "symlink",
            &|path| std::os::unix::fs::symlink(dir.path().join("door.key"), path).unwrap(),
            "symbolic link",
        );
        // Refused at once: opening it must not wait for a writer.
        unusable(
            "fifo",
            &|path| {
                let made = std::process::Command::new("mkfifo")
                    .args(["-m", "600"])
                    .arg(path)
                    .status()
                    .unwrap();
                assert!(made.success());
            },
            "not a regular file",
        );

        let unkeyed = DoorAuth::mint(&authentication()).unwrap();
        assert_ne!(
            unkeyed.tokens(),
            DoorAuth::mint(&authentication()).unwrap().tokens()
        );
        assert!(unkeyed.verify(&[&header(first.operator_token())]).is_err());
    }

    #[test]
    fn door_auth_token_payload_is_credential_and_scopes() {
        let auth = DoorAuth::mint(&authentication()).unwrap();
        let payload = |token: &DoorToken| -> Value {
            serde_json::from_slice(
                &mac_token::payload_segment(DOOR_TOKEN_TAG, token.expose()).unwrap(),
            )
            .unwrap()
        };
        assert_eq!(
            payload(auth.operator_token()),
            json!({"credential": "operator", "scopes": DOOR_SCOPES})
        );
        assert_eq!(
            payload(&auth.tokens()[2].1),
            json!({"credential": "watcher", "scopes": ["GetTask", "murmur.WatchSession"]})
        );
        let raw = mac_token::payload_segment(DOOR_TOKEN_TAG, auth.tokens()[1].1.expose()).unwrap();
        assert_eq!(
            String::from_utf8(raw).unwrap(),
            r#"{"credential":"reader","scopes":["resources/files"]}"#
        );
    }

    #[test]
    fn door_auth_tokens_open_under_the_door_family_with_nothing_bound() {
        let auth = DoorAuth::mint(&authentication()).unwrap();
        let token = auth.operator_token().expose();
        assert!(mac_token::open(&auth.key, DOOR_TOKEN_TAG, DOOR_TOKEN_DOMAIN, token, &[]).is_ok());
        assert!(mac_token::open(
            &auth.key,
            DOOR_TOKEN_TAG,
            b"murmur-control-token-v1",
            token,
            &[]
        )
        .is_err());
    }

    #[test]
    fn door_auth_verify_grants_each_token_its_scopes() {
        let auth = DoorAuth::mint(&authentication()).unwrap();
        let operator = auth.verify(&[&header(auth.operator_token())]).unwrap();
        assert_eq!(operator.credential(), "operator");
        for scope in DOOR_SCOPES {
            assert!(operator.allows(scope), "{scope}");
        }
        let watcher = auth.verify(&[&header(&auth.tokens()[2].1)]).unwrap();
        assert_eq!(watcher.credential(), "watcher");
        assert!(watcher.allows("GetTask"));
        assert!(watcher.allows("murmur.WatchSession"));
        assert!(!watcher.allows("murmur.StopSession"));
        assert!(!watcher.allows("SendMessage"));
        assert_eq!(
            watcher.require("SendMessage"),
            Err(AuthRefusal::InsufficientScope {
                credential: "watcher".to_string(),
                scope: "SendMessage".to_string(),
            })
        );
        assert_eq!(watcher.require("GetTask"), Ok(()));
    }

    #[test]
    fn door_auth_verify_refusals() {
        let auth = DoorAuth::mint(&authentication()).unwrap();
        let other = DoorAuth::mint(&authentication()).unwrap();
        let token = auth.operator_token().expose().to_string();

        assert_eq!(auth.verify(&[]), Err(AuthRefusal::Missing));
        let good = format!("Bearer {token}");
        assert_eq!(auth.verify(&[&good, &good]), Err(AuthRefusal::Invalid));
        for header in [
            format!("Basic {token}"),
            format!("Token {token}"),
            token.clone(),
            "Bearer".to_string(),
            "Bearer ".to_string(),
            "Bearer garbage".to_string(),
            format!("Bearer {}", other.operator_token().expose()),
            format!("Bearer {}", token.to_uppercase()),
            format!("Bearer {}x", token),
        ] {
            assert_eq!(
                auth.verify(&[&header]),
                Err(AuthRefusal::Invalid),
                "{header}"
            );
        }
        // The scheme is matched without regard to case; the token verbatim.
        for scheme in ["bearer", "BEARER", "BeArEr"] {
            assert!(
                auth.verify(&[&format!("{scheme} {token}")]).is_ok(),
                "{scheme}"
            );
        }
    }

    #[test]
    fn door_auth_verify_refuses_a_sealed_payload_with_a_scope_outside_the_set() {
        let auth = DoorAuth::mint(&authentication()).unwrap();
        let forged = seal(&auth.key, "watcher", &["tasks/list".to_string()]);
        assert_eq!(auth.verify(&[&header(&forged)]), Err(AuthRefusal::Invalid));
        let not_json = mac_token::seal(&auth.key, DOOR_TOKEN_TAG, DOOR_TOKEN_DOMAIN, b"[]", &[]);
        assert_eq!(
            auth.verify(&[&format!("Bearer {not_json}")]),
            Err(AuthRefusal::Invalid)
        );
    }

    #[test]
    fn door_auth_debug_prints_no_token() {
        let auth = DoorAuth::mint(&authentication()).unwrap();
        let token = auth.operator_token().clone();
        assert_eq!(format!("{token:?}"), "DoorToken(<redacted>)");
        let debug = format!("{auth:?}");
        for (_, token) in auth.tokens() {
            assert!(!debug.contains(token.expose()), "{debug}");
        }
        assert!(debug.contains("watcher"), "{debug}");
    }

    #[test]
    fn door_auth_refusal_responses() {
        let realm = "my-agent";
        let cases = [
            (
                AuthRefusal::Missing,
                401,
                "Bearer realm=\"my-agent\"",
                "unauthenticated",
            ),
            (
                AuthRefusal::Invalid,
                401,
                "Bearer realm=\"my-agent\", error=\"invalid_token\"",
                "invalid_token",
            ),
            (
                AuthRefusal::InsufficientScope {
                    credential: "watcher".to_string(),
                    scope: "SendMessage".to_string(),
                },
                403,
                "Bearer realm=\"my-agent\", error=\"insufficient_scope\", scope=\"SendMessage\"",
                "insufficient_scope",
            ),
        ];
        for (refusal, status, challenge, code) in cases {
            let response = refusal.response(realm);
            assert_eq!(response.status, status);
            assert!(response
                .headers
                .contains(&("www-authenticate".to_string(), challenge.to_string())));
            let body: Value = serde_json::from_slice(&response.body).unwrap();
            assert_eq!(body["error"], code);
            assert!(body["message"].is_string());
        }
        let body: Value = serde_json::from_slice(
            &AuthRefusal::InsufficientScope {
                credential: "watcher".to_string(),
                scope: "SendMessage".to_string(),
            }
            .response(realm)
            .body,
        )
        .unwrap();
        assert_eq!(
            body["message"],
            "credential 'watcher' does not reach SendMessage"
        );
    }

    fn formation_door(
        authority: &crate::formation_credentials::FormationAuthority,
        member: &str,
    ) -> DoorAuth {
        DoorAuth::mint(&authentication())
            .unwrap()
            .with_formation(authority.verifier_for(member))
    }

    #[test]
    fn door_auth_formation_tokens_reach_their_audience_with_five_scopes() {
        let authority = crate::formation_credentials::FormationAuthority::for_test();
        let coder = formation_door(&authority, "coder");
        let token = authority.mint("planner", "coder");
        let grant = coder
            .verify(&[&format!("Bearer {}", token.expose())])
            .unwrap();
        assert_eq!(grant.credential(), "member:planner");
        assert_eq!(grant.formation_caller(), Some("planner"));
        assert_eq!(
            FORMATION_CALL_SCOPES,
            [
                "SendMessage",
                "GetTask",
                "CancelTask",
                "ListTasks",
                "SubscribeToTask"
            ]
        );
        for scope in DOOR_SCOPES {
            assert_eq!(
                grant.allows(scope),
                FORMATION_CALL_SCOPES.contains(scope),
                "{scope}"
            );
        }
        assert_eq!(
            grant.require("murmur.StopSession"),
            Err(AuthRefusal::InsufficientScope {
                credential: "member:planner".to_string(),
                scope: "murmur.StopSession".to_string(),
            })
        );
        assert!(!grant.allows("SendStreamingMessage"));
        assert_eq!(
            grant.require("SendStreamingMessage"),
            Err(AuthRefusal::InsufficientScope {
                credential: "member:planner".to_string(),
                scope: "SendStreamingMessage".to_string(),
            })
        );
        let operator = coder.verify(&[&header(coder.operator_token())]).unwrap();
        assert_eq!(operator.formation_caller(), None);

        let reviewer = formation_door(&authority, "reviewer");
        let refused = reviewer
            .verify(&[&format!("Bearer {}", token.expose())])
            .unwrap_err();
        assert_eq!(
            refused,
            AuthRefusal::NotPermitted {
                caller: "planner".to_string()
            }
        );
        let response = refused.response("reviewer-capsule");
        assert_eq!(response.status, 403);
        let body: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(body["error"], "not_permitted");
        assert_eq!(
            body["message"],
            "member 'planner' may not call this capsule"
        );
        assert!(response.headers.contains(&(
            "www-authenticate".to_string(),
            "Bearer realm=\"reviewer-capsule\", error=\"insufficient_scope\"".to_string()
        )));
    }

    /// A forged, foreign or tampered formation token, and any formation token at a door with no
    /// verifier, is the same `401` as a garbage token.
    #[test]
    fn door_auth_formation_forgeries_are_the_ordinary_invalid() {
        let authority = crate::formation_credentials::FormationAuthority::for_test();
        let other = crate::formation_credentials::FormationAuthority::for_test();
        let coder = formation_door(&authority, "coder");
        let garbage = coder.verify(&["Bearer garbage"]).unwrap_err();
        assert_eq!(garbage, AuthRefusal::Invalid);
        let genuine = authority.mint("planner", "coder");
        for header in [
            format!("Bearer {}", other.mint("planner", "coder").expose()),
            format!("Bearer {}x", genuine.expose()),
            "Bearer mft1.x.y".to_string(),
        ] {
            assert_eq!(
                coder.verify(&[&header]),
                Err(AuthRefusal::Invalid),
                "{header}"
            );
        }
        let plain = DoorAuth::mint(&authentication()).unwrap();
        assert_eq!(
            plain.verify(&[&format!("Bearer {}", genuine.expose())]),
            Err(AuthRefusal::Invalid)
        );
        assert_eq!(
            AuthRefusal::Invalid.response("r").body,
            garbage.response("r").body
        );
        let debug = format!("{coder:?}");
        assert!(!debug.contains("mft1."), "{debug}");
        assert!(!debug.contains(&authority.verify_key().render()), "{debug}");
        assert!(debug.contains("coder"), "{debug}");
    }

    /// The manifest's scope list and the door's method table cannot drift: every gated method is a
    /// scope, and every scope but the resource plane's is a gated method.
    #[test]
    fn door_auth_scopes_are_the_gated_methods_and_the_resource_plane() {
        use crate::identity::DoorMethod;
        let mut from_methods: Vec<&str> = DoorMethod::ALL
            .into_iter()
            .filter(|method| *method != DoorMethod::GetExtendedAgentCard)
            .map(DoorMethod::wire_name)
            .collect();
        from_methods.push(RESOURCES_FILES_SCOPE);
        for scope in &from_methods {
            assert!(DOOR_SCOPES.contains(scope), "{scope} is not in DOOR_SCOPES");
        }
        for scope in DOOR_SCOPES {
            assert!(
                from_methods.contains(scope),
                "{scope} names no gated method or plane"
            );
        }
        assert_eq!(from_methods.len(), DOOR_SCOPES.len());
        for method in DoorMethod::ALL {
            assert_eq!(
                method.scope(),
                (method != DoorMethod::GetExtendedAgentCard).then(|| method.wire_name())
            );
        }
    }

    /// A retired scope names no method the door serves and no scope a token carries, and what
    /// replaces it is a method the door serves.
    #[test]
    fn door_auth_retired_scopes_name_no_live_method() {
        use crate::identity::DoorMethod;
        let wire_names: Vec<&str> = DoorMethod::ALL.map(DoorMethod::wire_name).to_vec();
        for (retired, replacement) in murmur_artifact::RETIRED_DOOR_SCOPES {
            assert!(!wire_names.contains(retired), "{retired} is served");
            assert!(!DOOR_SCOPES.contains(retired), "{retired} is a scope");
            assert!(
                wire_names.contains(replacement),
                "{retired} is replaced by {replacement}, which the door does not serve"
            );
        }
    }

    #[test]
    fn public_door_warning_is_loopback_bind() {
        for addr in [
            "127.0.0.1",
            "127.1.2.3",
            "127.255.255.255",
            "::1",
            "[::1]",
            "localhost",
            "LOCALHOST",
        ] {
            assert!(is_loopback_bind(addr), "{addr}");
        }
        for addr in [
            "0.0.0.0",
            "::",
            "[::]",
            "10.0.0.1",
            "192.168.1.2",
            "128.0.0.1",
            "example.com",
            "localhost.localdomain",
            "::2",
            "",
        ] {
            assert!(!is_loopback_bind(addr), "{addr}");
        }
    }

    fn manifest(extra: &str) -> RuntimeManifest {
        RuntimeManifest::from_yaml_str(&format!(
            "name: my-agent\nversion: 0.1.0\nartifacts:\n  - name: local/bash\n    version: 1.0.0\n    \
             runtime: tool\n  - name: local/drv\n    version: 1.0.0\n    runtime: driver\n    \
             gateway:\n      endpoint: https://api.example.com\n      api_key: k\n\
             inference:\n  transport: http\n  model: m\n  driver:\n    artifact: local/drv\n\
             capabilities:\n  shell:\n    allow: [git]\n  network:\n    allow: [api.example.com]\n\
             exports:\n  files:\n    root: out\n    mode: read-only\n{extra}"
        ))
        .unwrap()
    }

    #[test]
    fn public_door_warning_text() {
        let line = public_door_bind_warning(&manifest(""), "0.0.0.0").expect("a warning");
        assert_eq!(
            line,
            format!(
                "warning[W-SEC-032]: the door is bound to 0.0.0.0 and network.authentication is \
                 not declared — any caller that reaches it can call SendMessage, \
                 SendStreamingMessage, murmur.WatchSession, GetTask, ListTasks, CancelTask, \
                 SubscribeToTask, murmur.StopSession, murmur.MarkDelivered, and the agent card publishes to any A2A client the session id, tools [local/bash], shell: \
                 true, network: true and planes [files] ({})",
                security_warning_link(W_SEC_032)
            )
        );
        let published = public_door_warning(
            &manifest("lifecycle:\n  task_acceptance: none\n"),
            DoorExposure::Published("http://203.0.113.9:41873"),
        )
        .unwrap();
        assert!(
            published.contains("published at http://203.0.113.9:41873"),
            "{published}"
        );
        assert!(
            published.contains(
                "can call murmur.WatchSession, GetTask, ListTasks, CancelTask, murmur.StopSession,"
            ),
            "{published}"
        );
    }

    #[test]
    fn public_door_warning_is_silent_for_loopback_and_authenticated_doors() {
        assert_eq!(public_door_bind_warning(&manifest(""), "127.0.0.1"), None);
        assert_eq!(public_door_bind_warning(&manifest(""), "localhost"), None);
        let authenticated = manifest("network:\n  authentication:\n    scheme: bearer\n");
        assert_eq!(public_door_bind_warning(&authenticated, "0.0.0.0"), None);
        assert_eq!(
            public_door_warning(&authenticated, DoorExposure::Published("http://h:1")),
            None
        );
    }

    #[test]
    fn public_door_warning_posture_line() {
        assert_eq!(
            door_posture(&manifest("")),
            "door: public (no network.authentication)"
        );
        let authenticated = manifest(
            "network:\n  authentication:\n    scheme: bearer\n    credentials:\n      \
             watcher: {scopes: [GetTask, murmur.WatchSession]}\n      \
             reader: {scopes: [resources/files]}\n",
        );
        assert_eq!(
            door_posture(&authenticated),
            "door: bearer — operator, reader (resources/files), watcher (GetTask, \
             murmur.WatchSession)"
        );
    }
}
