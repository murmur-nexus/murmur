//! The credential block `mur install` prints for each artifact it stored whose packed
//! `murmur.yaml` declares an `auth:` block needing a credential: which variable holds it, what it
//! is for, and how the operator provides it.
//!
//! The block is read from the payload's own packed manifest, the bytes install verified and
//! stored, never from an index. It names credentials and never touches a value: nothing here
//! reads the credential store, the operator's config or the environment.

use murmur_artifact::{
    load_manifest_yaml_from_artifact_bytes, parse_auth, ArtifactAuth, AuthMethod, AuthRequirement,
    SuppliedBy,
};

use super::search::terminal_text;

/// The literal placeholder the `Set it:` command shows where the operator types the key.
const KEY_PLACEHOLDER: &str = "<key>";

/// The literal placeholder the `Sign in:` command shows where the operator types the client id
/// the provider gave them.
const CLIENT_ID_PLACEHOLDER: &str = "<client id>";

/// Prints a block for each `(full name, version, payload)` in `installed`, in the order given,
/// whose packed `auth:` block needs a credential, each preceded by one empty line. A payload
/// whose manifest cannot be read, with no `auth:` block, with `requirement: none` or with a block
/// [`parse_auth`] refuses prints nothing. Never writes to standard error and never fails: the
/// block is advice, and install's outcome is already decided.
pub(crate) fn print_credential_needs<'a>(
    installed: impl IntoIterator<Item = (&'a str, &'a str, &'a [u8])>,
) {
    for (name, version, payload) in installed {
        let Ok(manifest_yaml) = load_manifest_yaml_from_artifact_bytes(payload) else {
            continue;
        };
        let Ok(Some(auth)) = parse_auth(&manifest_yaml) else {
            continue;
        };
        let lines = credential_needs_lines(name, version, &auth);
        if lines.is_empty() {
            continue;
        }
        capsule_runtime::report_println!();
        for line in lines {
            capsule_runtime::report_println!("{line}");
        }
    }
}

/// The block for the artifact `name` (`<scope>/<name>`) at `version`: a header naming
/// `<scope>/<name>@<version>` and the requirement, then per method in `auth`'s order its first
/// line, how the operator provides the credential (two lines for an `oauth2` method with
/// `supplied_by: gateway`, the `mur auth login … --artifact <scope>/<name>` command and where the
/// client id comes from; one line otherwise), and a `Note:` line for a method with a `note`. Empty
/// for [`AuthRequirement::NoneNeeded`]. Every interpolated value goes through [`terminal_text`]:
/// [`parse_auth`] already refuses control characters in these fields, and this keeps a block
/// built any other way from acting on the terminal.
pub(crate) fn credential_needs_lines(
    name: &str,
    version: &str,
    auth: &ArtifactAuth,
) -> Vec<String> {
    if auth.requirement == AuthRequirement::NoneNeeded {
        return Vec::new();
    }
    let any_one = if auth.methods.len() > 1 {
        "; any one of these works:"
    } else {
        ""
    };
    let mut lines = vec![format!(
        "{}@{} needs a credential ({}){any_one}",
        terminal_text(name),
        terminal_text(version),
        auth.requirement.as_str()
    )];
    for method in &auth.methods {
        let (label, credential, endpoint, note, how) = match method {
            AuthMethod::ApiKey {
                credential,
                endpoint,
                note,
            } => (
                "API key",
                Some(credential),
                endpoint,
                note,
                vec![set_it(credential)],
            ),
            AuthMethod::OAuth2 {
                credential,
                endpoint,
                supplied_by,
                sign_in,
                note,
                ..
            } => {
                let how = if let Some(sign_in) = sign_in {
                    vec![
                        format!(
                            "  Sign in:  mur auth login {} --artifact {} --client-id \
                             {CLIENT_ID_PLACEHOLDER}",
                            terminal_text(credential),
                            terminal_text(name)
                        ),
                        format!(
                            "  The client id comes from registering an app with the provider \
                             at {}",
                            terminal_text(&provider_host(&sign_in.authorize_url))
                        ),
                    ]
                } else if *supplied_by == Some(SuppliedBy::Controller) {
                    vec![format!(
                        "  Supplied by a controller such as Nexus, as the control secret {}; \
                         there is no command to run",
                        terminal_text(credential)
                    )]
                } else {
                    vec![set_it(credential)]
                };
                ("OAuth token", Some(credential), endpoint, note, how)
            }
            AuthMethod::EnvToken {
                credential,
                endpoint,
                note,
            } => (
                "Own token",
                credential.as_ref(),
                endpoint,
                note,
                vec!["  The artifact reads its own token; there is no command to run".to_string()],
            ),
        };
        let mut first = format!("  {label}");
        if let Some(credential) = credential {
            first.push_str("  ");
            first.push_str(&terminal_text(credential));
        }
        if let Some(endpoint) = endpoint {
            first.push_str("  for ");
            first.push_str(&terminal_text(endpoint));
        }
        lines.push(first);
        lines.extend(how);
        if let Some(note) = note {
            lines.push(format!("  Note:  {}", terminal_text(note)));
        }
    }
    lines
}

