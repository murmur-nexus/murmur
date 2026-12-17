//! `mur auth`: import, login, status and logout against a loopback fake provider, with a scripted
//! browser playing the redirect. No real provider and no real token.

use crate::common;

use std::{
    fs,
    io::Write as _,
    net::TcpStream,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use common::github_release::write_zip;
use common::leaks::files_containing;
use common::oauth_browser::Login;
use common::recording_upstream::{RecordingUpstream, Reply};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

const NAME: &str = "GW_PROBE_KEY";
const CLIENT_ID: &str = "gw-oauth-client";
const SECRET_NAME: &str = "GW_OAUTH_SECRET";
const CLIENT_SECRET: &str = "gwk-510fdd4f-client-secret-marker";
const IMPORTED: &str = "gwk-510fdd4f-imported-refresh-marker";
const OLD_REFRESH: &str = "gwk-510fdd4f-old-refresh-marker";
const ACCESS: &str = "gwk-510fdd4f-access-token-marker";
const REFRESH: &str = "gwk-510fdd4f-refresh-token-marker";
const CODE: &str = "gwk-510fdd4f-authorization-code-marker";
const DESCRIPTION: &str = "gwk-510fdd4f-error-description-marker";

/// A scratch `HOME` holding `~/.murmur/config.yaml`.
struct Home {
    dir: TempDir,
}

impl Home {
    fn new(config: &str) -> Self {
        let home = Self {
            dir: TempDir::new().unwrap(),
        };
        let murmur = home.dir.path().join(".murmur");
        fs::create_dir_all(&murmur).unwrap();
        fs::set_permissions(&murmur, fs::Permissions::from_mode(0o700)).unwrap();
        let path = murmur.join("config.yaml");
        fs::write(&path, config).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        home
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn state_path(&self, name: &str) -> PathBuf {
        self.path()
            .join(".murmur")
            .join("oauth")
            .join(format!("{name}.json"))
    }

    /// Writes `name`'s state file at `mode` in an owner-only directory.
    fn write_state(&self, name: &str, state: &Value, mode: u32) -> PathBuf {
        let path = self.state_path(name);
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir).unwrap();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(&path, state.to_string()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    /// `mur` with this `HOME`, no display, and no credential in the environment.
    fn mur(&self) -> Command {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin("mur"));
        command
            .env("HOME", self.path())
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove(SECRET_NAME)
            .env_remove(NAME)
            .current_dir(self.path());
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.mur().args(args).stdin(Stdio::null()).output().unwrap()
    }

    fn import(&self, name: &str, stdin: &[u8]) -> Output {
        let mut child = self
            .mur()
            .args(["auth", "import", name])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A refused name exits before reading, which closes the pipe.
        let _ = child.stdin.take().unwrap().write_all(stdin);
        child.wait_with_output().unwrap()
    }

    fn login(&self, provider: &RecordingUpstream, timeout: &str) -> Login {
        let mut command = self.mur();
        command.args(["auth", "login", NAME, "--no-browser", "--timeout", timeout]);
        // A proxy nothing listens on: a loopback token endpoint is reached directly.
        command
            .env("HTTP_PROXY", "http://127.0.0.1:9")
            .env_remove("NO_PROXY")
            .env_remove("no_proxy");
        Login::start(command, &format!("{}/authorize", provider.endpoint))
    }
}

/// `oauth.GW_PROBE_KEY` refreshed and authorized at `provider`, with `extra` lines spliced into
/// the entry, and `credentials.GW_OAUTH_SECRET`.
fn login_config(provider: &RecordingUpstream, extra: &str) -> String {
    format!(
        "credentials:\n  {SECRET_NAME}: {CLIENT_SECRET}\noauth:\n  {NAME}:\n    token_url: \
         {endpoint}/token\n    client_id: {CLIENT_ID}\n    authorize_url: \
         {endpoint}/authorize\n{extra}",
        endpoint = provider.endpoint
    )
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn error_code(output: &Output) -> Option<String> {
    let stderr = text(&output.stderr);
    let start = stderr.find("error[")? + "error[".len();
    let end = start + stderr[start..].find(']')?;
    Some(stderr[start..end].to_string())
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// `mur auth import` stores exactly the one refresh token stdin holds, replacing the whole state
/// file, and refuses anything else without writing or echoing it.
#[test]
fn import_stores_one_refresh_token_from_stdin_and_refuses_anything_else() {
    let home = Home::new(&format!(
        "oauth:\n  {NAME}:\n    token_url: http://127.0.0.1:9/token\n    client_id: {CLIENT_ID}\n"
    ));
    let state = home.state_path(NAME);
    let flagged = json!({"refresh_token": OLD_REFRESH, "needs_sign_in": true, "kept": "no"});

    // (stdin, the code a refusal gives, or `None` when the token is stored)
    let long = "a".repeat(16 * 1024 + 1);
    let rows: Vec<(Vec<u8>, Option<&str>)> = vec![
        (format!("{IMPORTED}\n").into_bytes(), None),
        (IMPORTED.as_bytes().to_vec(), None),
        (format!("{IMPORTED}\r\n").into_bytes(), None),
        (Vec::new(), Some("E-AUTH-005")),
        (b"\n".to_vec(), Some("E-AUTH-005")),
        (
            format!("{IMPORTED}\u{1b}[2J{IMPORTED}").into_bytes(),
            Some("E-AUTH-005"),
        ),
        (
            format!("{IMPORTED}\n{IMPORTED}\n").into_bytes(),
            Some("E-AUTH-005"),
        ),
        (
            format!("{IMPORTED} {IMPORTED}").into_bytes(),
            Some("E-AUTH-005"),
        ),
        (format!("{IMPORTED}\n\n").into_bytes(), Some("E-AUTH-005")),
        (long.into_bytes(), Some("E-AUTH-005")),
        (
            [IMPORTED.as_bytes(), &[0xff, 0xfe]].concat(),
            Some("E-AUTH-005"),
        ),
    ];

    // Refused with no state file: none is created.
    let refused = home.import(NAME, b"");
    assert_eq!(error_code(&refused).as_deref(), Some("E-AUTH-005"));
    assert!(!state.parent().unwrap().exists());

    for (stdin, refusal) in &rows {
        home.write_state(NAME, &flagged, 0o600);
        let before = fs::read(&state).unwrap();
        let output = home.import(NAME, stdin);
        let label = String::from_utf8_lossy(&stdin[..stdin.len().min(60)]).into_owned();
        for stream in [&output.stdout, &output.stderr] {
            assert!(!text(stream).contains(IMPORTED), "{label:?}: echoed");
        }
        match refusal {
            Some(code) => {
                assert!(!output.status.success(), "{label:?}");
                assert_eq!(error_code(&output).as_deref(), Some(*code), "{label:?}");
                assert_eq!(fs::read(&state).unwrap(), before, "{label:?}");
            }
            None => {
                assert!(
                    output.status.success(),
                    "{label:?}: {}",
                    text(&output.stderr)
                );
                let saved: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
                assert_eq!(saved, json!({"refresh_token": IMPORTED}), "{label:?}");
                assert_eq!(mode(&state), 0o600);
                assert_eq!(mode(state.parent().unwrap()), 0o700);
            }
        }
    }

    // A name with no oauth: entry, and one that is no credential name.
    home.write_state(NAME, &flagged, 0o600);
    let before = fs::read(&state).unwrap();
    for name in ["NOT_CONFIGURED", "lower_case"] {
        let output = home.import(name, format!("{IMPORTED}\n").as_bytes());
        assert_eq!(error_code(&output).as_deref(), Some("E-AUTH-001"), "{name}");
        assert!(!text(&output.stderr).contains(IMPORTED));
        assert!(!home.state_path("NOT_CONFIGURED").exists());
    }
    assert_eq!(fs::read(&state).unwrap(), before);
}

/// The whole login: the authorize URL carries a correct S256 PKCE request, a preconnect socket
/// and an oversized head do not decide it, the one good redirect is exchanged with the verifier
/// and the client secret, the tokens land in the state file, and nothing secret is printed.
#[test]
fn login_runs_pkce_on_one_loopback_callback_and_stores_the_tokens() {
    let challenge: Arc<Mutex<Option<String>>> = Arc::default();
    let expected = Arc::clone(&challenge);
    let provider = RecordingUpstream::with_handler(move |_, request| {
        let form: std::collections::BTreeMap<String, String> =
            url::form_urlencoded::parse(&request.body)
                .into_owned()
                .collect();
        let verified = form.get("code_verifier").is_some_and(|verifier| {
            Some(URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())))
                == *expected.lock().unwrap()
        });
        if !verified {
            return Reply {
                status: 400,
                content_type: "application/json",
                body: r#"{"error":"invalid_grant"}"#.to_string(),
            };
        }
        Reply::json(
            json!({
                "access_token": ACCESS,
                "refresh_token": REFRESH,
                "expires_in": 3600,
                "scope": "read bell\u{7}scope",
                "token_type": "Bearer",
            })
            .to_string(),
        )
    });
    let home = Home::new(&login_config(
        &provider,
        "    client_secret: ${GW_OAUTH_SECRET}\n    scopes: [read, write]\n    \
         authorize_params:\n      access_type: offline\n",
    ));

    let login = home.login(&provider, "60");
    assert!(login.url.is_some(), "no authorize URL printed");
    let port = login.redirect_port();
    assert_eq!(login.one("response_type"), "code");
    assert_eq!(login.one("client_id"), CLIENT_ID);
    assert_eq!(
        login.one("redirect_uri"),
        format!("http://127.0.0.1:{port}/callback")
    );
    assert_eq!(login.one("scope"), "read write");
    assert_eq!(login.one("code_challenge_method"), "S256");
    assert_eq!(login.one("access_type"), "offline");
    let state = login.one("state");
    let sent_challenge = login.one("code_challenge");
    assert_eq!(sent_challenge.len(), 43);
    *challenge.lock().unwrap() = Some(sent_challenge);

    // A preconnect socket that sends nothing, and a head over 8 KiB, decide nothing.
    let _preconnect = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let oversized = format!(
        "GET /callback?code={CODE}&state={state} HTTP/1.1\r\nX-Pad: {}\r\n\r\n",
        "p".repeat(9 * 1024)
    );
    let mut oversized_stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    oversized_stream.write_all(oversized.as_bytes()).unwrap();

    let answer = login.browse(&format!("/callback?code={CODE}&state={state}"));
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(answer.header("cache-control"), Some("no-store"));
    assert_eq!(answer.header("referrer-policy"), Some("no-referrer"));
    assert!(answer
        .headers
        .iter()
        .all(|(name, _)| !name.starts_with("access-control-")));
    for secret in [CODE, state.as_str(), ACCESS, REFRESH] {
        assert!(!answer.body.contains(secret), "the page holds a secret");
    }
    // The listener was dropped once the redirect decided the login.
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());

    let url_line = login.url_line.clone().unwrap();
    let finished = login.finish();
    assert!(finished.status.success(), "{}", finished.context());
    let lines: Vec<&str> = finished.stdout.lines().collect();
    assert_eq!(lines.len(), 1, "{}", finished.context());
    assert!(
        lines[0].contains(NAME) && lines[0].contains("read"),
        "{}",
        lines[0]
    );

    let posts = provider.requests();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].method, "POST");
    assert_eq!(posts[0].target, "/token");
    let form: std::collections::BTreeMap<String, String> =
        url::form_urlencoded::parse(&posts[0].body)
            .into_owned()
            .collect();
    assert_eq!(form["grant_type"], "authorization_code");
    assert_eq!(form["code"], CODE);
    assert_eq!(
        form["redirect_uri"],
        format!("http://127.0.0.1:{port}/callback")
    );
    assert_eq!(form["client_id"], CLIENT_ID);
    assert_eq!(form["client_secret"], CLIENT_SECRET);
    let verifier = form["code_verifier"].clone();
    assert_eq!(verifier.len(), 43);

    let path = home.state_path(NAME);
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
    let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["refresh_token"], REFRESH);
    assert_eq!(saved["access_token"], ACCESS);
    assert_eq!(saved["scopes"], json!(["read"]));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let expires_at = saved["expires_at"].as_i64().unwrap();
    assert!((expires_at - (now + 3600)).abs() <= 5, "{saved}");
    assert!(saved["refreshed_at"].as_i64().is_some(), "{saved}");

    let printed = format!("{}{}", finished.stdout, finished.stderr);
    assert_eq!(printed.matches(state.as_str()).count(), 1, "{printed}");
    assert!(url_line.contains(state.as_str()));
    for secret in [CODE, verifier.as_str(), ACCESS, REFRESH, CLIENT_SECRET] {
        assert!(!printed.contains(secret), "printed a secret: {printed}");
    }
    for secret in [CODE, verifier.as_str()] {
        let leaks = files_containing(home.path(), secret.as_bytes());
        assert!(leaks.is_empty(), "{leaks:?}");
    }
}

