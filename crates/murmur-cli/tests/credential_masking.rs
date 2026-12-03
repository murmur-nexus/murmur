//! Credential masking through the real `mur` binary: every credential value `mur` knows about —
//! a `credentials:` entry, a resolved `gateway.api_key`, a secret-shaped `env.allow` value — is
//! replaced by `[redacted]` in what the session records and what `mur` prints, while the tool or
//! upstream that needs the value still receives it.
//!
//! Every value is a fake assembled at run time; no source line carries one.

#[path = "common/mod.rs"]
mod common;

use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use assert_cmd::Command;
use capsule_runtime::secret_mask::MARKER;
use common::leaks::{files_containing, hex, sha256_hex};
use common::recording_upstream::{RecordingUpstream, Reply};
use murmur_artifact::tool_name_of;
use serde_json::{json, Value};
use tempfile::TempDir;

const DRIVER: &str = "local/murmur-driver-anthropic";
const TOOL: &str = "local/gateway-probe";
const VERSION: &str = "0.1.0";
const ANTHROPIC_AUTH: &str = "upstream_auth:\n  header: x-api-key\n  value: \"{key}\"\n";
const BEARER_AUTH: &str = "upstream_auth:\n  header: Authorization\n  value: \"Bearer {key}\"\n";
const PROVIDER_CREDENTIAL: &str = "PROVIDER_KEY";
const UNREFERENCED_CREDENTIAL: &str = "PROBE_GITHUB_TOKEN";
const GRANTED_ENV: &str = "PROBE_API_TOKEN";
const GATEWAY_ENV: &str = "GW_MASK_KEY";

