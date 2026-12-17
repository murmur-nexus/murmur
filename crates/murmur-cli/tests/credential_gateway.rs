//! The credential gateway for any artifact: a tool, hook or driver whose operator entry declares
//! `gateway: {endpoint, api_key}` reaches that upstream through the runtime, which attaches the
//! operator's key the way the artifact's own `upstream_auth:` block says. The artifact never
//! holds the key.
//!
//! Driven through the real `mur` binary against recording upstreams on loopback, so every
//! assertion is about bytes that crossed a socket or a file the session wrote.

use crate::common;

use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::unix::{fs::PermissionsExt, process::ExitStatusExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
};

use assert_cmd::Command;
use common::leaks::{files_containing, hex, sha256_hex};
use common::recording_upstream::{RecordingUpstream, Reply};
use murmur_artifact::tool_name_of;
use serde_json::{json, Value};
use tempfile::TempDir;

// Every artifact here is installed from a `.mur.zip`, so each is named in the `local` scope.
const TOOL: &str = "local/gateway-probe";
/// The same component installed under a second name, whose entry declares no `gateway:`.
const TOOL_B: &str = "local/gateway-probe-b";
const HOOK: &str = "local/gateway-probe-hook";
const DRIVER: &str = "local/murmur-driver-anthropic";
const VERSION: &str = "0.1.0";

/// The key the operator holds. Assembled so no source line carries a credential-shaped literal.
const MARKER: &str = "gwk-2a94f6c1-probe-marker";
const ROTATED_MARKER: &str = "gwk-2a94f6c1-rotated-marker";
const DRIVER_MARKER: &str = "gwk-2a94f6c1-driver-marker";
const CREDENTIAL: &str = "GW_PROBE_KEY";
const DRIVER_CREDENTIAL: &str = "GW_DRIVER_KEY";
/// A credential marked `gateway.required: false` that no source holds.
const OPTIONAL_CREDENTIAL: &str = "GW_OPTIONAL_KEY";

const BEARER_AUTH: &str = "upstream_auth:\n  header: Authorization\n  value: \"Bearer {key}\"\n";
const ANTHROPIC_AUTH: &str = "upstream_auth:\n  header: x-api-key\n  value: \"{key}\"\n";
/// What the tool upstream answers every request with.
const UPSTREAM_REPLY: &str = r#"{"results":["gateway-probe"]}"#;

const W_SEC_025_LINK: &str = "https://docs.murmur.nexus/reference/diagnostics/#w-sec-025";
const W_SEC_027_LINK: &str = "https://docs.murmur.nexus/reference/diagnostics/#w-sec-027";
const W_SEC_030_LINK: &str = "https://docs.murmur.nexus/reference/diagnostics/#w-sec-030";

// ── upstreams ───────────────────────────────────────────────────────────────

/// A loopback listener no grant names, which records whether anything connected to it.
struct UnlistedHost {
    authority: String,
    connected: Arc<Mutex<bool>>,
}

impl UnlistedHost {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let authority = listener.local_addr().unwrap().to_string();
        let connected = Arc::new(Mutex::new(false));
        let flag = Arc::clone(&connected);
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                *flag.lock().unwrap() = true;
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                );
            }
        });
        Self {
            authority,
            connected,
        }
    }

    fn was_reached(&self) -> bool {
        *self.connected.lock().unwrap()
    }
}

// ── the project under test ──────────────────────────────────────────────────

fn fixture(relative: &str) -> PathBuf {
    common::fixture_path(relative)
}

/// The `key=value` report a probe wrote, for `field`.
fn reported<'a>(report: &'a str, field: &str) -> &'a str {
    report
        .split_whitespace()
        .find_map(|pair| pair.strip_prefix(&format!("{field}=")))
        .unwrap_or_else(|| panic!("'{field}=' missing from report: {report:?}"))
}

struct Project {
    home: TempDir,
    project: TempDir,
    artifacts: TempDir,
    credentials: BTreeMap<String, String>,
}

impl Project {
    fn new() -> Self {
        Self {
            home: TempDir::new().unwrap(),
            project: TempDir::new().unwrap(),
            artifacts: TempDir::new().unwrap(),
            credentials: BTreeMap::new(),
        }
    }

    fn config_path(&self) -> PathBuf {
        self.home.path().join(".murmur").join("config.yaml")
    }

    /// Writes `credentials.<name>` into the global config, owner-only, replacing the file by
    /// rename the way an editor does.
    fn set_credential(&mut self, name: &str, value: &str) {
        self.credentials.insert(name.to_string(), value.to_string());
        write_credentials(&self.config_path(), &self.credentials);
    }

    /// Packs the probe component as the bare part of `name` with a bundled manifest carrying
    /// `auth_block`.
    fn publish_tool(&self, name: &str, auth_block: &str) {
        let wasm = fs::read(fixture("gateway-probe/tool/gateway-probe.wasm")).unwrap();
        let name = tool_name_of(name);
        let manifest = format!("name: {name}\nversion: {VERSION}\nruntime: wasm\n{auth_block}");
        self.publish_zip(name, &manifest, "tool.wasm", &wasm);
    }

    fn publish_hook(&self) {
        let wasm = fs::read(fixture("gateway-probe-hook/hook/gateway-probe-hook.wasm")).unwrap();
        let manifest = fs::read_to_string(fixture("gateway-probe-hook/murmur.yaml")).unwrap();
        self.publish_zip(HOOK, &manifest, "hook.wasm", &wasm);
    }

    fn publish_driver(&self) {
        let artifact = common::create_driver_artifact_with_auth(
            self.artifacts.path(),
            DRIVER,
            VERSION,
            &fixture("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
            &format!("{ANTHROPIC_AUTH}{}", common::FIXTURE_DRIVER_MODELS),
        );
        common::publish_local(&self.home, &artifact).success();
    }

    fn publish_zip(&self, name: &str, manifest: &str, entry: &str, wasm: &[u8]) {
        use zip::{
            write::{FileOptions, SimpleFileOptions},
            CompressionMethod, ZipWriter,
        };
        let name = tool_name_of(name);
        let path = self
            .artifacts
            .path()
            .join(format!("{name}-{VERSION}.mur.zip"));
        let mut zip = ZipWriter::new(fs::File::create(&path).unwrap());
        let options: SimpleFileOptions =
            FileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("murmur.yaml", options).unwrap();
        zip.write_all(manifest.as_bytes()).unwrap();
        zip.start_file(entry, options).unwrap();
        zip.write_all(wasm).unwrap();
        zip.finish().unwrap();
        common::publish_local(&self.home, &path).success();
    }

    /// A script capsule running the probe capsule, with `entries` as its `artifacts:` list and
    /// `extra` spliced in at the top level.
    fn script_manifest(&self, entries: &str, extra: &str) -> PathBuf {
        fs::copy(
            fixture("gateway-probe/capsule/capsule-gateway-probe.wasm"),
            self.project.path().join("capsule.wasm"),
        )
        .unwrap();
        self.write_manifest(&format!(
            "name: gateway-capsule\nversion: 0.1.0\nartifacts:\n{entries}{extra}"
        ))
    }

    fn write_manifest(&self, text: &str) -> PathBuf {
        let path = self.project.path().join("murmur.yaml");
        fs::write(&path, text).unwrap();
        path
    }

    fn mur(&self, env: &[(&str, &str)]) -> Command {
        let mut command = Command::cargo_bin("mur").unwrap();
        command
            .env("HOME", self.home.path())
            .env_remove(CREDENTIAL)
            .env_remove(DRIVER_CREDENTIAL)
            .env_remove(OPTIONAL_CREDENTIAL)
            .current_dir(self.project.path());
        for (name, value) in env {
            command.env(name, value);
        }
        command
    }

    fn run(&self, env: &[(&str, &str)], extra_args: &[&str]) -> Run {
        let manifest = self.project.path().join("murmur.yaml");
        let output = self
            .mur(env)
            .args([
                "run",
                "--manifest",
                manifest.to_str().unwrap(),
                "--task",
                &hex(MARKER),
                "--verbose",
            ])
            .args(extra_args)
            .output()
            .unwrap();
        Run::of(output)
    }

    fn explain_scope(&self, env: &[(&str, &str)]) -> Run {
        let manifest = self.project.path().join("murmur.yaml");
        Run::of(
            self.mur(env)
                .args([
                    "run",
                    "--manifest",
                    manifest.to_str().unwrap(),
                    "--explain-scope",
                ])
                .output()
                .unwrap(),
        )
    }

    fn doctor(&self, env: &[(&str, &str)]) -> Run {
        Run::of(self.mur(env).arg("doctor").output().unwrap())
    }

    /// No file the session or a refusal could have written holds `key`: the project directory
    /// (which holds every script-capsule workdir), `workdir` when the session had one,
    /// `$HOME/.murmur/records` and `$HOME/.murmur/running`. `run`'s own output holds it nowhere
    /// either.
    fn assert_key_recorded_nowhere(&self, run: &Run, key: &str) {
        let mut roots = vec![
            self.project.path().to_path_buf(),
            common::records_root(self.home.path()),
            self.home.path().join(".murmur").join("running"),
        ];
        if let Some(workdir) = run.workdir() {
            roots.push(workdir);
        }
        for root in roots {
            let leaks = files_containing(&root, key.as_bytes());
            assert!(leaks.is_empty(), "{}: {leaks:?}", root.display());
        }
        assert!(!run.stdout.contains(key), "stdout holds the key");
        assert!(!run.stderr.contains(key), "stderr holds the key");
    }
}

fn write_credentials(path: &Path, credentials: &BTreeMap<String, String>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut text = String::from("credentials:\n");
    for (name, value) in credentials {
        text.push_str(&format!("  {name}: {value}\n"));
    }
    let staging = path.with_extension("yaml.tmp");
    fs::write(&staging, text).unwrap();
    fs::set_permissions(&staging, fs::Permissions::from_mode(0o600)).unwrap();
    fs::rename(&staging, path).unwrap();
}

fn session_dirs(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("ses_"))
            {
                found.push(path.clone());
            }
            stack.push(path);
        }
    }
    found
}

struct Run {
    output: std::process::Output,
    stdout: String,
    stderr: String,
}

impl Run {
    fn of(output: std::process::Output) -> Self {
        Self {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            output,
        }
    }

    fn ok(&self) -> bool {
        self.output.status.success()
    }