/// A token answer with no `scope` and no `expires_in`: the requested scopes are stored, and no
/// `expires_at`, so the access token is used until the provider refuses it.
#[test]
fn login_without_scope_or_expiry_stores_the_requested_scopes_and_no_expiry() {
    let provider = RecordingUpstream::with_handler(|_, _| {
        Reply::json(json!({"access_token": ACCESS, "refresh_token": REFRESH}).to_string())
    });
    let home = Home::new(&login_config(&provider, "    scopes: [read, write]\n"));

    let login = home.login(&provider, "60");
    let state = login.one("state");
    let code = format!("/callback?code={CODE}&state={state}");
    assert_eq!(login.browse(&code).status, 200);
    let finished = login.finish();
    assert!(finished.status.success(), "{}", finished.context());
    assert_eq!(provider.requests().len(), 1);

    let saved: Value = serde_json::from_slice(&fs::read(home.state_path(NAME)).unwrap()).unwrap();
    assert_eq!(saved["refresh_token"], REFRESH);
    assert_eq!(saved["access_token"], ACCESS);
    assert_eq!(saved["scopes"], json!(["read", "write"]));
    assert!(saved.get("expires_at").is_none(), "{saved}");
    assert!(saved["refreshed_at"].as_i64().is_some(), "{saved}");
}

