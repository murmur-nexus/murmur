//! The deploying machine for `mur deploy run` tests against a
//! [`LoopbackTarget`](super::loopback_target::LoopbackTarget): a `HOME` where
//! `mur beta enable mur-deploy` turned the beta flag on, and an agent capsule whose anthropic
//! driver reaches an in-test upstream, with one WASM tool and one skill, installed in its global
//! store without precompiling.

use std::{
    fs,
    io::Write,
    net::TcpStream,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use assert_cmd::Command;
use tempfile::TempDir;

use super::{
    loopback_target::{now_ns, LoopbackTarget},
    recording_upstream::{RecordingUpstream, Reply},
};

// Installed from their `.mur.zip` files, so filed in the `local` scope.
pub const DRIVER: &str = "local/murmur-driver-anthropic";
pub const TOOL: &str = "local/echo-tool";
pub const SKILL: &str = "local/echo-skill";
pub const VERSION: &str = "0.1.0";
pub const KEY: &str = "sk-loopback-deploy";
pub const CEILING_ENV: &str = "MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES";
/// Manifest lines for a capsule that takes tasks until it is stopped, so a deployed one stays up
/// between tasks.
pub const STAYS_UP: &str = "lifecycle:\n  task_acceptance: queue\n  after_task: sleep\n";
/// A bearer door with one declared credential besides the operator.
pub const AUTHENTICATED: &str =
    "network:\n  authentication:\n    scheme: bearer\n    credentials:\n      \
                             watcher: {scopes: [GetTask]}\n";
/// A [`target_mur`] body that fails before its startup line. It lives for a second first:
/// `systemctl start` fails when the process is gone before the start is reported.
pub const EXITS_BEFORE_STARTUP_LINE: &str =
    "  echo 'sentinel: the capsule could not start' >&2\n  sleep 1\n  exit 3";

/// Writes `body` to `dir/name`, mode `0755`.
pub fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// A target `mur` that, for `run --manifest`, runs `body` instead; everything else goes to the
/// real `mur`.
pub fn target_mur(dir: &Path, body: &str) -> PathBuf {
    write_script(
        dir,
        "mur",
        &format!(
            "#!/bin/sh\nif [ \"$1\" = run ] && [ \"$2\" = --manifest ]; then\n{body}\nfi\n\
             exec '{}' \"$@\"\n",
            real_mur().display()
        ),
    )
}

/// Waits, up to `bound`, until `ready` holds; fails the test naming `what` otherwise.
pub fn wait_until(bound: Duration, what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + bound;
    while !ready() {
        assert!(Instant::now() < deadline, "{what} within {bound:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The `ssh <login> <command>` the deploy's `door:` line names, split into login and command.
pub fn door_command(stdout: &str) -> (String, String) {
    let hint = stdout
        .lines()
        .find_map(|line| line.strip_prefix("door: bearer — read a token on the target: ssh "))
        .unwrap_or_else(|| panic!("no door line in {stdout}"));
    let (login, command) = hint.split_once(' ').unwrap();
    (login.to_string(), command.to_string())
}

/// `mur <args>` with `HOME` at `home` and `PATH` reaching `target`'s shims.
pub fn mur_against(home: &Path, target: &LoopbackTarget, args: &[&str]) -> std::process::Output {
    Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home)
        .env("TMPDIR", tmp_dir(home))
        .env("PATH", target.path_env())
        .args(args)
        .timeout(Duration::from_secs(120))
        .output()
        .unwrap()
}

/// `<home>/tmp`, created: the `TMPDIR` every `mur` a test runs against `home` gets, so the
/// private directories its SSH connections leave can be listed ([`control_dirs`]).
pub fn tmp_dir(home: &Path) -> PathBuf {
    let tmp = home.join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    tmp
}

/// The `mur-ssh-*` directories (a connection's control socket and log) left in the `TMPDIR` of
/// the `mur` runs against `home`.
pub fn control_dirs(home: &Path) -> Vec<PathBuf> {
    fs::read_dir(home.join("tmp"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("mur-ssh-"))
        .map(|entry| entry.path())
        .collect()
}

const END_TURN: &str = r#"{"id":"msg_1","type":"message","role":"assistant","model":"test-model","content":[{"type":"text","text":"done"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}"#;

/// The deploying machine: a `HOME` where `mur beta enable mur-deploy` enabled the feature, with
/// the capsule's three artifacts in its global store, installed without precompiling, and the
/// capsule's project directory.
pub struct Deployer {
    pub home: TempDir,
    pub project: TempDir,
    pub manifest: PathBuf,
    pub upstream: RecordingUpstream,
    /// When each upstream request arrived, on the shims' clock.
    arrivals: Arc<Mutex<Vec<u128>>>,
}

impl Default for Deployer {
    fn default() -> Self {
        Self::new()
    }
}

impl Deployer {
    pub fn new() -> Self {
        Self::with_manifest_lines("")
    }

    /// [`Self::new`] with `extra` appended to the capsule's manifest: whole YAML lines, each
    /// ending in a newline, at the top level.
    pub fn with_manifest_lines(extra: &str) -> Self {
        Self::build(extra, super::FIXTURE_DRIVER_MODELS, "")
    }

    /// [`Self::new`] with the driver's bundled `murmur.yaml` ending in `models_tail` (whole YAML
    /// lines at the top level, such as a `models:` table) in place of the fixture's `models:`
    /// table listing `test-model`. The capsule sets `inference.max_tokens: 4096`, so a table that
    /// does not list `test-model` leaves it an output cap.
    pub fn with_driver_models(models_tail: &str) -> Self {
        Self::build("", models_tail, "  max_tokens: 4096\n")
    }

    fn build(extra: &str, models_tail: &str, inference_lines: &str) -> Self {
        let home = TempDir::new().unwrap();
        let project = TempDir::new().unwrap();
        let artifacts = TempDir::new().unwrap();
        fs::create_dir_all(home.path().join(".murmur")).unwrap();
        Command::cargo_bin("mur")
            .unwrap()
            .env("HOME", home.path())
            .args(["beta", "enable", "mur-deploy"])
            .assert()
            .success();

        let zips = [
            super::create_driver_artifact_with_auth(
                artifacts.path(),
                DRIVER,
                VERSION,
                &super::fixture_path("drivers/anthropic/driver/murmur-driver-anthropic.wasm"),
                &format!("{}{models_tail}", super::FIXTURE_DRIVER_AUTH),
            ),
            super::create_tool_artifact(
                artifacts.path(),
                TOOL,
                VERSION,
                &super::fixture_path("run/components/echo-tool.wasm"),
            ),
            super::create_skill_artifact(artifacts.path(), SKILL, VERSION, "# echo\n"),
        ];
        for zip in &zips {
            Command::cargo_bin("mur")
                .unwrap()
                .env("HOME", home.path())
                .env_remove(CEILING_ENV)
                .args(["install", "-g", "--no-precompile", zip.to_str().unwrap()])
                .assert()
                .success();
        }
        assert!(!home.path().join(".murmur/compiled").exists());

        let arrivals = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&arrivals);
        let upstream = RecordingUpstream::with_handler(move |_, _| {
            recorded.lock().unwrap().push(now_ns());
            Reply::json(END_TURN)
        });

        let manifest = project.path().join("murmur.yaml");
        fs::write(
            &manifest,
            format!(
                "name: deployed-capsule\nversion: 0.1.0\nartifacts:\n  - name: {DRIVER}\n    \
                 version: {VERSION}\n    runtime: driver\n    gateway:\n      \
                 endpoint: {}\n      api_key: ${{GATEWAY_TEST_KEY}}\n  - name: {TOOL}\n    \
                 version: {VERSION}\n    runtime: tool\n  - name: {SKILL}\n    \
                 version: {VERSION}\n    runtime: skill\ninference:\n  transport: http\n  \
                 model: test-model\n{inference_lines}  driver:\n    artifact: {DRIVER}\n{extra}",
                upstream.endpoint
            ),
        )
        .unwrap();

        Self {
            home,
            project,
            manifest,
            upstream,
            arrivals,
        }
    }

    /// `mur deploy run` onto `target` with `mur_binary` as the target's `mur`, `extra` after the
    /// fixed arguments, and `ceiling` as this machine's `MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES`.
    /// Fails the test, quoting the capsule's stderr on the target, unless the deploy succeeds.
    pub fn deploy(
        &self,
        target: &LoopbackTarget,
        mur_binary: &Path,
        extra: &[&str],
        ceiling: Option<&str>,
    ) -> Deployed {
        let mut command = self.deploy_command(&target.path_env(), mur_binary, extra);
        if let Some(ceiling) = ceiling {
            command.env(CEILING_ENV, ceiling);
        }
        let started = Instant::now();
        let output = command.output().unwrap();
        let wall = started.elapsed();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(
            output.status.success(),
            "deploy failed ({}):\n{stderr}\ncapsule stderr:\n{}",
            output.status,
            capsule_stderr(target)
        );
        Deployed {
            url: self.last_url(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr,
            wall,
        }
    }

    /// The `mur deploy run` of [`Self::deploy`], with `path_env` as its `PATH`.
    pub fn deploy_command(&self, path_env: &str, mur_binary: &Path, extra: &[&str]) -> Command {
        let mut command = Command::from_std(self.deploy_process(path_env, mur_binary, extra));
        command.timeout(Duration::from_secs(600));
        command
    }

    /// [`Self::deploy_command`] with `--host host`. The target's `ssh` shim ignores the host, so
    /// the deploy still lands on the loopback target; only the URL it reports names `host`.
    pub fn deploy_command_to(
        &self,
        host: &str,
        path_env: &str,
        mur_binary: &Path,
        extra: &[&str],
    ) -> Command {
        let mut command =
            Command::from_std(self.deploy_process_to(host, path_env, mur_binary, extra));
        command.timeout(Duration::from_secs(600));
        command
    }

    /// [`Self::deploy_command`] as a process to spawn, with no timeout.
    pub fn deploy_process(
        &self,
        path_env: &str,
        mur_binary: &Path,
        extra: &[&str],
    ) -> std::process::Command {
        self.deploy_process_to("127.0.0.1", path_env, mur_binary, extra)
    }

    /// [`Self::deploy_process`] with `--host host`.
    fn deploy_process_to(
        &self,
        host: &str,
        path_env: &str,
        mur_binary: &Path,
        extra: &[&str],
    ) -> std::process::Command {
        // `CARGO_BIN_EXE_mur` read at run time, as `Command::cargo_bin` does, so the deploying
        // `mur` can be swapped for another build without rebuilding the test.
        let mut command = std::process::Command::new(assert_cmd::cargo::cargo_bin("mur"));
        command
            .env("HOME", self.home.path())
            .env("TMPDIR", tmp_dir(self.home.path()))
            .env("PATH", path_env)
            .env_remove(CEILING_ENV)
            .current_dir(self.project.path())
            .args(["deploy", "run", "--host", host, "--mur-binary"])
            .arg(mur_binary)
            .args([
                "--manifest",
                self.manifest.to_str().unwrap(),
                "--env",
                &format!("GATEWAY_TEST_KEY={KEY}"),
            ])
            .args(extra);
        command
    }

    /// The records `deployments.json` holds; none when it does not exist.
    /// The `mur-ssh-*` directories this deployer's `mur` runs left in their `TMPDIR`.
    pub fn control_dirs(&self) -> Vec<PathBuf> {
        control_dirs(self.home.path())
    }

    pub fn records(&self) -> Vec<serde_json::Value> {
        fs::read_to_string(self.home.path().join(".murmur/deployments.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Vec<serde_json::Value>>(&text).ok())
            .unwrap_or_default()
    }

    /// Empties `deployments.json`, as if every earlier deploy had been made from another machine.
    /// Every loopback target is `--host 127.0.0.1`, and deploy refuses a host this machine already
    /// has a deployment on (`E-DEPLOY-012`), so a test that deploys again, to a fresh target or
    /// beside a capsule it left running, forgets the earlier records first.
    pub fn forget_records(&self) {
        let path = self.home.path().join(".murmur/deployments.json");
        if path.exists() {
            fs::write(path, "[]").unwrap();
        }
    }

    /// The URL `deployments.json` records for the latest deploy.
    pub fn last_url(&self) -> String {
        self.records().last().expect("a deployment record")["url"]
            .as_str()
            .unwrap()
            .to_string()
    }

    pub fn arrivals(&self) -> Vec<u128> {
        self.arrivals.lock().unwrap().clone()
    }

    /// Posts one task to the capsule at `url` and waits for the upstream request it causes, the
    /// first after `seen` earlier ones. Returns when it arrived.
    pub fn serve_one_task(&self, url: &str, seen: usize) -> u128 {
        self.serve_one_task_with_token(url, seen, None)
    }

    /// [`Self::serve_one_task`], presenting `token` as a bearer token when there is one.
    pub fn serve_one_task_with_token(&self, url: &str, seen: usize, token: Option<&str>) -> u128 {
        let address = url.trim_start_matches("http://").to_string();
        let token = token.map(str::to_string);
        std::thread::spawn(move || post_task_with_token(&address, token.as_deref()));
        let deadline = Instant::now() + Duration::from_secs(300);
        loop {
            if let Some(&arrived) = self.arrivals().get(seen) {
                assert_eq!(
                    self.upstream.requests()[seen].header_values("x-api-key"),
                    [KEY],
                    "the capsule sent the key its `.env` gave it"
                );
                return arrived;
            }
            assert!(
                Instant::now() < deadline,
                "the upstream saw no request for the posted task"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

pub struct Deployed {
    pub url: String,
    pub stdout: String,
    pub stderr: String,
    pub wall: Duration,
}

impl Deployed {
    pub fn warnings(&self, code: &str) -> Vec<&str> {
        let needle = format!("warning[{code}]");
        self.stderr
            .lines()
            .filter(|line| line.contains(&needle))
            .collect()
    }
}

/// Every `capsule.stderr` under the target's deploy directories, concatenated.
pub fn capsule_stderr(target: &LoopbackTarget) -> String {
    let Ok(entries) = fs::read_dir(target.root()) else {
        return String::new();
    };
    let mut stderr = String::new();
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with("mur-") {
            stderr.push_str(
                &fs::read_to_string(entry.path().join("capsule.stderr")).unwrap_or_default(),
            );
        }
    }
    stderr
}

/// One JSON-RPC `SendMessage` to the capsule's door. The reply is not needed: the upstream
/// request the task causes is what the tests wait on.
pub fn post_task(address: &str) {
    post_task_with_token(address, None);
}

/// [`post_task`], presenting `token` as a bearer token when there is one.
pub fn post_task_with_token(address: &str, token: Option<&str>) {
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "SendMessage",
        "params": {"configuration": {"returnImmediately": true}, "message": {
            "messageId": "msg-1",
            "role": "ROLE_USER",
            "parts": [{"text": "Say hello.", "mediaType": "text/plain"}]
        }}
    })
    .to_string();
    let Ok(mut stream) = TcpStream::connect(address) else {
        return;
    };
    let authorization = token
        .map(|token| format!("Authorization: Bearer {token}\r\n"))
        .unwrap_or_default();
    let _ = write!(
        stream,
        "POST / HTTP/1.0\r\nHost: {address}\r\nContent-Type: application/json\r\nA2A-Version: 1.0\r\n\
         {authorization}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.set_read_timeout(Some(Duration::from_secs(300)));
    let _ = std::io::Read::read_to_end(&mut stream, &mut Vec::new());
}

/// The `mur` this test binary was built with.
pub fn real_mur() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_mur"))
}