    fn context(&self) -> String {
        format!("stdout:\n{}\nstderr:\n{}", self.stdout, self.stderr)
    }

    fn workdir(&self) -> Option<PathBuf> {
        self.stdout
            .contains("workdir: ")
            .then(|| common::parse_workdir_from_stdout(&self.stdout))
    }

    fn published(&self, file: &str) -> String {
        let workdir = self
            .workdir()
            .unwrap_or_else(|| panic!("{}", self.context()));
        fs::read_to_string(workdir.join("out").join(file))
            .unwrap_or_else(|err| panic!("no out/{file} ({err}); {}", self.context()))
    }

    fn warning_lines(&self, code: &str) -> Vec<&str> {
        self.stderr
            .lines()
            .filter(|line| line.contains(&format!("warning[{code}]")))
            .collect()
    }

    /// Every `network_request` line of the session's trace, in order.
    fn network_requests(&self) -> Vec<Value> {
        self.trace()
            .into_iter()
            .filter(|event| event["event_type"] == "network_request")
            .collect()
    }

    fn records_dir(&self) -> PathBuf {
        assert!(self.stdout.contains("records: "), "{}", self.context());
        common::parse_records_from_stdout(&self.stdout)
    }

    fn trace(&self) -> Vec<Value> {
        let records_dir = self.records_dir();
        fs::read_to_string(records_dir.join("trace.jsonl"))
            .unwrap_or_else(|err| panic!("no trace.jsonl ({err}); {}", self.context()))
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

/// `gateway-probe`'s entry with a gateway at `endpoint`, keyed by `${GW_PROBE_KEY}`.
fn tool_entry(endpoint: &str) -> String {
    format!(
        "  - name: {TOOL}\n    version: {VERSION}\n    runtime: tool\n    gateway:\n      \
         endpoint: {endpoint}/v1\n      api_key: ${{{CREDENTIAL}}}\n"
    )
}

/// `gateway-probe`'s entry with a gateway at `endpoint` whose body after the endpoint is
/// `credential`, one YAML line per element, already indented.
fn tool_entry_with(endpoint: &str, credential: &str) -> String {
    format!(
        "  - name: {TOOL}\n    version: {VERSION}\n    runtime: tool\n    gateway:\n      \
         endpoint: {endpoint}/v1\n{credential}"
    )
}

fn bare_entry(name: &str) -> String {
    format!("  - name: {name}\n    version: {VERSION}\n    runtime: tool\n")
}

/// A tool upstream, a project with `gateway-probe` published and its key in the global config.
fn keyed_tool_project() -> (Project, RecordingUpstream) {
    let upstream = RecordingUpstream::replying(UPSTREAM_REPLY);
    let mut project = Project::new();
    project.publish_tool(TOOL, BEARER_AUTH);
    project.set_credential(CREDENTIAL, MARKER);
    (project, upstream)
}

// ── scenarios ───────────────────────────────────────────────────────────────

/// A script capsule's tool reaches a third-party upstream with the operator's key, although the
/// tool never holds it and no allow-list names the upstream. The upstream sees exactly one
/// `Authorization`, the rendered one, in place of the tool's forged header.
#[test]
fn tool_gateway_happy_path() {
    let (project, upstream) = keyed_tool_project();
    project.script_manifest(&tool_entry(&upstream.endpoint), "");

    let run = project.run(&[], &[]);
    assert!(run.ok(), "{}", run.context());

    let requests = upstream.requests();
    assert_eq!(requests.len(), 1, "{}", run.context());
    assert!(
        requests[0].target.starts_with("/v1/"),
        "{}",
        requests[0].target
    );
    assert_eq!(
        requests[0].header_values("authorization"),
        vec![format!("Bearer {MARKER}").as_str()]
    );
    assert_eq!(requests[0].body_text(), r#"{"query":"gateway-probe"}"#);

    let report = run.published("result.txt");
    assert_eq!(reported(&report, "gateway_env"), "set");
    assert_eq!(reported(&report, "endpoint"), "http://127.0.0.1:9/v1");
    assert_eq!(reported(&report, "marker_in_env"), "false");
    assert_eq!(reported(&report, "status"), "200");
    assert_eq!(
        reported(&report, "sha256"),
        sha256_hex(UPSTREAM_REPLY.as_bytes())
    );

    let unmetered = run.warning_lines("W-SEC-030");
    assert_eq!(unmetered.len(), 1, "{}", run.stderr);
    assert!(
        unmetered[0].contains(&format!(
            "artifact '{TOOL}' reaches 127.0.0.1:{}",
            upstream.port
        )),
        "{}",
        unmetered[0]
    );
    assert!(unmetered[0].contains("unmetered"), "{}", unmetered[0]);
    assert!(unmetered[0].contains(W_SEC_030_LINK), "{}", unmetered[0]);
    project.assert_key_recorded_nowhere(&run, MARKER);
}

/// An `on-stage` hook with no `capabilities:` on its entry reaches its upstream through its own
/// gateway with the rendered key, and its request to a host nothing grants is still denied.
#[test]
fn hook_gateway_happy_path() {
    let upstream = RecordingUpstream::replying(UPSTREAM_REPLY);
    let unlisted = UnlistedHost::start();
    let mut project = Project::new();
    project.publish_hook();
    project.set_credential(CREDENTIAL, MARKER);
    project.script_manifest(
        &format!(
            "  - name: {HOOK}\n    version: {VERSION}\n    runtime: hook\n    config:\n      \
             unlisted: \"{}\"\n    gateway:\n      endpoint: {}/v1\n      api_key: \
             ${{{CREDENTIAL}}}\n",
            unlisted.authority, upstream.endpoint
        ),
        "",
    );

    let run = project.run(&[], &[]);
    assert!(run.ok(), "{}", run.context());

    let requests = upstream.requests();
    assert_eq!(requests.len(), 2, "{}", run.context());
    assert_eq!(requests[0].target, "/v1/v1/hook");
    assert_eq!(
        requests[0].header_values("authorization"),
        vec![format!("Bearer {MARKER}").as_str()]
    );
    assert_eq!(requests[1].target, "/v1/v1/hook-report");
    let report = requests[1].body_text();
    assert_eq!(reported(&report, "gateway_env"), "set");
    assert_eq!(reported(&report, "first"), "200");
    assert!(
        reported(&report, "unlisted").contains("HttpRequestDenied"),
        "{report}"
    );
    assert!(
        !reported(&report, "env_sha256").contains(&sha256_hex(MARKER.as_bytes())),
        "a hook environment value is the key"
    );
    assert!(!unlisted.was_reached(), "the unlisted host was reached");
    project.assert_key_recorded_nowhere(&run, MARKER);
}

/// A gateway belongs to its own artifact: the same component installed under a second name
/// without `gateway:` is not told where a gateway is, is denied at the gateway authority, and
/// sends the upstream nothing.
#[test]
fn gateway_is_per_artifact() {
    let (project, upstream) = keyed_tool_project();
    project.publish_tool(TOOL_B, BEARER_AUTH);
    project.script_manifest(
        &format!("{}{}", tool_entry(&upstream.endpoint), bare_entry(TOOL_B)),
        "",
    );

    let run = project.run(&[], &[]);
    assert!(run.ok(), "{}", run.context());

    let first = run.published("result.txt");
    assert_eq!(reported(&first, "status"), "200", "{first}");
    let second = run.published("result-b.txt");
    assert_eq!(reported(&second, "gateway_env"), "absent");
    assert_eq!(reported(&second, "endpoint"), "http://127.0.0.1:9");
    let error = second
        .split_once("error=")
        .map(|(_, error)| error)
        .unwrap_or_else(|| panic!("no error in: {second}"));
    assert!(error.contains("HttpRequestDenied"), "{second}");

    let requests = upstream.requests();
    assert_eq!(requests.len(), 1, "{}", run.context());
    assert_eq!(
        requests[0].header_values("authorization"),
        vec![format!("Bearer {MARKER}").as_str()]
    );

    // Each tool's request is one `network_request` line: through the gateway, and refused.
    let lines = run.network_requests();
    assert_eq!(lines.len(), 2, "{lines:?}");
    let through = one_line_of(&lines, tool_name_of(TOOL));
    assert_gateway_probe_sent(through, &upstream, &requests[0].body);
    let refused = one_line_of(&lines, tool_name_of(TOOL_B));
    assert_eq!(refused["role"], "tool");
    assert_eq!(refused["route"], "direct");
    assert_eq!(refused["scheme"], "http");
    assert_eq!(refused["host"], "127.0.0.1:9");
    assert_eq!(refused["method"], "POST");
    assert_eq!(refused["outcome"], "refused");
    assert_eq!(refused["reason"], "not_allowed");
    for absent in [
        "http_status",
        "request_bytes",
        "response_bytes",
        "request_sha256",
        "response_sha256",
    ] {
        assert!(refused.get(absent).is_none(), "{absent} in {refused}");
    }
    project.assert_key_recorded_nowhere(&run, MARKER);
}

/// The one line in `lines` sent by `component`.
fn one_line_of<'a>(lines: &'a [Value], component: &str) -> &'a Value {
    let mine: Vec<&Value> = lines
        .iter()
        .filter(|line| line["component"] == component)
        .collect();
    assert_eq!(mine.len(), 1, "{component}: {lines:?}");
    mine[0]
}

/// `line` records `gateway-probe`'s request through its gateway at `upstream`: the
/// `{"query":"gateway-probe"}` body the upstream received as `sent_body`, answered with
/// [`UPSTREAM_REPLY`], and named by the upstream's host and port alone.
fn assert_gateway_probe_sent(line: &Value, upstream: &RecordingUpstream, sent_body: &[u8]) {
    assert_eq!(sent_body, br#"{"query":"gateway-probe"}"#);
    assert_eq!(line["role"], "tool");
    assert_eq!(line["route"], "gateway");
    assert_eq!(line["scheme"], "http");
    assert_eq!(line["host"], format!("127.0.0.1:{}", upstream.port));
    assert_eq!(line["method"], "POST");
    assert_eq!(line["outcome"], "sent");
    assert!(line.get("reason").is_none(), "{line}");
    assert_eq!(line["http_status"], 200);
    assert_eq!(line["request_bytes"], 25);
    assert_eq!(line["response_bytes"], UPSTREAM_REPLY.len());
    assert_eq!(line["request_sha256"], sha256_hex(sent_body));
    assert_eq!(
        line["response_sha256"],
        sha256_hex(UPSTREAM_REPLY.as_bytes())
    );
    let text = line.to_string();
    for absent in ["/v1/probe", "query", "authorization", "Bearer", MARKER] {
        assert!(!text.contains(absent), "{absent} in {text}");
    }
}

/// `trace.capture` decides what a `network_request` line keeps beyond its sizes: no hash under
/// `none`, both hashes under `meta`, and under `content` both hashes with each body stored as
/// `blobs/<sha256>` beside `trace.jsonl`. No `blobs/` directory appears under the other two.
#[test]
fn network_request_follows_trace_capture() {
    for mode in ["none", "meta", "content"] {
        let (project, upstream) = keyed_tool_project();
        project.script_manifest(
            &tool_entry(&upstream.endpoint),
            &format!("trace:\n  capture: {mode}\n"),
        );
        let run = project.run(&[], &[]);
        assert!(run.ok(), "{mode}: {}", run.context());

        let lines = run.network_requests();
        assert_eq!(lines.len(), 1, "{mode}: {lines:?}");
        let line = &lines[0];
        assert_eq!(line["outcome"], "sent", "{mode}: {line}");
        assert_eq!(line["request_bytes"], 25, "{mode}");
        assert_eq!(line["response_bytes"], UPSTREAM_REPLY.len(), "{mode}");
        let sent_body = upstream.requests()[0].body.clone();
        let blobs = run.records_dir().join("blobs");
        match mode {
            "none" => {
                assert!(line.get("request_sha256").is_none(), "{line}");
                assert!(line.get("response_sha256").is_none(), "{line}");
            }
            _ => {
                assert_eq!(line["request_sha256"], sha256_hex(&sent_body), "{mode}");
                assert_eq!(
                    line["response_sha256"],
                    sha256_hex(UPSTREAM_REPLY.as_bytes()),
                    "{mode}"
                );
            }
        }
        // No mode writes either body's text into the trace, raw or as an escaped JSON string.
        let text = fs::read_to_string(run.records_dir().join("trace.jsonl")).unwrap();
        for body in [r#"{"query":"gateway-probe"}"#, UPSTREAM_REPLY] {
            let escaped = serde_json::to_string(body).unwrap();
            assert!(!text.contains(body), "{mode}: {body} in trace.jsonl");
            assert!(
                !text.contains(escaped.trim_matches('"')),
                "{mode}: {escaped} in trace.jsonl"
            );
        }
        if mode == "content" {
            for (field, bytes) in [
                ("request_sha256", sent_body.as_slice()),
                ("response_sha256", UPSTREAM_REPLY.as_bytes()),
            ] {
                let blob = blobs.join(line[field].as_str().unwrap());
                assert_eq!(fs::read(&blob).unwrap(), bytes, "{field}");
            }
        } else {
            assert!(!blobs.exists(), "{mode} wrote {}", blobs.display());
        }
        project.assert_key_recorded_nowhere(&run, MARKER);
    }
}

/// A request still waiting on its upstream when the tool's call is cut by
/// `capabilities.limits.deadline_seconds` is one `failed`/`interrupted` line, written before that
/// call's `tool_call` line and before `session_end`, with the request bytes counted and no
/// status. The upstream accepts the connection and reads the request but never answers.
#[test]
fn network_request_cut_by_the_call_deadline_is_recorded_as_failed() {
    let upstream = SilentUpstream::start();
    let mut project = Project::new();
    project.publish_tool(TOOL, BEARER_AUTH);
    project.set_credential(CREDENTIAL, MARKER);
    // Compiled ahead, so the call's deadline is spent waiting on the upstream, not compiling.
    let compiled = project
        .mur(&[])
        .arg("precompile")
        .arg(
            project
                .artifacts
                .path()
                .join(format!("{}-{VERSION}.mur.zip", tool_name_of(TOOL))),
        )
        .output()
        .unwrap();
    assert!(compiled.status.success(), "{compiled:?}");
    project.script_manifest(
        &tool_entry(&upstream.endpoint),
        "capabilities:\n  limits:\n    deadline_seconds: 2\n",
    );

    let run = project.run(&[], &[]);
    assert!(!run.ok(), "{}", run.context());
    assert!(upstream.read_a_request(), "{}", run.context());

    let trace = only_trace(project.home.path());
    let position = |wanted: &dyn Fn(&Value) -> bool| {
        let found: Vec<usize> = trace
            .iter()
            .enumerate()
            .filter(|(_, event)| wanted(event))
            .map(|(index, _)| index)
            .collect();
        assert_eq!(found.len(), 1, "{trace:#?}");
        found[0]
    };
    let request = position(&|event| event["event_type"] == "network_request");
    let tool_call = position(&|event| {
        event["event_type"] == "tool_call" && event["tool_name"] == tool_name_of(TOOL)
    });
    let session_end = position(&|event| event["event_type"] == "session_end");
    assert!(request < tool_call && tool_call < session_end, "{trace:#?}");

    let line = &trace[request];
    assert_eq!(line["component"], tool_name_of(TOOL));
    assert_eq!(line["role"], "tool");
    assert_eq!(line["route"], "gateway");
    assert_eq!(line["host"], format!("127.0.0.1:{}", upstream.port));
    assert_eq!(line["method"], "POST");
    assert_eq!(line["outcome"], "failed");
    assert_eq!(line["reason"], "interrupted");
    assert_eq!(line["request_bytes"], 25);
    assert_eq!(
        line["request_sha256"],
        sha256_hex(br#"{"query":"gateway-probe"}"#)
    );
    for absent in ["http_status", "response_bytes", "response_sha256"] {
        assert!(line.get(absent).is_none(), "{absent} in {line}");
    }
    project.assert_key_recorded_nowhere(&run, MARKER);
}

/// A loopback upstream that accepts every connection, reads what is sent on it and never
/// answers.
struct SilentUpstream {
    endpoint: String,
    port: u16,
    read: Arc<Mutex<bool>>,
}

impl SilentUpstream {
    fn start() -> Self {
        use std::io::Read;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let read = Arc::new(Mutex::new(false));
        let flag = Arc::clone(&read);
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let flag = Arc::clone(&flag);
                thread::spawn(move || {
                    let mut buffer = [0u8; 4096];
                    while let Ok(read) = stream.read(&mut buffer) {
                        if read == 0 {
                            break;
                        }
                        *flag.lock().unwrap() = true;
                    }
                });
            }
        });
        Self {
            endpoint: format!("http://127.0.0.1:{port}"),
            port,
            read,
        }
    }