/// What the scripted browser does in one refusal row.
enum Browse {
    /// Nothing: the login refuses before it listens, or times out.
    Nothing,
    /// `GET` of this target; `{state}` is replaced by the login's state.
    Get(&'static str),
}

/// One refusal row: label, entry lines after `authorize_url`, browser, token endpoint status and
/// body, `--timeout`, code, token requests made.
type RefusalRow = (
    &'static str,
    Option<&'static str>,
    Browse,
    (u16, Value),
    &'static str,
    &'static str,
    usize,
);

/// Every way a login can be refused: each gives its code, writes no state file and leaves an
/// existing one as it was, answers a redirect it read with `400` and a page holding no secret, and
/// prints no code, state or provider error description.
#[test]
fn login_refuses_every_bad_callback_and_provider_answer() {
    let invalid_grant = json!({"error": "invalid_grant", "error_description": DESCRIPTION});
    let no_refresh = json!({"access_token": ACCESS, "expires_in": 3600});
    let good = json!({"access_token": ACCESS, "refresh_token": REFRESH, "expires_in": 3600});
    let rows: Vec<RefusalRow> = vec![
        (
            "no entry",
            None,
            Browse::Nothing,
            (200, good.clone()),
            "60",
            "E-AUTH-001",
            0,
        ),
        (
            "no authorize_url",
            Some("NO_AUTHORIZE_URL"),
            Browse::Nothing,
            (200, good.clone()),
            "60",
            "E-AUTH-001",
            0,
        ),
        (
            "unset client secret",
            Some("    client_secret: ${UNSET_SECRET_510F}\n"),
            Browse::Nothing,
            (200, good.clone()),
            "60",
            "E-AUTH-001",
            0,
        ),
        (
            "wrong state",
            Some(""),
            Browse::Get("/callback?code=CODE&state=not-the-state-that-was-sent"),
            (200, good.clone()),
            "60",
            "E-AUTH-002",
            0,
        ),
        (
            "no state",
            Some(""),
            Browse::Get("/callback?code=CODE"),
            (200, good.clone()),
            "60",
            "E-AUTH-002",
            0,
        ),
        (
            "repeated state",
            Some(""),
            Browse::Get("/callback?code=CODE&state={state}&state={state}"),
            (200, good.clone()),
            "60",
            "E-AUTH-002",
            0,
        ),
        (
            "wrong path",
            Some(""),
            Browse::Get("/other?code=CODE&state={state}"),
            (200, good.clone()),
            "60",
            "E-AUTH-002",
            0,
        ),
        (
            "provider error",
            Some(""),
            Browse::Get(
                "/callback?error=access_denied&error_description=DESCRIPTION&state={state}",
            ),
            (200, good.clone()),
            "60",
            "E-AUTH-004",
            0,
        ),
        (
            "repeated code",
            Some(""),
            Browse::Get("/callback?code=CODE&code=CODE&state={state}"),
            (200, good.clone()),
            "60",
            "E-AUTH-004",
            0,
        ),
        (
            "invalid_grant",
            Some(""),
            Browse::Get("/callback?code=CODE&state={state}"),
            (400, invalid_grant),
            "60",
            "E-AUTH-004",
            1,
        ),
        (
            "no refresh token",
            Some(""),
            Browse::Get("/callback?code=CODE&state={state}"),
            (200, no_refresh),
            "60",
            "E-AUTH-004",
            1,
        ),
        (
            "timeout",
            Some(""),
            Browse::Nothing,
            (200, good),
            "1",
            "E-AUTH-003",
            0,
        ),
    ];

    for (index, (label, entry, browse, (status, body), timeout, code, token_requests)) in
        rows.into_iter().enumerate()
    {
        let provider = RecordingUpstream::with_handler(move |_, _| Reply {
            status,
            content_type: "application/json",
            body: body.to_string(),
        });
        let config = match entry {
            None => format!("credentials:\n  {SECRET_NAME}: {CLIENT_SECRET}\n"),
            Some("NO_AUTHORIZE_URL") => format!(
                "oauth:\n  {NAME}:\n    token_url: {}/token\n    client_id: {CLIENT_ID}\n",
                provider.endpoint
            ),
            Some(lines) => login_config(&provider, lines),
        };
        let home = Home::new(&config);
        // Every other row starts with a state file, which must stay as it was.
        let existing = (index % 2 == 0).then(|| {
            let path = home.write_state(NAME, &json!({"refresh_token": OLD_REFRESH}), 0o600);
            fs::read(path).unwrap()
        });

        let login = home.login(&provider, timeout);
        let state = login.url.as_ref().map(|_| login.one("state"));
        if let Browse::Get(target) = browse {
            let state = state.clone().unwrap_or_else(|| panic!("{label}: no URL"));
            let target = target
                .replace("CODE", CODE)
                .replace("DESCRIPTION", DESCRIPTION)
                .replace("{state}", &state);
            let answer = login.browse(&target);
            assert_eq!(answer.status, 400, "{label}: {}", answer.body);
            for secret in [CODE, state.as_str(), DESCRIPTION, ACCESS] {
                assert!(!answer.body.contains(secret), "{label}: {}", answer.body);
            }
        }
        let url_line = login.url_line.clone().unwrap_or_default();
        let finished = login.finish();
        assert!(
            !finished.status.success(),
            "{label}: {}",
            finished.context()
        );
        assert_eq!(
            finished.error_code(),
            Some(code),
            "{label}: {}",
            finished.context()
        );
        if label == "no authorize_url" {
            assert!(finished.stderr.contains("authorize_url"), "{label}");
        }
        if label == "no refresh token" {
            assert!(finished.stderr.contains("authorize_params"), "{label}");
        }
        assert_eq!(provider.requests().len(), token_requests, "{label}");

        let printed = format!(
            "{}{}",
            finished.stdout,
            finished.stderr.replace(&url_line, "")
        );
        for secret in [CODE, DESCRIPTION, ACCESS, REFRESH, CLIENT_SECRET] {
            assert!(!printed.contains(secret), "{label}: {printed}");
        }
        if let Some(state) = &state {
            assert!(!printed.contains(state.as_str()), "{label}: {printed}");
        }
        match &existing {
            Some(bytes) => assert_eq!(&fs::read(home.state_path(NAME)).unwrap(), bytes, "{label}"),
            None => assert!(!home.state_path(NAME).exists(), "{label}"),
        }
    }
}

/// `mur auth status` reports each configured credential's state without a value, and `mur auth
/// logout` removes only the state file, saying so, and says so again when there is none.
#[test]
fn status_and_logout_report_each_credential_without_a_value() {
    let entry = |name: &str| {
        format!("  {name}:\n    token_url: http://127.0.0.1:9/token\n    client_id: {CLIENT_ID}\n")
    };
    let config = format!(
        "oauth:\n{}{}{}{}",
        entry("D_TOKEN"),
        entry("A_TOKEN"),
        entry("B_TOKEN"),
        entry("C_TOKEN")
    );
    let home = Home::new(&config);
    // Long enough that no date, time or duration in the output holds its length.
    let token = |tag: &str| format!("{tag}-{}", "t".repeat(1517 - tag.len() - 1));
    let (access, refresh) = (token("access"), token("refresh"));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    home.write_state(
        "A_TOKEN",
        &json!({"refresh_token": refresh, "access_token": access, "expires_at": now + 3600,
                "refreshed_at": now, "scopes": ["read"]}),
        0o600,
    );
    home.write_state(
        "B_TOKEN",
        &json!({"refresh_token": refresh, "needs_sign_in": true}),
        0o600,
    );
    home.write_state("C_TOKEN", &json!({"refresh_token": refresh}), 0o644);
    let config_path = home.path().join(".murmur").join("config.yaml");
    let config_bytes = fs::read(&config_path).unwrap();
    let lock = home.state_path("A_TOKEN").with_extension("lock");
    fs::write(&lock, b"").unwrap();
    fs::set_permissions(&lock, fs::Permissions::from_mode(0o600)).unwrap();

    let assert_no_value = |output: &Output| {
        for line in text(&output.stdout)
            .lines()
            .chain(text(&output.stderr).lines())
        {
            assert!(
                !line.contains("access-t") && !line.contains("refresh-t"),
                "{line}"
            );
            assert!(
                !line
                    .split(|ch: char| !ch.is_ascii_digit())
                    .any(|n| n == "1517"),
                "{line}"
            );
        }
    };
    let first_line_of = |stdout: &str, name: &str| -> String {
        stdout
            .lines()
            .find(|line| line.starts_with(&format!("{name}  ")))
            .unwrap_or_else(|| panic!("no {name} block in {stdout}"))
            .to_string()
    };

    let status = home.run(&["auth", "status"]);
    assert!(status.status.success(), "{}", text(&status.stderr));
    assert_no_value(&status);
    let stdout = text(&status.stdout);
    let order: Vec<usize> = ["D_TOKEN", "A_TOKEN", "B_TOKEN", "C_TOKEN"]
        .iter()
        .map(|name| stdout.find(&format!("{name}  ")).unwrap())
        .collect();
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{stdout}");
    assert!(
        first_line_of(&stdout, "A_TOKEN").ends_with("  signed in"),
        "{stdout}"
    );
    assert!(stdout.contains("fresh, expires"), "{stdout}");
    assert!(
        first_line_of(&stdout, "B_TOKEN").contains("needs sign in"),
        "{stdout}"
    );
    assert!(
        first_line_of(&stdout, "C_TOKEN").contains("not usable"),
        "{stdout}"
    );
    assert!(
        first_line_of(&stdout, "D_TOKEN").ends_with("not signed in"),
        "{stdout}"
    );

    let one = home.run(&["auth", "status", "A_TOKEN"]);
    assert!(one.status.success());
    assert_no_value(&one);
    assert!(!text(&one.stdout).contains("B_TOKEN"));
    let unknown = home.run(&["auth", "status", "NOT_CONFIGURED"]);
    assert_eq!(error_code(&unknown).as_deref(), Some("E-AUTH-001"));

    let lock_bytes = fs::read(&lock).unwrap();
    let logout = home.run(&["auth", "logout", "A_TOKEN"]);
    assert!(logout.status.success(), "{}", text(&logout.stderr));
    assert!(
        text(&logout.stdout).contains("removed"),
        "{}",
        text(&logout.stdout)
    );
    assert!(!home.state_path("A_TOKEN").exists());
    assert_eq!(fs::read(&lock).unwrap(), lock_bytes);
    assert_eq!(fs::read(&config_path).unwrap(), config_bytes);
    let again = home.run(&["auth", "logout", "A_TOKEN"]);
    assert!(again.status.success());
    assert!(
        text(&again.stdout).contains("not signed in"),
        "{}",
        text(&again.stdout)
    );
    let after = home.run(&["auth", "status", "A_TOKEN"]);
    assert!(first_line_of(&text(&after.stdout), "A_TOKEN").ends_with("not signed in"));
    // A name no longer configured is still signed out.
    home.write_state("GONE_TOKEN", &json!({"refresh_token": refresh}), 0o600);
    let gone = home.run(&["auth", "logout", "GONE_TOKEN"]);
    assert!(gone.status.success());
    assert!(!home.state_path("GONE_TOKEN").exists());
    for output in [&logout, &again, &after, &gone] {
        assert_no_value(output);
    }
    // A state file logout cannot look at is a failure, not "not signed in".
    let kept = home.write_state("A_TOKEN", &json!({"refresh_token": refresh}), 0o600);
    let dir = kept.parent().unwrap();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o000)).unwrap();
    let unseen = home.run(&["auth", "logout", "A_TOKEN"]);
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(error_code(&unseen).as_deref(), Some("E-IO-003"));
    assert!(kept.exists());

    let empty = Home::new("credentials:\n  OTHER: value-one\n");
    let none = empty.run(&["auth", "status"]);
    assert!(none.status.success());
    assert_eq!(
        text(&none.stdout).lines().count(),
        1,
        "{}",
        text(&none.stdout)
    );
}