/// A fresh fake value starting with `tag`, 30 bytes or more, unique within the run.
fn fake(tag: &str) -> String {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let seed = format!(
        "{tag}:{}:{}:{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    );
    format!("{tag}-{}", &sha256_hex(seed.as_bytes())[..24])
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

    fn set_credential(&mut self, name: &str, value: &str) {
        self.credentials.insert(name.to_string(), value.to_string());
        let mut text = String::from("credentials:\n");
        for (name, value) in &self.credentials {
            text.push_str(&format!("  {name}: {value}\n"));
        }
        self.write_config(&text);
    }

    fn write_config(&self, text: &str) {
        let path = self.config_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn publish_driver(&self) {
        let artifact = common::create_driver_artifact_with_auth(
            self.artifacts.path(),
            DRIVER,
            VERSION,
            &common::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
            &format!("{ANTHROPIC_AUTH}{}", common::FIXTURE_DRIVER_MODELS),
        );
        common::publish_local(&self.home, &artifact).success();
    }

    fn publish_probe(&self) {
        use zip::{
            write::{FileOptions, SimpleFileOptions},
            CompressionMethod, ZipWriter,
        };
        let wasm = fs::read(common::fixture_path(
            "gateway-probe/tool/gateway-probe.wasm",
        ))
        .unwrap();
        let name = tool_name_of(TOOL);
        let manifest = format!("name: {name}\nversion: {VERSION}\nruntime: wasm\n{BEARER_AUTH}");
        let path = self
            .artifacts
            .path()
            .join(format!("{name}-{VERSION}.mur.zip"));
        let mut zip = ZipWriter::new(fs::File::create(&path).unwrap());
        let options: SimpleFileOptions =
            FileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("murmur.yaml", options).unwrap();
        zip.write_all(manifest.as_bytes()).unwrap();
        zip.start_file("tool.wasm", options).unwrap();
        zip.write_all(&wasm).unwrap();
        zip.finish().unwrap();
        common::publish_local(&self.home, &path).success();
    }

    fn workdir(&self) -> PathBuf {
        let workdir = self.project.path().join("workdir");
        fs::create_dir_all(&workdir).unwrap();
        workdir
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
            .env_remove(GRANTED_ENV)
            .env_remove(GATEWAY_ENV)
            .current_dir(self.project.path());
        for (name, value) in env {
            command.env(name, value);
        }
        command
    }

    fn run(&self, env: &[(&str, &str)], task: &str) -> Run {
        let manifest = self.project.path().join("murmur.yaml");
        let workdir = self.workdir();
        Run::of(
            self.mur(env)
                .args([
                    "run",
                    "--manifest",
                    manifest.to_str().unwrap(),
                    "--workdir",
                    workdir.to_str().unwrap(),
                    "--task",
                    task,
                    "--verbose",
                ])
                .output()
                .unwrap(),
        )
    }

    /// No file under the records tree or the conversation records holds `needle`, and neither does
    /// `run`'s output.
    fn assert_recorded_nowhere(&self, run: &Run, needle: &str, label: &str) {
        let murmur = self.home.path().join(".murmur");
        for root in [murmur.join("records"), murmur.join("conversations")] {
            let leaks = files_containing(&root, needle.as_bytes());
            assert!(
                leaks.is_empty(),
                "{label} under {}: {leaks:?}",
                root.display()
            );
        }
        assert!(!run.stdout.contains(needle), "{label} in stdout");
        assert!(!run.stderr.contains(needle), "{label} in stderr");
    }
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

    fn context(&self) -> String {
        format!("stdout:\n{}\nstderr:\n{}", self.stdout, self.stderr)
    }

    fn records_dir(&self) -> PathBuf {
        assert!(self.stdout.contains("records: "), "{}", self.context());
        common::parse_records_from_stdout(&self.stdout)
    }

    fn trace(&self) -> Vec<Value> {
        fs::read_to_string(self.records_dir().join("trace.jsonl"))
            .unwrap_or_else(|err| panic!("no trace.jsonl ({err}); {}", self.context()))
            .lines()
            .map(|line| serde_json::from_str(line).expect("every trace line parses"))
            .collect()
    }
}

/// Every blob under `records` is named by the SHA-256 of its bytes. Returns how many there are.
fn assert_blobs_named_by_their_digest(records: &Path) -> usize {
    let Ok(entries) = fs::read_dir(records.join("blobs")) else {
        return 0;
    };
    let mut count = 0;
    for entry in entries.flatten() {
        let bytes = fs::read(entry.path()).unwrap();
        assert_eq!(
            entry.file_name().to_string_lossy(),
            sha256_hex(&bytes),
            "{}",
            entry.path().display()
        );
        count += 1;
    }
    count
}

fn assert_trace_verifies(project: &Project, records: &Path) {
    let verify = project
        .mur(&[])
        .args(["trace", "verify", records.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "mur trace verify failed:\n{}\n{}",
        String::from_utf8_lossy(&verify.stdout),
        String::from_utf8_lossy(&verify.stderr)
    );
}

fn anthropic_turn(id: &str, content: Value, stop_reason: &str) -> String {
    json!({
        "id": format!("msg_{id}"),
        "type": "message",
        "role": "assistant",
        "model": "test-model",
        "content": content,
        "stop_reason": stop_reason,
        "stop_sequence": Value::Null,
        "usage": {"input_tokens": 1, "output_tokens": 1}
    })
    .to_string()
}

fn tool_use(id: &str, name: &str, input: Value) -> String {
    anthropic_turn(
        id,
        json!([{"type": "tool_use", "id": format!("toolu_{id}"), "name": name, "input": input}]),
        "tool_use",
    )
}

fn end_turn(text: &str) -> String {
    anthropic_turn("end", json!([{"type": "text", "text": text}]), "end_turn")
}

/// A provider that answers only a request whose `x-api-key` is `key`, with `turns` in order, and
/// `401` to any other.
fn keyed_provider(key: String, turns: Vec<String>) -> RecordingUpstream {
    RecordingUpstream::with_handler(move |index, request| {
        if request.header_values("x-api-key") != vec![key.as_str()] {
            return Reply {
                status: 401,
                content_type: "application/json",
                body: r#"{"type":"error","error":{"type":"authentication_error"}}"#.to_string(),
            };
        }
        Reply::json(
            turns
                .get(index)
                .cloned()
                .unwrap_or_else(|| end_turn("done")),
        )
    })
}

fn request_bodies(upstream: &RecordingUpstream) -> Vec<Value> {
    upstream
        .requests()
        .iter()
        .map(|request| serde_json::from_slice(&request.body).expect("a JSON request body"))
        .collect()
}

/// The driver entry, keyed by `${PROVIDER_KEY}`, for an agent capsule.
fn driver_entry(provider: &RecordingUpstream) -> String {
    format!(
        "  - name: {DRIVER}\n    version: {VERSION}\n    runtime: driver\n    gateway:\n      \
         endpoint: {}\n      api_key: ${{{PROVIDER_CREDENTIAL}}}\n",
        provider.endpoint
    )
}

/// The probe tool entry, its gateway at `endpoint` keyed by `${GW_MASK_KEY}`.
fn probe_entry(endpoint: &str) -> String {
    format!(
        "  - name: {TOOL}\n    version: {VERSION}\n    runtime: tool\n    gateway:\n      \
         endpoint: {endpoint}/v1\n      api_key: ${{{GATEWAY_ENV}}}\n"
    )
}

const INFERENCE: &str =
    "inference:\n  transport: http\n  model: test-model\n  driver:\n    artifact: local/murmur-driver-anthropic\n";

// ── S5 ──────────────────────────────────────────────────────────────────────

/// A config token and an `env.allow` secret that a command prints from a work-folder file are
/// masked in every record and in `mur run`'s output, while the provider still receives its key.
#[test]
fn a_config_token_and_an_env_secret_echoed_by_a_command_are_masked_everywhere() {
    if capsule_runtime::skip_without_egress_namespace(
        "a_config_token_and_an_env_secret_echoed_by_a_command_are_masked_everywhere",
    ) {
        return;
    }
    let provider_key = fake("pk");
    let github_token = fake("ghp");
    let granted = fake("api");
    let (github_head, github_tail) = github_token.split_at(12);

    let provider = keyed_provider(
        provider_key.clone(),
        vec![
            tool_use("cat", "bash", json!({"command": "cat note.txt"})),
            end_turn(&format!("finished; the provider key was {provider_key}")),
        ],
    );
    let mut project = Project::new();
    project.publish_driver();
    project.set_credential(PROVIDER_CREDENTIAL, &provider_key);
    project.set_credential(UNREFERENCED_CREDENTIAL, &github_token);
    project.write_manifest(&format!(
        "name: masking-agent\nversion: 0.1.0\nartifacts:\n{}capabilities:\n  env:\n    allow:\n      \
         - {GRANTED_ENV}\n  shell:\n    allow:\n      - bash\n      - cat\n{INFERENCE}trace:\n  \
         capture: content\n",
        driver_entry(&provider)
    ));
    // The secrets at both ends of more output than a tool result carries, so the command's full
    // output is also written to `logs/shell-<ms>.log` and whichever end the result keeps holds
    // all three.
    let secrets =
        format!("whole: {github_token}\nbroken: {github_head}\n{github_tail}\nenv: {granted}\n");
    let filler = "filler line without any credential\n".repeat(24 * 1024 / 35);
    fs::write(
        project.workdir().join("note.txt"),
        format!("{secrets}{filler}{secrets}"),
    )
    .unwrap();

    // The operator's own `--task` is trusted: the model reads it as written, and its copies in
    // records are masked.
    let task = format!("print the note; the token is {github_token}");
    let run = project.run(&[(GRANTED_ENV, &granted)], &task);
    assert!(run.stdout.contains("status:  ok"), "{}", run.context());

    let requests = provider.requests();
    assert_eq!(requests.len(), 2, "{}", run.context());
    for request in &requests {
        assert_eq!(
            request.header_values("x-api-key"),
            vec![provider_key.as_str()]
        );
    }
    assert!(
        requests[0].body_text().contains(&task),
        "the trusted task reaches the model as written"
    );
    let tool_result = common::find_tool_result(&request_bodies(&provider), "toolu_cat")
        .expect("the second request carries the bash result");
    let result_text = common::extract_result_text(&tool_result);
    assert!(result_text.contains(MARKER), "{result_text}");
    assert!(result_text.matches(MARKER).count() >= 3, "{result_text}");
    for (value, label) in [(&github_token, "V2"), (&granted, "V3")] {
        assert!(
            !result_text.contains(value.as_str()),
            "{label} reached the model"
        );
    }
    assert!(
        !result_text.contains(github_head),
        "the broken V2 reached the model"
    );

    for (value, label) in [
        (provider_key.as_str(), "V1"),
        (github_token.as_str(), "V2"),
        (granted.as_str(), "V3"),
        (github_head, "the head of the broken V2"),
    ] {
        project.assert_recorded_nowhere(&run, value, label);
    }

    let records = run.records_dir();
    let trace = run.trace();
    let tool_call = trace
        .iter()
        .find(|event| event["event_type"] == "tool_call" && event["tool_name"] == "bash")
        .unwrap_or_else(|| panic!("no bash tool_call in {trace:?}"));
    assert!(
        tool_call.to_string().contains(MARKER),
        "the tool_call line holds no marker: {tool_call}"
    );
    let shell_logs: Vec<PathBuf> = fs::read_dir(records.join("logs"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("shell-")
        })
        .collect();
    assert!(!shell_logs.is_empty(), "no logs/shell-*.log");
    for log in &shell_logs {
        let text = fs::read_to_string(log).unwrap();
        assert_eq!(text.matches(MARKER).count(), 6, "{}: {text}", log.display());
    }
    let result = fs::read_to_string(records.join("out").join("result.txt")).unwrap();
    assert_eq!(result, format!("finished; the provider key was {MARKER}"));
    assert!(
        assert_blobs_named_by_their_digest(&records) > 0,
        "content capture wrote no blob"
    );
    assert_trace_verifies(&project, &records);
    eprintln!("mur run printed:\n{}", run.context());
}

// ── S6 ──────────────────────────────────────────────────────────────────────

/// An upstream answering `200` with the `Authorization` it received echoed only when that is
/// `Bearer <key>`, else `401`.
fn echoing_upstream(key: String) -> RecordingUpstream {
    RecordingUpstream::with_handler(move |_, request| {
        let received = request.header_values("authorization").join(",");
        if received == format!("Bearer {key}") {
            Reply::json(json!({ "authorization": received }).to_string())
        } else {
            Reply {
                status: 401,
                content_type: "application/json",
                body: "{}".to_string(),
            }
        }
    })
}

/// The `key=value` report the probe returned, for `field`.
fn reported<'a>(report: &'a str, field: &str) -> &'a str {
    report
        .split_whitespace()
        .find_map(|pair| pair.strip_prefix(&format!("{field}=")))
        .unwrap_or_else(|| panic!("'{field}=' missing from report: {report:?}"))
}

/// The tool that needs the credential receives the real value; the upstream's echo of it is
/// masked in the response blob, which is still named by the digest of its bytes.
#[test]
fn a_gateway_key_reaches_its_upstream_and_its_echo_is_masked() {
    let gateway_key = fake("gwk");
    let upstream = echoing_upstream(gateway_key.clone());
    let project = Project::new();
    project.publish_probe();
    fs::copy(
        common::fixture_path("gateway-probe/capsule/capsule-gateway-probe.wasm"),
        project.project.path().join("capsule.wasm"),
    )
    .unwrap();
    project.write_manifest(&format!(
        "name: gateway-capsule\nversion: 0.1.0\nartifacts:\n{}trace:\n  capture: content\n",
        probe_entry(&upstream.endpoint)
    ));

    let run = project.run(&[(GATEWAY_ENV, &gateway_key)], &hex("no-marker"));
    assert!(run.output.status.success(), "{}", run.context());

    let report = fs::read_to_string(project.workdir().join("out").join("result.txt"))
        .unwrap_or_else(|err| panic!("no report ({err}); {}", run.context()));
    assert_eq!(reported(&report, "status"), "200", "{report}");
    let requests = upstream.requests();
    assert_eq!(requests.len(), 1, "{}", run.context());
    assert_eq!(
        requests[0].header_values("authorization"),
        vec![format!("Bearer {gateway_key}").as_str()]
    );

    let records = run.records_dir();
    let line = run
        .trace()
        .into_iter()
        .find(|event| event["event_type"] == "network_request")
        .expect("a network_request line");
    let response_sha = line["response_sha256"].as_str().expect("a response digest");
    let blob = fs::read(records.join("blobs").join(response_sha)).expect("the response blob");
    assert_eq!(sha256_hex(&blob), response_sha);
    let blob: Value = serde_json::from_slice(&blob).expect("the masked blob is still JSON");
    assert_eq!(blob["authorization"], format!("Bearer {MARKER}"));
    assert_blobs_named_by_their_digest(&records);
    let leaks = files_containing(
        &common::records_root(project.home.path()),
        gateway_key.as_bytes(),
    );
    assert!(leaks.is_empty(), "{leaks:?}");
    assert!(!run.stdout.contains(&gateway_key) && !run.stderr.contains(&gateway_key));
    eprintln!("mur run printed:\n{}", run.context());
}

/// A guest granted a secret-shaped `env.allow` name receives the real value, and no record holds
/// it.
#[test]
fn a_granted_env_secret_reaches_the_guest_and_no_record() {
    let provider_key = fake("pk");
    let granted = fake("api");
    let gateway_key = fake("gwk");
    let upstream = echoing_upstream(gateway_key.clone());
    let provider = keyed_provider(
        provider_key.clone(),
        vec![
            tool_use(
                "probe",
                tool_name_of(TOOL),
                json!({"marker_hex": hex(&granted)}),
            ),
            end_turn("probed"),
        ],
    );
    let mut project = Project::new();
    project.publish_driver();
    project.publish_probe();
    project.set_credential(PROVIDER_CREDENTIAL, &provider_key);
    project.write_manifest(&format!(
        "name: masking-agent\nversion: 0.1.0\nartifacts:\n{}{}capabilities:\n  env:\n    allow:\n      \
         - {GRANTED_ENV}\n{INFERENCE}trace:\n  capture: content\n",
        driver_entry(&provider),
        probe_entry(&upstream.endpoint),
    ));

    let run = project.run(
        &[(GRANTED_ENV, &granted), (GATEWAY_ENV, &gateway_key)],
        "probe",
    );
    assert!(run.stdout.contains("status:  ok"), "{}", run.context());
    let tool_result = common::find_tool_result(&request_bodies(&provider), "toolu_probe")
        .expect("the probe's result reached the model");
    let report = common::extract_result_text(&tool_result);
    assert_eq!(reported(&report, "marker_in_env"), "true", "{report}");
    assert_eq!(reported(&report, "status"), "200", "{report}");
    project.assert_recorded_nowhere(&run, &granted, "V3");
    project.assert_recorded_nowhere(&run, &gateway_key, "V4");
    project.assert_recorded_nowhere(&run, &provider_key, "V1");
    assert_blobs_named_by_their_digest(&run.records_dir());
}

// ── S8 ──────────────────────────────────────────────────────────────────────

/// A `credentials:` written as one scalar is reported as a config problem without the scalar.
#[test]
fn a_scalar_credentials_block_is_reported_without_its_value() {
    let scalar = fake("scalar");
    let project = Project::new();
    project.write_config(&format!("credentials: {scalar}\n"));
    project.write_manifest("name: masking-script\nversion: 0.1.0\nartifacts: []\n");
    let run = project.run(&[], "x");
    assert!(!run.output.status.success(), "{}", run.context());
    assert!(!run.stdout.contains(&scalar), "{}", run.context());
    assert!(!run.stderr.contains(&scalar), "{}", run.context());
    assert!(run.stderr.contains("config.yaml"), "{}", run.context());
    assert!(run.stderr.contains(MARKER), "{}", run.context());
    let doctor = Run::of(project.mur(&[]).arg("doctor").output().unwrap());
    assert!(!doctor.stdout.contains(&scalar), "{}", doctor.context());
    assert!(!doctor.stderr.contains(&scalar), "{}", doctor.context());
    eprintln!(
        "mur run printed:\n{}\nmur doctor printed:\n{}",
        run.context(),
        doctor.context()
    );
}

/// A credential value that is also a capsule name is masked in the error naming it, and doctor
/// prints no credential, literal key or referenced value.
#[test]
fn errors_and_doctor_never_print_a_credential_value() {
    let name_token = fake("probe");
    let literal = fake("literal");
    let referenced = fake("referenced");
    let mut project = Project::new();
    project.set_credential("PROBE_NAME_TOKEN", &name_token);

    let run = Run::of(
        project
            .mur(&[])
            .args([
                "run",
                "--capsule",
                &format!("local/{name_token}"),
                "--capsule-version",
                VERSION,
                "--task",
                "x",
            ])
            .output()
            .unwrap(),
    );
    assert!(!run.output.status.success(), "{}", run.context());
    assert!(run.stderr.contains(MARKER), "{}", run.context());
    assert!(!run.stderr.contains(&name_token), "{}", run.context());
    assert!(!run.stdout.contains(&name_token), "{}", run.context());
    eprintln!("mur run --capsule printed:\n{}", run.context());

    project.write_manifest(&format!(
        "name: masking-doctor\nversion: 0.1.0\nartifacts:\n  - name: {DRIVER}\n    version: \
         {VERSION}\n    runtime: driver\n    gateway:\n      endpoint: http://127.0.0.1:9\n      \
         api_key: {literal}\n  - name: {TOOL}\n    version: {VERSION}\n    runtime: tool\n    \
         gateway:\n      endpoint: http://127.0.0.1:9/v1\n      api_key: ${{PROBE_REF_KEY}}\n\
         {INFERENCE}"
    ));
    for args in [&["doctor"][..], &["doctor", "--json"][..]] {
        let doctor = Run::of(
            project
                .mur(&[("PROBE_REF_KEY", &referenced)])
                .args(args)
                .output()
                .unwrap(),
        );
        for (value, label) in [(&name_token, "V6"), (&literal, "V7"), (&referenced, "V8")] {
            assert!(
                !doctor.stdout.contains(value.as_str()) && !doctor.stderr.contains(value.as_str()),
                "{args:?} printed {label}:\n{}",
                doctor.context()
            );
        }
        if args.len() == 2 {
            serde_json::from_str::<Value>(&doctor.stdout).unwrap_or_else(|err| {
                panic!("doctor --json is not JSON ({err}): {}", doctor.stdout)
            });
        }
        eprintln!("mur {args:?} printed:\n{}", doctor.context());
    }
}