    fn read_a_request(&self) -> bool {
        *self.read.lock().unwrap()
    }
}

/// The lines of the one session trace under `home`'s records, for a run that printed no records
/// path.
fn only_trace(home: &Path) -> Vec<Value> {
    let traces: Vec<PathBuf> = session_dirs(&common::records_root(home))
        .into_iter()
        .map(|dir| dir.join("trace.jsonl"))
        .filter(|trace| trace.is_file())
        .collect();
    assert_eq!(traces.len(), 1, "{traces:?}");
    fs::read_to_string(&traces[0])
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// An artifact with a `gateway:` whose own manifest does not say how its upstream takes the key
/// refuses the launch by name and version, before anything is sent or created. An artifact with
/// neither is never asked.
#[test]
fn gateway_without_upstream_auth_refuses() {
    for (auth_block, reason, keyless) in [
        ("", None, false),
        (
            "upstream_auth:\n  header: Authorization\n  value: \"Bearer\"\n",
            Some("exactly once"),
            false,
        ),
        ("", None, true),
    ] {
        let upstream = RecordingUpstream::replying(UPSTREAM_REPLY);
        let mut project = Project::new();
        project.publish_tool(TOOL, auth_block);
        project.set_credential(CREDENTIAL, MARKER);
        let entry = if keyless {
            tool_entry_with(&upstream.endpoint, "      keyless: true\n")
        } else {
            tool_entry(&upstream.endpoint)
        };
        project.script_manifest(&entry, "");

        let run = project.run(&[], &[]);
        assert!(!run.ok(), "{}", run.context());
        assert!(run.stderr.contains("E-RUN-025"), "{}", run.context());
        let refusal = format!("artifact '{}@{VERSION}' declares no usable", TOOL);
        assert!(run.stderr.contains(&refusal), "{}", run.context());
        if let Some(reason) = reason {
            assert!(run.stderr.contains(reason), "{}", run.context());
        }
        assert!(upstream.requests().is_empty());
        for root in [project.project.path(), project.home.path()] {
            assert!(session_dirs(root).is_empty(), "{:?}", session_dirs(root));
        }
        project.assert_key_recorded_nowhere(&run, MARKER);
    }

    let project = Project::new();
    project.publish_tool(TOOL, "");
    project.script_manifest(&bare_entry(TOOL), "");
    let run = project.run(&[], &[]);
    assert!(run.ok(), "{}", run.context());
    assert_eq!(
        reported(&run.published("result.txt"), "gateway_env"),
        "absent"
    );
    assert!(run.warning_lines("W-SEC-030").is_empty(), "{}", run.stderr);
}

/// The block's old name is refused outright, never read in place of `upstream_auth:`: a tool
/// whose manifest declares it, alone or beside a valid `upstream_auth:`, refuses the launch by
/// name and version before its upstream is reached.
#[test]
fn gateway_with_the_retired_block_name_refuses() {
    let retired = "inference_auth:\n  header: Authorization\n  value: \"Bearer {key}\"\n";
    for auth_block in [retired.to_string(), format!("{BEARER_AUTH}{retired}")] {
        let upstream = RecordingUpstream::replying(UPSTREAM_REPLY);
        let mut project = Project::new();
        project.publish_tool(TOOL, &auth_block);
        project.set_credential(CREDENTIAL, MARKER);
        project.script_manifest(&tool_entry(&upstream.endpoint), "");

        let run = project.run(&[], &[]);
        println!("{}", run.stderr.trim());
        assert!(!run.ok(), "{}", run.context());
        for expected in [
            "E-RUN-025",
            &format!(
                "artifact '{}@{VERSION}' declares no usable upstream_auth: block",
                TOOL
            ),
            "was renamed to 'upstream_auth'",
        ] {
            assert!(
                run.stderr.contains(expected),
                "{expected}: {}",
                run.context()
            );
        }
        assert!(upstream.requests().is_empty());
        project.assert_key_recorded_nowhere(&run, MARKER);
    }
}

/// The old name is refused only where the block would be read: an entry without `gateway:`
/// never asks for it, so the tool launches and its call runs.
#[test]
fn retired_block_without_a_gateway_is_never_read() {
    let project = Project::new();
    project.publish_tool(
        TOOL,
        "inference_auth:\n  header: Authorization\n  value: \"Bearer {key}\"\n",
    );
    project.script_manifest(&bare_entry(TOOL), "");
    let run = project.run(&[], &[]);
    assert!(!run.stderr.contains("E-RUN-025"), "{}", run.context());
    assert_eq!(
        reported(&run.published("result.txt"), "gateway_env"),
        "absent"
    );
}

/// The runtime never reads `gateway:` or `auth:` from an artifact's own bundled `murmur.yaml`:
/// both tools bundle a `gateway:` naming a decoy and an `auth:` method whose `endpoint` names the
/// same decoy and whose `credential` names the bound credential. The operator's entry for the
/// first names the real upstream, and the second's entry names none. The decoy is never reached,
/// and the second tool gets no gateway.
#[test]
fn bundled_gateway_is_ignored() {
    let decoy = RecordingUpstream::replying(UPSTREAM_REPLY);
    let upstream = RecordingUpstream::replying(UPSTREAM_REPLY);
    let mut project = Project::new();
    project.set_credential(CREDENTIAL, MARKER);
    let bundled = format!(
        "{BEARER_AUTH}gateway:\n  endpoint: {decoy}/v1\n  api_key: ${{{CREDENTIAL}}}\n\
         auth:\n  requirement: required\n  methods:\n    - kind: api_key\n      \
         credential: {CREDENTIAL}\n      endpoint: {decoy}/v1\n",
        decoy = decoy.endpoint
    );
    project.publish_tool(TOOL, &bundled);
    project.publish_tool(TOOL_B, &bundled);
    project.script_manifest(
        &format!("{}{}", tool_entry(&upstream.endpoint), bare_entry(TOOL_B)),
        "",
    );

    let run = project.run(&[], &[]);
    assert!(run.ok(), "{}", run.context());

    assert!(decoy.requests().is_empty(), "the decoy was reached");
    let requests = upstream.requests();
    assert_eq!(requests.len(), 1, "{}", run.context());
    assert_eq!(
        requests[0].header_values("authorization"),
        vec![format!("Bearer {MARKER}").as_str()]
    );
    let second = run.published("result-b.txt");
    assert_eq!(reported(&second, "gateway_env"), "absent", "{second}");
    assert!(second.contains("HttpRequestDenied"), "{second}");
    project.assert_key_recorded_nowhere(&run, MARKER);
}

/// A `gateway:` that names an upstream but binds no credential and does not declare
/// `keyless: true` refuses the launch with `E-CAP-018` on `mur run` and `mur doctor` alike, before
/// anything is created or sent. Every endpoint here is loopback: nothing infers keylessness from
/// the address.
#[test]
fn gateway_without_credential_refuses() {
    const HINT: &str = "set gateway.api_key: ${NAME} on this entry to have the runtime present a \
                        key, or write gateway.keyless: true if this upstream takes no key — the \
                        runtime never infers keylessness from the address";
    let tool_cases = [
        ("no api_key", ""),
        ("blank api_key", "      api_key: \"\"\n"),
        ("keyless: false", "      keyless: false\n"),
    ];
    for (case, credential) in tool_cases {
        let upstream = RecordingUpstream::replying(UPSTREAM_REPLY);
        let project = Project::new();
        project.publish_tool(TOOL, BEARER_AUTH);
        project.script_manifest(&tool_entry_with(&upstream.endpoint, credential), "");
        assert_refused_without_credential(case, &project, &upstream, TOOL, HINT);
    }

    let provider = RecordingUpstream::with_handler(|_, _| Reply::json(end_turn()));
    let project = Project::new();
    project.publish_driver();
    project.write_manifest(&format!(
        "name: gateway-agent\nversion: 0.1.0\nartifacts:\n  - name: {DRIVER}\n    version: \
         {VERSION}\n    runtime: driver\n    gateway:\n      endpoint: {}\ninference:\n  \
         transport: http\n  model: test-model\n  driver:\n    artifact: {DRIVER}\n",
        provider.endpoint
    ));
    assert_refused_without_credential("driver", &project, &provider, DRIVER, HINT);
}

fn assert_refused_without_credential(
    case: &str,
    project: &Project,
    upstream: &RecordingUpstream,
    artifact: &str,
    hint: &str,
) {
    for (surface, run) in [
        ("run", project.run(&[], &[])),
        ("doctor", project.doctor(&[])),
    ] {
        assert!(!run.ok(), "{case} / {surface}: {}", run.context());
        assert!(
            run.stderr.contains("error[E-CAP-018]"),
            "{case} / {surface}: {}",
            run.context()
        );
        assert!(
            run.stderr.contains(&format!(
                "artifact '{artifact}' declares gateway.endpoint '{}",
                upstream.endpoint
            )),
            "{case} / {surface}: {}",
            run.context()
        );
        assert!(
            run.stderr.contains("but binds no credential"),
            "{case} / {surface}: {}",
            run.context()
        );
        assert!(
            run.stderr.contains(hint),
            "{case} / {surface}: {}",
            run.context()
        );
    }
    assert!(
        upstream.requests().is_empty(),
        "{case}: the upstream was reached"
    );
    for root in [project.project.path(), project.home.path()] {
        assert!(
            session_dirs(root).is_empty(),
            "{case}: {:?}",
            session_dirs(root)
        );
    }
}

/// A tool entry that declares `keyless: true`, with no credential of its own anywhere, reaches
/// its upstream with no credential header at all: the tool's forged one is stripped and nothing
/// replaces it. Run in an agent capsule, since only an inference session writes
/// `session_start.gateways`; the driver beside it is keyed as usual.
#[test]
fn keyless_gateway_reaches_its_upstream() {
    let tool_upstream = RecordingUpstream::replying(UPSTREAM_REPLY);
    let provider = RecordingUpstream::with_handler(|index, _| {
        Reply::json(if index == 0 {
            tool_use_turn("keyless")
        } else {
            end_turn()
        })
    });
    let mut project = agent_project_with(
        &provider,
        &tool_entry_with(&tool_upstream.endpoint, "      keyless: true\n"),
    );
    project.credentials.remove(CREDENTIAL);
    write_credentials(&project.config_path(), &project.credentials);

    let run = project.run(&[], &[]);
    assert!(run.ok(), "{}", run.context());
    assert!(run.stdout.contains("status:  ok"), "{}", run.context());

    let requests = tool_upstream.requests();
    assert_eq!(requests.len(), 1, "{}", run.context());
    assert!(
        requests[0].target.starts_with("/v1/"),
        "{}",
        requests[0].target
    );
    assert!(
        requests[0].header_values("authorization").is_empty(),
        "{:?}",
        requests[0].headers
    );

    let tool_result = provider.requests()[1].body_text();
    assert!(tool_result.contains("status=200"), "{tool_result}");
    assert!(
        tool_result.contains(&format!("sha256={}", sha256_hex(UPSTREAM_REPLY.as_bytes()))),
        "{tool_result}"
    );

    let session_start = run
        .trace()
        .into_iter()
        .find(|event| event["event_type"] == "session_start")
        .expect("a session_start event");
    let tool = session_start["gateways"]
        .as_array()
        .unwrap()
        .iter()
        .find(|gateway| gateway["artifact"] == TOOL)
        .cloned()
        .unwrap_or_else(|| panic!("{}", session_start["gateways"]));
    assert_eq!(tool["credential_source"], "keyless", "{tool}");
    assert_eq!(tool["metered"], false, "{tool}");

    let unmetered = run.warning_lines("W-SEC-030");
    assert_eq!(unmetered.len(), 1, "{}", run.stderr);
    assert!(
        unmetered[0].contains(&format!("artifact '{TOOL}'")),
        "{}",
        unmetered[0]
    );
    assert!(run.warning_lines("W-SEC-027").is_empty(), "{}", run.stderr);
    project.assert_key_recorded_nowhere(&run, DRIVER_MARKER);
}

/// A `transport: http` driver whose entry declares `keyless: true` completes a task against a
/// provider that takes no key. Its gateway is still the metered inference gateway.
#[test]
fn keyless_driver_completes() {
    let provider = RecordingUpstream::with_handler(|_, _| Reply::json(end_turn()));
    let project = Project::new();
    project.publish_driver();
    project.write_manifest(&format!(
        "name: gateway-agent\nversion: 0.1.0\nartifacts:\n  - name: {DRIVER}\n    version: \
         {VERSION}\n    runtime: driver\n    gateway:\n      endpoint: {}\n      keyless: \
         true\ninference:\n  transport: http\n  model: test-model\n  driver:\n    artifact: \
         {DRIVER}\n",
        provider.endpoint
    ));

    let run = project.run(&[], &[]);
    assert!(run.ok(), "{}", run.context());
    assert!(run.stdout.contains("status:  ok"), "{}", run.context());

    let requests = provider.requests();
    assert!(!requests.is_empty(), "{}", run.context());
    for request in &requests {
        assert!(
            request.header_values("x-api-key").is_empty(),
            "{:?}",
            request.headers
        );
        assert!(
            request.header_values("authorization").is_empty(),
            "{:?}",
            request.headers
        );
    }

    let session_start = run
        .trace()
        .into_iter()
        .find(|event| event["event_type"] == "session_start")
        .expect("a session_start event");
    let driver = session_start["gateways"]
        .as_array()
        .unwrap()
        .iter()
        .find(|gateway| gateway["artifact"] == DRIVER)
        .cloned()
        .unwrap_or_else(|| panic!("{}", session_start["gateways"]));
    assert_eq!(driver["metered"], true, "{driver}");
    assert_eq!(driver["credential_source"], "keyless", "{driver}");
    assert_eq!(session_start["credential_source"], "keyless");
    assert!(
        run.warning_lines("W-SEC-030")
            .iter()
            .all(|line| !line.contains(tool_name_of(DRIVER))),
        "{}",
        run.stderr
    );
}

// ── agent capsules: a metered driver beside an unmetered tool ───────────────

fn tool_use_turn(id: &str) -> String {
    json!({
        "id": format!("msg_{id}"),
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": [{
            "type": "tool_use",
            "id": format!("toolu_{id}"),
            "name": tool_name_of(TOOL),
            "input": {"marker_hex": hex(MARKER)},
        }],
        "stop_reason": "tool_use",
        "stop_sequence": Value::Null,
        "usage": {"input_tokens": 1, "output_tokens": 1}
    })
    .to_string()
}