/// `mur auth status --json` reports every state and access token variant as data, in config
/// order, with the same eight keys each time; refuses as the text form does; and prints no token,
/// prefix, length or hash in either form.
#[test]
fn status_json_reports_each_state_and_the_access_token_as_data() {
    const KEYS: [&str; 8] = [
        "name",
        "state",
        "reason",
        "access",
        "fresh",
        "expires_at",
        "refreshed_at",
        "scopes",
    ];
    let names = [
        "Z_NONE",
        "A_FRESH",
        "M_NEEDS",
        "B_MODE",
        "K_NOACCESS",
        "C_EXPIRING",
        "D_UNKNOWN",
    ];
    let mut config = "oauth:\n".to_string();
    for name in names {
        config.push_str(&format!(
            "  {name}:\n    token_url: http://127.0.0.1:9/token\n    client_id: {CLIENT_ID}\n"
        ));
        // Configured scopes are not reported as granted ones.
        if name == "K_NOACCESS" {
            config.push_str("    scopes: [configured.scope]\n");
        }
    }
    let home = Home::new(&config);
    // Unique 8-character heads, and lengths no date or number in the output holds.
    let token = |head: &str, len: usize| format!("{head}{}", "q".repeat(len - head.len()));
    let (access, refresh) = (token("Qx7aCcEs", 1531), token("Qx7rEfRs", 1543));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let both = |extra: Value| {
        let mut state = json!({"refresh_token": refresh, "access_token": access});
        state
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        state
    };
    home.write_state(
        "A_FRESH",
        &both(json!({"expires_at": now + 3600, "refreshed_at": now, "scopes": ["read"]})),
        0o600,
    );
    home.write_state(
        "M_NEEDS",
        &json!({"refresh_token": refresh, "needs_sign_in": true}),
        0o600,
    );
    home.write_state("B_MODE", &both(json!({"expires_at": now + 3600})), 0o644);
    home.write_state("K_NOACCESS", &json!({"refresh_token": refresh}), 0o600);
    home.write_state(
        "C_EXPIRING",
        &both(json!({"expires_at": now + 30, "refreshed_at": now - 10,
                     "scopes": ["read", "write"]})),
        0o600,
    );
    home.write_state("D_UNKNOWN", &both(json!({})), 0o600);

    let detail = |name: &str, state: &str| {
        json!({"name": name, "state": state, "reason": null, "access": null, "fresh": false,
               "expires_at": null, "refreshed_at": null, "scopes": null})
    };
    let signed_in = |name: &str, access: &str, extra: Value| {
        let mut credential = detail(name, "signed_in");
        credential["access"] = json!(access);
        credential["fresh"] = json!(access == "fresh");
        credential
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        credential
    };
    let mut expected = vec![
        detail("Z_NONE", "not_signed_in"),
        signed_in(
            "A_FRESH",
            "fresh",
            json!({"expires_at": now + 3600, "refreshed_at": now, "scopes": ["read"]}),
        ),
        detail("M_NEEDS", "needs_sign_in"),
        detail("B_MODE", "not_usable"),
        signed_in("K_NOACCESS", "none", json!({})),
        signed_in(
            "C_EXPIRING",
            "expiring",
            json!({"expires_at": now + 30, "refreshed_at": now - 10, "scopes": ["read", "write"]}),
        ),
        signed_in("D_UNKNOWN", "expiry_unknown", json!({})),
    ];

    let hash = |value: &str| {
        Sha256::digest(value.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let forbidden: Vec<String> = [&access, &refresh]
        .iter()
        .flat_map(|value| [value[..8].to_string(), hash(value)])
        .collect();
    let lengths = [access.len().to_string(), refresh.len().to_string()];
    let assert_no_value = |output: &Output| {
        for line in text(&output.stdout)
            .lines()
            .chain(text(&output.stderr).lines())
        {
            for value in &forbidden {
                assert!(!line.contains(value.as_str()), "{line}");
            }
            assert!(
                !line
                    .split(|ch: char| !ch.is_ascii_digit())
                    .any(|n| lengths.iter().any(|length| n == length)),
                "{line}"
            );
        }
    };
    // Each credential's keys as the output lists them, which a parsed `Value` does not keep.
    let keys_in_order = |stdout: &str| -> Vec<Vec<String>> {
        let keys: Vec<String> = stdout
            .lines()
            .filter_map(|line| {
                let (key, _) = line.trim_start().strip_prefix('"')?.split_once("\": ")?;
                (key != "credentials").then(|| key.to_string())
            })
            .collect();
        keys.chunks(KEYS.len()).map(<[String]>::to_vec).collect()
    };
    let credentials = |output: &Output| -> Vec<Value> {
        assert!(output.status.success(), "{}", text(&output.stderr));
        assert_no_value(output);
        let stdout = text(&output.stdout);
        let object: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(object.as_object().unwrap().len(), 1, "{stdout}");
        let credentials = object["credentials"].as_array().unwrap().clone();
        let keys = keys_in_order(&stdout);
        assert_eq!(keys.len(), credentials.len(), "{stdout}");
        for keys in keys {
            assert_eq!(keys, KEYS, "{stdout}");
        }
        credentials
    };

    let all = credentials(&home.run(&["auth", "status", "--json"]));
    let reason = &all[3]["reason"];
    assert!(
        reason.as_str().is_some_and(|reason| !reason.is_empty()),
        "{reason}"
    );
    expected[3]["reason"] = reason.clone();
    assert_eq!(all, expected);
    for (name, credential) in names.iter().zip(&expected) {
        let one = credentials(&home.run(&["auth", "status", name, "--json"]));
        assert_eq!(one, std::slice::from_ref(credential), "{name}");
        let text_form = home.run(&["auth", "status", name]);
        assert!(text_form.status.success());
        assert_no_value(&text_form);
    }
    assert_no_value(&home.run(&["auth", "status"]));

    let unknown = home.run(&["auth", "status", "NOT_CONFIGURED", "--json"]);
    assert_eq!(unknown.status.code(), Some(1));
    assert_eq!(error_code(&unknown).as_deref(), Some("E-AUTH-001"));
    assert!(unknown.stdout.is_empty(), "{}", text(&unknown.stdout));

    let empty = Home::new("credentials:\n  OTHER: value-one\n");
    let none = empty.run(&["auth", "status", "--json"]);
    assert!(none.status.success(), "{}", text(&none.stderr));
    let object: Value = serde_json::from_str(&text(&none.stdout)).unwrap();
    assert_eq!(object, json!({"credentials": []}));
}

// ── login --artifact ─────────────────────────────────────────────────────────

const GATEWAY_NAME: &str = "GOOGLE_CALENDAR_TOKEN";
const CALENDAR_SCOPE: &str = "https://www.googleapis.com/auth/calendar.readonly";
/// The operator's config before any `--artifact` run: a key the write must keep, and a comment.
const OPERATOR_CONFIG: &str =
    "# the operator's own config\ncredentials:\n  OTHER_KEY: other-key-146d\n";

/// An `oauth2` method with `supplied_by: gateway` for `credential`, signing in at `base`.
fn gateway_block(credential: &str, base: &str, scope: &str) -> String {
    format!(
        "auth:\n  requirement: required\n  methods:\n    - kind: oauth2\n      \
         credential: {credential}\n      endpoint: https://www.googleapis.com\n      \
         scopes: [\"{scope}\"]\n      supplied_by: gateway\n      \
         authorize_url: {base}/authorize\n      token_url: {base}/token\n      \
         authorize_params:\n        access_type: offline\n        prompt: consent\n\
         upstream_auth:\n  header: Authorization\n  value: \"Bearer {{key}}\"\n"
    )
}

impl Home {
    /// `mur build` of a tool named `name` declaring `block`, then `mur install -g --no-precompile`
    /// of it into this home.
    fn install_tool(&self, name: &str, version: &str, block: &str) {
        let source = self.path().join("src").join(format!("{name}-{version}"));
        fs::create_dir_all(&source).unwrap();
        fs::write(
            source.join("murmur.yaml"),
            format!(
                "name: {name}\nversion: {version}\nruntime: tool\nrequires_files:\n  - \
                 tool.wasm\n{block}"
            ),
        )
        .unwrap();
        fs::write(source.join("tool.wasm"), b"\0asm").unwrap();
        let zip = self
            .path()
            .join("src")
            .join(format!("{name}-{version}.mur.zip"));
        let built = self.run(&[
            "build",
            source.to_str().unwrap(),
            "--output",
            zip.to_str().unwrap(),
        ]);
        assert!(built.status.success(), "{}", text(&built.stderr));
        self.install_zip(&zip);
    }

    fn install_zip(&self, zip: &std::path::Path) {
        let installed = self.run(&["install", "-g", "--no-precompile", zip.to_str().unwrap()]);
        assert!(installed.status.success(), "{}", text(&installed.stderr));
    }

    fn config_path(&self) -> PathBuf {
        self.path().join(".murmur").join("config.yaml")
    }

    /// The files under `~/.murmur/oauth/` that are state files.
    fn state_files(&self) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(self.path().join(".murmur").join("oauth")) else {
            return Vec::new();
        };
        entries
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .collect()
    }

    /// `mur auth login` with `args` after `login`, no proxy in the environment.
    fn artifact_login(&self, args: &[&str], authorize_prefix: &str) -> Login {
        let mut command = self.mur();
        command.args(["auth", "login"]).args(args);
        for proxy in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
        ] {
            command.env_remove(proxy);
        }
        Login::start(command, authorize_prefix)
    }
}