/// The host of `authorize_url`, where the operator registers an app with the provider; the whole
/// text when it does not parse to a host, which [`parse_auth`] never lets through.
fn provider_host(authorize_url: &str) -> String {
    url::Url::parse(authorize_url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .unwrap_or_else(|| authorize_url.to_string())
}

/// The `Set it:` line: the command that stores `credential` in the operator's global config.
fn set_it(credential: &str) -> String {
    format!(
        "  Set it:  mur config set -g credentials.{} {KEY_PLACEHOLDER}",
        terminal_text(credential)
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use murmur_artifact::{ArtifactAuth, AuthMethod, AuthRequirement, OAuthSignIn, SuppliedBy};

    use super::credential_needs_lines;

    #[test]
    fn a_control_character_in_a_built_block_never_reaches_the_terminal() {
        let hostile = |visible: &str| format!("{visible}\x1b[2J\nTAIL");
        let auth = ArtifactAuth {
            requirement: AuthRequirement::Required,
            methods: vec![
                AuthMethod::ApiKey {
                    credential: hostile("KEY"),
                    endpoint: Some(hostile("https://api.example.com")),
                    note: Some(hostile("free tier")),
                },
                AuthMethod::OAuth2 {
                    credential: hostile("TOKEN"),
                    endpoint: Some(hostile("https://auth.example.com")),
                    scopes: None,
                    expires: None,
                    supplied_by: Some(SuppliedBy::Controller),
                    sign_in: None,
                    note: Some(hostile("controller note")),
                },
                AuthMethod::OAuth2 {
                    credential: hostile("GATEWAY_TOKEN"),
                    endpoint: None,
                    scopes: None,
                    expires: None,
                    supplied_by: Some(SuppliedBy::Gateway),
                    sign_in: Some(OAuthSignIn {
                        authorize_url: hostile("https://accounts.example.com"),
                        token_url: hostile("https://oauth2.example.com/token"),
                        authorize_params: BTreeMap::new(),
                    }),
                    note: None,
                },
                AuthMethod::EnvToken {
                    credential: Some(hostile("OWN")),
                    endpoint: Some(hostile("https://own.example.com")),
                    note: Some(hostile("own note")),
                },
            ],
        };
        let lines = credential_needs_lines("local/bell\x07tool", "0.1\x1b.0", &auth);

        assert!(!lines.is_empty());
        for line in &lines {
            assert!(!line.chars().any(char::is_control), "{line:?}");
        }
        let text = lines.join("\n");
        for visible in [
            "local/bell tool@0.1 .0",
            "GATEWAY_TOKEN",
            "--artifact local/bell tool --client-id <client id>",
            "registering an app with the provider at https://accounts.example.com",
            "KEY",
            "https://api.example.com",
            "free tier",
            "TOKEN",
            "https://auth.example.com",
            "controller note",
            "OWN",
            "https://own.example.com",
            "own note",
            "[2J",
            "TAIL",
        ] {
            assert!(text.contains(visible), "{visible} missing from {text}");
        }
    }
}