fn end_turn() -> String {
    json!({
        "id": "msg_end",
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": [{"type": "text", "text": "done"}],
        "stop_reason": "end_turn",
        "stop_sequence": Value::Null,
        "usage": {"input_tokens": 1, "output_tokens": 1}
    })
    .to_string()
}

/// An agent capsule whose driver and `gateway-probe` tool both carry a `gateway:`, the driver
/// keyed by `${GW_DRIVER_KEY}` and the tool by `${GW_PROBE_KEY}`, both held in the global config.
fn agent_project(provider: &RecordingUpstream, tool_upstream: &RecordingUpstream) -> Project {
    agent_project_with(provider, &tool_entry(&tool_upstream.endpoint))
}

/// [`agent_project`] with `tool` as `gateway-probe`'s entry.
fn agent_project_with(provider: &RecordingUpstream, tool: &str) -> Project {
    let mut project = Project::new();
    project.publish_driver();
    project.publish_tool(TOOL, BEARER_AUTH);
    project.set_credential(CREDENTIAL, MARKER);
    project.set_credential(DRIVER_CREDENTIAL, DRIVER_MARKER);
    project.write_manifest(&format!(
        "name: gateway-agent\nversion: 0.1.0\nartifacts:\n  - name: {DRIVER}\n    version: \
         {VERSION}\n    runtime: driver\n    gateway:\n      endpoint: {}\n      api_key: \
         ${{{DRIVER_CREDENTIAL}}}\n{}inference:\n  transport: http\n  model: test-model\n  \
         driver:\n    artifact: {DRIVER}\n",
        provider.endpoint, tool,
    ));
    project
}