/// One `--artifact` refusal row: config, args after `login`, exit code, error code, texts the
/// output holds.
type ArtifactRefusalRow<'a> = (&'a str, Vec<&'a str>, i32, Option<&'a str>, &'a [&'a str]);

/// Every refusal of `--artifact` and `--client-id`: each exits with its code, leaves the config
/// byte for byte, writes no state file, never prints the client id given on the flag and lets no
/// control character out of an artifact's manifest.
#[test]
fn login_with_artifact_refuses_without_writing() {
    const ON_FLAG: &str = "id-on-flag-146d";
    let home = Home::new(OPERATOR_CONFIG);
    let gateway = gateway_block(GATEWAY_NAME, "https://127.0.0.1:9", CALENDAR_SCOPE);
    let controller = format!(
        "auth:\n  requirement: required\n  methods:\n    - kind: oauth2\n      \
         credential: {GATEWAY_NAME}\n      supplied_by: controller\n\
         upstream_auth:\n  header: Authorization\n  value: \"Bearer {{key}}\"\n"
    );
    home.install_tool("gateway-oauth", "0.1.0", &gateway);
    home.install_tool("controller-oauth", "0.1.0", &controller);
    home.install_tool(
        "spaced-scope",
        "0.1.0",
        &gateway_block(GATEWAY_NAME, "https://127.0.0.1:9", "read write"),
    );
    // The highest version by semver declares no sign in; the highest by text does.
    home.install_tool("two-versions", "0.9.0", &gateway);
    home.install_tool("two-versions", "0.10.0", &controller);
    // A method key that sets the terminal title and forges a diagnostic line.
    let hostile = home.path().join("hostile-key.mur.zip");
    write_zip(
        &hostile,
        "name: hostile-key\nversion: 0.1.0\nruntime: tool\nrequires_files:\n  - tool.wasm\n\
         auth:\n  requirement: required\n  methods:\n    - kind: oauth2\n      \
         credential: GOOGLE_CALENDAR_TOKEN\n      \"\\e]0;title\\a\\nerror[E-FORGED]\": 1\n",
        &[("tool.wasm", b"\0asm")],
    );
    home.install_zip(&hostile);
    let existing = format!(
        "{OPERATOR_CONFIG}oauth:\n  {GATEWAY_NAME}:\n    token_url: https://127.0.0.1:9/token\n    \
         authorize_url: https://127.0.0.1:9/authorize\n    client_id: id-in-config-146d\n"
    );

    let rows: [ArtifactRefusalRow; 10] = [
        (
            OPERATOR_CONFIG,
            vec![GATEWAY_NAME, "--artifact", "local/gateway-oauth"],
            1,
            Some("E-AUTH-001"),
            &["--client-id <client id>", "registering an app"],
        ),
        (
            OPERATOR_CONFIG,
            vec![
                GATEWAY_NAME,
                "--artifact",
                "local/not-installed",
                "--client-id",
                ON_FLAG,
            ],
            1,
            Some("E-AUTH-006"),
            &[],
        ),
        (
            OPERATOR_CONFIG,
            vec![
                GATEWAY_NAME,
                "--artifact",
                "local/controller-oauth",
                "--client-id",
                ON_FLAG,
            ],
            1,
            Some("E-AUTH-006"),
            &["supplied_by: gateway"],
        ),
        (
            OPERATOR_CONFIG,
            vec![
                "OTHER_TOKEN",
                "--artifact",
                "local/gateway-oauth",
                "--client-id",
                ON_FLAG,
            ],
            1,
            Some("E-AUTH-006"),
            &[],
        ),
        (
            OPERATOR_CONFIG,
            vec![
                GATEWAY_NAME,
                "--artifact",
                "local/spaced-scope",
                "--client-id",
                ON_FLAG,
            ],
            1,
            Some("E-AUTH-006"),
            &["auth.methods[0].scopes[0]"],
        ),
        (
            OPERATOR_CONFIG,
            vec![
                GATEWAY_NAME,
                "--artifact",
                "local/gateway-oauth",
                "--client-id",
                "",
            ],
            1,
            Some("E-AUTH-001"),
            &[],
        ),
        (
            &existing,
            vec![
                GATEWAY_NAME,
                "--artifact",
                "local/gateway-oauth",
                "--client-id",
                ON_FLAG,
            ],
            1,
            Some("E-AUTH-001"),
            &["oauth.GOOGLE_CALENDAR_TOKEN.client_id"],
        ),
        (
            OPERATOR_CONFIG,
            vec![
                GATEWAY_NAME,
                "--artifact",
                "local/two-versions",
                "--client-id",
                ON_FLAG,
            ],
            1,
            Some("E-AUTH-006"),
            &["local/two-versions@0.10.0"],
        ),
        (
            OPERATOR_CONFIG,
            vec![
                GATEWAY_NAME,
                "--artifact",
                "local/hostile-key",
                "--client-id",
                ON_FLAG,
            ],
            1,
            Some("E-AUTH-006"),
            &["auth.methods[0]."],
        ),
        (
            OPERATOR_CONFIG,
            vec![GATEWAY_NAME, "--client-id", ON_FLAG],
            2,
            None,
            &[],
        ),
    ];
    for (config, args, exit, code, holds) in rows {
        fs::write(home.config_path(), config).unwrap();
        let before = fs::read(home.config_path()).unwrap();
        let mut full = vec!["auth", "login"];
        full.extend(&args);
        full.extend(["--no-browser", "--timeout", "5"]);
        let output = home.run(&full);
        let printed = format!("{}{}", text(&output.stdout), text(&output.stderr));
        assert_eq!(output.status.code(), Some(exit), "{args:?}: {printed}");
        if let Some(code) = code {
            assert_eq!(
                error_code(&output).as_deref(),
                Some(code),
                "{args:?}: {printed}"
            );
        }
        for text in holds {
            assert!(
                printed.contains(text),
                "{args:?}: {text:?} not in {printed}"
            );
        }
        assert!(
            !printed.contains(['\u{1b}', '\u{7}'])
                && !printed
                    .lines()
                    .any(|line| line.starts_with("error[E-FORGED]")),
            "{args:?}: {printed:?}"
        );
        assert!(
            !printed.contains(ON_FLAG),
            "{args:?} echoes --client-id: {printed}"
        );
        assert_eq!(
            fs::read(home.config_path()).unwrap(),
            before,
            "{args:?}: {printed}"
        );
        assert!(home.state_files().is_empty(), "{args:?}");
    }
}

