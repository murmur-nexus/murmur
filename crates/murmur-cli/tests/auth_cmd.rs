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