/// A key rotated in the global config between two calls of the same tool reaches the second
/// call, and the trace records the rotation as a `gateway_credential` event naming the tool.
#[test]
fn tool_gateway_credential_rotates() {
    let tool_upstream = RecordingUpstream::replying(UPSTREAM_REPLY);
    let config = Arc::new(Mutex::new(None::<(PathBuf, BTreeMap<String, String>)>));
    let rotate = Arc::clone(&config);
    // The second driver request is sent only after the first tool call returned, and the second
    // tool call only after this reply: rotating here puts the change squarely between the two.
    let provider = RecordingUpstream::with_handler(move |index, _| {
        Reply::json(match index {
            0 => tool_use_turn("first"),
            1 => {
                if let Some((path, mut credentials)) = rotate.lock().unwrap().clone() {
                    credentials.insert(CREDENTIAL.to_string(), ROTATED_MARKER.to_string());
                    write_credentials(&path, &credentials);
                }
                tool_use_turn("second")
            }
            _ => end_turn(),
        })
    });
    let project = agent_project(&provider, &tool_upstream);
    *config.lock().unwrap() = Some((project.config_path(), project.credentials.clone()));

    let run = project.run(&[], &[]);
    assert!(run.stdout.contains("status:  ok"), "{}", run.context());

    let requests = tool_upstream.requests();
    assert_eq!(requests.len(), 2, "{}", run.context());
    assert_eq!(
        requests[0].header_values("authorization"),
        vec![format!("Bearer {MARKER}").as_str()]
    );
    assert_eq!(
        requests[1].header_values("authorization"),
        vec![format!("Bearer {ROTATED_MARKER}").as_str()]
    );
    for request in provider.requests() {
        assert_eq!(request.header_values("x-api-key"), vec![DRIVER_MARKER]);
    }

    let events: Vec<Value> = run
        .trace()
        .into_iter()
        .filter(|event| event["event_type"] == "gateway_credential")
        .collect();
    assert!(
        events.iter().any(|event| event["artifact"] == TOOL
            && event["change"] == "rotated"
            && event["source"] == "config"
            && event["credential"] == CREDENTIAL),
        "{events:?}"
    );
    for key in [MARKER, ROTATED_MARKER, DRIVER_MARKER] {
        project.assert_key_recorded_nowhere(&run, key);
    }
}

/// Only the configured driver's gateway is metered. `mur run --explain-scope` and `mur doctor`
/// each say so once, for the tool and never the driver, and `session_start.gateways` records both
/// with their metering.
#[test]
fn unmetered_gateway_is_labelled() {
    let tool_upstream = RecordingUpstream::replying(UPSTREAM_REPLY);
    let provider = RecordingUpstream::with_handler(|index, _| {
        Reply::json(match index {
            0 => tool_use_turn("first"),
            _ => end_turn(),
        })
    });
    let project = agent_project(&provider, &tool_upstream);

    for (surface, output) in [
        ("run --explain-scope", project.explain_scope(&[])),
        ("doctor", project.doctor(&[])),
    ] {
        let lines = output.warning_lines("W-SEC-030");
        assert_eq!(lines.len(), 1, "{surface}: {}", output.context());
        assert!(
            lines[0].contains(&format!("artifact '{TOOL}'")),
            "{surface}: {}",
            lines[0]
        );
        assert!(
            !lines[0].contains(tool_name_of(DRIVER)),
            "{surface}: {}",
            lines[0]
        );
        for key in [MARKER, DRIVER_MARKER] {
            assert!(!output.stdout.contains(key) && !output.stderr.contains(key));
        }
    }

    let run = project.run(&[], &[]);
    assert!(run.stdout.contains("status:  ok"), "{}", run.context());
    let session_start = run
        .trace()
        .into_iter()
        .find(|event| event["event_type"] == "session_start")
        .expect("a session_start event");
    let gateways = &session_start["gateways"];
    assert_eq!(
        gateways,
        &json!([
            {
                "artifact": DRIVER,
                "host": format!("127.0.0.1:{}", provider.port),
                "credential_source": "config",
                "metered": true,
            },
            {
                "artifact": TOOL,
                "host": format!("127.0.0.1:{}", tool_upstream.port),
                "credential_source": "config",
                "metered": false,
            },
        ])
    );
    assert_eq!(session_start["credential_source"], "config");

    // The driver's metered model calls keep their `inference` lines and write no
    // `network_request`; the tool's one request through its own gateway writes one, for its task,
    // ahead of that call's `tool_call` line.
    let trace = run.trace();
    assert!(
        trace.iter().any(|event| event["event_type"] == "inference"),
        "no inference line"
    );
    let provider_host = format!("127.0.0.1:{}", provider.port);
    let positions: Vec<usize> = trace
        .iter()
        .enumerate()
        .filter(|(_, event)| event["event_type"] == "network_request")
        .map(|(index, _)| index)
        .collect();
    for &index in &positions {
        assert_ne!(trace[index]["role"], "driver", "{}", trace[index]);
        assert_ne!(trace[index]["host"], provider_host, "{}", trace[index]);
    }
    assert_eq!(positions.len(), 1, "{trace:?}");
    let line = &trace[positions[0]];
    assert_eq!(line["component"], tool_name_of(TOOL));
    assert!(line["task_id"].is_string(), "{line}");
    assert_gateway_probe_sent(line, &tool_upstream, &tool_upstream.requests()[0].body);
    let tool_call = trace
        .iter()
        .position(|event| {
            event["event_type"] == "tool_call" && event["tool_name"] == tool_name_of(TOOL)
        })
        .expect("a tool_call line for the probe");
    assert!(
        positions[0] < tool_call,
        "network_request after its tool_call"
    );
    for key in [MARKER, DRIVER_MARKER] {
        project.assert_key_recorded_nowhere(&run, key);
    }
}

/// `inference.api_key` and `inference.endpoint` are refused by name, pointing at where each moved,
/// with nothing staged and nothing sent — on `mur run` and on `mur doctor` alike.
#[test]
fn removed_inference_fields_are_refused() {
    for (removed, line, moved_to) in [
        (
            "inference.api_key",
            format!("  api_key: ${{{DRIVER_CREDENTIAL}}}\n"),
            "gateway.api_key",
        ),
        (
            "inference.endpoint",
            "  endpoint: https://api.anthropic.com\n".to_string(),
            "gateway.endpoint",
        ),
    ] {
        let provider = RecordingUpstream::with_handler(|_, _| Reply::json(end_turn()));
        let tool_upstream = RecordingUpstream::replying(UPSTREAM_REPLY);
        let project = agent_project(&provider, &tool_upstream);
        let manifest = project.project.path().join("murmur.yaml");
        let text = fs::read_to_string(&manifest).unwrap().replace(
            "  model: test-model\n",
            &format!("{line}  model: test-model\n"),
        );
        fs::write(&manifest, text).unwrap();

        for (surface, run) in [
            ("run", project.run(&[], &[])),
            ("doctor", project.doctor(&[])),
        ] {
            assert!(!run.ok(), "{surface}: {}", run.context());
            assert!(
                run.stderr.contains("E-MAN-003"),
                "{surface}: {}",
                run.context()
            );
            assert!(
                run.stderr.contains(&format!("'{removed}'")),
                "{surface}: {}",
                run.context()
            );
            assert!(
                run.stderr.contains(&format!(
                    "set {moved_to} on the artifacts: entry '{DRIVER}'"
                )),
                "{surface}: {}",
                run.context()
            );
            assert!(
                !run.stderr.contains("W-SEC-019"),
                "{surface}: an unknown-key warning: {}",
                run.context()
            );
            project.assert_key_recorded_nowhere(&run, DRIVER_MARKER);
        }
        assert!(provider.requests().is_empty());
        assert!(tool_upstream.requests().is_empty());
        for root in [project.project.path(), project.home.path()] {
            assert!(session_dirs(root).is_empty(), "{:?}", session_dirs(root));
        }
    }
}