/// `--artifact` with no entry writes `oauth.NAME` from the declaration and signs in at the
/// declared URLs; with an entry it uses that entry unchanged and signs in.
///
/// A manifest's sign-in URLs are `https` only and `mur` trusts only the public roots built into
/// it, so no test can finish a sign in at a declared URL. The first half proves each leg uses the
/// declared values: the entry written holds them, the authorize URL starts with the declared one,
/// and the token request arrives as a TLS handshake on the declared `token_url`'s port. The
/// second half points the entry at the loopback `http` fake provider and signs in for real.
#[test]
fn login_with_artifact_writes_the_declared_entry_and_signs_in() {
    const CLIENT: &str = "client-id-marker-146d";
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let first_bytes: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
    let recorded = Arc::clone(&first_bytes);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                .unwrap();
            let mut buffer = [0u8; 512];
            let read = std::io::Read::read(&mut stream, &mut buffer).unwrap_or(0);
            recorded.lock().unwrap().push(buffer[..read].to_vec());
        }
    });
    let declared = format!("https://127.0.0.1:{port}");
    let home = Home::new(OPERATOR_CONFIG);
    home.install_tool(
        "gateway-oauth",
        "0.1.0",
        &gateway_block(GATEWAY_NAME, &declared, CALENDAR_SCOPE),
    );

    // First half: no entry. The declaration is written, and each leg uses it.
    let login = home.artifact_login(
        &[
            GATEWAY_NAME,
            "--artifact",
            "local/gateway-oauth",
            "--client-id",
            CLIENT,
            "--no-browser",
            "--timeout",
            "30",
        ],
        &format!("{declared}/authorize"),
    );
    assert!(
        login.url.is_some(),
        "no authorize URL at {declared}/authorize"
    );
    assert_eq!(login.one("client_id"), CLIENT);
    assert_eq!(login.one("scope"), CALENDAR_SCOPE);
    assert_eq!(login.one("access_type"), "offline");
    assert_eq!(login.one("prompt"), "consent");
    let state = login.one("state");
    login.browse(&format!("/callback?code={CODE}&state={state}"));
    let finished = login.finish();
    assert!(!finished.status.success(), "{}", finished.context());
    assert_eq!(
        finished.error_code(),
        Some("E-AUTH-004"),
        "{}",
        finished.context()
    );
    assert!(
        finished.stderr.contains("127.0.0.1"),
        "{}",
        finished.context()
    );
    let connections = first_bytes.lock().unwrap().clone();
    assert_eq!(connections.len(), 1, "{connections:?}");
    assert_eq!(
        connections[0].first(),
        Some(&0x16),
        "not a TLS handshake: {connections:?}"
    );
    assert!(home.state_files().is_empty());

    let written: serde_norway::Value =
        serde_norway::from_slice(&fs::read(home.config_path()).unwrap()).unwrap();
    assert_eq!(written["credentials"]["OTHER_KEY"], "other-key-146d");
    let entry = &written["oauth"][GATEWAY_NAME];
    assert_eq!(entry["token_url"], format!("{declared}/token").as_str());
    assert_eq!(
        entry["authorize_url"],
        format!("{declared}/authorize").as_str()
    );
    assert_eq!(entry["client_id"], CLIENT);
    assert_eq!(entry["scopes"][0], CALENDAR_SCOPE);
    assert_eq!(entry["authorize_params"]["access_type"], "offline");
    assert_eq!(entry["authorize_params"]["prompt"], "consent");
    assert!(entry.get("client_secret").is_none(), "{entry:?}");
    for key in [
        "token_url",
        "authorize_url",
        "authorize_params.access_type",
        "authorize_params.prompt",
        "scopes",
        "client_id",
    ] {
        let named = format!("oauth.{GATEWAY_NAME}.{key}");
        assert!(
            finished.stderr.contains(&named),
            "{named}: {}",
            finished.context()
        );
    }
    let status = home.run(&["auth", "status", GATEWAY_NAME]);
    assert!(status.status.success(), "{}", text(&status.stderr));
    assert!(text(&status.stdout).contains(GATEWAY_NAME));

    // Second half: the entry exists, pointing at the fake provider. It is used as it is.
    let provider = RecordingUpstream::with_handler(|_, _| {
        Reply::json(
            json!({"access_token": ACCESS, "refresh_token": REFRESH, "expires_in": 3600})
                .to_string(),
        )
    });
    for field in ["token_url", "authorize_url"] {
        let path = field.trim_end_matches("_url");
        let set = home.run(&[
            "config",
            "set",
            "-g",
            &format!("oauth.{GATEWAY_NAME}.{field}"),
            &format!("{}/{path}", provider.endpoint),
        ]);
        assert!(set.status.success(), "{}", text(&set.stderr));
    }
    let before = fs::read(home.config_path()).unwrap();
    let login = home.artifact_login(
        &[
            GATEWAY_NAME,
            "--artifact",
            "local/gateway-oauth",
            "--no-browser",
            "--timeout",
            "30",
        ],
        &format!("{}/authorize", provider.endpoint),
    );
    assert!(login.url.is_some(), "no authorize URL at the fake provider");
    let state = login.one("state");
    let answer = login.browse(&format!("/callback?code={CODE}&state={state}"));
    assert_eq!(answer.status, 200, "{}", answer.body);
    let finished = login.finish();
    assert!(finished.status.success(), "{}", finished.context());
    assert_eq!(fs::read(home.config_path()).unwrap(), before);
    assert!(
        finished
            .stderr
            .contains("existing oauth.GOOGLE_CALENDAR_TOKEN entry"),
        "{}",
        finished.context()
    );
    let lines: Vec<&str> = finished.stdout.lines().collect();
    assert_eq!(lines.len(), 1, "{}", finished.context());
    assert!(
        lines[0].starts_with("Signed in to GOOGLE_CALENDAR_TOKEN"),
        "{}",
        lines[0]
    );

    let path = home.state_path(GATEWAY_NAME);
    assert_eq!(mode(&path), 0o600);
    let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["access_token"], ACCESS);
    assert_eq!(saved["refresh_token"], REFRESH);
    let posts = provider.requests();
    assert_eq!(posts.len(), 1);
    let form: std::collections::BTreeMap<String, String> =
        url::form_urlencoded::parse(&posts[0].body)
            .into_owned()
            .collect();
    let printed = format!("{}{}", finished.stdout, finished.stderr);
    for secret in [ACCESS, REFRESH, CODE, form["code_verifier"].as_str()] {
        assert!(!printed.contains(secret), "printed a secret: {printed}");
    }
}

// ── configure ────────────────────────────────────────────────────────────────

/// The config every `configure` test starts from: a credential, a registry and a hand-written
/// entry the command must keep.
const CONFIGURE_BASE: &str = "credentials:\n  GW_OAUTH_SECRET: gwk-d9fdfd93-held-secret-marker\n\
     registry:\n  index_url: https://example.com/i.json\noauth:\n  OTHER_KEY:\n    token_url: \
     http://127.0.0.1:9/other-token\n    client_id: other-client\n";
/// A client secret given where a credential name belongs.
const SECRET_MARKER: &str = "gwk-d9fdfd93-client-secret-marker";
const TOKEN_URL: &str = "http://127.0.0.1:9/token";

impl Home {
    /// `mur auth configure` with `args` after `configure`, and `stdin` piped in when given.
    fn configure(&self, args: &[&str], stdin: Option<&[u8]>) -> Output {
        let mut command = self.mur();
        command.args(["auth", "configure"]).args(args);
        let Some(stdin) = stdin else {
            return command.stdin(Stdio::null()).output().unwrap();
        };
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A refusal before stdin is read closes the pipe.
        let _ = child.stdin.take().unwrap().write_all(stdin);
        child.wait_with_output().unwrap()
    }

    fn config_yaml(&self) -> serde_norway::Value {
        serde_norway::from_slice(&fs::read(self.config_path()).unwrap()).unwrap()
    }
}

/// `oauth.<name>` of `config`, as written.
fn oauth_entry(config: &serde_norway::Value, name: &str) -> serde_norway::Value {
    config["oauth"][name].clone()
}

fn yaml(text: &str) -> serde_norway::Value {
    serde_norway::from_str(text).unwrap()
}

/// One `configure` writes a whole entry from the flags or from stdin, keeps every other key, and
/// replaces an existing entry only with `--force`, whole.
#[test]
fn configure_writes_one_whole_entry_and_replaces_one_only_with_force() {
    let home = Home::new(CONFIGURE_BASE);
    let config_path = home.config_path();
    let base = home.config_yaml();

    let wrote = home.configure(
        &[
            NAME,
            "--token-url",
            TOKEN_URL,
            "--client-id",
            CLIENT_ID,
            "--client-secret-ref",
            SECRET_NAME,
            "--scope",
            "a",
            "--scope",
            "b",
            "--authorize-url",
            "http://127.0.0.1:9/authorize",
            "--authorize-param",
            "access_type=offline",
        ],
        None,
    );
    assert!(wrote.status.success(), "{}", text(&wrote.stderr));
    let stdout = text(&wrote.stdout);
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    assert!(stdout.contains(&format!("oauth.{NAME}")), "{stdout}");
    for value in [CLIENT_ID, TOKEN_URL, SECRET_NAME, "offline"] {
        assert!(!stdout.contains(value), "printed a value: {stdout}");
    }
    assert_eq!(mode(&config_path), 0o600);
    let config = home.config_yaml();
    assert_eq!(
        oauth_entry(&config, NAME),
        yaml(&format!(
            "token_url: {TOKEN_URL}\nclient_id: {CLIENT_ID}\nclient_secret: ${{{SECRET_NAME}}}\n\
             scopes: [a, b]\nauthorize_url: http://127.0.0.1:9/authorize\n\
             authorize_params:\n  access_type: offline\n"
        ))
    );
    for key in ["credentials", "registry"] {
        assert_eq!(config[key], base[key], "{key}");
    }
    assert_eq!(
        oauth_entry(&config, "OTHER_KEY"),
        oauth_entry(&base, "OTHER_KEY")
    );
    let status = home.run(&["auth", "status", NAME]);
    assert!(status.status.success(), "{}", text(&status.stderr));
    let secret = home.run(&[
        "config",
        "get",
        "-g",
        &format!("oauth.{NAME}.client_secret"),
    ]);
    assert_eq!(text(&secret.stdout).trim(), format!("${{{SECRET_NAME}}}"));
    let beta = home.run(&["beta", "list"]);
    assert!(beta.status.success(), "{}", text(&beta.stderr));

    // `${NAME}` on the flag writes the same value; --json names the entry and the file.
    let wrote = home.configure(
        &[
            "SECOND_KEY",
            "--token-url",
            TOKEN_URL,
            "--client-id",
            CLIENT_ID,
            "--client-secret-ref",
            &format!("${{{SECRET_NAME}}}"),
            "--json",
        ],
        None,
    );
    assert!(wrote.status.success(), "{}", text(&wrote.stderr));
    let report: Value = serde_json::from_slice(&wrote.stdout).unwrap();
    assert_eq!(
        report,
        json!({"name": "SECOND_KEY", "replaced": false, "config": config_path.to_str().unwrap()})
    );
    assert_eq!(
        oauth_entry(&home.config_yaml(), "SECOND_KEY"),
        yaml(&format!(
            "token_url: {TOKEN_URL}\nclient_id: {CLIENT_ID}\nclient_secret: ${{{SECRET_NAME}}}\n"
        ))
    );

    // The same entry from one JSON object on stdin.
    let piped = format!(
        r#"{{"token_url":"{TOKEN_URL}","client_id":"{CLIENT_ID}","client_secret":"${{{SECRET_NAME}}}","scopes":["a"]}}"#
    );
    let wrote = home.configure(
        &["GW_STDIN_KEY", "--stdin", "--json"],
        Some(piped.as_bytes()),
    );
    assert!(wrote.status.success(), "{}", text(&wrote.stderr));
    let report: Value = serde_json::from_slice(&wrote.stdout).unwrap();
    assert_eq!(report["replaced"], false);
    assert_eq!(
        oauth_entry(&home.config_yaml(), "GW_STDIN_KEY"),
        yaml(&format!(
            "token_url: {TOKEN_URL}\nclient_id: {CLIENT_ID}\nclient_secret: ${{{SECRET_NAME}}}\n\
             scopes: [a]\n"
        ))
    );

    // --stdin with a field flag is a usage error that writes nothing.
    let before = fs::read(&config_path).unwrap();
    let both = home.configure(
        &["THIRD_KEY", "--stdin", "--client-id", CLIENT_ID],
        Some(piped.as_bytes()),
    );
    assert_eq!(both.status.code(), Some(2), "{}", text(&both.stderr));
    assert_eq!(fs::read(&config_path).unwrap(), before);

    // An existing entry is refused without --force, and the file stays as it was.
    let again = home.configure(
        &[
            NAME,
            "--token-url",
            TOKEN_URL,
            "--client-id",
            "another-client",
        ],
        None,
    );
    assert_eq!(again.status.code(), Some(1));
    assert_eq!(error_code(&again).as_deref(), Some("E-AUTH-008"));
    assert!(again.stdout.is_empty());
    assert_eq!(fs::read(&config_path).unwrap(), before);

    // --force replaces the whole entry: fields not given are gone.
    let forced = home.configure(
        &[
            NAME,
            "--token-url",
            TOKEN_URL,
            "--client-id",
            "another-client",
            "--force",
            "--json",
        ],
        None,
    );
    assert!(forced.status.success(), "{}", text(&forced.stderr));
    let report: Value = serde_json::from_slice(&forced.stdout).unwrap();
    assert_eq!(report["replaced"], true);
    let config = home.config_yaml();
    assert_eq!(
        oauth_entry(&config, NAME),
        yaml(&format!(
            "token_url: {TOKEN_URL}\nclient_id: another-client\n"
        ))
    );
    for key in ["credentials", "registry"] {
        assert_eq!(config[key], base[key], "{key}");
    }
    assert_eq!(
        oauth_entry(&config, "OTHER_KEY"),
        oauth_entry(&base, "OTHER_KEY")
    );
    let forced = home.configure(
        &[
            NAME,
            "--token-url",
            TOKEN_URL,
            "--client-id",
            CLIENT_ID,
            "--force",
        ],
        None,
    );
    assert!(forced.status.success(), "{}", text(&forced.stderr));
    assert!(text(&forced.stdout).starts_with("Replaced"));
}