/// A `${NAME}` held neither in the global config nor in the environment refuses the launch,
/// naming the artifact, the field and the variable, and says how to store it. Only the operator's
/// own entry can lift this, with `required: false`: `required: true` does not, and neither does
/// an artifact's bundled `required: false` or `auth.requirement: optional`.
#[test]
fn gateway_credential_not_found_refuses() {
    const UNSET: &str = "GW_UNSET_2A94F6C1";
    let upstream = RecordingUpstream::replying(UPSTREAM_REPLY);
    let entry = tool_entry(&upstream.endpoint).replace(CREDENTIAL, UNSET);
    let bundled_opt_in = format!(
        "{BEARER_AUTH}gateway:\n  endpoint: {endpoint}/v1\n  api_key: ${{{UNSET}}}\n  \
         required: false\nauth:\n  requirement: optional\n  methods:\n    - kind: api_key\n      \
         credential: {UNSET}\n      endpoint: {endpoint}/v1\n",
        endpoint = upstream.endpoint
    );
    let rows = [
        ("no required", entry.clone(), BEARER_AUTH.to_string()),
        (
            "required: true",
            format!("{entry}      required: true\n"),
            BEARER_AUTH.to_string(),
        ),
        ("bundled opt-in", entry.clone(), bundled_opt_in),
    ];
    for (row, entry, bundled) in rows {
        let project = Project::new();
        project.publish_tool(TOOL, &bundled);
        project.script_manifest(&entry, "");

        let run = project.run(&[], &[]);
        let context = format!("{row}: {}", run.context());
        assert!(!run.ok(), "{context}");
        assert!(run.stderr.contains("E-MAN-003"), "{context}");
        assert!(
            run.stderr.contains(&format!(
                "gateway.api_key on artifact '{}' references ${{{UNSET}}}",
                TOOL
            )),
            "{context}"
        );
        assert!(
            run.stderr
                .contains(&format!("mur config set -g credentials.{UNSET}")),
            "{context}"
        );
        assert!(run.warning_lines("W-RUN-024").is_empty(), "{context}");
        assert!(upstream.requests().is_empty(), "{context}");
        for root in [project.project.path(), project.home.path()] {
            assert!(
                session_dirs(root).is_empty(),
                "{row}: {:?}",
                session_dirs(root)
            );
        }
    }
}

/// `required: false` on the operator's entry lets a capsule launch without a credential found
/// nowhere: one `W-RUN-024`, the other tool keyed as before, every keyed request of this one
/// refused locally with `E-RUN-069`, and every report naming the credential as optional and
/// unresolved.
#[test]
fn optional_gateway_credential_found_nowhere_launches() {
    let upstream_a = RecordingUpstream::replying(UPSTREAM_REPLY);
    let upstream_b = RecordingUpstream::replying(UPSTREAM_REPLY);
    let mut project = Project::new();
    project.publish_tool(TOOL, BEARER_AUTH);
    project.publish_tool(TOOL_B, BEARER_AUTH);
    project.set_credential(CREDENTIAL, MARKER);
    project.script_manifest(
        &format!(
            "{}{}",
            tool_entry_with(
                &upstream_a.endpoint,
                &format!("      api_key: ${{{OPTIONAL_CREDENTIAL}}}\n      required: false\n"),
            ),
            tool_entry(&upstream_b.endpoint).replace(TOOL, TOOL_B),
        ),
        "",
    );

    let run = project.run(&[], &[]);
    assert!(run.ok(), "{}", run.context());
    assert!(upstream_a.requests().is_empty(), "{}", run.context());
    let requests = upstream_b.requests();
    assert_eq!(requests.len(), 1, "{}", run.context());
    assert_eq!(
        requests[0].header_values("authorization"),
        vec![format!("Bearer {MARKER}").as_str()]
    );
    let second = run.published("result-b.txt");
    assert_eq!(reported(&second, "status"), "200", "{second}");
    let first = run.published("result.txt");
    let error = first
        .split_once("error=")
        .map(|(_, error)| error)
        .unwrap_or_else(|| panic!("no error in: {first}"));
    assert!(error.contains("E-RUN-069"), "{first}");
    assert!(error.contains(OPTIONAL_CREDENTIAL), "{first}");

    let warnings = run.warning_lines("W-RUN-024");
    assert_eq!(warnings.len(), 1, "{}", run.context());
    assert!(warnings[0].contains(OPTIONAL_CREDENTIAL), "{}", warnings[0]);
    assert!(warnings[0].contains(TOOL), "{}", warnings[0]);
    assert!(!run.stderr.contains("E-MAN-003"), "{}", run.context());

    let expected = json!([
        {"artifact": TOOL, "credential": OPTIONAL_CREDENTIAL, "required": false, "source": "unresolved"},
        {"artifact": TOOL_B, "credential": CREDENTIAL, "required": true, "source": "config"},
    ]);
    let trace = run.trace();
    let session_start = trace
        .iter()
        .find(|event| event["event_type"] == "session_start")
        .unwrap_or_else(|| panic!("no session_start: {trace:?}"));
    assert_eq!(
        session_start["effective_grants"]["gateway_credentials"],
        expected
    );
    let gateway = session_start["gateways"]
        .as_array()
        .unwrap()
        .iter()
        .find(|gateway| gateway["artifact"] == TOOL)
        .unwrap_or_else(|| panic!("no gateway row: {session_start}"));
    assert_eq!(gateway["credential_source"], "unresolved", "{gateway}");

    let manifest = project.project.path().join("murmur.yaml");
    let explain_json = project
        .mur(&[])
        .args([
            "run",
            "--manifest",
            manifest.to_str().unwrap(),
            "--explain-scope",
            "--json",
        ])
        .output()
        .unwrap();
    let explain: Value = serde_json::from_slice(&explain_json.stdout).unwrap();
    assert_eq!(explain["gateway_credentials"], expected);

    let explain = project.explain_scope(&[]);
    assert!(explain.ok(), "{}", explain.context());
    let line = explain
        .stdout
        .lines()
        .skip_while(|line| *line != "Gateway credentials")
        .find(|line| line.trim_start().starts_with(&format!("{TOOL}:")))
        .unwrap_or_else(|| panic!("no Gateway credentials row: {}", explain.context()));
    assert!(line.contains(OPTIONAL_CREDENTIAL), "{line}");
    assert!(line.contains("optional"), "{line}");
    assert!(line.contains("unresolved"), "{line}");

    let doctor = project.doctor(&[]);
    let report = format!("{}{}", doctor.stdout, doctor.stderr);
    let variable = report
        .lines()
        .find(|line| line.contains(OPTIONAL_CREDENTIAL) && line.contains("unset"))
        .unwrap_or_else(|| panic!("no variable line: {report}"));
    assert!(variable.contains("optional"), "{variable}");
    assert!(report.contains("W-RUN-024"), "{report}");
    assert!(!report.contains("E-CAP-014"), "{report}");

    project.assert_key_recorded_nowhere(&run, MARKER);
}

/// Naming the gateway's upstream in `network.allow` is accepted and warned about once, naming the
/// entry and the artifact; the keyed request still goes through the gateway with one header.
#[test]
fn gateway_endpoint_in_network_allow_warns() {
    let (project, upstream) = keyed_tool_project();
    let entry = format!("127.0.0.1:{}", upstream.port);
    project.script_manifest(
        &tool_entry(&upstream.endpoint),
        &format!("capabilities:\n  network:\n    allow:\n      - \"{entry}\"\n"),
    );

    let run = project.run(&[], &[]);
    assert!(run.ok(), "{}", run.context());
    let lines = run.warning_lines("W-SEC-025");
    assert_eq!(lines.len(), 1, "{}", run.stderr);
    assert!(
        lines[0].contains(&format!("entry '{entry}'")),
        "{}",
        lines[0]
    );
    assert!(
        lines[0].contains(&format!("artifact '{TOOL}'")),
        "{}",
        lines[0]
    );
    assert!(lines[0].contains(W_SEC_025_LINK), "{}", lines[0]);

    let requests = upstream.requests();
    assert_eq!(requests.len(), 1, "{}", run.context());
    assert_eq!(
        requests[0].header_values("authorization"),
        vec![format!("Bearer {MARKER}").as_str()]
    );
    project.assert_key_recorded_nowhere(&run, MARKER);
}

/// A key the environment alone supplies can only be read at launch, which is said once, naming
/// the artifact and the reference and never the value.
#[test]
fn launch_only_gateway_credential_warns() {
    let upstream = RecordingUpstream::replying(UPSTREAM_REPLY);
    let project = Project::new();
    project.publish_tool(TOOL, BEARER_AUTH);
    project.script_manifest(&tool_entry(&upstream.endpoint), "");

    let run = project.run(&[(CREDENTIAL, MARKER)], &[]);
    assert!(run.ok(), "{}", run.context());
    let lines = run.warning_lines("W-SEC-027");
    assert_eq!(lines.len(), 1, "{}", run.stderr);
    assert!(
        lines[0].contains(&format!("artifact '{TOOL}'")),
        "{}",
        lines[0]
    );
    assert!(
        lines[0].contains(&format!("gateway.api_key: ${{{CREDENTIAL}}}")),
        "{}",
        lines[0]
    );
    assert!(lines[0].contains(W_SEC_027_LINK), "{}", lines[0]);
    assert_eq!(
        upstream.requests()[0].header_values("authorization"),
        vec![format!("Bearer {MARKER}").as_str()]
    );
    project.assert_key_recorded_nowhere(&run, MARKER);
}

// ── OAuth credentials ───────────────────────────────────────────────────────

const OAUTH_ACCESS_OLD: &str = "gwk-735c64ec-access-old-marker";
const OAUTH_ACCESS_NEW: &str = "gwk-735c64ec-access-new-marker";
const OAUTH_REFRESH_OLD: &str = "gwk-735c64ec-refresh-old-marker";
const OAUTH_REFRESH_NEW: &str = "gwk-735c64ec-refresh-new-marker";
const OAUTH_CLIENT_SECRET: &str = "gwk-735c64ec-client-secret-marker";
const OAUTH_SECRET_NAME: &str = "GW_OAUTH_SECRET";

impl Project {
    /// Rewrites the global config with `credentials:` as set so far and an `oauth.<name>` entry
    /// refreshed at `token_endpoint`'s `/token`, its client secret `${GW_OAUTH_SECRET}`.
    fn set_oauth(&mut self, name: &str, token_endpoint: &str) {
        self.set_credential(OAUTH_SECRET_NAME, OAUTH_CLIENT_SECRET);
        let path = self.config_path();
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str(&format!(
            "oauth:\n  {name}:\n    token_url: {token_endpoint}/token\n    client_id: \
             gw-oauth-client\n    client_secret: ${{{OAUTH_SECRET_NAME}}}\n"
        ));
        fs::write(&path, text).unwrap();
    }

    /// Writes `~/.murmur/oauth/<name>.json` at `0600`, in a directory left at the `0755` a plain
    /// `mkdir` gives it.
    fn write_oauth_state(&self, name: &str, state: &Value) -> PathBuf {
        let dir = self.home.path().join(".murmur").join("oauth");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let path = dir.join(format!("{name}.json"));
        fs::write(&path, state.to_string()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        path
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// A tool keyed by `oauth.GW_PROBE_KEY` with an access token about to expire: the runtime
/// refreshes it with one form post carrying the client secret, saves the rotated refresh token,
/// sends the new bearer, and records the refresh by name only.
#[test]
fn oauth_tool_gateway_refreshes_and_records_no_token() {
    let token_endpoint = RecordingUpstream::with_handler(|_, _| {
        Reply::json(
            json!({
                "access_token": OAUTH_ACCESS_NEW,
                "refresh_token": OAUTH_REFRESH_NEW,
                "expires_in": 3600,
                "token_type": "Bearer",
            })
            .to_string(),
        )
    });
    let upstream = RecordingUpstream::replying(UPSTREAM_REPLY);
    let provider = RecordingUpstream::with_handler(|index, _| {
        Reply::json(match index {
            0 => tool_use_turn("first"),
            _ => end_turn(),
        })
    });
    // `credentials.GW_PROBE_KEY` holds a key too: the `oauth:` entry wins over it.
    let mut project = agent_project(&provider, &upstream);
    project.set_oauth(CREDENTIAL, &token_endpoint.endpoint);
    let state = project.write_oauth_state(
        CREDENTIAL,
        &json!({
            "refresh_token": OAUTH_REFRESH_OLD,
            "access_token": OAUTH_ACCESS_OLD,
            "expires_at": now_unix() + 30,
        }),
    );

    let run = project.run(&[], &[]);
    assert!(run.stdout.contains("status:  ok"), "{}", run.context());

    let posts = token_endpoint.requests();
    assert_eq!(posts.len(), 1, "{}", run.context());
    let form: BTreeMap<String, String> = url::form_urlencoded::parse(&posts[0].body)
        .into_owned()
        .collect();
    assert_eq!(form["grant_type"], "refresh_token");
    assert_eq!(form["refresh_token"], OAUTH_REFRESH_OLD);
    assert_eq!(form["client_secret"], OAUTH_CLIENT_SECRET);
    let requests = upstream.requests();
    assert_eq!(requests.len(), 1, "{}", run.context());
    assert_eq!(
        requests[0].header_values("authorization"),
        vec![format!("Bearer {OAUTH_ACCESS_NEW}").as_str()]
    );

    let saved: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
    assert_eq!(saved["access_token"], OAUTH_ACCESS_NEW);
    assert_eq!(saved["refresh_token"], OAUTH_REFRESH_NEW);
    assert_eq!(
        fs::metadata(&state).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // The wide directory was narrowed, and the state file in it kept.
    assert_eq!(
        fs::metadata(state.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );

    let trace = run.trace();
    let changes: Vec<&Value> = trace
        .iter()
        .filter(|event| event["event_type"] == "gateway_credential")
        .inspect(|event| {
            assert_eq!(event["source"], "oauth", "{event}");
            assert_eq!(event["credential"], CREDENTIAL, "{event}");
        })
        .map(|event| &event["change"])
        .collect();
    assert_eq!(
        changes,
        vec!["refreshed", "refresh_token_rotated"],
        "{trace:?}"
    );
    let session_start = trace
        .iter()
        .find(|event| event["event_type"] == "session_start")
        .expect("a session_start event");
    let tool = session_start["gateways"]
        .as_array()
        .unwrap()
        .iter()
        .find(|gateway| gateway["artifact"] == TOOL)
        .expect("the tool's gateway");
    assert_eq!(tool["credential_source"], "oauth");
    assert!(run.warning_lines("W-SEC-027").is_empty(), "{}", run.stderr);
    for key in [
        MARKER,
        OAUTH_ACCESS_OLD,
        OAUTH_ACCESS_NEW,
        OAUTH_REFRESH_OLD,
        OAUTH_REFRESH_NEW,
        OAUTH_CLIENT_SECRET,
    ] {
        project.assert_key_recorded_nowhere(&run, key);
    }
}

/// The OAuth refresh a tool's request starts panics in `mur` (a debug build's
/// `MURMUR_DEBUG_HOST_CALL_PANIC=oauth-refresh:<text>`): the refresh runs as a task of its own,
/// and its panic fails the task that made the call, with one `task_failed` of cause
/// `host_call_panic`. `mur run` ends by itself, its records closed.
#[test]
fn a_panicking_oauth_refresh_fails_the_task_and_mur_ends_by_itself() {
    let token_endpoint = RecordingUpstream::with_handler(|_, _| Reply::json("{}".to_string()));
    let upstream = RecordingUpstream::replying(UPSTREAM_REPLY);
    let provider = RecordingUpstream::with_handler(|index, _| {
        Reply::json(match index {
            0 => tool_use_turn("first"),
            _ => end_turn(),
        })
    });
    let mut project = agent_project(&provider, &upstream);
    project.set_oauth(CREDENTIAL, &token_endpoint.endpoint);
    project.write_oauth_state(
        CREDENTIAL,
        &json!({
            "refresh_token": OAUTH_REFRESH_OLD,
            "access_token": OAUTH_ACCESS_OLD,
            "expires_at": now_unix() + 30,
        }),
    );

    let run = project.run(
        &[(
            "MURMUR_DEBUG_HOST_CALL_PANIC",
            "oauth-refresh:injected refresh panic",
        )],
        &[],
    );
    assert_eq!(run.output.status.signal(), None, "{}", run.context());
    assert!(!run.output.status.success(), "{}", run.context());

    let trace = run.trace();
    let failed: Vec<&Value> = trace
        .iter()
        .filter(|event| event["event_type"] == "task_failed")
        .collect();
    assert_eq!(failed.len(), 1, "{}", run.context());
    assert_eq!(failed[0]["cause"], "host_call_panic", "{}", failed[0]);
    assert!(
        failed[0]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("injected refresh panic")),
        "{}",
        failed[0]
    );
    let at = |event: &str| {
        trace
            .iter()
            .position(|line| line["event_type"] == event)
            .unwrap_or_else(|| panic!("no {event}: {}", run.context()))
    };
    assert!(at("task_failed") < at("task_end"), "{}", run.context());
    assert_eq!(trace[at("task_end")]["exit_status"], "failed");
    assert!(at("task_end") < at("session_end"), "{}", run.context());
    assert!(upstream.requests().is_empty(), "{}", run.context());
}

/// A driver keyed by `oauth.GW_DRIVER_KEY` whose refresh token the endpoint calls
/// `invalid_grant` fails the task with `E-RUN-069` naming the credential and what to run, and the
/// provider is never called, although `credentials.GW_DRIVER_KEY` holds a key.
#[test]
fn oauth_driver_invalid_grant_fails_with_e_run_069() {
    let token_endpoint = RecordingUpstream::with_handler(|_, _| Reply {
        status: 400,
        content_type: "application/json",
        body: r#"{"error":"invalid_grant","error_description":"Token has been revoked."}"#
            .to_string(),
    });
    let provider = RecordingUpstream::with_handler(|_, _| Reply::json(end_turn()));
    let mut project = agent_project_with(&provider, &bare_entry(TOOL));
    project.set_oauth(DRIVER_CREDENTIAL, &token_endpoint.endpoint);
    let state = project.write_oauth_state(
        DRIVER_CREDENTIAL,
        &json!({"refresh_token": OAUTH_REFRESH_OLD}),
    );

    let run = project.run(&[], &[]);
    assert!(!run.ok(), "{}", run.context());

    let errors: Vec<&str> = run
        .stderr
        .lines()
        .filter(|line| line.contains("error[E-RUN-069]"))
        .collect();
    assert_eq!(errors.len(), 1, "{}", run.context());
    for name in [
        DRIVER_CREDENTIAL.to_string(),
        format!("mur auth login {DRIVER_CREDENTIAL}"),
        format!("mur auth import {DRIVER_CREDENTIAL}"),
    ] {
        assert!(errors[0].contains(&name), "{name}: {}", errors[0]);
    }
    let result = fs::read_to_string(run.records_dir().join("out").join("result.txt"))
        .unwrap_or_else(|err| panic!("no out/result.txt ({err}); {}", run.context()));
    assert!(result.contains(DRIVER_CREDENTIAL), "{result}");
    assert!(result.contains("mur auth login"), "{result}");
    assert_eq!(token_endpoint.requests().len(), 1, "{}", run.context());
    assert!(provider.requests().is_empty(), "{}", run.context());

    let saved: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
    assert_eq!(saved["needs_sign_in"], true);
    let trace = run.trace();
    let changes: Vec<&Value> = trace
        .iter()
        .filter(|event| event["event_type"] == "inference_credential")
        .map(|event| &event["change"])
        .collect();
    assert_eq!(
        changes,
        vec!["refresh_failed", "needs_sign_in"],
        "{trace:?}"
    );
    for key in [OAUTH_REFRESH_OLD, OAUTH_CLIENT_SECRET, DRIVER_MARKER] {
        project.assert_key_recorded_nowhere(&run, key);
    }

    // With no `credentials.GW_DRIVER_KEY` and nothing exported, the `oauth:` entry alone
    // satisfies `mur doctor`.
    project.credentials.remove(DRIVER_CREDENTIAL);
    project.set_oauth(DRIVER_CREDENTIAL, &token_endpoint.endpoint);
    let doctor = project.mur(&[]).arg("doctor").output().unwrap();
    let report = [doctor.stdout, doctor.stderr].concat();
    let report = String::from_utf8_lossy(&report);
    assert!(!report.contains("E-CAP-014"), "{report}");
}

/// One way a tool's keyed request is refused because of its credential: how the project is set
/// up, the `gateway_credential` event the trace records, and the frame's `code`.
struct RefusalRow {
    name: &'static str,
    /// `${GW_PROBE_KEY}` is an `oauth:` entry.
    oauth: bool,
    /// Its state file holds a refresh token and no access token; without it there is no file.
    refresh_token: bool,
    /// The manifest lists `GW_PROBE_KEY` under `control.secrets`, and nothing is injected.
    injected: bool,
    /// What the tool upstream and the token endpoint answer.
    upstream_status: u16,
    token_status: u16,
    /// The event's `change`, and the field that tells the kind apart with its value.
    change: &'static str,
    detail: (&'static str, Value),
    code: &'static str,
    /// Text the tool's own result holds, as the tool reported the refusal.
    content: &'static str,
    /// Whether the refused request reached the tool upstream.
    sent: bool,
    /// The tool is stopped at its deadline after the refusal, so the call returns no result.
    stopped: bool,
}

/// A tool upstream that sends a `401`'s head and never the body its `content-length` promises, so
/// the tool reading it is still waiting when its deadline passes.
fn stalled_rejection() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        let mut open = Vec::new();
        for mut stream in listener.incoming().flatten() {
            let mut head = [0u8; 4096];
            let _ = stream.read(&mut head);
            let _ = stream.write_all(b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 64\r\n\r\n");
            open.push(stream);
        }
    });
    endpoint
}

/// A refused keyed request names its credential and the refusal's code on the call's `artifact`
/// frame, the same name the trace's `gateway_credential` event writes, while the frame's
/// `content` and `isError` stay what the call came to, a result or a deadline, and no key reaches
/// the stream.
#[test]
fn a_refused_call_names_its_credential_on_the_artifact_frame() {
    let rows = [
        RefusalRow {
            name: "needs_sign_in",
            oauth: true,
            refresh_token: false,
            injected: false,
            upstream_status: 200,
            token_status: 200,
            change: "needs_sign_in",
            detail: ("reason", json!("missing")),
            code: "E-RUN-069",
            content: "E-RUN-069:",
            sent: false,
            stopped: false,
        },
        RefusalRow {
            name: "refresh_failed",
            oauth: true,
            refresh_token: true,
            injected: false,
            upstream_status: 200,
            token_status: 500,
            change: "refresh_failed",
            detail: ("reason", json!("http_status")),
            code: "E-RUN-069",
            content: "E-RUN-069:",
            sent: false,
            stopped: false,
        },
        RefusalRow {
            name: "not_injected",
            oauth: false,
            refresh_token: false,
            injected: true,
            upstream_status: 200,
            token_status: 200,
            change: "unreadable",
            detail: ("reason", json!("not_injected")),
            code: "E-RUN-071",
            content: "has not been injected",
            sent: false,
            stopped: false,
        },
        RefusalRow {
            name: "rejected",
            oauth: false,
            refresh_token: false,
            injected: false,
            upstream_status: 401,
            token_status: 200,
            change: "rejected",
            detail: ("status", json!(401)),
            code: "E-RUN-072",
            content: "status=401",
            sent: true,
            stopped: false,
        },
        RefusalRow {
            name: "rejected_then_stopped",
            oauth: false,
            refresh_token: false,
            injected: false,
            upstream_status: 401,
            token_status: 200,
            change: "rejected",
            detail: ("status", json!(401)),
            code: "E-RUN-072",
            content: "execution deadline",
            sent: true,
            stopped: true,
        },
    ];
    for row in rows {
        let key = format!("gwk-78b0ccd4-{}-key-marker", row.name);
        let driver_key = format!("gwk-78b0ccd4-{}-driver-marker", row.name);
        let refresh = format!("gwk-78b0ccd4-{}-refresh-marker", row.name);
        let (upstream_status, token_status) = (row.upstream_status, row.token_status);
        let upstream = RecordingUpstream::with_handler(move |_, _| Reply {
            status: upstream_status,
            content_type: "application/json",
            body: UPSTREAM_REPLY.to_string(),
        });
        let token_endpoint = RecordingUpstream::with_handler(move |_, _| Reply {
            status: token_status,
            content_type: "application/json",
            body: "{}".to_string(),
        });
        let provider = RecordingUpstream::with_handler(|index, _| {
            Reply::json(match index {
                0 => tool_use_turn("first"),
                _ => end_turn(),
            })
        });
        let mut project = if row.stopped {
            agent_project_with(&provider, &tool_entry(&stalled_rejection()))
        } else {
            agent_project(&provider, &upstream)
        };
        project.set_credential(CREDENTIAL, &key);
        project.set_credential(DRIVER_CREDENTIAL, &driver_key);
        if row.oauth {
            project.set_oauth(CREDENTIAL, &token_endpoint.endpoint);
        }
        if row.refresh_token {
            project.write_oauth_state(CREDENTIAL, &json!({ "refresh_token": refresh }));
        }
        let manifest = project.project.path().join("murmur.yaml");
        if row.injected {
            let mut text = fs::read_to_string(&manifest).unwrap();
            text.push_str(&format!("control:\n  secrets: [{CREDENTIAL}]\n"));
            fs::write(&manifest, text).unwrap();
        }
        if row.stopped {
            let mut text = fs::read_to_string(&manifest).unwrap();
            text.push_str("capabilities:\n  limits:\n    deadline_seconds: 10\n");
            fs::write(&manifest, text).unwrap();
        }

        let capsule =
            common::door_capsule::MurRun::start(project.home.path(), &manifest, true, &[], &[]);
        let (response, events) = common::stream::stream_message(
            &capsule.url(),
            None,
            json!({"message": {"messageId": "msg-1", "role": "ROLE_USER",
                "parts": [{"text": "call the probe", "mediaType": "text/plain"}]}}),
            true,
        );
        let context = format!("{}: {}\n{}", row.name, response.body, capsule.stderr());
        let artifacts: Vec<&Value> = events
            .iter()
            .filter(|event| event.kind() == "artifact")
            .map(|event| event.frame())
            .collect();
        assert_eq!(artifacts.len(), 1, "{context}");
        let frame = artifacts[0];
        assert_eq!(frame["toolName"], tool_name_of(TOOL), "{context}");
        assert_eq!(frame["code"], row.code, "{context}");
        assert_eq!(frame["credential"], CREDENTIAL, "{context}");
        // The probe reports a refusal as passed; only the stopped call is an error.
        assert_eq!(frame["isError"], row.stopped, "{context}");
        let content = frame["content"].as_str().unwrap();
        assert!(content.contains(row.content), "{}: {content}", row.name);
        // The stalled upstream stands in for the recording one.
        assert_eq!(
            upstream.requests().len(),
            usize::from(row.sent && !row.stopped),
            "{context}"
        );

        let trace = only_trace(project.home.path());
        let event = trace
            .iter()
            .find(|event| {
                event["event_type"] == "gateway_credential"
                    && event["artifact"] == TOOL
                    && event["change"] == row.change
            })
            .unwrap_or_else(|| panic!("{}: no {} event in {trace:?}", row.name, row.change));
        assert_eq!(frame["credential"], event["credential"], "{event}");
        assert_eq!(event[row.detail.0], row.detail.1, "{event}");
        if row.change == "rejected" {
            assert_eq!(event["retried"], false, "{event}");
        }

        for marker in [key.as_str(), &driver_key, &refresh, OAUTH_CLIENT_SECRET] {
            assert!(!frame.to_string().contains(marker), "{}", row.name);
            assert!(!response.body.contains(marker), "{}", row.name);
        }
    }
}

const LOGIN_ACCESS: &str = "gwk-510fdd4f-login-access-marker";
const LOGIN_REFRESH: &str = "gwk-510fdd4f-login-refresh-marker";
const LOGIN_CODE: &str = "gwk-510fdd4f-login-code-marker";

/// A credential signed in with `mur auth login` keys the next `mur run` with no other step: the
/// tool's upstream gets the access token the login stored, the token endpoint sees only the
/// login's exchange, and no token, code or client secret is recorded.
#[test]
fn oauth_login_then_run_sends_the_stored_token() {
    let token_endpoint = RecordingUpstream::with_handler(|_, _| {
        Reply::json(
            json!({
                "access_token": LOGIN_ACCESS,
                "refresh_token": LOGIN_REFRESH,
                "expires_in": 3600,
            })
            .to_string(),
        )
    });
    let upstream = RecordingUpstream::replying(UPSTREAM_REPLY);
    let mut project = Project::new();
    project.publish_tool(TOOL, BEARER_AUTH);
    project.set_oauth(CREDENTIAL, &token_endpoint.endpoint);
    let mut config = fs::OpenOptions::new()
        .append(true)
        .open(project.config_path())
        .unwrap();
    writeln!(
        config,
        "    authorize_url: {}/authorize",
        token_endpoint.endpoint
    )
    .unwrap();
    project.script_manifest(&tool_entry(&upstream.endpoint), "");

    let mut login = std::process::Command::new(assert_cmd::cargo::cargo_bin("mur"));
    login
        .env("HOME", project.home.path())
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove(CREDENTIAL)
        .current_dir(project.project.path())
        .args([
            "auth",
            "login",
            CREDENTIAL,
            "--no-browser",
            "--timeout",
            "60",
        ]);
    let login = common::oauth_browser::Login::start(
        login,
        &format!("{}/authorize", token_endpoint.endpoint),
    );
    let state = login.one("state");
    let answer = login.browse(&format!("/callback?code={LOGIN_CODE}&state={state}"));
    assert_eq!(answer.status, 200, "{}", answer.body);
    let finished = login.finish();
    assert!(finished.status.success(), "{}", finished.context());

    let run = project.run(&[], &[]);
    assert!(run.ok(), "{}", run.context());
    let requests = upstream.requests();
    assert_eq!(requests.len(), 1, "{}", run.context());
    assert_eq!(
        requests[0].header_values("authorization"),
        vec![format!("Bearer {LOGIN_ACCESS}").as_str()]
    );
    let posts = token_endpoint.requests();
    assert_eq!(posts.len(), 1, "{}", run.context());
    let form: BTreeMap<String, String> = url::form_urlencoded::parse(&posts[0].body)
        .into_owned()
        .collect();
    assert_eq!(form["grant_type"], "authorization_code");

    let session_start = run
        .trace()
        .into_iter()
        .find(|event| event["event_type"] == "session_start")
        .expect("a session_start event");
    let tool = session_start["gateways"]
        .as_array()
        .unwrap()
        .iter()
        .find(|gateway| gateway["artifact"] == TOOL)
        .cloned()
        .expect("the tool's gateway");
    assert_eq!(tool["credential_source"], "oauth");
    for key in [LOGIN_ACCESS, LOGIN_REFRESH, LOGIN_CODE, OAUTH_CLIENT_SECRET] {
        project.assert_key_recorded_nowhere(&run, key);
        assert!(!finished.stdout.contains(key) && !finished.stderr.contains(key));
    }
}