/// One refused `configure` row: the config before (`None`: no file), the args after
/// `configure`, stdin, and the code it gives.
type ConfigureRefusalRow = (Option<String>, Vec<String>, Option<Vec<u8>>, &'static str);

/// Every input that is not one whole, valid entry, and every config the entry cannot be written
/// into, is refused with its code: the config is left byte for byte (or absent), stdout is empty,
/// and no value given reaches the output or any file. A malformed entry is repaired by `--force`.
#[test]
fn configure_refuses_bad_input_without_writing_or_echoing_it() {
    let base = Some(CONFIGURE_BASE.to_string());
    let broken = Some(format!(
        "{CONFIGURE_BASE}  BROKEN:\n    token_url: http://127.0.0.1:9/token\n"
    ));
    let args = |args: &[&str]| args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
    let valid = |name: &str| args(&[name, "--token-url", TOKEN_URL, "--client-id", CLIENT_ID]);
    let with = |extra: &[&str]| [valid(NAME), args(extra)].concat();
    let stdin = |json: &str| Some(json.as_bytes().to_vec());
    let marker_url = format!("http://example.com/{SECRET_MARKER}");
    let marker_query = format!("https://x/t?q={SECRET_MARKER}");
    let marker_scope = format!("{SECRET_MARKER} b");
    let reserved = format!("client_id={SECRET_MARKER}");
    let repeated = format!("access_type={SECRET_MARKER}");
    let over = format!(
        r#"{{"token_url":"{TOKEN_URL}","client_id":"{CLIENT_ID}","pad":"{SECRET_MARKER}{}"}}"#,
        "x".repeat(64 * 1024)
    );

    let rows: Vec<ConfigureRefusalRow> = vec![
        (
            base.clone(),
            args(&[NAME, "--client-id", CLIENT_ID]),
            None,
            "E-AUTH-007",
        ),
        (
            base.clone(),
            args(&[NAME, "--token-url", TOKEN_URL]),
            None,
            "E-AUTH-007",
        ),
        (
            None,
            args(&[NAME, "--token-url", TOKEN_URL]),
            None,
            "E-AUTH-007",
        ),
        (
            base.clone(),
            args(&[NAME, "--token-url", &marker_url, "--client-id", CLIENT_ID]),
            None,
            "E-AUTH-007",
        ),
        (
            base.clone(),
            args(&[NAME, "--token-url", &marker_query, "--client-id", CLIENT_ID]),
            None,
            "E-AUTH-007",
        ),
        (
            base.clone(),
            with(&["--scope", &marker_scope]),
            None,
            "E-AUTH-007",
        ),
        (
            base.clone(),
            with(&["--authorize-param", &reserved]),
            None,
            "E-AUTH-007",
        ),
        (
            base.clone(),
            with(&["--authorize-param", SECRET_MARKER]),
            None,
            "E-AUTH-007",
        ),
        (
            base.clone(),
            with(&[
                "--authorize-param",
                &repeated,
                "--authorize-param",
                &repeated,
            ]),
            None,
            "E-AUTH-007",
        ),
        (
            base.clone(),
            with(&["--client-secret-ref", SECRET_MARKER]),
            None,
            "E-AUTH-007",
        ),
        (base.clone(), valid("lower_case"), None, "E-AUTH-001"),
        (
            base.clone(),
            args(&[NAME, "--stdin"]),
            stdin("[]"),
            "E-AUTH-007",
        ),
        (
            base.clone(),
            args(&[NAME, "--stdin"]),
            stdin(&format!(r#"{{"token_url":"{TOKEN_URL}","client_id":5}}"#)),
            "E-AUTH-007",
        ),
        (
            base.clone(),
            args(&[NAME, "--stdin"]),
            stdin(&format!(
                r#"{{"token_url":"{TOKEN_URL}","client_id":"{CLIENT_ID}","refresh_token":"{SECRET_MARKER}"}}"#
            )),
            "E-AUTH-007",
        ),
        (
            base.clone(),
            args(&[NAME, "--stdin"]),
            stdin(&format!(r#"{{"token_url": {SECRET_MARKER}"#)),
            "E-AUTH-007",
        ),
        (
            base.clone(),
            args(&[NAME, "--stdin"]),
            stdin(&over),
            "E-AUTH-007",
        ),
        (
            base.clone(),
            args(&[NAME, "--stdin"]),
            stdin(&format!(
                r#"{{"token_url":"{TOKEN_URL}","client_id":"{CLIENT_ID}","client_secret":"{SECRET_MARKER}"}}"#
            )),
            "E-AUTH-007",
        ),
        (
            base.clone(),
            args(&[NAME, "--stdin"]),
            stdin(&format!(
                r#"{{"token_url":"{TOKEN_URL}","client_id":"{CLIENT_ID}","client_secret":"{SECRET_NAME}"}}"#
            )),
            "E-AUTH-007",
        ),
        (broken.clone(), valid(NAME), None, "E-CFG-007"),
        (
            Some("oauth: [x]\n".to_string()),
            valid(NAME),
            None,
            "E-CFG-007",
        ),
        (
            Some("credentials: [\n".to_string()),
            valid(NAME),
            None,
            "E-IO-003",
        ),
    ];

    for (config, args, stdin, code) in &rows {
        let home = Home::new(config.as_deref().unwrap_or_default());
        let config_path = home.config_path();
        if config.is_none() {
            fs::remove_file(&config_path).unwrap();
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let label = format!("{args:?} {:?}", stdin.as_ref().map(|s| s.len()));
        let output = home.configure(&args, stdin.as_deref());
        assert_eq!(
            output.status.code(),
            Some(1),
            "{label}: {}",
            text(&output.stderr)
        );
        assert_eq!(
            error_code(&output).as_deref(),
            Some(*code),
            "{label}: {}",
            text(&output.stderr)
        );
        assert!(
            output.stdout.is_empty(),
            "{label}: {}",
            text(&output.stdout)
        );
        match config {
            Some(config) => assert_eq!(
                text(&fs::read(&config_path).unwrap()),
                config.as_str(),
                "{label}"
            ),
            None => assert!(!config_path.exists(), "{label}"),
        }
        for stream in [&output.stdout, &output.stderr] {
            assert!(!text(stream).contains(SECRET_MARKER), "{label}: echoed");
        }
        assert!(
            files_containing(home.path(), SECRET_MARKER.as_bytes()).is_empty(),
            "{label}: written"
        );
    }

    // --force replaces a malformed entry, after which every reader loads the config again.
    let home = Home::new(broken.as_deref().unwrap());
    let refused = home.run(&["beta", "list"]);
    assert_eq!(error_code(&refused).as_deref(), Some("E-CFG-007"));
    let mut repair = valid("BROKEN");
    repair.push("--force".to_string());
    let repair: Vec<&str> = repair.iter().map(String::as_str).collect();
    let repaired = home.configure(&repair, None);
    assert!(repaired.status.success(), "{}", text(&repaired.stderr));
    let listed = home.run(&["beta", "list"]);
    assert!(listed.status.success(), "{}", text(&listed.stderr));
}

/// A reader that loads the config over and over while `configure` adds and replaces entries never
/// sees one half written.
#[test]
fn configure_never_shows_a_reader_a_partial_entry() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    const ENTRIES: usize = 30;
    let home = Arc::new(Home::new(CONFIGURE_BASE));
    let writing = Arc::new(AtomicBool::new(true));
    let reads_while_writing = Arc::new(AtomicUsize::new(0));
    let (started, reader_started) = std::sync::mpsc::channel();

    let reader = {
        let (home, writing, reads) = (home.clone(), writing.clone(), reads_while_writing.clone());
        std::thread::spawn(move || {
            let mut refusals = Vec::new();
            let _ = started.send(());
            while writing.load(Ordering::Acquire) {
                let output = home.run(&["beta", "list"]);
                if !output.status.success() || text(&output.stderr).contains("E-CFG-007") {
                    refusals.push(text(&output.stderr));
                }
                if writing.load(Ordering::Acquire) {
                    reads.fetch_add(1, Ordering::Relaxed);
                }
            }
            refusals
        })
    };
    reader_started.recv().unwrap();

    for index in 0..ENTRIES {
        let id = format!("id-{index}");
        let name = format!("PROBE_{index}");
        let wrote = home.configure(&[&name, "--token-url", TOKEN_URL, "--client-id", &id], None);
        assert!(wrote.status.success(), "{name}: {}", text(&wrote.stderr));
        if index > 0 {
            let id = format!("id-0-{index}");
            let forced = home.configure(
                &[
                    "PROBE_0",
                    "--token-url",
                    TOKEN_URL,
                    "--client-id",
                    &id,
                    "--force",
                ],
                None,
            );
            assert!(forced.status.success(), "{}", text(&forced.stderr));
        }
    }
    writing.store(false, Ordering::Release);
    let refusals = reader.join().unwrap();

    assert!(refusals.is_empty(), "a reader was refused: {refusals:?}");
    let reads = reads_while_writing.load(Ordering::Relaxed);
    assert!(
        reads >= 2,
        "only {reads} reads finished while configure ran"
    );
    let status = home.run(&["auth", "status", "--json"]);
    assert!(status.status.success(), "{}", text(&status.stderr));
    let report: Value = serde_json::from_slice(&status.stdout).unwrap();
    let probes = report["credentials"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|credential| credential["name"].as_str().unwrap().starts_with("PROBE_"))
        .count();
    assert_eq!(probes, ENTRIES);
}
