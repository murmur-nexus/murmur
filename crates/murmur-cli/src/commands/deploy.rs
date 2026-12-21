use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

use capsule_runtime::formation_launch::{caught_signal, signal_group, signal_name};
use capsule_runtime::precompile::Precompiled;
use chrono::Utc;
use clap::Subcommand;
use console::{measure_text_width, style};
use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressStyle};
use murmur_artifact::{
    load_runtime_manifest, ArtifactName, LocalRegistry, RuntimeManifest, MANIFEST_FILENAME,
};
use rayon::prelude::*;
use uuid::Uuid;

use crate::{
    env_requirements::{declared_spawn_allow, installed_versions},
    error::{CliError, E_IO_001, E_IO_003},
    source::Sources,
};

use super::deploy_ls::{find_door, DoorFinding, LIVENESS_PROBE_BOUND};
use super::deploy_state::{
    append_deployment, deployments_on_host, load_deployments, record_port, DeploymentRecord,
};
use super::destroy::{
    clip, deployments_to_replace, refuse_unmanaged, remote_records_group, replace_deployments,
    step_lines, tear_down_on, Login, Outcome, Replaced, Subject, Teardown, TeardownPlan,
    TeardownStep, E_DEPLOY_013, ONE,
};
use super::host_key::{self, Checked, Retry};
use super::precompile::PrecompileReport;
use super::ssh_session::{
    ssh_options, HostKeyMode, KeyCheck, MasterAttempt, SshAttempt, SshSession,
};

// ─── error codes ─────────────────────────────────────────────────────────────

pub(crate) const E_DEPLOY_003: &str = "E-DEPLOY-003";
const E_DEPLOY_004: &str = "E-DEPLOY-004";
/// No `mur` or `mur-roost` binary to upload: the release has none for the platform, could not be
/// fetched, or the version is a development build, or (for a capsule that spawns, given
/// `--mur-binary`) no `mur-roost` lies beside it.
const E_DEPLOY_006: &str = "E-DEPLOY-006";
/// The capsule was not up after its start: it exited before its startup line, exited during the
/// settle time, or its door did not answer on the target.
const E_DEPLOY_007: &str = "E-DEPLOY-007";
/// The target has no systemd system manager to run the capsule as a service.
const E_DEPLOY_008: &str = "E-DEPLOY-008";
/// The login user is neither root nor allowed passwordless `sudo`, so deploy cannot install the
/// capsule's system service.
const E_DEPLOY_009: &str = "E-DEPLOY-009";
/// Opening the capsule's port on the target failed at `route_localnet` or `iptables`, so the
/// printed URL cannot be reached; the unit was stopped and nothing was recorded.
const E_DEPLOY_010: &str = "E-DEPLOY-010";
/// The deploy was given `--port`, but the target's `mur` does not accept `mur run --port`.
const E_DEPLOY_011: &str = "E-DEPLOY-011";
/// The deploy was not given `--replace`, and `deployments.json` holds a deployment on the literal
/// `--host` (nothing was sent to the host), or the host itself holds one, whatever name `--host`
/// reached it by ([`build_host_deployments_probe`]; nothing on the host was changed).
const E_DEPLOY_012: &str = "E-DEPLOY-012";
/// The deploy was interrupted by `SIGINT`, `SIGTERM` or `SIGHUP` after it began writing to the
/// host; it removed what it had put there, or names what it could not, and recorded nothing.
const E_DEPLOY_014: &str = "E-DEPLOY-014";
/// The capsule runs on the host and its door answered there, but it did not answer at the URL the
/// deploy reports, probed from this machine or by `--reach-check`; the deploy was cleaned up and
/// nothing was recorded.
const E_DEPLOY_015: &str = "E-DEPLOY-015";

// ─── reaching the target ─────────────────────────────────────────────────────

/// How long deploy retries an SSH login that fails with an unreachable host or a key the server
/// did not (yet) accept, before it gives up with `E-DEPLOY-003`.
const SSH_READY_TIMEOUT: Duration = Duration::from_secs(30);
/// The line the SSH readiness probe's command prints; a login that does not print it last did not
/// run deploy's command.
const SSH_READY_MARKER: &str = "mur-ssh-ok";
/// How many lines of what the server said a refused login quotes.
const SERVER_TEXT_LINES: usize = 10;
/// How many characters of each quoted server line a refused login keeps.
const SERVER_LINE_CHARS: usize = 300;
/// The prefix of every staging directory a deploy creates in the login user's home.
const STAGING_PREFIX: &str = ".mur-deploy-";

// ─── the capsule's service on the target ─────────────────────────────────────

/// How long deploy waits for the first line of `capsule.stdout` after the unit started, stopping
/// earlier when the unit is no longer active.
const START_LINE_TIMEOUT: Duration = Duration::from_secs(120);
/// How long the unit must stay active after the startup line before deploy probes its door.
const SETTLE: Duration = Duration::from_secs(5);
/// The bound on the door probe, run on the target against `127.0.0.1:<port>`.
const DOOR_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// How many of `capsule.stderr`'s last lines a failed deploy quotes.
const STDERR_TAIL_LINES: usize = 20;
/// The most characters a failed deploy's stderr quote holds, its lines together ([`stderr_quote`]).
/// Far above any one diagnostic line, so only a runaway stderr is cut.
const STDERR_QUOTE_CHARS: usize = 16_384;
/// How many characters of one line a teardown or exposure step quotes from the host's output.
pub(crate) const STDERR_LINE_CHARS: usize = 300;
/// How long deploy keeps probing the capsule's URL from this machine, from the first probe, before
/// it fails with `E-DEPLOY-015`.
const REACH_BOUND: Duration = Duration::from_secs(15);
/// The least time between the starts of two reach probes, so a refused connection is not retried
/// in a tight loop.
const REACH_RETRY_PAUSE: Duration = Duration::from_millis(500);
/// How long a `--reach-check` command may run before its process group is killed and the deploy
/// fails with `E-DEPLOY-015`.
const REACH_CHECK_TIMEOUT: Duration = Duration::from_secs(60);
/// How many bytes of a `--reach-check` command's stderr are kept; its last lines are quoted.
const REACH_CHECK_STDERR_BYTES: usize = 64 * 1024;
/// The capsule's stdout and stderr, in the deploy directory on the target.
const CAPSULE_STDOUT: &str = "capsule.stdout";
const CAPSULE_STDERR: &str = "capsule.stderr";
/// `mur-roost`'s stdout and stderr, in the deploy directory on the target.
const ROOST_STDOUT: &str = "roost.stdout";
const ROOST_STDERR: &str = "roost.stderr";
/// The file name of `mur-roost` in the staging directory and in the deployment's state directory.
const ROOST_FILE: &str = "mur-roost";
/// The ports, on `127.0.0.1`, the target's `mur-roost` may listen on: one that refuses a
/// connection when deploy asks.
const ROOST_PORTS: std::ops::RangeInclusive<u16> = 7700..=7799;
/// How long deploy waits for `mur-roost` to answer `GET /health`, stopping earlier when its unit
/// is no longer active.
const ROOST_READY_TIMEOUT: Duration = Duration::from_secs(15);

/// The target stored no compiled form for some or all of the uploaded artifacts; those compile on
/// the capsule's first launch.
const W_DEPLOY_001: &str = "W-DEPLOY-001";
/// The target's artifact decompression ceiling differs from this machine's; the capsule runs, and
/// its forms were compiled, under the target's.
const W_DEPLOY_002: &str = "W-DEPLOY-002";
/// The manifest's resolved lifecycle ends the deployed capsule without anyone asking.
const W_DEPLOY_003: &str = "W-DEPLOY-003";
/// `ufw allow <port>/tcp` failed on the target; the deploy succeeded, since a host whose `ufw` is
/// inactive still forwards the port.
const W_DEPLOY_004: &str = "W-DEPLOY-004";
/// The target's `mur` cannot keep the capsule's port or door tokens across a restart: its
/// `mur run` takes no `--port` (for a port the OS assigned) or no `--door-key-file` (for an
/// authenticated capsule). The deploy succeeded.
const W_DEPLOY_005: &str = "W-DEPLOY-005";

/// The directory deploy writes the capsule's unit file in on the target.
pub(crate) const UNIT_DIR: &str = "/etc/systemd/system";
/// How long systemd waits before starting a capsule that failed again: `RestartSec=`.
const RESTART_SEC: u64 = 2;
/// The window [`START_LIMIT_BURST`] counts starts in: `StartLimitIntervalSec=`.
const START_LIMIT_INTERVAL_SEC: u64 = 300;
/// The most starts in [`START_LIMIT_INTERVAL_SEC`]; past it the unit stays `failed`:
/// `StartLimitBurst=`.
const START_LIMIT_BURST: u32 = 5;
/// The door key's file in the deployment's state directory ([`remote_state_dir`]).
const DOOR_KEY_FILE: &str = "door.key";
/// The marker the unit's `ExecStopPost=` writes in the state directory when the capsule ended on
/// purpose; while it exists the unit is not started (`ConditionPathExists=!`).
const ENDED_MARKER: &str = "ended";
/// The marker the unit's `ExecStop=` writes in the state directory for a stop systemd asked for,
/// which `ExecStopPost=` reads and removes.
const STOP_REQUESTED_MARKER: &str = "stop-requested";

// ─── CLI ─────────────────────────────────────────────────────────────────────

// `Run` carries the whole flag set while `Ls` takes no arguments, so the enum is as wide as `Run`.
// One of these is built per process, straight out of the argument parser, so boxing the fields
// would trade a clearer command definition for an allocation that saves nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Subcommand)]
pub(crate) enum DeployCommand {
    /// Upload a capsule to an existing VM and start it
    Run {
        /// IP address or hostname of the target VM (must already exist)
        #[arg(long)]
        host: String,

        /// SSH login user on the target VM: root, or a user with passwordless sudo. AWS, GCP and
        /// Azure Ubuntu images log in as ubuntu
        #[arg(long, default_value = "root")]
        ssh_user: String,

        /// Path to SSH private key; uses SSH agent / default keys if omitted
        #[arg(long)]
        ssh_key: Option<std::path::PathBuf>,

        /// Path to murmur.yaml
        #[arg(long, default_value = "./murmur.yaml")]
        manifest: std::path::PathBuf,

        /// Local workdir to upload into the capsule's working directory
        #[arg(long)]
        workdir: Option<std::path::PathBuf>,

        /// Path to a pre-built mur binary for the target platform. If omitted, the version
        /// from deploy.mur_version in the manifest (or the running mur version) is downloaded
        /// from GitHub releases and cached at ~/.murmur/bin/mur-{version}-{platform}.
        #[arg(long)]
        mur_binary: Option<std::path::PathBuf>,

        /// Path to a pre-built mur-roost binary for the target platform, uploaded only for a
        /// capsule that declares capabilities.spawn.allow. If omitted, mur-roost beside
        /// --mur-binary is used; without --mur-binary, the same release's mur-roost is downloaded
        /// and cached at ~/.murmur/bin/mur-roost-{version}-{platform}.
        #[arg(long)]
        roost_binary: Option<std::path::PathBuf>,

        /// Environment variables for mur run on the remote VM: --env KEY=VALUE (repeatable).
        /// If neither --env nor --env-file is passed, .env in the manifest directory is
        /// loaded automatically when it exists.
        #[arg(long = "env", value_name = "KEY=VALUE")]
        env_vars: Vec<String>,

        /// Path to a .env file with KEY=VALUE entries (one per line, # comments ignored).
        /// Takes precedence over auto-detection of .env in the manifest directory.
        #[arg(long, value_name = "PATH")]
        env_file: Option<std::path::PathBuf>,

        /// Target platform of the VM, which picks the mur binary deploy uploads (default:
        /// linux-x86_64). Artifacts are the same payload on every platform.
        #[arg(long, default_value = "linux-x86_64")]
        deploy_platform: String,

        /// Skip compiling the uploaded WASM artifacts on the target; they compile on the capsule's first launch instead.
        #[arg(long)]
        no_precompile: bool,

        /// The port (1-65535) the capsule is published on, so the firewall can be opened before
        /// deploying. Default: the manifest's network.internal_port, else one the OS picks; the
        /// port is printed at the end either way.
        #[arg(long, value_name = "PORT", value_parser = clap::value_parser!(u16).range(1..))]
        port: Option<u16>,

        /// Print one JSON object on stdout, with deployment_id, host, port and url, and draw no
        /// progress.
        #[arg(long)]
        json: bool,

        /// Tear down every deployment the host holds, and this machine's records for --host, first,
        /// as `mur destroy` does (with this deploy's --ssh-user and --ssh-key), whatever --host
        /// either deploy used. Without it, a deploy to a host that already holds one is refused
        /// (E-DEPLOY-012).
        #[arg(long)]
        replace: bool,

        /// The capsule is meant to end on its own; skip the W-DEPLOY-003 lifecycle warning.
        #[arg(long)]
        allow_exit: bool,

        /// A command run with `sh -c` on this machine instead of deploy's own probe from here, for
        /// a capsule served on a network this machine is not on. MUR_DEPLOY_URL, MUR_DEPLOY_HOST
        /// and MUR_DEPLOY_PORT are set. Exit 0 means the capsule is reachable; anything else, or no
        /// exit within 60 s, fails the deploy (E-DEPLOY-015)
        #[arg(long, value_name = "COMMAND", value_parser = non_empty_command)]
        reach_check: Option<String>,

        /// Trust the SSH host key the host now presents, when its fingerprint is this one, in
        /// place of the one pinned for it (E-DEPLOY-016). Check it on the host itself first
        #[arg(
            long,
            value_name = "SHA256:FINGERPRINT",
            value_parser = host_key::parse_fingerprint
        )]
        accept_host_key: Option<String>,
    },
    /// List every deployment and whether its capsule answers now
    ///
    /// Each door is probed from this machine, all at once, each probe bounded by 3 s: `running`
    /// (its door answered with an HTTP status line, any status), `ended` (its door does not
    /// answer, and its host says the capsule exited 0 without being asked to stop), `not
    /// answering` (the host refused the connection or sent nothing, and did not say the capsule
    /// ended: it crashed, was stopped, keeps failing, or the host could not be asked), or `unknown
    /// (unreachable)` (no connection within the bound). Only for a door that does not answer is
    /// the host asked, over SSH with the deployment's own login and key, all at once, bounded by
    /// 10 s. Nothing is written, on this machine or on a host
    Ls {
        /// Probe nothing; print each deployment's stored status, marked `(last known)`
        #[arg(long)]
        no_check: bool,
    },
}

/// Refuses an empty or blank `--reach-check`, which `sh -c` would run as a check that always passes.
fn non_empty_command(value: &str) -> Result<String, String> {
    if value.trim().is_empty() {
        Err("the command is empty".to_string())
    } else {
        Ok(value.to_string())
    }
}

// ─── artifact staging for deploy ─────────────────────────────────────────────

/// An artifact that has been resolved locally or fetched from its scope's source, ready to upload
/// to the remote VM.
#[derive(Debug)]
pub(crate) struct StagedArtifact {
    pub name: ArtifactName,
    pub version: String,
    pub bytes: Vec<u8>,
    pub sha256: String,
}

impl StagedArtifact {
    /// Where `store` files this payload.
    fn payload_path_in(&self, store: &LocalRegistry) -> PathBuf {
        store.artifact_path_for(&self.name, &self.version)
    }

    /// Where `store` files this payload's sha256.
    fn sha256_path_in(&self, store: &LocalRegistry) -> PathBuf {
        store.sha256_path_for(&self.name, &self.version)
    }
}

/// Resolve an artifact, either from the local registry or by fetching it from its scope's source.
///
/// Step A: check the local registry. Step B: if Step A misses, resolve it through the scope's
/// index, with the same checks `mur install` makes. Deploy reads no `murmur.lock`, so only the
/// built-in `murmur` owner is checked. Fetched artifacts are cached in the local registry.
pub(crate) fn ensure_artifact_for_deploy(
    name: &ArtifactName,
    version: &str,
    local_registry: &LocalRegistry,
    sources: &Sources,
) -> Result<StagedArtifact, crate::error::CliError> {
    use crate::error::E_REG_001;
    use murmur_artifact::{Registry, RegistryError};

    match local_registry.resolve(name, version) {
        Ok(resolved) => {
            return Ok(StagedArtifact {
                name: name.clone(),
                version: version.to_string(),
                bytes: resolved.bytes.to_vec(),
                sha256: resolved.sha256,
            });
        }
        Err(RegistryError::NotFound { .. }) => {}
        Err(RegistryError::NativeTool { field, .. }) => {
            return Err(crate::error::native_tool_launch_error(
                name.as_str(),
                &field,
            ));
        }
        Err(e) => return Err(crate::error::CliError::from(e)),
    }

    // Step B — the scope's source. `local/` has none, and is refused
    // without a request.
    let source = sources.source_for(name, Some(version))?;
    let resolved = match crate::source::resolve(
        &*source,
        name,
        Some(version),
        crate::source::ExplicitVersion::AsAsked,
        None,
    ) {
        Ok(resolved) => resolved,
        Err(error) => {
            let error = crate::error::CliError::from(error);
            let headline = if error.code == E_REG_001 {
                format!(
                    "artifact {name}@{version} not found locally or in {}",
                    source.label()
                )
            } else {
                format!("artifact {name}@{version} is not in the local store")
            };
            return Err(crate::error::CliError {
                code: error.code,
                message: format!("{headline}\n  {}", error.message),
                hint: error.hint,
            });
        }
    };

    // Cached through the registry rather than written by hand, so the cached payload carries the
    // metadata every other resolve reads, including the owner id of the source that served it,
    // and the attestation that verified, if any. A deploy reads no lock, so it records no signer.
    local_registry
        .store_installed_attested(
            murmur_artifact::ArtifactMeta {
                name: name.clone(),
                version: version.to_string(),
                runtime: resolved.manifest.registry_runtime(),
                artifact_runtime: resolved.manifest.runtime.clone(),
                description: None,
                tags: Vec::new(),
                wit_contracts: None,
                owner_id: Some(resolved.owner_id),
                built_at_level: None,
            },
            &resolved.bytes,
            &resolved.sha256,
            resolved.bundle.as_deref(),
        )
        .map_err(crate::error::CliError::from)?;
    super::install::print_warnings(&super::install::attestation_warnings(
        name,
        version,
        &resolved.source,
        &resolved.attestation,
        None,
    ));

    Ok(StagedArtifact {
        name: name.clone(),
        version: version.to_string(),
        bytes: resolved.bytes.to_vec(),
        sha256: resolved.sha256,
    })
}

// ─── staging cleanup guard ────────────────────────────────────────────────────

struct StagingGuard(std::path::PathBuf);

impl Drop for StagingGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ─── display helpers ──────────────────────────────────────────────────────────

fn format_bytes(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.0} MB", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.0} KB", n as f64 / 1_000.0)
    } else {
        format!("{n} B")
    }
}

/// Where the `mur` binary a deploy sends comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MurSource {
    /// The file `--mur-binary` names.
    Explicit,
    /// This machine's cache of release binaries, so nothing is fetched.
    Cached,
    /// A download of the release binary.
    Download,
}

/// The text after the mark of the step that finds the `mur` binary, from `source`: pending while
/// `size` is `None`, done with the binary's size. Only a download carries `↓`; no line carries `↑`,
/// which is the upload's.
fn mur_resolve_text(source: MurSource, version: &str, size: Option<u64>) -> String {
    match (source, size) {
        (MurSource::Explicit, None) => "mur binary  from --mur-binary".to_string(),
        (MurSource::Explicit, Some(size)) => {
            format!("mur binary  {}  from --mur-binary", format_bytes(size))
        }
        (MurSource::Cached, None) => format!("mur v{version}"),
        (MurSource::Cached, Some(_)) => format!("mur v{version}  cached"),
        (MurSource::Download, None) => format!("↓ mur v{version}"),
        (MurSource::Download, Some(size)) => format!("↓ mur v{version}  {}", format_bytes(size)),
    }
}

/// What the step that sends the `mur` binary to the host did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MurUpload {
    /// Not decided yet.
    Pending,
    /// The host's `mur` is the same file, so nothing was sent.
    Unchanged,
    /// `size` bytes were sent.
    Sent(u64),
    /// The upload failed.
    Failed,
}

/// The text after the mark of the step that sends the `mur` binary: `↑` only once bytes go to
/// the host, with their size when they all arrived.
fn mur_upload_text(upload: MurUpload) -> String {
    match upload {
        MurUpload::Pending => "mur binary  to the host".to_string(),
        MurUpload::Unchanged => "mur binary  unchanged, not uploaded".to_string(),
        MurUpload::Sent(size) => format!("↑ mur binary  {}", format_bytes(size)),
        MurUpload::Failed => "↑ mur binary  failed".to_string(),
    }
}

// ─── SSH helpers ──────────────────────────────────────────────────────────────

/// The arguments of `ssh -G` for the login every later `ssh` uses: `-G`, [`ssh_options`] at
/// `LogLevel=ERROR` and `<user>@<host>`. `ssh -G` prints the configuration after evaluating the `Host` and `Match`
/// blocks of this machine's SSH config, and connects to nothing.
fn ssh_config_args(key_path: Option<&str>, user: &str, host: &str) -> Vec<String> {
    let mut args = vec!["-G".to_string()];
    args.extend(ssh_options(key_path, "ERROR"));
    args.push(format!("{user}@{host}"));
    args
}

/// The value of the first `hostname` line of `ssh -G`'s output, `None` when it has none.
fn ssh_config_hostname(output: &str) -> Option<&str> {
    output.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        let keyword = words.next()?;
        let value = words.next()?;
        keyword.eq_ignore_ascii_case("hostname").then_some(value)
    })
}

/// The host the capsule's URL names: the `hostname` `ssh -G` gave (`resolved`) when it differs
/// from `host` ignoring ASCII case (an SSH config alias), else `host` as typed. `ssh` lowercases
/// the names it prints, so a DNS name typed in capitals keeps its capitals.
fn choose_url_host(host: &str, resolved: Option<&str>) -> String {
    match resolved {
        Some(name) if !name.eq_ignore_ascii_case(host) => name.to_string(),
        _ => host.to_string(),
    }
}

/// The capsule's URL, `http://<host>:<port>`; an IPv6 address is written in brackets.
fn door_url(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("http://[{host}]:{port}")
    } else {
        format!("http://{host}:{port}")
    }
}

/// The host the capsule's URL names ([`choose_url_host`]), read from a local `ssh -G` with the
/// options and login every later `ssh` uses, so the URL and the SSH login name the same machine.
/// `host` as typed when `ssh` cannot be started, exits non-zero or prints no `hostname` line; the
/// next `ssh` reports its own failure.
fn resolve_url_host(host: &str, key_path: Option<&str>, user: &str) -> String {
    let resolved = Command::new("ssh")
        .args(ssh_config_args(key_path, user, host))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned());
    choose_url_host(host, resolved.as_deref().and_then(ssh_config_hostname))
}

/// What one [`SshAttempt`] says about the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SshClass {
    /// The login ran the probe's command.
    Ready,
    /// `ssh` could not connect, or failed in a way that names no refusal; retried until the bound.
    Unreachable,
    /// The server did not accept the key. Retried until the bound: a fresh VM can accept
    /// connections before cloud-init has written the key.
    KeyRefused,
    /// The login ran but deploy's command did not (a forced `command=` in `authorized_keys`, a
    /// `nologin` shell). Fails at once.
    AccountRefusesCommands,
    /// `ssh` refused the host's key (`Host key verification failed.`). Fails at once with
    /// `E-DEPLOY-016`.
    HostKeyRefused,
}

/// What `ssh` prints on stderr that a refused login never quotes: its own known-hosts notice.
fn is_ssh_noise(line: &str) -> bool {
    line.trim_start().starts_with("Warning: Permanently added ")
}

/// `text`'s lines without [`is_ssh_noise`] lines.
pub(crate) fn without_ssh_noise(text: &str) -> impl DoubleEndedIterator<Item = &str> {
    text.lines().filter(|line| !is_ssh_noise(line))
}

/// Sorts one readiness-probe attempt into its [`SshClass`].
fn classify_ssh_attempt(attempt: &SshAttempt) -> SshClass {
    let marker_last = attempt
        .stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .is_some_and(|line| line.trim() == SSH_READY_MARKER);
    if attempt.status != Some(0) && host_key::verification_failed(&attempt.stderr) {
        return SshClass::HostKeyRefused;
    }
    match attempt.status {
        Some(0) if marker_last => SshClass::Ready,
        // `ssh` itself failed: before the login, or at it.
        Some(255) => {
            let refused = without_ssh_noise(&attempt.stderr).any(|line| {
                line.contains("Permission denied")
                    || line.contains("Too many authentication failures")
            });
            if refused {
                SshClass::KeyRefused
            } else {
                SshClass::Unreachable
            }
        }
        None => SshClass::Unreachable,
        // The login ran, and what it ran was not the probe's command.
        Some(_) => SshClass::AccountRefusesCommands,
    }
}

/// What the server said, as a refused login quotes it: the non-empty lines of stdout then stderr,
/// without `ssh`'s known-hosts notice, at most [`SERVER_TEXT_LINES`] of them, each cut at a
/// character boundary to [`SERVER_LINE_CHARS`] characters.
fn server_text(attempt: &SshAttempt) -> Vec<String> {
    attempt
        .stdout
        .lines()
        .chain(without_ssh_noise(&attempt.stderr))
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .take(SERVER_TEXT_LINES)
        .map(|line| line.chars().take(SERVER_LINE_CHARS).collect())
        .collect()
}

/// The user a server's refusal asks for, from `as the user "<name>"` (an AWS image's root login
/// prints `Please login as the user "ubuntu" rather than the user "root".`).
fn user_the_server_names(lines: &[String]) -> Option<String> {
    const ASKS: &str = "as the user \"";
    lines.iter().find_map(|line| {
        let rest = &line[line.find(ASKS)? + ASKS.len()..];
        let name = &rest[..rest.find('"')?];
        let valid = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
        valid.then(|| name.to_string())
    })
}

/// The `E-DEPLOY-003` message of a readiness probe that gave up on `class` after `attempt`, for
/// `user` at `host`, `bound` being [`SSH_READY_TIMEOUT`]. It begins `host unreachable` or
/// `login refused`.
fn ssh_failure_message(
    class: SshClass,
    attempt: &SshAttempt,
    user: &str,
    host: &str,
    bound: Duration,
) -> String {
    if matches!(class, SshClass::Unreachable | SshClass::Ready) {
        let last = without_ssh_noise(&attempt.stderr)
            .map(str::trim)
            .rfind(|line| !line.is_empty())
            .map(|line| line.chars().take(SERVER_LINE_CHARS).collect::<String>())
            .unwrap_or_else(|| "(ssh printed no error)".to_string());
        return format!(
            "host unreachable: no SSH connection to {host} on port 22 within {} s; the last ssh \
             error was: {last}",
            bound.as_secs()
        );
    }
    let lines = server_text(attempt);
    let what = if class == SshClass::KeyRefused {
        format!(
            "{host} did not accept the key for {user} within {} s",
            bound.as_secs()
        )
    } else {
        format!("{user}@{host} accepted the key but did not run deploy's command")
    };
    let mut message = format!("login refused: {what}; the server said:");
    if lines.is_empty() {
        message.push_str("\n    (nothing)");
    }
    for line in &lines {
        message.push_str("\n    ");
        message.push_str(line);
    }
    let suggested = user_the_server_names(&lines).unwrap_or_else(|| "<user>".to_string());
    message.push_str(&format!(
        "\n  log in as a user the server accepts: --ssh-user {suggested}"
    ));
    if class == SshClass::KeyRefused {
        message.push_str(
            "\n  mur deploy uses key authentication only (--ssh-key or the ssh agent) and never \
             types a password or passphrase",
        );
    }
    message
}

/// Runs the readiness probe through `attempt` until it is [`SshClass::Ready`], backing off
/// through `sleep` from 2 s to 10 s. A refused host key fails at once with `E-DEPLOY-016`. A login
/// that refuses commands fails at once; an unreachable host or a refused login key fails once
/// `bound` has passed; each is `E-DEPLOY-003` with [`ssh_failure_message`]'s text. An `Err` from
/// `attempt` (no `ssh` to run) is returned as is.
fn await_ssh(
    user: &str,
    host: &str,
    bound: Duration,
    mut attempt: impl FnMut() -> Result<SshAttempt, CliError>,
    mut sleep: impl FnMut(Duration),
) -> Result<(), CliError> {
    let start = Instant::now();
    let mut delay = Duration::from_secs(2);
    loop {
        let result = attempt()?;
        let class = classify_ssh_attempt(&result);
        let give_up = match class {
            SshClass::Ready => return Ok(()),
            SshClass::HostKeyRefused => {
                return Err(host_key::verification_failed_error(&result.stderr))
            }
            SshClass::AccountRefusesCommands => true,
            SshClass::Unreachable | SshClass::KeyRefused => start.elapsed() >= bound,
        };
        if give_up {
            return Err(CliError::new(
                E_DEPLOY_003,
                ssh_failure_message(class, &result, user, host, bound),
            ));
        }
        sleep(delay);
        delay = (delay * 2).min(Duration::from_secs(10));
    }
}

/// Runs the host-key check `check` until it reaches a verdict, backing off through `sleep` from
/// 2 s to 10 s as [`await_ssh`] does. A refusal (`E-DEPLOY-016`) fails at once; a host still
/// unreachable once `bound` has passed fails with `E-DEPLOY-003`, as the readiness probe's does.
/// Returns the presented key and the line to print about a key this check pinned.
fn await_host_key(
    user: &str,
    host: &str,
    bound: Duration,
    mut check: impl FnMut() -> Result<Checked, CliError>,
    mut sleep: impl FnMut(Duration),
) -> Result<(host_key::Presented, Option<String>), CliError> {
    let start = Instant::now();
    let mut delay = Duration::from_secs(2);
    loop {
        match check()? {
            Checked::Trusted { presented, note } => return Ok((presented, note)),
            Checked::Unreachable { status, last_line } => {
                if start.elapsed() >= bound {
                    let attempt = SshAttempt {
                        status,
                        stdout: String::new(),
                        stderr: last_line,
                    };
                    return Err(CliError::new(
                        E_DEPLOY_003,
                        ssh_failure_message(SshClass::Unreachable, &attempt, user, host, bound),
                    ));
                }
            }
        }
        sleep(delay);
        delay = (delay * 2).min(Duration::from_secs(10));
    }
}

/// The stdout of a finished `ssh`; a non-zero exit is `E-DEPLOY-003`.
fn require_success(output: std::process::Output) -> Result<String, CliError> {
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if host_key::verification_failed(&stderr) {
            return Err(host_key::verification_failed_error(&stderr));
        }
        return Err(CliError::new(
            E_DEPLOY_003,
            format!("SSH command failed (exit {}): {stderr}", output.status),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

// ─── the login's privilege, and the target handle ────────────────────────────

/// The command, run as the login user, that says how deploy can act as root on the target. Prints
/// `root` when the user is root; else `sudo` when `sudo -n true` succeeds; else `refused` followed
/// by `sudo`'s own output, or `no-sudo` when no `sudo` is on the `PATH`. Always exits 0.
fn build_privilege_probe() -> String {
    "if [ \"$(id -u)\" = 0 ]; then echo root; \
     elif ! command -v sudo >/dev/null 2>&1; then echo no-sudo; \
     elif out=$(sudo -n true 2>&1); then echo sudo; \
     else printf 'refused %s\\n' \"$out\"; fi"
        .to_string()
}

/// What [`build_privilege_probe`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Privilege {
    /// The login user is root.
    Root,
    /// The login user may run commands as root through `sudo` without a password.
    Sudo,
    /// `sudo` refused; the text is its own answer, or what the probe printed instead of an answer.
    Refused(String),
    /// No `sudo` on the login user's `PATH`.
    NoSudo,
}

/// [`Privilege`] from [`build_privilege_probe`]'s stdout: its last answer line, and for `refused`
/// every line after it too. Output with no answer line is a refusal quoting that output.
fn read_privilege_probe(stdout: &str) -> Privilege {
    let lines: Vec<&str> = stdout.lines().collect();
    let answer = lines.iter().rposition(|line| {
        matches!(line.trim(), "root" | "sudo" | "no-sudo" | "refused")
            || line.starts_with("refused ")
    });
    let Some(at) = answer else {
        let printed = stdout.trim();
        return Privilege::Refused(if printed.is_empty() {
            "the privilege probe printed nothing".to_string()
        } else {
            format!("the privilege probe printed: {printed}")
        });
    };
    match lines[at].trim() {
        "root" => Privilege::Root,
        "sudo" => Privilege::Sudo,
        "no-sudo" => Privilege::NoSudo,
        first => {
            let mut text = first.strip_prefix("refused").unwrap_or(first).to_string();
            for line in &lines[at + 1..] {
                text.push('\n');
                text.push_str(line);
            }
            Privilege::Refused(text.trim().to_string())
        }
    }
}

/// How a command that needs root runs on the target, given the login's [`Privilege`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Elevation {
    /// The login user is root: commands run as given.
    None,
    /// Through `sudo -n -H -- sh -c '<command>'`: `-n` never prompts, `-H` gives the command
    /// root's `HOME`.
    Sudo,
}

impl Elevation {
    /// `command` as it runs with this elevation.
    pub(crate) fn apply(self, command: &str) -> String {
        match self {
            Elevation::None => command.to_string(),
            Elevation::Sudo => format!("sudo -n -H -- sh -c {}", shell_quote(command)),
        }
    }

    /// What a person types before a root command on the target: nothing, or `sudo `.
    pub(crate) fn person_prefix(self) -> &'static str {
        match self {
            Elevation::None => "",
            Elevation::Sudo => "sudo ",
        }
    }
}

/// How root commands run for the login `user`: as given for `root`, through `sudo -n` for any
/// other user, which deploy only accepted with passwordless `sudo`.
pub(crate) fn elevation_for(user: &str) -> Elevation {
    if user == "root" {
        Elevation::None
    } else {
        Elevation::Sudo
    }
}

/// `text` as one single-quoted POSIX shell word: each `'` becomes `'\''`.
pub(crate) fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The `E-DEPLOY-009` message for `user` at `host`: `sudo_answer` is what `sudo` said, `None` when
/// the login has no `sudo`.
fn privilege_refusal_message(user: &str, host: &str, sudo_answer: Option<&str>) -> String {
    let what = match sudo_answer {
        Some(answer) => format!(
            "{user}@{host} is not root, and sudo will not run a command for it without a \
             password; sudo answered: {answer}"
        ),
        None => format!("{user}@{host} is not root, and has no sudo on its PATH"),
    };
    format!(
        "{what}\n  mur deploy installs a system service and needs root. Either log in as root \
         with --ssh-user root, or give {user} passwordless sudo (for example the sudoers line \
         `{user} ALL=(ALL) NOPASSWD:ALL`)\n  nothing was uploaded"
    )
}

/// The target as deploy reaches it once the login's privilege is known: the host and login user,
/// the [`SshSession`] every `ssh` and `scp` goes through, and the [`Elevation`] of every command
/// that touches the target's system.
struct Target<'a> {
    host: &'a str,
    user: &'a str,
    session: &'a SshSession,
    elevation: Elevation,
}

impl Target<'_> {
    /// Runs `command` as root ([`Elevation::apply`]); a non-zero exit is `E-DEPLOY-003`.
    fn exec(&self, command: &str) -> Result<String, CliError> {
        require_success(self.session.output(&self.elevation.apply(command))?)
    }

    /// [`Self::exec`] for a command that changes the host: its `ssh` runs in a process group of
    /// its own, so a terminal's Ctrl-C does not end it. A killed `ssh` client leaves its command
    /// running on the host, where it would still write after the cleanup had looked. A hung
    /// connection is given up by the session's master (`ServerAliveInterval`), which ends this
    /// client with it.
    fn exec_to_completion(&self, command: &str) -> Result<String, CliError> {
        require_success(self.exec_output_to_completion(command)?)
    }

    /// [`Self::exec_to_completion`], handing back its output whatever the status.
    fn exec_output_to_completion(&self, command: &str) -> Result<std::process::Output, CliError> {
        self.session
            .output_to_completion(&self.elevation.apply(command))
    }

    /// Runs `command` as root, handing back its output whatever the status.
    fn exec_output(&self, command: &str) -> Result<std::process::Output, CliError> {
        self.session.output(&self.elevation.apply(command))
    }

    /// Runs `command` as the login user; a non-zero exit is `E-DEPLOY-003`.
    fn exec_as_login(&self, command: &str) -> Result<String, CliError> {
        require_success(self.session.output(command)?)
    }

    /// Copies `local` to `remote` as the login user.
    fn upload(&self, local: &Path, remote: &str, recursive: bool) -> Result<(), CliError> {
        self.session.upload(local, remote, recursive)
    }

    /// How the teardown reaches the host: the same session and elevation.
    fn login(&self) -> Login<'_> {
        Login {
            host: self.host,
            user: self.user,
            session: self.session,
            elevation: self.elevation,
        }
    }
}

// ─── the staging directory on the target ─────────────────────────────────────

/// The command, run as the login user, that removes this user's own staging directories older
/// than a day (a killed deploy leaves its own behind) and creates a fresh one, printing its path.
/// `mktemp -d` creates it exclusively, mode `0700`, with a random name, in the user's home.
fn build_staging_command() -> String {
    format!(
        "find \"$HOME\" -maxdepth 1 -name '{STAGING_PREFIX}*' -user \"$(id -un)\" -mmin +1440 \
         -exec rm -rf {{}} + 2>/dev/null; mktemp -d \"$HOME/{STAGING_PREFIX}XXXXXXXXXX\""
    )
}

/// The staging directory [`build_staging_command`] printed on its last line, or `None` when that
/// line is not an absolute path to a `.mur-deploy-*` directory made only of characters every
/// later command can carry unquoted.
fn read_staging_command(stdout: &str) -> Option<String> {
    let line = stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())?
        .trim();
    let name = line.rsplit('/').next()?;
    let plain = line
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c));
    (line.starts_with('/') && name.starts_with(STAGING_PREFIX) && plain && !line.contains(".."))
        .then(|| line.to_string())
}

/// Where the `mur` the capsule runs comes from in [`build_place_command`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlacedBinary<'a> {
    /// Uploaded as `<staging>/mur`, and installed as [`REMOTE_MUR`].
    Staged,
    /// Not uploaded: [`REMOTE_MUR`] already had this lowercase hex SHA-256 when
    /// [`build_binary_probe`] asked, and is kept as it is.
    Kept { sha256: &'a str },
}

/// The command, run as root, that places what the staging directory `staging` holds:
///
/// - first, before anything else is created, the [`HOST_LEDGER`] notes what this deploy is about
///   to create: `<ledger>/<deployment id>/` marks the deployment, and the empty markers
///   `host/mur` and `host/murmur-home` say that [`REMOTE_MUR`] and `/root/.murmur` were absent
///   (each written only when its thing is absent and the marker is not there yet), so the last
///   `mur destroy` on the host removes them and nothing that was there before;
/// - with [`PlacedBinary::Staged`], `mur` is copied to `/usr/local/bin/.mur-<short id>.new`, made
///   `0755` and renamed over [`REMOTE_MUR`] (atomic, and safe while an older capsule's `mur`
///   runs); `/usr/local/bin` is created `0755` when missing;
/// - with [`PlacedBinary::Kept`], [`REMOTE_MUR`] is left untouched, but first checked once more:
///   when it is a symlink or its SHA-256 is no longer the one given, the command says so on
///   stderr and exits 1 with nothing but the ledger notes written, so the capsule never starts on
///   another binary;
/// - `deploy/` is copied into `remote_deploy_dir`, and `.env`, when there is one, ends `0600`;
/// - `remote_state_dir` ([`remote_state_dir`]) is created `0700`, empty;
/// - `artifacts/`, when there is one, is copied into the target's store;
/// - with `roost`, `mur-roost` is copied into the state directory, mode `0755`: root runs it, so it
///   is kept out of the capsule's work folder, whose files the capsule's own commands can replace.
///
/// `cp -R` preserves no ownership, so everything placed belongs to root.
fn build_place_command(
    staging: &str,
    remote_deploy_dir: &str,
    remote_state_dir: &str,
    deployment_id: &str,
    binary: PlacedBinary<'_>,
    roost: bool,
) -> String {
    let store = remote_store().root().display().to_string();
    let ledger = HOST_LEDGER;
    let binary_step = match binary {
        PlacedBinary::Staged => {
            let new = format!("/usr/local/bin/.mur-{}.new", deploy_short_id(deployment_id));
            format!(
                "mkdir -p -m 0755 /usr/local/bin; cp {staging}/mur {new}; chmod 0755 {new}; \
                 mv -f {new} {REMOTE_MUR}"
            )
        }
        PlacedBinary::Kept { sha256 } => format!(
            "if [ -L {REMOTE_MUR} ] || ! printf '%s  %s\\n' {sha256} {REMOTE_MUR} \
             | sha256sum -c --status; then \
             echo '{REMOTE_MUR} on the target changed since deploy checked it; nothing was \
             placed' >&2; exit 1; fi"
        ),
    };
    let roost_step = if roost {
        let placed = format!("{remote_state_dir}/{ROOST_FILE}");
        format!("; cp {staging}/{ROOST_FILE} {placed}; chmod 0755 {placed}")
    } else {
        String::new()
    };
    format!(
        "set -e; mkdir -p -m 0700 {ledger} {ledger}/host {ledger}/{deployment_id}; \
         [ -e {REMOTE_MUR} ] || [ -e {ledger}/host/mur ] || : > {ledger}/host/mur; \
         [ -e /root/.murmur ] || [ -e {ledger}/host/murmur-home ] || : > {ledger}/host/murmur-home; \
         {binary_step}; mkdir -p {remote_deploy_dir}; \
         mkdir -p -m 0700 {remote_state_dir}; chmod 0700 {remote_state_dir}; \
         cp -R {staging}/deploy/. {remote_deploy_dir}/; \
         if [ -f {remote_deploy_dir}/.env ]; then chmod 0600 {remote_deploy_dir}/.env; fi; \
         if [ -d {staging}/artifacts ]; then mkdir -p {store}; \
         cp -R {staging}/artifacts/. {store}/; fi{roost_step}"
    )
}

/// Removes the staging directory as the login user when dropped, unless disarmed: every failure
/// after the directory was created leaves nothing of it behind. It holds a copy of the `.env`
/// until the uploads are placed.
struct RemoteStagingGuard<'a> {
    target: &'a Target<'a>,
    path: String,
    armed: bool,
}

impl RemoteStagingGuard<'_> {
    /// Removes the directory now; once it is gone, later calls and the drop do nothing. A removal
    /// that fails stays armed.
    fn remove(&mut self) -> Result<(), CliError> {
        if self.armed {
            self.target
                .exec_as_login(&format!("rm -rf {}", self.path))?;
            self.armed = false;
        }
        Ok(())
    }

    /// For a failed deploy: removes the directory if it is still there and says so, or names it as
    /// left with the command that removes it. `None` when there was nothing to remove.
    fn clean_up(&mut self) -> Option<String> {
        if !self.armed {
            return None;
        }
        let target = self.target;
        let line = match self.remove() {
            Ok(()) => format!(
                "removed {} from {} (the uploads, with a copy of the .env)",
                self.path, target.host
            ),
            Err(error) => format!(
                "left {path} on {host}, which holds a copy of this deploy's .env: {reason}\n    \
                 remove it with: ssh {user}@{host} rm -rf {path}",
                path = self.path,
                host = target.host,
                user = target.user,
                reason = one_line(&error.message),
            ),
        };
        self.armed = false;
        Some(line)
    }
}

/// `text`'s non-empty lines joined by ` | `, [`clip`]ped.
pub(crate) fn one_line(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    clip(&lines.join(" | "))
}

impl Drop for RemoteStagingGuard<'_> {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

// ─── artifact helpers ─────────────────────────────────────────────────────────

/// The model-limits check `mur run` makes at staging
/// ([`resolve_installed_model_limits`](super::resolve_installed_model_limits)), made on the
/// `staged` artifacts before anything is sent to `host`. A refusal is `mur run`'s own code
/// (`E-RUN-052`, `-054`, `-055` or `-068`), its message ending in `nothing was sent to <host>`.
/// Under `transport: process`, or when a choice's driver is not staged or its `murmur.yaml`
/// cannot be read, nothing is checked here and the host's `mur run` decides.
fn check_model_limits(
    manifest: &RuntimeManifest,
    staged: &[StagedArtifact],
    host: &str,
) -> Result<(), CliError> {
    let Some(inference) = manifest
        .inference
        .as_ref()
        .filter(|inference| inference.transport == "http")
    else {
        return Ok(());
    };
    let installed: Vec<(String, String, String)> = staged
        .iter()
        .filter_map(|artifact| {
            let manifest_yaml =
                murmur_artifact::load_manifest_yaml_from_artifact_bytes(&artifact.bytes).ok()?;
            Some((
                artifact.name.as_str().to_string(),
                format!("{}@{}", artifact.name, artifact.version),
                manifest_yaml,
            ))
        })
        .collect();
    let Ok(Err(error)) =
        super::resolve_installed_model_limits(inference, manifest.context.as_ref(), &installed)
    else {
        return Ok(());
    };
    let mut refusal = crate::error::model_limits_error(&error);
    refusal
        .message
        .push_str(&format!("\n  nothing was sent to {host}"));
    Err(refusal)
}

/// Collect (name, version) pairs for every artifact in the manifest.
///
/// `RuntimeManifest.artifacts` is `Vec<RuntimeArtifact> { name, version, runtime }`.
/// `InferenceDriver.artifact` is a bare name string (no version). Drivers that appear in
/// `manifest.artifacts` are already collected; drivers only in `inference.driver` (no version
/// available) are not stageable and are omitted here.
/// Every artifact the manifest resolves from a store, by full name and version, once each. A
/// `source:` entry is read from its path, never from a store, and is not among them.
fn collect_deploy_artifacts(manifest: &RuntimeManifest) -> Vec<(ArtifactName, String)> {
    let mut seen = std::collections::HashSet::new();
    let mut result = Vec::new();
    for a in &manifest.artifacts {
        let Ok(name) = a.artifact_name() else {
            continue;
        };
        let key = (name, a.version.clone());
        if seen.insert(key.clone()) {
            result.push(key);
        }
    }
    result
}

/// The store pairs a deploy of a capsule that declares `capabilities.spawn.allow` adds to
/// [`collect_deploy_artifacts`]'s, so the target's store holds what `mur-roost` and every child
/// resolve from it. Each `name@version` appears once across both lists.
#[derive(Default)]
struct SpawnClosure {
    /// The deployed capsule, `local/<manifest name>@<manifest version>`, whose packed manifest
    /// `mur-roost` reads as the envelope of its registration; then every name in its
    /// `spawn.allow` and in each child's packed `spawn.allow`, at every version of that name the
    /// store holds, since a model may delegate to any of them. Capsule zips hold no component,
    /// so `mur precompile` reports each one `failed`.
    capsules: Vec<(ArtifactName, String)>,
    /// The `artifacts:` of each child's packed manifest, read without its `${VAR}` values.
    artifacts: Vec<(ArtifactName, String)>,
}

/// Reads the [`SpawnClosure`] of `manifest` from `registry` (the global store).
///
/// Refused with `E-REG-001` when the deployed capsule is not installed, when a name in a
/// `spawn.allow` has no installed version, or when a child's packed manifest cannot be read.
/// Both lists are empty for a manifest whose `spawn.allow` is empty.
fn collect_spawn_closure(
    manifest: &RuntimeManifest,
    registry: &LocalRegistry,
) -> Result<SpawnClosure, CliError> {
    use crate::error::E_REG_001;
    use murmur_artifact::Registry;

    let root_allow = declared_spawn_allow(manifest);
    if root_allow.is_empty() {
        return Ok(SpawnClosure::default());
    }

    let root_text = format!(
        "{}/{}@{}",
        murmur_artifact::LOCAL_SCOPE,
        manifest.name,
        manifest.version
    );
    let root_missing = |reason: String| {
        CliError::with_hint(
            E_REG_001,
            format!(
                "{root_text} is not in the local store ({reason}); it is the deployed capsule, \
                 which declares capabilities.spawn.allow, and mur-roost on the target resolves \
                 it from the store"
            ),
            "build the capsule with `mur build`, then install it with `mur install -g <zip>`",
        )
    };
    let root_name = ArtifactName::parse(&format!(
        "{}/{}",
        murmur_artifact::LOCAL_SCOPE,
        manifest.name
    ))
    .map_err(|error| root_missing(error.to_string()))?;
    registry
        .resolve(&root_name, &manifest.version)
        .map_err(|error| root_missing(error.to_string()))?;

    let mut closure = SpawnClosure {
        capsules: vec![(root_name, manifest.version.clone())],
        artifacts: Vec::new(),
    };
    let mut seen: std::collections::HashSet<(ArtifactName, String)> =
        closure.capsules.iter().cloned().collect();
    // Each entry: a name some capsule's `spawn.allow` declares, and that capsule.
    let mut pending: std::collections::VecDeque<(String, String)> = root_allow
        .into_iter()
        .map(|name| (name, root_text.clone()))
        .collect();
    while let Some((name, declaring)) = pending.pop_front() {
        let not_installed = || {
            CliError::with_hint(
                E_REG_001,
                format!(
                    "{name} is not in the local store; {declaring} names it in \
                     capabilities.spawn.allow, and the target resolves every capsule it may \
                     spawn from the store"
                ),
                format!("install every version of {name} it may run with `mur install -g`"),
            )
        };
        let artifact = ArtifactName::parse(&name).map_err(|_| not_installed())?;
        let versions = installed_versions(registry, &name)?;
        if versions.is_empty() {
            return Err(not_installed());
        }
        for version in versions {
            let key = (artifact.clone(), version.clone());
            if !seen.insert(key.clone()) {
                continue;
            }
            let unreadable = |reason: String| {
                CliError::new(
                    E_REG_001,
                    format!(
                        "cannot read the packed manifest of {name}@{version}, which {declaring} \
                         may spawn: {reason}"
                    ),
                )
            };
            let resolved = registry
                .resolve(&artifact, &version)
                .map_err(|error| unreadable(error.to_string()))?;
            let yaml =
                capsule_runtime::artifact::extract_manifest_yaml(&name, &version, &resolved.bytes)
                    .map_err(|error| unreadable(error.to_string()))?;
            let child = RuntimeManifest::from_yaml_str_without_secrets(&yaml)
                .map_err(|error| unreadable(error.to_string()))?;
            closure.capsules.push(key);
            for pair in collect_deploy_artifacts(&child) {
                if seen.insert(pair.clone()) {
                    closure.artifacts.push(pair);
                }
            }
            let child_text = format!("{name}@{version}");
            pending.extend(
                declared_spawn_allow(&child)
                    .into_iter()
                    .map(|grandchild| (grandchild, child_text.clone())),
            );
        }
    }
    Ok(closure)
}

/// Returns `(local_absolute_path, remote_filename)` for every file that is
/// referenced by path in the manifest and must be uploaded alongside it.
///
/// Fields checked in `RuntimeManifest`:
///   - `inference.system_prompt_file` — path to a local file for the system prompt
///   - `inference.compaction.system_prompt_file` — path to a local file for the
///     compaction system prompt
///
/// Also `instructions.md` beside the manifest when it is the default system prompt
/// ([`capsule_runtime::default_system_prompt_file`]), so the deployed capsule keeps it.
///
/// Fields NOT checked (not local file paths):
///   - `inference.system_prompt` — inline string content
///   - `inference.compaction.system_prompt` — inline string content
///   - `artifacts[].gateway.api_key` — literal value or `${ENV_VAR}` reference
///   - `inference.driver.config` — inline JSON object
///   - `observability.otel_endpoint` — HTTP endpoint URL
///   - All other fields — scalars, version strings, or nested configs
///
/// All paths are resolved relative to `manifest_dir`. Absolute paths are used as-is.
fn collect_manifest_files(
    manifest: &RuntimeManifest,
    manifest_dir: &Path,
) -> Result<Vec<(std::path::PathBuf, String)>, CliError> {
    let mut files = Vec::new();

    if let Some(ref inference) = manifest.inference {
        if let Some(ref spf) = inference.system_prompt_file {
            files.push(resolve_manifest_file(
                "inference.system_prompt_file",
                spf,
                manifest_dir,
            )?);
        }

        if let Some(spf) = inference
            .compaction
            .as_ref()
            .and_then(|c| c.system_prompt_file.as_ref())
        {
            files.push(resolve_manifest_file(
                "inference.compaction.system_prompt_file",
                spf,
                manifest_dir,
            )?);
        }

        let manifest_files = capsule_runtime::ManifestFiles::Directory(manifest_dir.to_path_buf());
        if let Some(file) = capsule_runtime::default_system_prompt_file(&manifest_files, inference)
        {
            files.push((manifest_dir.join(file), file.to_string()));
        }
    }

    Ok(files)
}

/// Resolves one manifest-referenced path into the `(local_absolute_path, remote_filename)`
/// pair [`collect_manifest_files`] uploads, erroring if the file is missing or the path has
/// no filename component. `field` is the dotted manifest field name, used verbatim in both
/// error messages so an author can tell which reference failed.
fn resolve_manifest_file(
    field: &str,
    raw_path: &str,
    manifest_dir: &Path,
) -> Result<(std::path::PathBuf, String), CliError> {
    let local_path = if std::path::Path::new(raw_path).is_absolute() {
        std::path::PathBuf::from(raw_path)
    } else {
        manifest_dir.join(raw_path)
    };

    std::fs::metadata(&local_path).map_err(|_| {
        CliError::new(
            E_IO_001,
            format!(
                "manifest references {field} at {} but the file does not exist",
                local_path.display()
            ),
        )
    })?;

    let filename = local_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| {
            CliError::new(
                E_IO_001,
                format!("{field} path has no filename: {}", local_path.display()),
            )
        })?
        .to_string();

    Ok((local_path, filename))
}

/// The `mur` release a deploy installs on the target. Version priority: `deploy.mur_version` >
/// the running binary's version.
fn target_mur_version(manifest: &RuntimeManifest) -> &str {
    manifest
        .deploy_mur_version()
        .unwrap_or(env!("CARGO_PKG_VERSION"))
}

/// A binary deploy uploads that each `mur` release ships as an asset of its own, named
/// `<program>-<version>-<platform>`, which is also its cache file's name in `~/.murmur/bin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReleaseBinary {
    program: &'static str,
    /// The `mur deploy run` flag that names a local copy instead.
    flag: &'static str,
}

/// The `mur` every capsule runs under.
const MUR_BINARY: ReleaseBinary = ReleaseBinary {
    program: "mur",
    flag: "--mur-binary",
};

/// The daemon a capsule that declares `capabilities.spawn.allow` registers with.
const ROOST_BINARY: ReleaseBinary = ReleaseBinary {
    program: "mur-roost",
    flag: "--roost-binary",
};

impl ReleaseBinary {
    /// The release asset of this binary, and its cache file's name.
    fn asset(self, version: &str, platform: &str) -> String {
        format!("{}-{version}-{platform}", self.program)
    }

    /// Where a downloaded copy is cached: `<cache_dir>/<asset>`.
    fn cache_path(self, cache_dir: &Path, version: &str, platform: &str) -> PathBuf {
        cache_dir.join(self.asset(version, platform))
    }
}

/// `E-DEPLOY-006` for a GitHub answer `failure` to the request for `what`; `release_lookup` is
/// whether that request was the release lookup, whose 404 means the version is not published.
/// Only a rate limit names a token; every other answer leads with `binary_hint`.
fn github_download_error(
    binary: ReleaseBinary,
    what: &str,
    release_lookup: bool,
    failure: &crate::source::SourceError,
    version: &str,
    platform: &str,
    binary_hint: &str,
) -> CliError {
    let ReleaseBinary { program, flag } = binary;
    use crate::source::SourceError;
    match failure {
        SourceError::RateLimited { authenticated, .. } => {
            let hint = if *authenticated {
                format!(
                    "the token's GitHub rate limit is used up: wait for the reset, or pass \
                     {flag} <path to a {program} built for {platform}>"
                )
            } else {
                format!(
                    "export GITHUB_TOKEN (or GH_TOKEN) and retry, or pass {flag} <path to \
                     a {program} built for {platform}>"
                )
            };
            CliError::with_hint(
                E_DEPLOY_006,
                format!("could not fetch {what}: {}", failure.reason()),
                hint,
            )
        }
        SourceError::Http { status: 404, .. } if release_lookup => CliError::with_hint(
            E_DEPLOY_006,
            format!("mur v{version} has no published release on GitHub (HTTP 404)"),
            binary_hint,
        ),
        _ => CliError::with_hint(
            E_DEPLOY_006,
            format!("could not fetch {what} from GitHub: {}", failure.reason()),
            binary_hint,
        ),
    }
}

/// [`resolve_release_binary`] for `mur`.
fn resolve_mur_binary_impl(
    explicit: Option<&Path>,
    version: &str,
    platform: &str,
    home: &Path,
    dl_progress: Option<&ProgressBar>,
) -> Result<std::path::PathBuf, CliError> {
    resolve_release_binary(MUR_BINARY, explicit, version, platform, home, dl_progress)
}

/// The `mur-roost` a deploy of a capsule that spawns uploads, from the first of:
///
/// 1. `explicit` (`--roost-binary`), which must exist (`E-IO-001`);
/// 2. `mur-roost` in the directory of `mur_binary` (`--mur-binary`), a dev build's layout, else
///    `E-DEPLOY-006` naming `--roost-binary`;
/// 3. the asset `mur-roost-<version>-<platform>` of the same release as `mur`, through
///    [`resolve_release_binary`] and its cache.
fn resolve_roost_binary(
    explicit: Option<&Path>,
    mur_binary: Option<&Path>,
    version: &str,
    platform: &str,
    home: &Path,
) -> Result<PathBuf, CliError> {
    if explicit.is_none() {
        if let Some(mur) = mur_binary {
            let beside = mur.with_file_name(ROOST_BINARY.program);
            if !beside.is_file() {
                return Err(CliError::with_hint(
                    E_DEPLOY_006,
                    format!(
                        "the capsule declares capabilities.spawn.allow, so deploy uploads \
                         mur-roost with it, and there is no {} beside --mur-binary",
                        beside.display()
                    ),
                    format!(
                        "pass --roost-binary <path to a mur-roost built for {platform}>, or put \
                         one beside the --mur-binary (cargo build -p mur-roost builds it there)"
                    ),
                ));
            }
            return Ok(beside);
        }
    }
    resolve_release_binary(ROOST_BINARY, explicit, version, platform, home, None)
}

/// Resolves `binary` for the target: `explicit`, which must exist (`E-IO-001`), else its cached
/// copy ([`ReleaseBinary::cache_path`]), else its asset of the `mur` release `version`
/// ([`target_mur_version`]'s answer), downloaded and cached; every failure to get one is
/// `E-DEPLOY-006` with a hint naming the binary's flag. Takes an explicit home directory so unit
/// tests can exercise cache-hit logic without mutating process environment variables.
/// `dl_progress`: optional ProgressBar to show download progress (pass `None` on cache hit or in
/// tests).
fn resolve_release_binary(
    binary: ReleaseBinary,
    explicit: Option<&Path>,
    version: &str,
    platform: &str,
    home: &Path,
    dl_progress: Option<&ProgressBar>,
) -> Result<std::path::PathBuf, CliError> {
    let ReleaseBinary { program, flag } = binary;
    // Honour an explicitly supplied binary first.
    if let Some(p) = explicit {
        if !p.exists() {
            return Err(CliError::new(
                E_IO_001,
                format!("{flag} not found: {}", p.display()),
            ));
        }
        return Ok(p.to_path_buf());
    }

    let cache_dir = home.join(".murmur").join("bin");
    let cache_path = binary.cache_path(&cache_dir, version, platform);

    // Return cached copy if it exists and is non-empty.
    if cache_path.exists() && cache_path.metadata().map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(cache_path);
    }

    let binary_hint = format!(
        "pass {flag} <path to a {program} built for {platform}>, or set deploy.mur_version in \
         murmur.yaml to a released version"
    );
    // `main` carries an `X.Y.Z-dev` version between releases, and no release is ever cut from one.
    if version.ends_with("-dev") {
        return Err(CliError::with_hint(
            E_DEPLOY_006,
            format!(
                "mur {version} is a development build, and has no release to download for \
                 {platform}"
            ),
            binary_hint,
        ));
    }

    let client = crate::http::blocking_agent(std::time::Duration::from_secs(60));

    // Read GitHub token from the environment so private-repo release assets can be
    // fetched.  GITHUB_TOKEN is the standard name set by GitHub Actions and gh-auth;
    // GH_TOKEN is the gh CLI convention.
    let token = std::env::var("GITHUB_TOKEN")
        .or_else(|_| std::env::var("GH_TOKEN"))
        .ok()
        .filter(|t| !t.is_empty());

    // Must use the GitHub API asset endpoint, NOT the direct browser_download_url.
    // For private repos, GitHub redirects browser_download_url to a CDN and strips the
    // Bearer token on the cross-host redirect, causing 404.  The API endpoint with
    // Accept: application/octet-stream handles auth correctly (same pattern used by
    // GitHubSource::download_asset for artifact downloads).
    //
    // Step 1: fetch release JSON to find the asset ID.
    let api_base = std::env::var("MUR_GITHUB_API_BASE")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://api.github.com".to_string());

    let release_url = format!("{api_base}/repos/murmur-nexus/murmur/releases/tags/v{version}");
    let asset_name = binary.asset(version, platform);

    let mut release_req = client
        .get(&release_url)
        .header("User-Agent", "murmur-cli")
        .header("Accept", "application/vnd.github+json");
    if let Some(t) = &token {
        release_req = release_req.header("Authorization", format!("Bearer {t}"));
    }

    let mut release_resp = release_req.call().map_err(|e| {
        CliError::with_hint(
            E_DEPLOY_006,
            format!("could not fetch release v{version} from GitHub: {e}"),
            &binary_hint,
        )
    })?;

    if !release_resp.status().is_success() {
        let failure = crate::source::github::classify_response(
            &mut release_resp,
            "<unreadable body>",
            token.is_some(),
        );
        return Err(github_download_error(
            binary,
            &format!("release v{version}"),
            true,
            &failure,
            version,
            platform,
            &binary_hint,
        ));
    }

    let release_json: serde_json::Value = release_resp.body_mut().read_json().map_err(|e| {
        CliError::new(
            E_IO_003,
            format!("failed to parse GitHub release JSON: {e}"),
        )
    })?;

    let asset_id = release_json["assets"]
        .as_array()
        .and_then(|assets| {
            assets
                .iter()
                .find(|a| a["name"].as_str() == Some(asset_name.as_str()))
                .and_then(|a| a["id"].as_u64())
        })
        .ok_or_else(|| {
            CliError::with_hint(
                E_DEPLOY_006,
                format!("release v{version} has no asset '{asset_name}'"),
                &binary_hint,
            )
        })?;

    // Step 2: download the asset via the API with Accept: application/octet-stream.
    let asset_url = format!("{api_base}/repos/murmur-nexus/murmur/releases/assets/{asset_id}");

    let mut asset_req = client
        .get(&asset_url)
        .header("User-Agent", "murmur-cli")
        .header("Accept", "application/octet-stream");
    if let Some(t) = &token {
        asset_req = asset_req.header("Authorization", format!("Bearer {t}"));
    }

    let mut asset_resp = asset_req.call().map_err(|e| {
        CliError::with_hint(
            E_DEPLOY_006,
            format!("could not download {program} binary for {platform} v{version}: {e}"),
            &binary_hint,
        )
    })?;

    if !asset_resp.status().is_success() {
        let failure = crate::source::github::classify_response(
            &mut asset_resp,
            "<unreadable body>",
            token.is_some(),
        );
        return Err(github_download_error(
            binary,
            &format!("asset '{asset_name}' of release v{version}"),
            false,
            &failure,
            version,
            platform,
            &binary_hint,
        ));
    }

    let content_length = asset_resp.body().content_length();
    let bytes: bytes::Bytes = if let Some(pb) = dl_progress {
        if let Some(len) = content_length {
            pb.set_length(len);
        }
        let mut reader = pb.wrap_read(asset_resp.into_body().into_reader());
        let mut buf = Vec::with_capacity(content_length.unwrap_or(0) as usize);
        use std::io::Read;
        reader
            .read_to_end(&mut buf)
            .map(|_| bytes::Bytes::from(buf))
            .map_err(|e| {
                CliError::new(
                    E_IO_003,
                    format!("failed to read downloaded {program} binary: {e}"),
                )
            })?
    } else {
        asset_resp
            .body_mut()
            .with_config()
            .limit(u64::MAX)
            .read_to_vec()
            .map(bytes::Bytes::from)
            .map_err(|e| {
                CliError::new(
                    E_IO_003,
                    format!("failed to read downloaded {program} binary: {e}"),
                )
            })?
    };

    if bytes.is_empty() {
        return Err(CliError::with_hint(
            E_DEPLOY_006,
            format!("the downloaded {program} binary for {platform} v{version} is empty"),
            binary_hint,
        ));
    }

    std::fs::create_dir_all(&cache_dir).map_err(|e| {
        CliError::new(
            E_IO_003,
            format!("failed to create binary cache directory: {e}"),
        )
    })?;
    std::fs::write(&cache_path, &bytes).map_err(|e| {
        CliError::new(
            E_IO_003,
            format!("failed to write cached {program} binary: {e}"),
        )
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&cache_path)
            .map_err(|e| {
                CliError::new(E_IO_003, format!("failed to read binary permissions: {e}"))
            })?
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&cache_path, perms).map_err(|e| {
            CliError::new(
                E_IO_003,
                format!("failed to set binary executable permission: {e}"),
            )
        })?;
    }

    Ok(cache_path)
}

// ─── env var helpers ──────────────────────────────────────────────────────────

fn parse_env_var(s: &str) -> Result<(&str, &str), CliError> {
    s.split_once('=')
        .filter(|(k, _)| !k.is_empty())
        .ok_or_else(|| {
            CliError::new(
                "E-DEPLOY-001",
                format!("--env value {s:?} must be KEY=VALUE"),
            )
        })
}

/// Load a .env file and return lines as KEY=VALUE strings.
/// Handles both plain `KEY=VALUE` and shell `export KEY=VALUE` formats.
/// Blank lines and lines starting with `#` are skipped.
fn load_env_file(path: &Path) -> Result<Vec<String>, CliError> {
    let content = std::fs::read_to_string(path).map_err(|e| {
        CliError::new(
            E_IO_001,
            format!("cannot read env file {}: {e}", path.display()),
        )
    })?;
    let entries = content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            line.strip_prefix("export ")
                .unwrap_or(line)
                .trim()
                .to_string()
        })
        .collect();
    Ok(entries)
}

// ─── mur binary cache check ───────────────────────────────────────────────────

/// Returns true if the mur binary is already available without downloading.
fn check_mur_binary_cached(
    explicit: Option<&Path>,
    version: &str,
    platform: &str,
    home: &Path,
) -> bool {
    if let Some(p) = explicit {
        return p.exists();
    }
    let cache_path = home
        .join(".murmur")
        .join("bin")
        .join(format!("mur-{version}-{platform}"));
    cache_path.exists() && cache_path.metadata().map(|m| m.len() > 0).unwrap_or(false)
}

// ─── spinner helpers ──────────────────────────────────────────────────────────

fn add_pending(
    multi: &MultiProgress,
    style: &ProgressStyle,
    msg: impl Into<String>,
) -> ProgressBar {
    let pb = multi.add(ProgressBar::new_spinner());
    pb.set_style(style.clone());
    pb.set_message(msg.into());
    pb
}

fn activate_step(pb: &ProgressBar, style: &ProgressStyle, msg: impl Into<String>) {
    pb.set_style(style.clone());
    pb.set_message(msg.into());
    pb.enable_steady_tick(Duration::from_millis(80));
}

fn finish_step(pb: &ProgressBar, style: &ProgressStyle, msg: impl Into<String>) {
    pb.set_style(style.clone());
    pb.finish_with_message(msg.into());
}

fn abandon_step(pb: &ProgressBar, style: &ProgressStyle, msg: impl Into<String>) {
    pb.set_style(style.clone());
    pb.abandon_with_message(msg.into());
}

/// The target's global store, the one its `mur` reads; deploy runs it as root.
fn remote_store() -> LocalRegistry {
    LocalRegistry::new("/root/.murmur/artifacts")
}

/// The path deploy uploads `artifact`'s payload to, and the target compiles it from.
fn remote_payload_path(artifact: &StagedArtifact) -> String {
    artifact
        .payload_path_in(&remote_store())
        .display()
        .to_string()
}

/// The start of every command that runs `mur` on the target: it exports the deploy's `.env`, when
/// there is one. The compile and the capsule both start with it, so they share one
/// `MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES`, which keys every compiled form.
fn remote_env_prefix(remote_deploy_dir: &str) -> String {
    format!("[ -f {remote_deploy_dir}/.env ] && set -a && . {remote_deploy_dir}/.env && set +a; ")
}

/// Build the command that compiles `remote_zip_paths` on the target with the target's own `mur`,
/// under the `--workdir` [`build_start_command`] gives `mur run`, and prints one JSON report line.
fn build_precompile_command(remote_deploy_dir: &str, remote_zip_paths: &[String]) -> String {
    format!(
        "{}/usr/local/bin/mur precompile --json --workdir {remote_deploy_dir} {}",
        remote_env_prefix(remote_deploy_dir),
        remote_zip_paths.join(" ")
    )
}

/// The report on the last non-empty line of a target's `mur precompile --json` stdout, or `None`
/// when that line is not one: a `mur` that predates the command prints nothing there.
fn read_precompile_report(stdout: &str) -> Option<PrecompileReport> {
    let line = stdout.lines().rev().find(|line| !line.trim().is_empty())?;
    serde_json::from_str(line.trim()).ok()
}

/// The warnings a deploy prints for the target's compile: `report` as [`read_precompile_report`]
/// read it, `stderr` the target command's, `local_ceiling` this machine's decompression ceiling.
fn precompile_warnings(
    report: Option<&PrecompileReport>,
    stderr: &str,
    local_ceiling: u64,
) -> Vec<String> {
    let Some(report) = report else {
        let reason = stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(|line| line.chars().take(200).collect::<String>())
            .unwrap_or_else(|| "no report and no error output".to_string());
        return vec![format!(
            "warning[{W_DEPLOY_001}]: the target did not precompile ({reason}); \
             the capsule compiles its artifacts on its first launch"
        )];
    };
    let mut warnings = Vec::new();
    let failed: Vec<String> = report
        .artifacts
        .iter()
        .filter(|file| file.outcome == Precompiled::Failed)
        .map(|file| file.label())
        .collect();
    if !failed.is_empty() {
        warnings.push(format!(
            "warning[{W_DEPLOY_001}]: the target could not precompile {}; \
             the capsule compiles {} on its first launch",
            failed.join(", "),
            if failed.len() == 1 { "it" } else { "them" }
        ));
    }
    if report.decompression_ceiling != local_ceiling {
        warnings.push(format!(
            "warning[{W_DEPLOY_002}]: the artifact decompression ceiling is {local_ceiling} bytes \
             on this machine and {} bytes on the target; the capsule runs, warm, under the \
             target's value. To align them, pass --env {}={local_ceiling}",
            report.decompression_ceiling,
            murmur_artifact::MAX_ARTIFACT_DECOMPRESSED_BYTES_ENV
        ));
    }
    warnings
}

/// The `MURMUR_A2A_TIMEOUT_SECS` default the runtime applies when the variable is unset or does
/// not parse as a whole number of seconds.
const DEFAULT_A2A_IDLE_SECS: u64 = 30;

/// The [`W_DEPLOY_003`] warning for a capsule whose resolved lifecycle ends it without anyone
/// asking, or `None` when it serves until stopped.
///
/// `deploy_env` holds the entries the deploy writes to the target's `.env`; the idle window is the
/// last `MURMUR_A2A_TIMEOUT_SECS` among them, parsed as the runtime parses it. This machine's
/// environment is not read, because it does not reach the target. A capsule without `inference:`
/// binds no door, so its lifecycle does not decide how it ends and it is never warned about.
fn lifecycle_end_warning(
    manifest: &RuntimeManifest,
    deploy_env: &[(&str, &str)],
) -> Option<String> {
    use murmur_artifact::{AfterTask, TaskAcceptance};

    manifest.inference.as_ref()?;
    let lifecycle = manifest.effective_lifecycle();
    if lifecycle.can_receive_background_tasks() {
        return None;
    }
    let task_acceptance = match lifecycle.task_acceptance {
        TaskAcceptance::None => "none",
        TaskAcceptance::Single => "single",
        TaskAcceptance::Queue => "queue",
    };
    let after_task = match lifecycle.after_task {
        AfterTask::Exit => "exit",
        AfterTask::Sleep => "sleep",
    };
    let defaults = if manifest.lifecycle.is_none() {
        " (the defaults)"
    } else {
        ""
    };
    let ending = if lifecycle.task_acceptance == TaskAcceptance::None {
        "its door takes no task, so it ends after its workdir task, or at once without one"
            .to_string()
    } else {
        let idle_secs = deploy_env
            .iter()
            .rev()
            .find(|(key, _)| *key == "MURMUR_A2A_TIMEOUT_SECS")
            .and_then(|(_, value)| value.parse::<u64>().ok())
            .unwrap_or(DEFAULT_A2A_IDLE_SECS);
        format!(
            "it waits {idle_secs} s (MURMUR_A2A_TIMEOUT_SECS) for a first task, ends if none \
             arrives, and ends after the first task it runs"
        )
    };
    Some(format!(
        "warning[{W_DEPLOY_003}]: the deployed capsule will end on its own: under lifecycle \
         task_acceptance: {task_acceptance}, after_task: {after_task}{defaults} {ending}. To keep it \
         serving, declare lifecycle: task_acceptance: queue, after_task: sleep; for a capsule \
         meant to end, pass --allow-exit ({})",
        murmur_artifact::diagnostic_link(W_DEPLOY_003)
    ))
}

/// The command that asks the target's `mur` whether `mur run` accepts `args` (a flag, with a value
/// when it takes one), printing `accepted` or `refused`, and always exiting 0.
///
/// `mur run <args> --help` prints help and exits 0 when clap knows the flag, and exits 2 on the
/// unknown argument before it reaches `--help` when it does not. `mur` is the target binary's
/// path. Read by [`read_mur_run_probe`].
fn build_mur_run_probe(mur: &str, args: &str) -> String {
    format!("{mur} run {args} --help >/dev/null 2>&1 && echo accepted || echo refused")
}

/// The [`build_mur_run_probe`] for [`capsule_runtime::child_launch::CONTAINED_LAUNCH_FLAG`].
fn build_contained_launch_probe(mur: &str) -> String {
    build_mur_run_probe(mur, capsule_runtime::child_launch::CONTAINED_LAUNCH_FLAG)
}

/// The [`build_mur_run_probe`] for `mur run --port`, sent for a deploy given `--port` and for a
/// capsule whose port the OS assigns.
fn build_port_probe(mur: &str) -> String {
    build_mur_run_probe(mur, "--port 1")
}

/// The [`build_mur_run_probe`] for `mur run --door-key-file <door_key>`, sent only for a manifest
/// that declares `network.authentication`. `--help` exits before the file is touched.
fn build_door_key_probe(mur: &str, door_key: &str) -> String {
    build_mur_run_probe(mur, &format!("--door-key-file {door_key}"))
}

/// Whether the last non-empty line of a [`build_mur_run_probe`]'s stdout says the target's `mur`
/// accepts the flag.
fn read_mur_run_probe(stdout: &str) -> bool {
    stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .is_some_and(|line| line.trim() == "accepted")
}

/// The systemd system service the capsule of `deployment_id` runs as on the target:
/// `mur-<deployment id>.service`. Derived from the id alone, so `mur destroy` finds it from the
/// record. It never starts with `murmur-`, which the runtime reads as a cgroup another launch
/// created and will not adopt.
pub(crate) fn deploy_unit_name(deployment_id: &str) -> String {
    format!("mur-{deployment_id}.service")
}

/// The systemd system service the `mur-roost` of `deployment_id` runs as on the target, beside its
/// capsule's [`deploy_unit_name`]: `mur-<deployment id>-roost.service`. Only a deployment of a
/// capsule that declares `capabilities.spawn.allow` has one.
pub(crate) fn deploy_roost_unit_name(deployment_id: &str) -> String {
    format!("mur-{deployment_id}-roost.service")
}

/// The directory on the target a deployment's manifest, files, `.env` and capsule output live in:
/// `/root/mur-<short id>`, the short id being the last six hex characters of the id.
pub(crate) fn remote_deploy_dir(deployment_id: &str) -> String {
    format!("/root/mur-{}", deploy_short_id(deployment_id))
}

/// The root-only directory on the target that holds a deployment's door key and the markers its
/// unit's own scripts manage ([`DOOR_KEY_FILE`], [`ENDED_MARKER`], [`STOP_REQUESTED_MARKER`]):
/// `/root/mur-<short id>-state`, mode `0700`. It lies outside [`remote_deploy_dir`], the capsule's
/// work folder, whose files the capsule's own commands can read and write.
pub(crate) fn remote_state_dir(deployment_id: &str) -> String {
    format!("{}-state", remote_deploy_dir(deployment_id))
}

/// The unit file of `unit` on the target: `/etc/systemd/system/<unit>`.
pub(crate) fn unit_file_path(unit: &str) -> String {
    format!("{UNIT_DIR}/{unit}")
}

/// The last six hex characters of `deployment_id`. They are random bits of its UUID v7; the first
/// characters are its timestamp, which every deploy within hours of another shares, and two deploys
/// sharing a directory would read each other's `capsule.stdout`.
fn deploy_short_id(deployment_id: &str) -> String {
    let hex = deployment_id.strip_prefix("dep_").unwrap_or(deployment_id);
    let skip = hex.chars().count().saturating_sub(6);
    hex.chars().skip(skip).collect()
}

/// The command that asks the target whether it runs a systemd system manager that can run the
/// capsule as a service: `/run/systemd/system` exists and `systemctl` is on its `PATH`. Prints
/// `systemd` or `none`, and always exits 0.
fn build_systemd_probe() -> String {
    "[ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1 && echo systemd \
     || echo none"
        .to_string()
}

/// Whether the last non-empty line of [`build_systemd_probe`]'s stdout says the target runs
/// systemd.
fn read_systemd_probe(stdout: &str) -> bool {
    stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .is_some_and(|line| line.trim() == "systemd")
}

/// The command, run as root, that asks the target whether [`REMOTE_MUR`] can be kept as it is.
/// It prints `mur-sha256 <hex>` when the file is a regular file and not a symlink, owned by the
/// user the command runs as, of mode exactly `755`, and `sha256sum` gave its digest; otherwise
/// `mur-sha256 none`. It changes nothing on the target and always exits 0.
fn build_binary_probe() -> String {
    format!(
        "f={REMOTE_MUR}; if [ -f \"$f\" ] && [ ! -L \"$f\" ] && [ -O \"$f\" ] \
         && [ \"$(stat -c %a \"$f\" 2>/dev/null)\" = 755 ] \
         && s=$(sha256sum \"$f\" 2>/dev/null) && [ -n \"$s\" ]; \
         then printf 'mur-sha256 %s\\n' \"${{s%% *}}\"; else echo 'mur-sha256 none'; fi"
    )
}

/// The SHA-256 the last non-empty line of [`build_binary_probe`]'s stdout gives for
/// [`REMOTE_MUR`]: `Some` only for `mur-sha256 ` followed by exactly 64 lowercase hex characters.
fn read_binary_probe(stdout: &str) -> Option<String> {
    let line = stdout.lines().rev().find(|line| !line.trim().is_empty())?;
    let hex = line.trim().strip_prefix("mur-sha256 ")?;
    murmur_artifact::is_sha256_hex(hex).then(|| hex.to_string())
}

/// The file in a deployment's [`HOST_LEDGER`] entry that says its deploy succeeded: the
/// deployment's [`Deployed`] object, written by [`build_host_marker_command`] as the deploy's last
/// command on the host.
pub(crate) const HOST_MARKER_FILE: &str = "deployment.json";
/// The last line of [`build_host_deployments_probe`]'s answer; an answer without it is unknown.
const HOST_DEPLOYMENTS_END: &str = "mur-deployments-listed";
/// How many characters of an unreadable probe answer `E-DEPLOY-003` quotes.
const PROBE_ANSWER_CHARS: usize = 600;

/// The read-only command, run as root, that lists the deployments the target holds, whatever name
/// a deploy reached it by. It reads root-written things only, never a file in a capsule's work
/// folder ([`remote_deploy_dir`]), whose files the capsule's own commands can forge. It always
/// exits 0 and prints, in this order, one line per finding, then [`HOST_DEPLOYMENTS_END`]:
///
/// - `unit <unit> <ActiveState>` for every loaded `mur-dep_*.service` whose `WorkingDirectory`, as
///   systemd answers it, is a `/root/mur-*` directory;
/// - `unit-file <unit>` for every regular file, not a symlink, `mur-dep_*.service` in
///   [`UNIT_DIR`] that holds a `WorkingDirectory=/root/mur-` line;
/// - for every directory, not a symlink, `dep_*` in [`HOST_LEDGER`]: `entry <name>`, then
///   `ufw-port <name> <first line>` when its `ufw-port` is a regular file, not a symlink, and
///   `marker <name> <contents>` when its [`HOST_MARKER_FILE`] is one, its newlines turned to
///   spaces.
///
/// Every deploy creates its ledger entry first ([`build_place_command`]) and every teardown
/// removes it last; unit files and units also find a deployment made by a `mur` that kept no
/// ledger. When `systemctl` cannot list the units, it prints no [`HOST_DEPLOYMENTS_END`]: an empty
/// listing would let a second deployment onto a host that holds one.
///
/// Read by [`read_host_deployments_probe`].
fn build_host_deployments_probe() -> String {
    format!(
        "units=$(systemctl list-units --all --plain --no-legend --type=service \
         'mur-dep_*.service') || exit 0; \
         for u in $(printf '%s\\n' \"$units\" \
         | awk '{{ for (i = 1; i <= NF; i++) if ($i ~ /^mur-dep_.*[.]service$/) {{ print $i; break }} }}'); do \
         wd=$(systemctl show -p WorkingDirectory --value \"$u\" 2>/dev/null); \
         case \"$wd\" in /root/mur-*) \
         st=$(systemctl show -p ActiveState --value \"$u\" 2>/dev/null); \
         printf 'unit %s %s\\n' \"$u\" \"${{st:-unknown}}\" ;; esac; done; \
         for f in {UNIT_DIR}/mur-dep_*.service; do \
         [ -f \"$f\" ] && [ ! -L \"$f\" ] && grep -q '^WorkingDirectory=/root/mur-' \"$f\" \
         && printf 'unit-file %s\\n' \"${{f##*/}}\"; done; \
         for e in {HOST_LEDGER}/dep_*; do [ -d \"$e\" ] && [ ! -L \"$e\" ] || continue; \
         n=${{e##*/}}; printf 'entry %s\\n' \"$n\"; \
         [ -f \"$e/ufw-port\" ] && [ ! -L \"$e/ufw-port\" ] \
         && printf 'ufw-port %s %s\\n' \"$n\" \"$(head -n 1 \"$e/ufw-port\")\"; \
         [ -f \"$e/{HOST_MARKER_FILE}\" ] && [ ! -L \"$e/{HOST_MARKER_FILE}\" ] \
         && printf 'marker %s %s\\n' \"$n\" \"$(tr '\\n' ' ' < \"$e/{HOST_MARKER_FILE}\")\"; \
         done; echo {HOST_DEPLOYMENTS_END}"
    )
}

/// One deployment the target holds, as [`read_host_deployments_probe`] merged it from its units,
/// unit files and [`HOST_LEDGER`] entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostDeployment {
    pub deployment_id: String,
    /// Its capsule unit `mur-<id>.service` is loaded with an `ActiveState` of `active`,
    /// `activating`, `reloading` or `deactivating`.
    pub running: bool,
    /// The port its marker names, else the port of its ledger entry's `ufw-port`; `None` when
    /// neither is there.
    pub port: Option<u16>,
    /// The `--host` the deploy that made it was given, from its marker.
    pub deployed_as: Option<String>,
    /// The URL its deploy reported, from its marker. Its host differs from `deployed_as` when that
    /// is an SSH config alias.
    pub url: Option<String>,
    /// Its ledger entry holds a marker: its deploy succeeded. False for an entry left by a deploy
    /// that did not finish, and for a deployment found by its units alone.
    pub finished: bool,
    /// It has a [`HOST_LEDGER`] entry. A deployment found by its units alone was made by a `mur`
    /// that kept no ledger.
    pub in_ledger: bool,
}

/// What [`read_host_deployments_probe`] reads from a [`HOST_MARKER_FILE`].
#[derive(serde::Deserialize)]
struct HostMarker {
    deployment_id: String,
    host: Option<String>,
    port: Option<u16>,
    url: Option<String>,
}

/// Whether `id` is a deployment id as deploy makes them: `dep_` and 32 lowercase hex characters.
fn is_deployment_id(id: &str) -> bool {
    id.strip_prefix("dep_").is_some_and(|hex| {
        hex.len() == 32
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// The deployment id a `mur-<id>.service` or `mur-<id>-roost.service` unit belongs to.
fn unit_deployment_id(unit: &str) -> Option<&str> {
    let name = unit.strip_prefix("mur-")?.strip_suffix(".service")?;
    let id = name.strip_suffix("-roost").unwrap_or(name);
    is_deployment_id(id).then_some(id)
}

/// The deployments [`build_host_deployments_probe`]'s stdout lists, merged by deployment id in the
/// order first seen. `None` when the last non-empty line is not [`HOST_DEPLOYMENTS_END`] (an empty
/// answer, a dropped connection): whether the host holds a deployment is then unknown. Lines of no
/// known kind, names that are no deployment id, and a marker naming another id than its entry are
/// skipped.
fn read_host_deployments_probe(stdout: &str) -> Option<Vec<HostDeployment>> {
    let mut lines: Vec<&str> = stdout.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.pop()?.trim() != HOST_DEPLOYMENTS_END {
        return None;
    }
    let mut found: Vec<HostDeployment> = Vec::new();
    let mut ufw_ports: Vec<(String, u16)> = Vec::new();
    fn entry<'a>(found: &'a mut Vec<HostDeployment>, id: &str) -> &'a mut HostDeployment {
        let at = match found.iter().position(|d| d.deployment_id == id) {
            Some(at) => at,
            None => {
                found.push(HostDeployment {
                    deployment_id: id.to_string(),
                    running: false,
                    port: None,
                    deployed_as: None,
                    url: None,
                    finished: false,
                    in_ledger: false,
                });
                found.len() - 1
            }
        };
        &mut found[at]
    }
    let port = |text: &str| text.trim().parse::<u16>().ok().filter(|&port| port != 0);
    for line in lines {
        let (kind, rest) = line.split_once(' ').unwrap_or((line, ""));
        match kind {
            "unit" => {
                let mut fields = rest.split_whitespace();
                let (Some(unit), Some(state)) = (fields.next(), fields.next()) else {
                    continue;
                };
                let Some(id) = unit_deployment_id(unit) else {
                    continue;
                };
                let capsule = unit == deploy_unit_name(id);
                entry(&mut found, id).running |= capsule
                    && matches!(
                        state,
                        "active" | "activating" | "reloading" | "deactivating"
                    );
            }
            "unit-file" => {
                if let Some(id) = unit_deployment_id(rest.trim()) {
                    entry(&mut found, id);
                }
            }
            "entry" => {
                let id = rest.trim();
                if is_deployment_id(id) {
                    entry(&mut found, id).in_ledger = true;
                }
            }
            "ufw-port" => {
                let (id, text) = rest.split_once(' ').unwrap_or((rest, ""));
                if let (true, Some(port)) = (is_deployment_id(id), port(text)) {
                    entry(&mut found, id).in_ledger = true;
                    ufw_ports.push((id.to_string(), port));
                }
            }
            "marker" => {
                let (id, contents) = rest.split_once(' ').unwrap_or((rest, ""));
                let Ok(marker) = serde_json::from_str::<HostMarker>(contents.trim()) else {
                    continue;
                };
                if !is_deployment_id(id) || marker.deployment_id != id {
                    continue;
                }
                let deployment = entry(&mut found, id);
                deployment.in_ledger = true;
                deployment.finished = true;
                deployment.port = marker.port.filter(|&port| port != 0);
                deployment.deployed_as = marker.host;
                deployment.url = marker.url;
            }
            _ => {}
        }
    }
    for deployment in &mut found {
        if deployment.port.is_none() {
            deployment.port = ufw_ports
                .iter()
                .find(|(id, _)| *id == deployment.deployment_id)
                .map(|&(_, port)| port);
        }
    }
    Some(found)
}

/// The `E-DEPLOY-003` of a host probe whose answer had no [`HOST_DEPLOYMENTS_END`]: what the host
/// printed, on stdout then stderr.
fn unknown_host_deployments_message(host: &str, stdout: &str, stderr: &str) -> String {
    let printed: Vec<&str> = stdout
        .lines()
        .chain(without_ssh_noise(stderr))
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let printed = if printed.is_empty() {
        "nothing".to_string()
    } else {
        printed
            .join(" | ")
            .chars()
            .take(PROBE_ANSWER_CHARS)
            .collect()
    };
    format!(
        "could not tell whether {host} already holds a deployment: the host's answer to the \
         check was cut short; it printed: {printed}\n  nothing on {host} was changed"
    )
}

/// The command, run as root, that writes `marker` (the deployment's [`Deployed`] JSON) as the
/// [`HOST_MARKER_FILE`] of `deployment_id`'s [`HOST_LEDGER`] entry, mode `0600`. It refuses a
/// ledger or an entry that is a symlink and a missing entry, and writes through a temporary file
/// `mktemp` creates in the entry, renamed into place with `mv -fT`, so no step follows a name
/// another process chose and the probe never reads half a marker. Exits non-zero when any step
/// fails. `None` when `deployment_id` is no deployment id, so no other text reaches a path root
/// writes.
fn build_host_marker_command(deployment_id: &str, marker: &str) -> Option<String> {
    is_deployment_id(deployment_id).then(|| {
        format!(
            "L={HOST_LEDGER}; e=\"$L\"/{deployment_id}; [ ! -L \"$L\" ] && [ -d \"$e\" ] \
             && [ ! -L \"$e\" ] && t=$(mktemp \"$e/.deployment.XXXXXXXXXX\") \
             && printf '%s\\n' {} > \"$t\" && chmod 600 \"$t\" \
             && mv -fT \"$t\" \"$e/{HOST_MARKER_FILE}\"",
            shell_quote(marker)
        )
    })
}

/// What the capsule's `mur run` is given in its unit's `ExecStart=`.
///
/// The `mur run` flags must stay a subset of what the target's `mur run` accepts: an unknown flag
/// makes it exit on argument parsing, which deploy reports as `E-DEPLOY-007`. Artifacts are
/// pre-staged by the upload step, so no fetch flag belongs here.
#[derive(Debug, Clone, Copy)]
struct CapsuleCommand<'a> {
    remote_deploy_dir: &'a str,
    remote_manifest: &'a str,
    /// [`read_mur_run_probe`]'s answer for [`capsule_runtime::child_launch::CONTAINED_LAUNCH_FLAG`].
    /// When `true` the flag is passed, so a deployed capsule is contained whatever the target's
    /// global config says. A `mur` that does not know the flag has no unconfined stance, so it
    /// runs contained without it.
    accepts_contained_launch: bool,
    /// `mur run --door-key-file`: the door key in the deployment's state directory, for an
    /// authenticated capsule whose target `mur` takes the flag.
    door_key_file: Option<&'a str>,
    /// `mur run --port`, passed last: the deploy's `--port`, or, in the final unit, the port the OS
    /// assigned at the first start. Without it the door's port is the manifest's
    /// `network.internal_port`, or one the OS assigns.
    port: Option<u16>,
    /// The deployment's `mur-roost`, for a capsule that declares `capabilities.spawn.allow`: the
    /// unit binds to its unit and `mur run` is given its address. `None` for every other capsule.
    roost: Option<RoostBinding<'a>>,
}

/// The deployment's `mur-roost`, as the capsule's unit names it.
#[derive(Debug, Clone, Copy)]
struct RoostBinding<'a> {
    /// [`deploy_roost_unit_name`].
    unit: &'a str,
    /// The port it listens on, on `127.0.0.1`.
    port: u16,
}

/// The script the unit's `/bin/sh` runs: the `.env` prefix, then `exec mur run …`. `/bin/sh`
/// sources the deploy's `.env` with the same [`remote_env_prefix`] the compile used, so both share
/// one `MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES`, then `exec`s `mur`, which is the unit's only
/// process and its main PID. With a [`RoostBinding`], `MURMUR_ROOST_URL` is set on the `exec`
/// itself, after the `.env` is sourced, so no `.env` entry can point the capsule at another
/// daemon.
fn build_exec_start(command: &CapsuleCommand<'_>) -> String {
    let contained = if command.accepts_contained_launch {
        format!(" {}", capsule_runtime::child_launch::CONTAINED_LAUNCH_FLAG)
    } else {
        String::new()
    };
    let door_key = command
        .door_key_file
        .map(|path| format!(" --door-key-file {path}"))
        .unwrap_or_default();
    let port = command
        .port
        .map(|port| format!(" --port {port}"))
        .unwrap_or_default();
    let roost = command
        .roost
        .map(|roost| format!("MURMUR_ROOST_URL=http://127.0.0.1:{} ", roost.port))
        .unwrap_or_default();
    format!(
        "{}{roost}exec {REMOTE_MUR} run --manifest {manifest} --workdir {dir} --json{contained}{door_key}{port}",
        remote_env_prefix(command.remote_deploy_dir),
        manifest = command.remote_manifest,
        dir = command.remote_deploy_dir,
    )
}

/// The capsule's unit file as the first start runs it: the execution properties alone, and no
/// restart property, so the deploy's startup, settle and door checks see exactly one start.
///
/// `Delegate=yes` hands the unit's cgroup to `mur`, which adopts it as its delegated scope;
/// `LimitNOFILE=65536` is the open-file floor `mur doctor` checks. stdout and stderr are appended
/// to [`CAPSULE_STDOUT`] and [`CAPSULE_STDERR`] in the deploy directory, so a later start adds to
/// them. systemd expands `$` and `%` in a unit file, so nothing here holds either; the file names
/// paths only, never a token, a key or a `.env` value.
fn build_first_unit(deployment_id: &str, command: &CapsuleCommand<'_>) -> String {
    build_unit(deployment_id, command, None)
}

/// The capsule's unit file once the deploy passed every check: [`build_first_unit`]'s properties,
/// and what keeps the capsule running until it is destroyed.
///
/// | Setting | Effect |
/// |---|---|
/// | `After=`/`Wants=network-online.target` | Started after the network at boot |
/// | `StartLimitIntervalSec=`/`StartLimitBurst=` | At most [`START_LIMIT_BURST`] starts in [`START_LIMIT_INTERVAL_SEC`] s, then `failed` |
/// | `ConditionPathExists=!<state dir>/ended` | A capsule that ended on purpose is not started again, at boot either |
/// | `Restart=on-failure`, `RestartSec=` | A signal other than systemd's clean ones, or a non-zero exit, starts it again [`RESTART_SEC`] s later |
/// | `ExecStartPre=-/bin/rm` | Drops a `stop-requested` mark a power cut left behind, which would keep a later end from being recorded |
/// | `ExecStartPre=-/bin/sh` | Re-applies `route_localnet` and the DNAT rule for `exposed_port` before every start, so a reboot does not leave the port closed |
/// | `ExecStop=` | Marks a stop systemd asked for (`stop-requested`) while the main process runs |
/// | `ExecStopPost=` | An `exit 0` without that mark writes `ended`; removes the mark |
/// | `WantedBy=multi-user.target` | Started at boot once enabled |
///
/// A variable the unit's scripts read is written `$$NAME`, which systemd passes on as `$NAME`.
fn build_final_unit(
    deployment_id: &str,
    command: &CapsuleCommand<'_>,
    remote_state_dir: &str,
    exposed_port: u16,
) -> String {
    build_unit(
        deployment_id,
        command,
        Some((remote_state_dir, exposed_port)),
    )
}

/// [`build_first_unit`] without `durable`, [`build_final_unit`] with its state directory and port.
fn build_unit(
    deployment_id: &str,
    command: &CapsuleCommand<'_>,
    durable: Option<(&str, u16)>,
) -> String {
    let dir = command.remote_deploy_dir;
    let mut unit = format!("[Unit]\nDescription=mur deploy capsule {deployment_id}\n");
    // Started after its `mur-roost` (also at boot), and stopped whenever it stops: a restarted
    // daemon has revoked every credential the old one issued.
    if let Some(roost) = command.roost {
        unit.push_str(&format!("BindsTo={0}\nAfter={0}\n", roost.unit));
    }
    if let Some((state, _)) = durable {
        unit.push_str(&format!(
            "After=network-online.target\nWants=network-online.target\n\
             StartLimitIntervalSec={START_LIMIT_INTERVAL_SEC}\nStartLimitBurst={START_LIMIT_BURST}\n\
             ConditionPathExists=!{state}/{ENDED_MARKER}\n"
        ));
    }
    unit.push_str(&format!(
        "\n[Service]\nType=exec\nDelegate=yes\nLimitNOFILE=65536\nWorkingDirectory={dir}\n\
         Environment=HOME=/root\nStandardOutput=append:{dir}/{CAPSULE_STDOUT}\n\
         StandardError=append:{dir}/{CAPSULE_STDERR}\n"
    ));
    if let Some((state, port)) = durable {
        let rule = dnat_rule(port);
        unit.push_str(&format!(
            "Restart=on-failure\nRestartSec={RESTART_SEC}\n\
             ExecStartPre=-/bin/rm -f {state}/{STOP_REQUESTED_MARKER}\n\
             ExecStartPre=-/bin/sh -c 'sysctl -w net.ipv4.conf.all.route_localnet=1 >/dev/null \
             && {{ iptables -t nat -C PREROUTING {rule} 2>/dev/null \
             || iptables -t nat -A PREROUTING {rule}; }}'\n"
        ));
    }
    unit.push_str(&format!(
        "ExecStart=/bin/sh -c '{}'\n",
        build_exec_start(command)
    ));
    if let Some((state, _)) = durable {
        let requested = format!("{state}/{STOP_REQUESTED_MARKER}");
        unit.push_str(&format!(
            "ExecStop=/bin/sh -c '[ -n \"$$MAINPID\" ] && : > {requested}; exit 0'\n\
             ExecStopPost=/bin/sh -c 'if [ \"$$EXIT_CODE\" = exited ] \
             && [ \"$$EXIT_STATUS\" = 0 ] && [ ! -e {requested} ]; \
             then : > {state}/{ENDED_MARKER}; fi; rm -f {requested}'\n\
             \n[Install]\nWantedBy=multi-user.target\n"
        ));
    }
    unit
}

/// The unit file of the deployment's `mur-roost` ([`deploy_roost_unit_name`]): `<state dir>/mur-roost`
/// listening on `127.0.0.1:<port>`, resolving from the target's store ([`remote_store`]), and
/// admitting a registration from the deployed capsule `capsule` (`local/<manifest name>`) alone.
/// Its output is appended to [`ROOST_STDOUT`] and [`ROOST_STDERR`] in the deploy directory.
///
/// Without `durable` it carries no restart property, as [`build_first_unit`]; with it, it takes
/// [`build_final_unit`]'s boot, start-limit and restart settings, and `Wants=` the capsule's unit.
/// The port is fixed in both, since the capsule's unit names it. Nothing here holds a `$` or a `%`,
/// which systemd expands.
fn build_roost_unit(
    deployment_id: &str,
    remote_deploy_dir: &str,
    remote_state_dir: &str,
    capsule: &str,
    port: u16,
    durable: bool,
) -> String {
    let dir = remote_deploy_dir;
    let store = remote_store().root().display().to_string();
    let mut unit = format!("[Unit]\nDescription=mur deploy mur-roost {deployment_id}\n");
    if durable {
        // A crash here stops the capsule (its `BindsTo=`), a stop its own `Restart=` does not
        // undo: only `Wants=` starts it again when this unit is restarted.
        unit.push_str(&format!(
            "Wants={}\nAfter=network-online.target\nWants=network-online.target\n\
             StartLimitIntervalSec={START_LIMIT_INTERVAL_SEC}\nStartLimitBurst={START_LIMIT_BURST}\n",
            deploy_unit_name(deployment_id)
        ));
    }
    unit.push_str(&format!(
        "\n[Service]\nType=exec\nWorkingDirectory={dir}\nEnvironment=HOME=/root\n\
         StandardOutput=append:{dir}/{ROOST_STDOUT}\nStandardError=append:{dir}/{ROOST_STDERR}\n"
    ));
    if durable {
        unit.push_str(&format!("Restart=on-failure\nRestartSec={RESTART_SEC}\n"));
    }
    unit.push_str(&format!(
        "ExecStart={remote_state_dir}/{ROOST_FILE} --port {port} --registry-path {store} \
         --spawn-allow {capsule}\n"
    ));
    if durable {
        unit.push_str("\n[Install]\nWantedBy=multi-user.target\n");
    }
    unit
}

/// The command that prints `port <n>` for a port of [`ROOST_PORTS`] on which a `bash` `/dev/tcp`
/// connect to `127.0.0.1` is refused (exit 1; a connect that hangs is not taken as free), or
/// `none` when every one answers. The ports are tried in `shuf` order: a picked port stays free
/// until its `mur-roost` binds it, and two deploys picking at once from the same end of the
/// range would get the same one. Read by [`read_roost_port_pick`].
fn build_roost_port_pick() -> String {
    format!(
        "for p in $(seq {} {} | shuf); do \
         timeout 1 bash -c \"exec 3<>/dev/tcp/127.0.0.1/$p\" 2>/dev/null; \
         [ $? = 1 ] && {{ echo \"port $p\"; exit 0; }}; done; echo none",
        ROOST_PORTS.start(),
        ROOST_PORTS.end()
    )
}

/// The port the last non-empty line of [`build_roost_port_pick`]'s stdout names: `Some` only for
/// `port <n>` with `n` in [`ROOST_PORTS`].
fn read_roost_port_pick(stdout: &str) -> Option<u16> {
    let line = stdout.lines().rev().find(|line| !line.trim().is_empty())?;
    let port = line.trim().strip_prefix("port ")?.parse::<u16>().ok()?;
    ROOST_PORTS.contains(&port).then_some(port)
}

/// The command that polls `mur-roost`'s `GET /health` on `127.0.0.1:<port>` for up to
/// [`ROOST_READY_TIMEOUT`], stopping as soon as `unit` is no longer active. Prints `ready` when it
/// answered `200` with `unit` still active (a `200` from another process holding the port while
/// `unit` failed is not ready), `exited` when the unit ended first, `timeout` when the bound
/// passed with the unit running. Read by [`read_roost_readiness`].
fn build_roost_readiness(port: u16, unit: &str) -> String {
    format!(
        "end=$(( $(date +%s) + {} )); while :; do \
         timeout 2 bash -c 'exec 3<>/dev/tcp/127.0.0.1/{port} && \
         printf \"GET /health HTTP/1.0\\r\\nHost: 127.0.0.1\\r\\n\\r\\n\" >&3 && \
         head -n 1 <&3' 2>/dev/null | grep -q '^HTTP/1\\.[01] 200' && \
         systemctl is-active --quiet {unit} && {{ echo ready; exit 0; }}; \
         systemctl is-active --quiet {unit} || {{ echo exited; exit 0; }}; \
         [ $(date +%s) -ge $end ] && {{ echo timeout; exit 0; }}; \
         sleep 0.2; done",
        ROOST_READY_TIMEOUT.as_secs()
    )
}

/// What [`build_roost_readiness`] printed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoostReadiness {
    /// `GET /health` answered `200`.
    Ready,
    /// The unit ended before it answered.
    Exited,
    /// The bound passed with the unit running and no answer.
    Timeout,
}

/// [`RoostReadiness`] from [`build_roost_readiness`]'s stdout, the last `ready`, `exited` or
/// `timeout` line counting; anything else (a dropped connection, a motd) reads as
/// [`RoostReadiness::Exited`].
fn read_roost_readiness(stdout: &str) -> RoostReadiness {
    for line in stdout.lines().rev() {
        match line.trim() {
            "ready" => return RoostReadiness::Ready,
            "timeout" => return RoostReadiness::Timeout,
            "exited" => return RoostReadiness::Exited,
            _ => {}
        }
    }
    RoostReadiness::Exited
}

/// The command that writes `unit_text` as `unit`'s unit file ([`unit_file_path`]), through a
/// temporary file renamed over it, and has the system manager reload, then runs `then` on `unit`.
fn build_unit_write(unit: &str, unit_text: &str, then: &str) -> String {
    let path = unit_file_path(unit);
    let temporary = format!("{UNIT_DIR}/.{unit}.new");
    format!(
        "printf '%s' {} > {temporary} && mv -f {temporary} {path} && systemctl daemon-reload \
         && systemctl {then} {unit}",
        shell_quote(unit_text)
    )
}

/// The command that writes the first unit file of `unit` and starts it, returning once `mur` has
/// been executed in it (`Type=exec`).
///
/// It asks the system manager, never `--user` and never for a scope, so the capsule belongs to no
/// login session and outlives every SSH connection.
fn build_start_command(unit: &str, first_unit: &str) -> String {
    build_unit_write(unit, first_unit, "start")
}

/// The command that rewrites `unit`'s unit file into its final form and enables it for boot. The
/// reload does not restart the running capsule; the new settings apply from its next start.
fn build_durable_command(unit: &str, final_unit: &str) -> String {
    build_unit_write(unit, final_unit, "enable")
}

/// The command that waits, up to [`START_LINE_TIMEOUT`], for the first complete line of the
/// capsule's stdout, polling, and stops waiting as soon as `unit` is no longer active. Prints
/// `line <the line>` when there is one (also when the unit ended right after printing it),
/// `exited` when the unit ended without one, `timeout` when the bound passed with the unit still
/// running.
fn build_startup_wait(remote_deploy_dir: &str, unit: &str) -> String {
    format!(
        "f={remote_deploy_dir}/{CAPSULE_STDOUT}; end=$(( $(date +%s) + {} )); \
         first() {{ [ \"$(wc -l 2>/dev/null < \"$f\" || echo 0)\" -ge 1 ] && head -n 1 \"$f\"; }}; \
         while :; do \
         l=$(first) && {{ printf 'line %s\\n' \"$l\"; exit 0; }}; \
         systemctl is-active --quiet {unit} || {{ l=$(first) && printf 'line %s\\n' \"$l\" || echo exited; exit 0; }}; \
         [ $(date +%s) -ge $end ] && {{ echo timeout; exit 0; }}; \
         sleep 0.2; done",
        START_LINE_TIMEOUT.as_secs()
    )
}

/// What [`build_startup_wait`] printed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum StartupWait {
    /// The capsule's first stdout line.
    Line(String),
    /// The unit ended before the capsule printed a line.
    Exited,
    /// The bound passed with the unit running and no line.
    Timeout,
}

/// [`StartupWait`] from [`build_startup_wait`]'s stdout; anything else (an empty answer from a
/// dropped connection, a motd) reads as [`StartupWait::Exited`] unless a `line `/`timeout` line is
/// found, the last one counting.
fn read_startup_wait(stdout: &str) -> StartupWait {
    for line in stdout.lines().rev() {
        if let Some(first) = line.strip_prefix("line ") {
            return StartupWait::Line(first.trim().to_string());
        }
        match line.trim() {
            "timeout" => return StartupWait::Timeout,
            "exited" => return StartupWait::Exited,
            _ => {}
        }
    }
    StartupWait::Exited
}

/// The command that watches `unit` for [`SETTLE`], ending early when it goes inactive.
/// Prints `active` when it stayed active throughout, `exited` otherwise.
fn build_settle_check(unit: &str) -> String {
    format!(
        "end=$(( $(date +%s) + {} )); \
         while [ $(date +%s) -lt $end ]; do \
         systemctl is-active --quiet {unit} || {{ echo exited; exit 0; }}; sleep 0.2; done; \
         systemctl is-active --quiet {unit} && echo active || echo exited",
        SETTLE.as_secs()
    )
}

/// Whether the last non-empty line of [`build_settle_check`]'s stdout says the unit stayed active.
fn read_settle_check(stdout: &str) -> bool {
    stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .is_some_and(|line| line.trim() == "active")
}

/// The command that probes the capsule's door on the target at `127.0.0.1:<port>`, bounded by
/// [`DOOR_PROBE_TIMEOUT`]: one HTTP/1.0 request for the agent card, printing the first bytes of the
/// answer. Any status line answers, so an authenticated door's `401` passes.
fn build_door_probe(port: &str) -> String {
    format!(
        "timeout {} bash -c 'exec 3<>/dev/tcp/127.0.0.1/{port} && \
         printf \"GET /.well-known/agent-card.json HTTP/1.0\\r\\nHost: 127.0.0.1\\r\\n\\r\\n\" >&3 && \
         head -c 5 <&3' 2>/dev/null; true",
        DOOR_PROBE_TIMEOUT.as_secs()
    )
}

/// Whether [`build_door_probe`]'s stdout is the start of an HTTP status line.
pub(crate) fn read_door_probe(stdout: &str) -> bool {
    stdout.trim_start().starts_with("HTTP/")
}

/// One step of [`build_exposure_script`], in the order it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExposureStep {
    /// `sysctl -w net.ipv4.conf.all.route_localnet=1`, without which the kernel drops a packet
    /// DNATed to loopback.
    RouteLocalnet,
    /// The `iptables` DNAT rule that forwards the port to `127.0.0.1`.
    Iptables,
    /// `ufw allow <port>/tcp`.
    Ufw,
}

impl ExposureStep {
    /// The word that heads the step's line in [`build_exposure_script`]'s output.
    fn word(self) -> &'static str {
        match self {
            ExposureStep::RouteLocalnet => "route_localnet",
            ExposureStep::Iptables => "iptables",
            ExposureStep::Ufw => "ufw",
        }
    }

    /// The step's command for `port`, as a person runs it on the target as root to see its error.
    fn command(self, port: u16) -> String {
        match self {
            ExposureStep::RouteLocalnet => "sysctl -w net.ipv4.conf.all.route_localnet=1".into(),
            ExposureStep::Iptables => format!("iptables -t nat -A PREROUTING {}", dnat_rule(port)),
            ExposureStep::Ufw => format!("ufw allow {port}/tcp"),
        }
    }
}

/// The match and target of the DNAT rule that forwards TCP `port` to `127.0.0.1:<port>`.
pub(crate) fn dnat_rule(port: u16) -> String {
    format!("-p tcp --dport {port} -j DNAT --to-destination 127.0.0.1:{port}")
}

/// How one [`ExposureStep`] went.
#[derive(Debug, Clone, PartialEq, Eq)]
enum StepResult {
    Ok,
    /// The step failed; the first line of its output, or what came back in place of its line.
    Failed(String),
    /// `ufw` is not installed on the target.
    Absent,
    /// `ufw status` does not say `Status: active`: no rule was added, since an inactive `ufw`
    /// filters nothing.
    Inactive,
    /// `ufw` already allowed the port, so the rule is not this deployment's and destroy leaves it.
    Existing,
}

/// The script that makes the capsule's loopback door reachable on `port` from outside the target,
/// one step at a time: `route_localnet`, the DNAT rule, then `ufw`. Each step prints one line,
/// `<step> ok` or `<step> failed <first line of its output>`. A failed `route_localnet` or
/// `iptables` step ends the script, so no later step runs. Always exits 0; read by
/// [`read_exposure_script`].
///
/// - `route_localnet`: its value is read first, and when it is not 1 and the [`HOST_LEDGER`] holds
///   no earlier value, written to `host/route_localnet`, so the last destroy sets it back.
/// - `iptables`: the DNAT rule is added only when `iptables -C` finds no identical rule, so
///   redeploying on one port does not stack rules.
/// - `ufw`: `ufw absent` when `command -v ufw` finds nothing; `ufw inactive` when the first line of
///   `ufw status` is not `Status: active` (nothing is added); otherwise `ufw allow <port>/tcp`,
///   `ufw existing` when ufw answers that it skipped an existing rule, else `ufw ok` with the port
///   written to `<ledger>/<deployment id>/ufw-port`, which tells destroy the rule is this
///   deployment's.
fn build_exposure_script(port: u16, deployment_id: &str) -> String {
    let rule = dnat_rule(port);
    let ledger = HOST_LEDGER;
    let failed = |word: &str| {
        format!("printf \"{word} failed %s\\n\" \"$(printf \"%s\\n\" \"$out\" | head -n 1)\"")
    };
    format!(
        "v=$(sysctl -n net.ipv4.conf.all.route_localnet 2>/dev/null); \
         case \"$v\" in ''|1|*[!0-9]*) ;; *) [ -e {ledger}/host/route_localnet ] \
         || printf '%s\\n' \"$v\" > {ledger}/host/route_localnet 2>/dev/null ;; esac; \
         out=$(sysctl -w net.ipv4.conf.all.route_localnet=1 2>&1) && echo route_localnet ok \
         || {{ {}; exit 0; }}; \
         out=$(iptables -t nat -C PREROUTING {rule} 2>/dev/null \
         || iptables -t nat -A PREROUTING {rule} 2>&1) && echo iptables ok \
         || {{ {}; exit 0; }}; \
         if ! command -v ufw >/dev/null 2>&1; then echo ufw absent; \
         elif ! out=$(LC_ALL=C ufw status 2>&1); then {}; \
         elif [ \"$(printf '%s\\n' \"$out\" | head -n 1)\" != 'Status: active' ]; then \
         echo ufw inactive; \
         elif out=$(LC_ALL=C ufw allow {port}/tcp 2>&1); then \
         case \"$out\" in *'Skipping adding existing rule'*) echo ufw existing ;; \
         *) printf '%s\\n' {port} > {ledger}/{deployment_id}/ufw-port; echo ufw ok ;; esac; \
         else {}; fi; exit 0",
        failed("route_localnet"),
        failed("iptables"),
        failed("ufw"),
        failed("ufw"),
    )
}

/// Each step's [`StepResult`] from [`build_exposure_script`]'s stdout, in order, up to and
/// including the first that did not go through: the script runs nothing after a failed
/// `route_localnet` or `iptables` step. A step whose line is missing or unreadable failed, quoting
/// what came back in its place.
fn read_exposure_script(stdout: &str) -> Vec<(ExposureStep, StepResult)> {
    let mut results = Vec::new();
    for step in [
        ExposureStep::RouteLocalnet,
        ExposureStep::Iptables,
        ExposureStep::Ufw,
    ] {
        let word = step.word();
        let line = stdout.lines().map(str::trim).find(|line| {
            line.strip_prefix(word)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
        });
        let result = match line.map(|line| line[word.len()..].trim()) {
            Some("ok") => StepResult::Ok,
            Some("absent") if step == ExposureStep::Ufw => StepResult::Absent,
            Some("inactive") if step == ExposureStep::Ufw => StepResult::Inactive,
            Some("existing") if step == ExposureStep::Ufw => StepResult::Existing,
            Some(rest) if rest == "failed" || rest.starts_with("failed ") => {
                let quoted = rest["failed".len()..].trim();
                StepResult::Failed(if quoted.is_empty() {
                    "(no output)".to_string()
                } else {
                    quoted.chars().take(STDERR_LINE_CHARS).collect()
                })
            }
            Some(_) => StepResult::Failed(format!(
                "unreadable answer: {}",
                line.unwrap_or_default()
                    .chars()
                    .take(STDERR_LINE_CHARS)
                    .collect::<String>()
            )),
            None => StepResult::Failed(match stdout.trim() {
                "" => format!("no {word} line; the target printed nothing"),
                printed => format!(
                    "no {word} line; the target printed: {}",
                    printed
                        .lines()
                        .collect::<Vec<_>>()
                        .join(" | ")
                        .chars()
                        .take(STDERR_LINE_CHARS)
                        .collect::<String>()
                ),
            }),
        };
        let stop = step != ExposureStep::Ufw && matches!(result, StepResult::Failed(_));
        results.push((step, result));
        if stop {
            break;
        }
    }
    results
}

/// `E-DEPLOY-010`'s message: opening `port` on `target` failed at `step`, quoting `line`.
fn exposure_failure_message(
    step: ExposureStep,
    line: &str,
    port: u16,
    target: &Target<'_>,
) -> String {
    format!(
        "opening port {port} on {host} failed at the {word} step: {line}\n  without it the capsule \
         cannot be reached on {host}:{port}\n  see why on the target: ssh {user}@{host} \
         {sudo}{command}",
        host = target.host,
        word = step.word(),
        user = target.user,
        sudo = target.elevation.person_prefix(),
        command = step.command(port),
    )
}

/// `W-DEPLOY-004`: `ufw allow` failed on `host`, quoting `line`.
fn ufw_warning(line: &str, port: u16, host: &str) -> String {
    format!(
        "warning[{W_DEPLOY_004}]: ufw did not open port {port} on {host}: {line}; when ufw is \
         active on {host} it drops connections to the capsule until `{}` is run there as root",
        ExposureStep::Ufw.command(port)
    )
}

/// The command that prints the last [`STDERR_TAIL_LINES`] lines of the capsule's stderr.
fn build_stderr_tail(remote_deploy_dir: &str) -> String {
    build_log_tail(remote_deploy_dir, CAPSULE_STDERR)
}

/// The command that prints the last [`STDERR_TAIL_LINES`] lines of `file` in the deploy directory.
fn build_log_tail(remote_deploy_dir: &str, file: &str) -> String {
    format!("tail -n {STDERR_TAIL_LINES} {remote_deploy_dir}/{file} 2>/dev/null; true")
}

/// The quote of `stderr` a failed deploy shows: its last [`STDERR_TAIL_LINES`] lines, trailing
/// blank lines dropped, every error line first and then the others, each group in its own order.
/// An error line starts with `error[` after its leading whitespace. Lines are kept whole; only the
/// quote as a whole is bounded, by [`STDERR_QUOTE_CHARS`] characters (line breaks not counted). A
/// quote past that is cut once, at a character boundary, the cut line ending with how many
/// characters were left out, its own rest and the lines after it together.
fn stderr_quote(stderr: &str) -> Vec<String> {
    let lines: Vec<&str> = stderr.trim_end().lines().collect();
    let tail = &lines[lines.len().saturating_sub(STDERR_TAIL_LINES)..];
    let is_error = |line: &&str| line.trim_start().starts_with("error[");
    let ordered: Vec<&str> = tail
        .iter()
        .copied()
        .filter(is_error)
        .chain(tail.iter().copied().filter(|line| !is_error(line)))
        .collect();
    let mut left = STDERR_QUOTE_CHARS;
    let mut quote = Vec::with_capacity(ordered.len());
    for (index, line) in ordered.iter().enumerate() {
        let chars = line.chars().count();
        if chars <= left {
            quote.push((*line).to_string());
            left -= chars;
            continue;
        }
        let not_shown = chars - left
            + ordered[index + 1..]
                .iter()
                .map(|rest| rest.chars().count())
                .sum::<usize>();
        let kept: String = line.chars().take(left).collect();
        quote.push(format!("{kept} … ({not_shown} more characters not shown)"));
        break;
    }
    quote
}

/// The command that prints `ended` when the deployment's state directory ([`remote_state_dir`])
/// holds the [`ENDED_MARKER`] its unit writes when the capsule ended on purpose, as a regular file
/// and not a symlink, and `not-ended` otherwise. It exits 0 either way and changes nothing. It
/// needs root: the state directory is root's alone.
pub(crate) fn build_ended_check(deployment_id: &str) -> String {
    let marker = shell_quote(&format!(
        "{}/{ENDED_MARKER}",
        remote_state_dir(deployment_id)
    ));
    format!("if [ -f {marker} ] && [ ! -L {marker} ]; then echo ended; else echo not-ended; fi")
}

/// Whether the output of [`build_ended_check`] says the capsule ended on purpose: its last
/// non-empty line, trimmed, is exactly `ended`.
pub(crate) fn read_ended_check(stdout: &str) -> bool {
    stdout.lines().map(str::trim).rfind(|line| !line.is_empty()) == Some("ended")
}

/// Why the capsule is not up, as `E-DEPLOY-007` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotUp {
    /// The unit ended before the capsule printed its startup line.
    ExitedBeforeStartupLine,
    /// The unit ended within [`SETTLE`] after the startup line.
    ExitedWhileSettling,
    /// The unit is running, but nothing answered on its door's port.
    DoorDidNotAnswer,
}

/// The message of a deploy whose capsule is not up: `what` happened, then the capsule's own last
/// stderr lines, read from `remote_deploy_dir` before the cleanup removed it.
fn not_up_message(what: &str, stderr_lines: &[String], remote_deploy_dir: &str) -> String {
    tail_message(
        what,
        "capsule",
        CAPSULE_STDERR,
        stderr_lines,
        remote_deploy_dir,
    )
}

/// `what` happened, then the [`stderr_quote`] of `who`'s stderr, `file` in `remote_deploy_dir`.
fn tail_message(
    what: &str,
    who: &str,
    file: &str,
    stderr_lines: &[String],
    remote_deploy_dir: &str,
) -> String {
    let mut message = format!(
        "{what}\n  {who} stderr (last {} line{} of {remote_deploy_dir}/{file}, error lines first):",
        stderr_lines.len(),
        if stderr_lines.len() == 1 { "" } else { "s" }
    );
    if stderr_lines.is_empty() {
        message.push_str("\n    (empty)");
    }
    for line in stderr_lines {
        message.push_str("\n    ");
        message.push_str(line);
    }
    message
}

/// Why the capsule did not answer at its URL, as `E-DEPLOY-015` names it.
enum Unreached<'a> {
    /// Deploy's own probe from this machine, with what the last probe found.
    Probe(DoorFinding),
    /// The `--reach-check` command as given, how it ended and its last stderr lines.
    Command {
        command: &'a str,
        ended: CheckEnd,
        stderr: Vec<String>,
    },
}

/// How a `--reach-check` command that did not pass ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CheckEnd {
    Exit(i32),
    Signal(i32),
    /// Killed with its process group after [`REACH_CHECK_TIMEOUT`].
    TimedOut,
    /// `sh` could not be started, or waiting on it failed.
    NotRun(String),
}

/// Probes `url` from this machine until its door answers with an HTTP status line, for up to
/// [`REACH_BOUND`] from the first probe; each probe is bounded by [`LIVENESS_PROBE_BOUND`] and
/// cut to the time left. Returns what the last probe found when none answered. Stops early on a
/// caught signal, which the caller turns into `E-DEPLOY-014`.
///
/// No probe starts with less than [`REACH_RETRY_PAUSE`] left: one cut that short times out and
/// reads as [`DoorFinding::TimedOut`] against a host that refuses the connection.
fn probe_reach(url: &str) -> Result<(), DoorFinding> {
    let end = Instant::now() + REACH_BOUND;
    loop {
        let probe_start = Instant::now();
        let seen = find_door(url, (probe_start + LIVENESS_PROBE_BOUND).min(end));
        if seen == DoorFinding::Answered {
            return Ok(());
        }
        let next = (probe_start + REACH_RETRY_PAUSE).min(end);
        if let Some(pause) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(pause);
        }
        if end.saturating_duration_since(Instant::now()) < REACH_RETRY_PAUSE
            || caught_signal().is_some()
        {
            return Err(seen);
        }
    }
}

/// Runs the `--reach-check` `command` once with `sh -c` on this machine, in a process group of
/// its own, with `MUR_DEPLOY_URL` (`url`), `MUR_DEPLOY_HOST` (`url_host`, the host `url` names) and
/// `MUR_DEPLOY_PORT` set and stdin empty.
/// Its stdout is read and dropped, so it never reaches deploy's stdout; the tail of its stderr is
/// returned with how it ended when it did not exit 0. After [`REACH_CHECK_TIMEOUT`], or on a
/// caught signal, the whole group is killed with `SIGKILL` and reaped.
fn run_reach_check(
    command: &str,
    url: &str,
    url_host: &str,
    port: u16,
) -> Result<(), (CheckEnd, Vec<String>)> {
    use std::io::Read;
    use std::os::unix::process::{CommandExt, ExitStatusExt};

    let mut child = Command::new("sh")
        .arg("-c")
        .arg(command)
        .env("MUR_DEPLOY_URL", url)
        .env("MUR_DEPLOY_HOST", url_host)
        .env("MUR_DEPLOY_PORT", port.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|error| (CheckEnd::NotRun(error.to_string()), Vec::new()))?;

    // Both pipes are drained on threads so a chatty command cannot block on a full pipe. A
    // background process the command leaves behind may hold them open past its exit, so the
    // stderr reader is waited on only briefly and its buffer read as it stands.
    if let Some(mut stdout) = child.stdout.take() {
        std::thread::spawn(move || std::io::copy(&mut stdout, &mut std::io::sink()));
    }
    let stderr_buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let (stderr_done, stderr_closed) = std::sync::mpsc::channel::<()>();
    if let Some(mut stderr) = child.stderr.take() {
        let buf = Arc::clone(&stderr_buf);
        std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            while let Ok(n @ 1..) = stderr.read(&mut chunk) {
                let mut kept = buf.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                kept.extend_from_slice(&chunk[..n]);
                let over = kept.len().saturating_sub(REACH_CHECK_STDERR_BYTES);
                kept.drain(..over);
            }
            let _ = stderr_done.send(());
        });
    }

    // Signalled before it is reaped, so the child's pid, which is the group's id, cannot have
    // been reused.
    let kill_group = |child: &mut std::process::Child| {
        signal_group(i64::from(child.id()), libc::SIGKILL);
        child.wait()
    };
    let deadline = Instant::now() + REACH_CHECK_TIMEOUT;
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break None,
            Ok(Some(status)) => {
                break Some(match (status.code(), status.signal()) {
                    (Some(code), _) => CheckEnd::Exit(code),
                    (None, Some(signal)) => CheckEnd::Signal(signal),
                    (None, None) => CheckEnd::NotRun(status.to_string()),
                })
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = kill_group(&mut child);
                break Some(CheckEnd::TimedOut);
            }
            Ok(None) if caught_signal().is_some() => {
                let _ = kill_group(&mut child);
                break Some(CheckEnd::Signal(libc::SIGKILL));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(error) => {
                let _ = kill_group(&mut child);
                break Some(CheckEnd::NotRun(error.to_string()));
            }
        }
    };
    let Some(ended) = ended else {
        return Ok(());
    };
    let _ = stderr_closed.recv_timeout(Duration::from_secs(1));
    let stderr = {
        let kept = stderr_buf
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        stderr_quote(&String::from_utf8_lossy(&kept))
    };
    Err((ended, stderr))
}

/// `E-DEPLOY-015`'s message: the capsule runs on `host` and answered on `127.0.0.1:<port>` there,
/// but not at `url`, whose host is `url_host`; how that was checked and what was seen, any
/// `warnings` the port step gave, then the fix that fits what was seen.
fn unreachable_message(
    host: &str,
    url_host: &str,
    port: u16,
    url: &str,
    unreached: &Unreached<'_>,
    warnings: &[String],
) -> String {
    let mut message = format!(
        "the capsule is running on {host} (its door answered on 127.0.0.1:{port} there) but did \
         not answer at {url}"
    );
    if url_host != host {
        message.push_str(&format!(
            "\n  --host {host} is an SSH config alias; the URL names its HostName {url_host}"
        ));
    }
    let fix = match unreached {
        Unreached::Probe(seen) => {
            let (cause, fix) = probe_cause_and_fix(*seen, url_host, port);
            message.push_str(&format!(
                "\n  checked from this machine within {} s: {cause}",
                REACH_BOUND.as_secs()
            ));
            fix
        }
        Unreached::Command {
            command,
            ended,
            stderr,
        } => {
            let ended = match ended {
                CheckEnd::Exit(code) => format!("exit {code}"),
                CheckEnd::Signal(signal) => format!("killed by signal {signal}"),
                CheckEnd::TimedOut => {
                    format!("killed after {} s", REACH_CHECK_TIMEOUT.as_secs())
                }
                CheckEnd::NotRun(error) => format!("could not be run: {error}"),
            };
            message.push_str(&format!(
                "\n  checked by --reach-check {command}\n  it ended: {ended}"
            ));
            if !stderr.is_empty() {
                message.push_str(&format!(
                    "\n  its stderr (last {} line{}, error lines first):",
                    stderr.len(),
                    if stderr.len() == 1 { "" } else { "s" }
                ));
                for line in stderr {
                    message.push_str("\n    ");
                    message.push_str(line);
                }
            }
            format!(
                "open TCP {port} to the network the capsule serves in the cloud firewall or \
                 security group, and in any firewall on {host} or between, or deploy with \
                 --port <n> to a port that is open"
            )
        }
    };
    for warning in warnings {
        message.push_str("\n  ");
        message.push_str(warning);
    }
    message.push_str(&format!("\n  fix: {fix}"));
    if matches!(unreached, Unreached::Probe(_)) {
        message.push_str(
            "\n  a capsule meant for a network this machine is not on is checked with \
             --reach-check '<command>'",
        );
    }
    message
}

/// What `E-DEPLOY-015` says the probe from this machine found, and the fix for it. Only the
/// [`DoorFinding::Unresolved`] cause says "does not resolve", and only the
/// [`DoorFinding::Refused`] cause says "refused".
fn probe_cause_and_fix(seen: DoorFinding, url_host: &str, port: u16) -> (String, String) {
    match seen {
        DoorFinding::Unresolved => (
            format!("{url_host} does not resolve on this machine"),
            "deploy with --host set to an address or a DNS name that resolves here (for an SSH \
             config alias, give it a HostName that does)"
                .to_string(),
        ),
        DoorFinding::Refused => (
            "the connection was refused: a firewall on the host or between rejects it, or the \
             host's port forwarding is not in place"
                .to_string(),
            format!(
                "allow TCP {port} in any firewall on the host or between, or deploy with \
                 --port <n> to a port that is open"
            ),
        ),
        DoorFinding::TimedOut => (
            "timed out with no connection: the port is most likely dropped by a cloud firewall \
             or security group"
                .to_string(),
            format!(
                "open TCP {port} to this machine in the cloud firewall or security group, or \
                 deploy with --port <n> to a port that is open"
            ),
        ),
        DoorFinding::NoRoute => (
            "this machine has no route to the address: a private address, or a network this \
             machine is not on"
                .to_string(),
            "check reachability with --reach-check from a machine on that network, or deploy \
             with --host set to an address this machine reaches"
                .to_string(),
        ),
        DoorFinding::NoHttpAnswer | DoorFinding::Answered => (
            "something accepted the connection but sent no HTTP answer: another service on the \
             port, or a proxy between"
                .to_string(),
            format!(
                "check what answers on {}, or deploy with --port <n> to a free port",
                door_url(url_host, port).trim_start_matches("http://")
            ),
        ),
    }
}

/// What a failed deploy takes off the host, the way `mur destroy` does: the capsule's unit and its
/// unit file, which a boot would otherwise start, the port forwarding and `ufw` rule once the
/// deploy opened its port, `/root/mur-<id>/` with its `.env`, the state directory with its door
/// key, the deployment's [`HOST_LEDGER`] entry, its sessions' records (copied to this machine
/// first once the capsule had started) and, when no other deployment is on the host, what the
/// ledger says deploy created there. Armed just before the uploads are placed and disarmed once
/// the deployment is recorded. [`Self::clean_up`] runs [`tear_down_on`] once and says what it
/// removed or left; a drop while still armed (a panic) runs it silently.
struct HostCleanup<'a> {
    target: &'a Target<'a>,
    deployment_id: String,
    /// `mur-<deployment id>.service`.
    unit: String,
    /// `/root/mur-<id>`.
    dir: String,
    /// `/root/mur-<id>-state` ([`remote_state_dir`]).
    state_dir: String,
    /// Set once the exposure script may have added the port's forwarding rule; until then the
    /// teardown sends no `iptables` or `ufw` command.
    port: Option<u16>,
    /// Whether the start command was sent, so the unit file can be there, the unit running, and
    /// its sessions can have written records.
    started: bool,
    /// Whether [`Self::stop_unit`] saw the unit, and the deployment's `mur-roost` unit when there
    /// is one, not running.
    stopped: bool,
    /// `mur-<deployment id>-roost.service`, for a capsule that declares `capabilities.spawn.allow`.
    roost_unit: Option<String>,
    /// Whether the start command of [`Self::roost_unit`] was sent.
    roost_started: bool,
    armed: bool,
}

impl HostCleanup<'_> {
    /// Stops the unit ahead of the teardown, so the capsule's stderr is complete before it is
    /// read, and notes whether the unit is not running afterwards.
    fn stop_unit(&mut self) {
        let unit = &self.unit;
        // The capsule first, then the daemon it is bound to.
        let command = match &self.roost_unit {
            None => {
                format!("systemctl stop {unit} 2>/dev/null; ! systemctl is-active --quiet {unit}")
            }
            Some(roost) => format!(
                "systemctl stop {unit} 2>/dev/null; systemctl stop {roost} 2>/dev/null; \
                 ! systemctl is-active --quiet {unit} && ! systemctl is-active --quiet {roost}"
            ),
        };
        self.stopped = self
            .target
            .exec_output(&command)
            .is_ok_and(|output| output.status.success());
    }

    /// Runs the teardown once, if armed. An `ssh` that fails (exit 255) fails every step with the
    /// host unreachable.
    fn tear_down(&mut self) -> Option<Teardown> {
        if !std::mem::take(&mut self.armed) {
            return None;
        }
        let login = self.target.login();
        let plan = TeardownPlan {
            copy_records: self.started,
            shared: true,
        };
        Some(
            tear_down_on(&login, &self.deployment_id, self.port, plan)
                .unwrap_or_else(|error| Teardown::all_failed(&one_line(&error.message))),
        )
    }

    /// Runs the teardown, if armed, and returns its lines for the deploy's error: what it removed,
    /// then one line per thing left on the host with the command that removes it.
    fn clean_up(&mut self) -> Vec<String> {
        match self.tear_down() {
            Some(teardown) => self.lines(&teardown),
            None => Vec::new(),
        }
    }

    /// The lines [`Self::clean_up`] reports for `teardown`.
    fn lines(&self, teardown: &Teardown) -> Vec<String> {
        let Target {
            host,
            user,
            elevation,
            ..
        } = *self.target;
        let sudo = elevation.person_prefix();
        let (unit, dir, state_dir) = (&self.unit, &self.dir, &self.state_dir);
        let never_ran = teardown.never_ran();
        let because = |reason: &str| {
            if never_ran.is_some() {
                String::new()
            } else {
                format!(": {reason}")
            }
        };
        let mut done = Vec::new();
        let mut left = Vec::new();
        if let Some(reason) = never_ran {
            left.push(format!("could not clean up on {host}: {reason}"));
        }
        if self.started {
            match &teardown.service {
                Outcome::Failed(reason) if !self.stopped => left.push(format!(
                    "left the unit {unit} on {host}, which may still run{}\n    stop it with: \
                     ssh {user}@{host} {sudo}systemctl stop {unit}",
                    because(reason)
                )),
                _ => done.push(format!("the unit {unit} is stopped")),
            }
            if let Outcome::Failed(reason) = &teardown.service {
                let unit_file = unit_file_path(unit);
                left.push(format!(
                    "left the unit file {unit_file} on {host}, which a reboot may start{}\n    \
                     remove it with: ssh {user}@{host} {sudo}systemctl disable {unit}, then \
                     ssh {user}@{host} {sudo}rm {unit_file}",
                    because(reason)
                ));
            }
        }
        if let (true, Some(roost)) = (self.roost_started, &self.roost_unit) {
            match &teardown.roost {
                Outcome::Failed(reason) => {
                    let unit_file = unit_file_path(roost);
                    left.push(format!(
                        "left the unit {roost} on {host} (the deployment's mur-roost), which may \
                         still run and which a reboot may start{}\n    remove it with: ssh \
                         {user}@{host} {sudo}systemctl stop {roost}, then ssh {user}@{host} \
                         {sudo}systemctl disable {roost}, then ssh {user}@{host} {sudo}rm \
                         {unit_file}",
                        because(reason)
                    ));
                }
                _ => done.push(format!(
                    "the unit {roost} (the deployment's mur-roost) is stopped"
                )),
            }
        }
        if let Some(port) = self.port {
            match &teardown.forward {
                Outcome::Changed(_) => {
                    done.push(format!("removed the port forwarding for port {port}"))
                }
                Outcome::Failed(reason) => left.push(format!(
                    "left the port forwarding for port {port} on {host}{}\n    remove it with: \
                     ssh {user}@{host} {sudo}iptables -t nat -D PREROUTING {}",
                    because(reason),
                    dnat_rule(port)
                )),
                _ => {}
            }
            match &teardown.ufw {
                Outcome::Changed(_) => {
                    done.push(format!("removed the ufw rule allowing {port}/tcp"))
                }
                Outcome::Failed(reason) => left.push(format!(
                    "left the ufw rule allowing {port}/tcp on {host}{}\n    remove it with: \
                     ssh {user}@{host} {sudo}ufw delete allow {port}/tcp",
                    because(reason)
                )),
                _ => {}
            }
        }
        match &teardown.files {
            Outcome::Changed(_) => done.push(format!(
                "removed {dir} and {state_dir} from {host} (the deploy's files, its .env and its \
                 door key)"
            )),
            Outcome::Failed(reason) => left.push(format!(
                "left {dir} and {state_dir} on {host}, which hold this deploy's .env and door \
                 key{}\n    remove them with: ssh {user}@{host} {sudo}rm -rf {dir} {state_dir}",
                because(reason)
            )),
            _ => {}
        }
        let subject = Subject {
            id: &self.deployment_id,
            host,
            port: self.port,
            discard_records: false,
        };
        for (step, outcome) in teardown.steps() {
            let group = || remote_records_group(&self.deployment_id);
            match (step, outcome) {
                (TeardownStep::Copy | TeardownStep::Sessions | TeardownStep::Records, _)
                | (TeardownStep::Shared, _)
                    if !matches!(outcome, Outcome::Failed(_)) =>
                {
                    done.extend(step_lines(&subject, step, outcome));
                }
                (_, Outcome::Failed(_)) if never_ran.is_some() => {}
                (TeardownStep::Records, Outcome::Failed(reason)) => {
                    let reason = match &teardown.copy {
                        Outcome::Failed(copy) => format!("they could not be copied here: {copy}"),
                        _ => reason.clone(),
                    };
                    left.push(format!(
                        "left {} on {host} (the capsule's session records): {reason}\n    \
                         remove them with: ssh {user}@{host} {sudo}rm -rf {}",
                        group(),
                        group()
                    ));
                }
                (TeardownStep::Sessions, Outcome::Failed(reason)) => left.push(format!(
                    "left running-session records of the capsule in /root/.murmur/running on \
                     {host}: {reason}"
                )),
                (TeardownStep::Shared, Outcome::Failed(reason)) => left.push(format!(
                    "left {REMOTE_MUR}, /root/.murmur and {HOST_LEDGER} on {host}: {reason}"
                )),
                _ => {}
            }
        }
        done.extend(left);
        done
    }
}

impl Drop for HostCleanup<'_> {
    fn drop(&mut self) {
        let _ = self.tear_down();
    }
}

// ─── --replace: the deployments the new one takes over ───────────────────────

/// How long a deployment started again after a failed `--replace` has to answer on its door,
/// polled once a second after its settle check.
const RESTORE_DOOR_TIMEOUT: Duration = Duration::from_secs(60);

/// The last line of [`build_park_command`]'s answer: every unit was parked.
const PARKED_END: &str = "parked";

/// One deployment the host reported that a `--replace` deploy takes over: stopped ("parked")
/// just before the uploads are placed, torn down once the new deployment is recorded, and started
/// again when the deploy fails in between.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Parked {
    deployment_id: String,
    /// Its port, as [`deployments_to_replace`] took it: this machine's record, else the host's
    /// root-written ledger. The new deployment's cleanup never touches this port's rules.
    port: Option<u16>,
    /// Where it answered: this machine's record's URL, else the `--host` and port of its marker.
    url: Option<String>,
    /// The host probe saw its capsule unit running.
    running: bool,
    /// The park stopped `mur-<id>.service`, so a failed deploy starts it again.
    capsule_stopped: bool,
    /// The park stopped `mur-<id>-roost.service`.
    roost_stopped: bool,
}

/// Where a `--replace` deploy is with the deployments it takes over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplaceStage {
    /// Nothing of them was touched yet: they run as before.
    Untouched,
    /// Parked: a failed deploy puts them back ([`Replacement::restore`]).
    Parked,
    /// Put back, or replaced for good: nothing more to do or say.
    Settled,
}

/// The deployments a `--replace` deploy takes over, from the host probe ([`HostDeployment`]) and
/// this machine's records alone, never from anything a capsule can write. Declared before the
/// new deployment's [`HostCleanup`], so on a panic that cleanup drops first and this guard then
/// puts the parked deployments back, silently.
struct Replacement<'a> {
    target: &'a Target<'a>,
    /// The new deployment's id, which names the kept binary copy ([`kept_binary_path`]).
    deployment_id: &'a str,
    /// Every deployment to replace ([`deployments_to_replace`]), the host's and this machine's
    /// records alike: what [`replace_deployments`] tears down once the new one is recorded.
    replaced: Vec<Replaced>,
    /// Those of them the host reported, in the same order: what is parked.
    parked: Vec<Parked>,
    /// The copy of [`REMOTE_MUR`] the park kept, when the new deploy replaces the binary.
    kept_binary: Option<String>,
    /// The folder ([`kept_store_path`]) where the park kept the store files the place command
    /// overwrites with other bytes, when there were any.
    kept_store: Option<String>,
    /// The place command was sent, so [`REMOTE_MUR`] and the store files may be the new deploy's.
    placed: bool,
    stage: ReplaceStage,
}

/// `<ledger>/mur.kept.<short id>`: where the park of the deploy `deployment_id` keeps the
/// [`REMOTE_MUR`] the parked deployments run, while that deploy replaces it. In the root-only
/// [`HOST_LEDGER`], under a name no listing of deployments matches (`dep_*`).
fn kept_binary_path(deployment_id: &str) -> String {
    format!("{HOST_LEDGER}/mur.kept.{}", deploy_short_id(deployment_id))
}

/// `<ledger>/store.kept.<short id>`: where the park of the deploy `deployment_id` keeps the files
/// of the target's store that the place command overwrites with other bytes (an artifact rebuilt
/// under the same version), laid out as the store is. In the root-only [`HOST_LEDGER`], under a
/// name no listing of deployments matches (`dep_*`).
fn kept_store_path(deployment_id: &str) -> String {
    format!(
        "{HOST_LEDGER}/store.kept.{}",
        deploy_short_id(deployment_id)
    )
}

/// The command, run as root, that parks a deployment whose units are `units`, in order (each
/// capsule before its `mur-roost`). Prints one line per step and exits 0:
///
/// 1. With `kept` (the new deploy replaces the binary): when [`REMOTE_MUR`] exists (a symlink
///    too), the [`HOST_LEDGER`] is created `0700` if missing and `cp -Pp` copies it, a symlink as
///    a symlink, to `kept` → `kept=ok`; `kept=absent` when there is none; `kept=failed <text>`,
///    the partial copy removed, ends the script before any unit is stopped.
/// 2. When the staging directory `staging` holds `artifacts/`: every regular file under it whose
///    counterpart in the target's store is a file with other bytes (`cmp`) has that store file
///    copied (`cp -p`) to the same relative path under `kept_store` → `store=kept`; `store=same`
///    when no file differs; `store=failed <text>`, `kept_store` removed, ends the script before
///    any unit is stopped. A file the store does not hold yet is not kept.
/// 3. Per unit: its `ActiveState` read with `systemctl show`; when `active`, `activating`,
///    `reloading` or `deactivating`, `systemctl stop`, then `systemctl is-active` must say it is
///    not → `unit <unit> stopped`; any other state → `unit <unit> idle`. A `show` or a stop that
///    fails prints `unit <unit> failed <text>` and ends the script.
/// 4. [`PARKED_END`].
///
/// Unit files, enablement, files, rules, the ledger entry and records are not touched. Read by
/// [`read_park_command`].
fn build_park_command(
    units: &[String],
    kept: Option<&str>,
    staging: &str,
    kept_store: &str,
) -> String {
    let mut script = format!(
        "{ONE}park() {{ u=$1; \
         if ! st=$(systemctl show -p ActiveState --value \"$u\" 2>&1); then \
         echo \"unit $u failed $(one \"${{st:-systemctl show exited non-zero}}\")\"; exit 0; fi; \
         case \"$st\" in active|activating|reloading|deactivating) \
         if out=$(systemctl stop \"$u\" 2>&1) && ! systemctl is-active --quiet \"$u\"; then \
         echo \"unit $u stopped\"; \
         else echo \"unit $u failed $(one \"${{out:-it is still active}}\")\"; exit 0; fi ;; \
         *) echo \"unit $u idle\" ;; esac; }}; "
    );
    if let Some(kept) = kept {
        script.push_str(&format!(
            "if [ -e {REMOTE_MUR} ] || [ -L {REMOTE_MUR} ]; then \
             if out=$(mkdir -p -m 0700 {HOST_LEDGER} 2>&1 && cp -Pp {REMOTE_MUR} {kept} 2>&1); \
             then echo kept=ok; \
             else rm -f {kept}; echo \"kept=failed $(one \"$out\")\"; exit 0; fi; \
             else echo kept=absent; fi; "
        ));
    }
    let store = remote_store().root().display().to_string();
    script.push_str(&format!(
        "if [ -d {staging}/artifacts ]; then ks={kept_store}; \
         if out=$(mkdir -p -m 0700 {HOST_LEDGER} 2>&1 && cd {staging}/artifacts 2>&1 \
         && find . -type f | while IFS= read -r f; do t={store}/\"$f\"; \
         if [ -f \"$t\" ] && ! cmp -s \"$f\" \"$t\"; then \
         mkdir -p -m 0700 \"$ks/${{f%/*}}\" && cp -p \"$t\" \"$ks/$f\" || exit 1; fi; \
         done 2>&1); then \
         if [ -d \"$ks\" ]; then echo store=kept; else echo store=same; fi; \
         else rm -rf \"$ks\"; echo \"store=failed $(one \"${{out:-the copy failed}}\")\"; \
         exit 0; fi; fi; "
    ));
    for unit in units {
        script.push_str(&format!("park {}; ", shell_quote(unit)));
    }
    script.push_str(&format!("echo {PARKED_END}"));
    script
}

/// What [`build_park_command`] printed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct ParkAnswer {
    /// `kept=ok`: the binary was copied.
    kept: bool,
    /// `store=kept`: store files were copied.
    store_kept: bool,
    /// The units it stopped, in order.
    stopped: Vec<String>,
    /// The first step that failed: [`REMOTE_MUR`] or the unit, and the reason.
    failed: Option<(String, String)>,
    /// It printed [`PARKED_END`].
    complete: bool,
}

/// [`ParkAnswer`] from [`build_park_command`]'s stdout. Lines of no known kind are skipped.
fn read_park_command(stdout: &str) -> ParkAnswer {
    let mut answer = ParkAnswer::default();
    for line in stdout.lines().map(str::trim) {
        if line == PARKED_END {
            answer.complete = true;
        } else if line == "kept=ok" {
            answer.kept = true;
        } else if line == "store=kept" {
            answer.store_kept = true;
        } else if let Some(reason) = line.strip_prefix("kept=failed") {
            answer
                .failed
                .get_or_insert((REMOTE_MUR.to_string(), clip(reason.trim())));
        } else if let Some(reason) = line.strip_prefix("store=failed") {
            answer.failed.get_or_insert((
                remote_store().root().display().to_string(),
                clip(reason.trim()),
            ));
        } else if let Some(rest) = line.strip_prefix("unit ") {
            let (unit, status) = rest.split_once(' ').unwrap_or((rest, ""));
            if status == "stopped" {
                answer.stopped.push(unit.to_string());
            } else if let Some(reason) = status.strip_prefix("failed") {
                answer
                    .failed
                    .get_or_insert((unit.to_string(), clip(reason.trim())));
            }
        }
    }
    answer
}

/// What [`Replacement::start_again`] starts of `parked`, as (`mur-roost` unit, capsule unit): the
/// `mur-roost` unit when the park stopped it; the capsule unit when the park stopped it, or when
/// the host probe saw it running (a park that failed before stopping it left it running: starting
/// an active unit changes nothing, and the probes that follow say whether it still answers).
/// Neither only for a deployment that was not running before the deploy.
fn units_to_start(parked: &Parked) -> (bool, bool) {
    (
        parked.roost_stopped,
        parked.capsule_stopped || parked.running,
    )
}

/// The command, run as root, that puts the kept binary `kept` back as [`REMOTE_MUR`]: copied
/// beside it as `/usr/local/bin/.mur-<short id>.restore` (`cp -Pp`, a symlink as a symlink), then
/// renamed over it (atomic, and safe while a capsule runs the other binary), then `kept` removed.
fn build_restore_binary_command(kept: &str, deployment_id: &str) -> String {
    let restore = format!(
        "/usr/local/bin/.mur-{}.restore",
        deploy_short_id(deployment_id)
    );
    format!("cp -Pp {kept} {restore} && mv -fT {restore} {REMOTE_MUR} && rm -f {kept}")
}

/// The command, run as root, that puts each file kept under `kept_store` ([`build_park_command`])
/// back over its counterpart in the target's store (`cp -p`, files only, so the store's folders
/// keep their modes), then removes `kept_store`. Does nothing when `kept_store` is absent; a copy
/// that fails stops it with `kept_store` left in place.
fn build_restore_store_command(kept_store: &str) -> String {
    let store = remote_store().root().display().to_string();
    format!(
        "[ ! -d {kept_store} ] || {{ ( cd {kept_store} && find . -type f | while IFS= read -r f; \
         do cp -p \"$f\" {store}/\"$f\" || exit 1; done ) && rm -rf {kept_store}; }}"
    )
}

impl<'a> Replacement<'a> {
    /// The deployments `replaced`; those `on_target` reported are the ones parked.
    fn new(
        target: &'a Target<'a>,
        deployment_id: &'a str,
        replaced: Vec<Replaced>,
        on_target: &[HostDeployment],
    ) -> Self {
        let parked = replaced
            .iter()
            .filter_map(|deployment| {
                let found = on_target
                    .iter()
                    .find(|found| found.deployment_id == deployment.deployment_id)?;
                // Without a record, the marker's URL: its `host` may be an SSH config alias of
                // the machine that deployed it, which resolves nowhere else.
                let url = match &deployment.record {
                    Some(record) => Some(record.url.clone()),
                    None => found.url.clone(),
                };
                Some(Parked {
                    deployment_id: deployment.deployment_id.clone(),
                    port: deployment.port,
                    url,
                    running: found.running,
                    capsule_stopped: false,
                    roost_stopped: false,
                })
            })
            .collect();
        Replacement {
            target,
            deployment_id,
            replaced,
            parked,
            kept_binary: None,
            kept_store: None,
            placed: false,
            stage: ReplaceStage::Untouched,
        }
    }

    /// Whether `port` is a parked deployment's: its forwarding and `ufw` rules are that
    /// deployment's, and the new deployment's cleanup leaves them.
    fn holds_port(&self, port: u16) -> bool {
        self.parked.iter().any(|parked| parked.port == Some(port))
    }

    /// Parks every deployment the host reported ([`build_park_command`]), keeping [`REMOTE_MUR`]
    /// aside first when `keep_binary` (the new deploy replaces it), and the store files the uploads
    /// in the staging directory `staging` would overwrite. Whatever the answer, notes which units
    /// it stopped and what was kept, and from here a failure puts them back ([`Self::restore`]). A
    /// step that failed, or an answer cut short (when every capsule unit the host had running
    /// counts as stopped), is `E-DEPLOY-013`.
    fn park(&mut self, keep_binary: bool, staging: &str) -> Result<(), CliError> {
        self.stage = ReplaceStage::Parked;
        if self.parked.is_empty() {
            return Ok(());
        }
        let target = self.target;
        let units: Vec<String> = self
            .parked
            .iter()
            .flat_map(|parked| {
                [
                    deploy_unit_name(&parked.deployment_id),
                    deploy_roost_unit_name(&parked.deployment_id),
                ]
            })
            .collect();
        let kept = keep_binary.then(|| kept_binary_path(self.deployment_id));
        let kept_store = kept_store_path(self.deployment_id);
        let (answer, unreadable) = match target.exec_output_to_completion(&build_park_command(
            &units,
            kept.as_deref(),
            staging,
            &kept_store,
        )) {
            Ok(output) => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let answer = read_park_command(&stdout);
                let reason = if output.status.code() == Some(255) {
                    format!(
                        "ssh to {}@{} failed: {}",
                        target.user,
                        target.host,
                        super::destroy::last_ssh_error(&String::from_utf8_lossy(&output.stderr))
                    )
                } else {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let printed: Vec<&str> = stdout
                        .lines()
                        .chain(without_ssh_noise(&stderr))
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                        .collect();
                    clip(&format!(
                        "the host's answer was cut short; it printed: {}",
                        if printed.is_empty() {
                            "nothing".to_string()
                        } else {
                            printed.join(" | ")
                        }
                    ))
                };
                (answer, reason)
            }
            Err(error) => (ParkAnswer::default(), one_line(&error.message)),
        };
        let cut_short = !answer.complete && answer.failed.is_none();
        for parked in &mut self.parked {
            let id = &parked.deployment_id;
            parked.capsule_stopped =
                answer.stopped.contains(&deploy_unit_name(id)) || (cut_short && parked.running);
            parked.roost_stopped = answer.stopped.contains(&deploy_roost_unit_name(id));
        }
        if answer.kept || cut_short {
            self.kept_binary = kept;
        }
        if answer.store_kept || cut_short {
            self.kept_store = Some(kept_store);
        }
        if answer.complete && answer.failed.is_none() {
            return Ok(());
        }
        let ids: Vec<&str> = self
            .parked
            .iter()
            .map(|parked| parked.deployment_id.as_str())
            .collect();
        let reason = match answer.failed {
            Some((what, reason)) => format!("{what}: {reason}"),
            None => unreadable,
        };
        Err(CliError::new(
            E_DEPLOY_013,
            format!(
                "could not stop {} on {} to replace it, so nothing of this deploy was placed \
                 there: {reason}",
                ids.join(" and "),
                target.host
            ),
        ))
    }

    /// Notes that the place command, which may replace [`REMOTE_MUR`] and store files, is about
    /// to be sent.
    fn placing(&mut self) {
        self.placed = true;
    }

    /// For a failed deploy, once its own cleanup ran: one line per deployment it was to replace.
    /// Not yet parked, each is named as untouched. Parked, the kept binary and store files are put
    /// back (or, when nothing was placed, their copies removed), then each deployment's
    /// `mur-roost` and capsule unit that the park stopped are started again, as is the capsule unit
    /// of one that ran and was not stopped, and, unless `quiet`, the capsule's settle check and
    /// door probe on its port must pass. Runs once.
    fn restore(&mut self, quiet: bool) -> Vec<String> {
        let Target {
            host,
            user,
            elevation,
            ..
        } = *self.target;
        match self.stage {
            ReplaceStage::Settled => return Vec::new(),
            ReplaceStage::Untouched => {
                return self
                    .parked
                    .iter()
                    .map(|parked| {
                        let id = &parked.deployment_id;
                        if parked.running {
                            format!("{id} on {host} was not touched and is still running")
                        } else {
                            format!("{id} on {host} was not touched")
                        }
                    })
                    .collect()
            }
            ReplaceStage::Parked => self.stage = ReplaceStage::Settled,
        }
        let sudo = elevation.person_prefix();
        let mut lines = Vec::new();
        if let Some(kept) = self.kept_binary.take() {
            let command = if self.placed {
                build_restore_binary_command(&kept, self.deployment_id)
            } else {
                format!("rm -f {kept}")
            };
            if let Err(error) = self.target.exec_to_completion(&command) {
                let reason = one_line(&error.message);
                lines.push(if self.placed {
                    format!(
                        "could not put back the {REMOTE_MUR} the replaced deployment ran, kept \
                         at {kept} on {host}: {reason}\n    put it back with: ssh {user}@{host} \
                         {sudo}mv -f {kept} {REMOTE_MUR}"
                    )
                } else {
                    format!(
                        "left a copy of {REMOTE_MUR} at {kept} on {host}: {reason}\n    remove it \
                         with: ssh {user}@{host} {sudo}rm -f {kept}"
                    )
                });
            }
        }
        if let Some(kept) = self.kept_store.take() {
            let command = if self.placed {
                build_restore_store_command(&kept)
            } else {
                format!("rm -rf {kept}")
            };
            if let Err(error) = self.target.exec_to_completion(&command) {
                let reason = one_line(&error.message);
                let store = remote_store().root().display().to_string();
                lines.push(if self.placed {
                    format!(
                        "could not put back the files of {store} the replaced deployment ran, \
                         kept at {kept} on {host}: {reason}\n    put them back with: ssh \
                         {user}@{host} {sudo}cp -R {kept}/. {store}/"
                    )
                } else {
                    format!(
                        "left a copy of files of {store} at {kept} on {host}: {reason}\n    \
                         remove it with: ssh {user}@{host} {sudo}rm -rf {kept}"
                    )
                });
            }
        }
        for parked in &self.parked {
            lines.push(self.start_again(parked, quiet));
        }
        lines
    }

    /// Starts `parked` again as [`Self::restore`] does and says how that went.
    fn start_again(&self, parked: &Parked, quiet: bool) -> String {
        let target = self.target;
        let Target {
            host,
            user,
            elevation,
            ..
        } = *target;
        let id = &parked.deployment_id;
        let (start_roost, start_capsule) = units_to_start(parked);
        if !start_roost && !start_capsule {
            return format!("left {id} on {host} as it was: it was not running before this deploy");
        }
        let unit = deploy_unit_name(id);
        let roost = deploy_roost_unit_name(id);
        let start = |unit: &str| {
            target
                .exec_to_completion(&format!("systemctl start {unit}"))
                .map(drop)
                .map_err(|error| one_line(&error.message))
        };
        let mut started = Ok(());
        if start_roost {
            started = start(&roost);
        }
        if started.is_ok() && start_capsule {
            started = start(&unit);
        }
        if quiet {
            return String::new();
        }
        let up = started.and_then(|()| {
            if !start_capsule {
                return Ok(());
            }
            let settled = target
                .exec_output(&build_settle_check(&unit))
                .map(|output| read_settle_check(&String::from_utf8_lossy(&output.stdout)))
                .unwrap_or(false);
            if !settled {
                return Err(format!(
                    "{unit} did not stay active for {} s",
                    SETTLE.as_secs()
                ));
            }
            let Some(port) = parked.port else {
                return Ok(());
            };
            let deadline = Instant::now() + RESTORE_DOOR_TIMEOUT;
            loop {
                let answered = target
                    .exec_output(&build_door_probe(&port.to_string()))
                    .map(|output| read_door_probe(&String::from_utf8_lossy(&output.stdout)))
                    .unwrap_or(false);
                if answered {
                    return Ok(());
                }
                if Instant::now() >= deadline {
                    return Err(format!(
                        "its door on port {port} did not answer within {} s",
                        RESTORE_DOOR_TIMEOUT.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        });
        match up {
            Ok(()) => {
                let mut line = if parked.capsule_stopped || parked.roost_stopped {
                    format!("{id} is running again on {host}")
                } else {
                    format!("{id} was not stopped and is still running on {host}")
                };
                if let Some(port) = parked.port {
                    line.push_str(&format!(", port {port}"));
                }
                if let Some(url) = &parked.url {
                    line.push_str(&format!(", at {url}"));
                }
                line
            }
            Err(reason) => {
                let sudo = elevation.person_prefix();
                let mut command = format!("ssh {user}@{host} {sudo}systemctl start {unit}");
                if start_roost {
                    command =
                        format!("ssh {user}@{host} {sudo}systemctl start {roost}, then {command}");
                }
                format!(
                    "could not start {id} on {host} again: {reason}\n    start it with: {command}"
                )
            }
        }
    }

    /// Once the new deployment `new_id` is recorded at `url`, serving on `port`: tears down every
    /// deployment it replaced ([`replace_deployments`], `print` getting its lines), then removes
    /// the kept binary and store copies. A teardown that cannot finish is its `E-DEPLOY-013`,
    /// which then also says the new deployment runs; copies that cannot be removed are a line on
    /// stderr.
    fn tear_down(
        &mut self,
        new_id: &str,
        url: &str,
        port: u16,
        mut print: impl FnMut(&str),
    ) -> Result<(), CliError> {
        self.stage = ReplaceStage::Settled;
        let target = self.target;
        let login = target.login();
        let torn_down = replace_deployments(&login, &self.replaced, port, &mut print);
        let kept: Vec<String> = self
            .kept_binary
            .take()
            .into_iter()
            .chain(self.kept_store.take())
            .collect();
        if !kept.is_empty() {
            let kept = kept.join(" ");
            if let Err(error) = target.exec_to_completion(&format!("rm -rf {kept}")) {
                capsule_runtime::report_eprintln!(
                    "left the copies kept for the replaced deployment, {kept}, on {host}: \
                     {reason}\n    remove them with: ssh {user}@{host} {sudo}rm -rf {kept}",
                    host = target.host,
                    user = target.user,
                    sudo = target.elevation.person_prefix(),
                    reason = one_line(&error.message)
                );
            }
        }
        torn_down.map_err(|mut error| {
            let ids: Vec<&str> = self
                .parked
                .iter()
                .map(|parked| parked.deployment_id.as_str())
                .collect();
            error.message.push_str(&format!(
                "\n  the new deployment {new_id} is running at {url} and recorded"
            ));
            if !ids.is_empty() {
                error.message.push_str(&format!(
                    "; {} {} stopped, and what is listed above is left of {}",
                    ids.join(" and "),
                    if ids.len() == 1 { "is" } else { "are" },
                    if ids.len() == 1 { "it" } else { "them" },
                ));
            }
            error
        })
    }
}

impl Drop for Replacement<'_> {
    fn drop(&mut self) {
        if self.stage == ReplaceStage::Parked {
            let _ = self.restore(true);
        }
    }
}

/// Fails the step when [`catch_launcher_signals`](capsule_runtime::formation_launch) caught a
/// signal; the deploy's error handling turns it into `E-DEPLOY-014`.
fn stop_if_interrupted() -> Result<(), CliError> {
    match caught_signal() {
        Some(signal) => Err(CliError::new(E_DEPLOY_014, signal_name(signal))),
        None => Ok(()),
    }
}

/// The error of a deploy that failed with `error` after it began writing to the host: the
/// cleanup has run, then the deployments a `--replace` deploy parked were put back, so the
/// outcome of both closes the message, one line per deployment it was to replace last. A caught
/// signal makes it `E-DEPLOY-014`, whatever step failed.
fn failed_deploy_error(
    error: CliError,
    cleanup: &mut HostCleanup<'_>,
    staging: &mut RemoteStagingGuard<'_>,
    replacement: &mut Replacement<'_>,
) -> CliError {
    let host = cleanup.target.host;
    let mut error = match caught_signal() {
        Some(signal) => CliError::new(
            E_DEPLOY_014,
            format!(
                "mur deploy run was interrupted by {} after it began writing to {host}",
                signal_name(signal)
            ),
        ),
        None => error,
    };
    let mut lines = cleanup.clean_up();
    lines.extend(staging.clean_up());
    lines.push("no deployment was recorded".to_string());
    lines.extend(replacement.restore(false));
    for line in lines {
        error.message.push_str("\n  ");
        error.message.push_str(&line);
    }
    error
}

/// What steps 3.3 to 10 of [`run_deploy`] hand to its output: the capsule's port, its URL and the
/// token hints printed after the result.
struct Up {
    port: u16,
    public_url: String,
    token_hints: Vec<String>,
}

/// Where the deploy installs `mur` on the target.
pub(crate) const REMOTE_MUR: &str = "/usr/local/bin/mur";

/// The root-only folder (`0700`) where deploy notes on the target what it created, so `mur
/// destroy` removes exactly that:
///
/// - `<deployment id>/` marks a deployment on the host; it holds `ufw-port` (the port, one line)
///   when this deploy itself added `ufw allow <port>/tcp`, and [`HOST_MARKER_FILE`] once the
///   deploy succeeded ([`build_host_marker_command`]). An entry without the marker is a deploy
///   that did not finish; [`build_host_deployments_probe`] lists both;
/// - `host/mur` and `host/murmur-home`, empty: [`REMOTE_MUR`] and `/root/.murmur` were absent
///   when a deploy first placed them;
/// - `host/route_localnet`: the value `net.ipv4.conf.all.route_localnet` had before a deploy set
///   it to 1, one line, written only when it was not 1.
///
/// Each marker is written once, by the first deploy that finds the thing absent (or different);
/// the last deployment out removes what the markers name, then the whole folder.
pub(crate) const HOST_LEDGER: &str = "/root/.murmur-deploy";

// ─── run_deploy ───────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_deploy(
    host: &str,
    ssh_key_arg: Option<&Path>,
    ssh_user: &str,
    manifest_arg: &Path,
    workdir_arg: Option<&Path>,
    mur_binary_arg: Option<&Path>,
    roost_binary_arg: Option<&Path>,
    env_vars: &[String],
    env_file_arg: Option<&Path>,
    target_platform: &str,
    no_precompile: bool,
    port_arg: Option<u16>,
    json: bool,
    replace: bool,
    allow_exit: bool,
    reach_check: Option<&str>,
    accept_host_key: Option<&str>,
) -> Result<(), CliError> {
    let deploy_start = Instant::now();

    // ── 0. Validate arguments ─────────────────────────────────────────────────
    if host.is_empty() {
        return Err(CliError::new(
            "E-DEPLOY-001",
            "no host specified; create a VM first, then pass its IP via --host",
        ));
    }

    let manifest_path = if manifest_arg.is_absolute() {
        manifest_arg.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| CliError::new(E_IO_003, format!("current_dir: {e}")))?
            .join(manifest_arg)
    };
    if !manifest_path.exists() {
        return Err(CliError::new(
            E_IO_001,
            format!("manifest not found: {}", manifest_path.display()),
        ));
    }

    if let Some(wd) = workdir_arg {
        if !wd.exists() {
            return Err(CliError::new(
                E_IO_001,
                format!("workdir not found: {}", wd.display()),
            ));
        }
    }

    let ssh_key = ssh_key_arg.and_then(|p| p.to_str()).map(|s| s.to_string());
    let key_ref = ssh_key.as_deref();

    // ── 0.05. One deployment per host: this machine's records ─────────────────
    // Matched on the literal --host, before anything is sent to it. The host itself is asked at
    // 3.205, whatever name reaches it.
    let on_host = deployments_on_host(host)?;
    if !on_host.is_empty() && !replace {
        return Err(CliError::new(
            E_DEPLOY_012,
            host_taken_message(host, &on_host),
        ));
    }

    // ── 0.1. Env vars — explicit flags, --env-file, or auto-detect .env ───────
    // Priority: --env flags > --env-file > .env next to manifest (auto)
    let env_entries_owned: Vec<String> = if !env_vars.is_empty() {
        env_vars.to_vec()
    } else if let Some(file) = env_file_arg {
        load_env_file(file)?
    } else {
        let manifest_dir_path = manifest_path.parent().unwrap_or_else(|| Path::new("."));
        let auto_dotenv = manifest_dir_path.join(".env");
        if auto_dotenv.exists() {
            load_env_file(&auto_dotenv)?
        } else {
            vec![]
        }
    };
    let parsed_env: Vec<(&str, &str)> = env_entries_owned
        .iter()
        .map(|s| parse_env_var(s))
        .collect::<Result<Vec<_>, _>>()?;

    // ── 0.2. IDs ──────────────────────────────────────────────────────────────
    // dep_ prefix + UUID v7 simple (32 hex, no dashes) — consistent with ses_/tsk_/ctx_.
    // This names a *deployment* (a VM and its keys), not a capsule session; one deployment
    // outlives the sessions that run on it, which is why it gets an id of its own.
    let deployment_id = format!("dep_{}", Uuid::now_v7().simple());

    // ── 0.3. Home dir + staging dir ───────────────────────────────────────────
    let home_os = std::env::var_os("HOME")
        .ok_or_else(|| CliError::new(E_IO_001, "could not determine home directory"))?;
    let home = std::path::PathBuf::from(home_os);
    let staging_dir = crate::commands::deploy_state::create_deploy_staging_dir(&deployment_id)?;
    let _staging_guard = StagingGuard(staging_dir.clone());

    // ── 0.4. Load manifest, artifacts, sources ────────────────────────────────
    let runtime_manifest =
        load_runtime_manifest(&manifest_path).map_err(super::runtime_manifest_error_to_cli)?;
    if !allow_exit {
        if let Some(warning) = lifecycle_end_warning(&runtime_manifest, &parsed_env) {
            capsule_runtime::report_eprintln!("{warning}");
        }
    }
    let mut artifact_refs = collect_deploy_artifacts(&runtime_manifest);
    let local_registry = LocalRegistry::from_default_home().map_err(CliError::from)?;
    // A capsule that spawns runs beside `mur-roost`, which resolves the capsule and every child
    // from the target's store: they, and what each child runs, travel with the manifest's own
    // artifacts through every step below.
    let spawn_closure = collect_spawn_closure(&runtime_manifest, &local_registry)?;
    let spawning = !spawn_closure.capsules.is_empty();
    for pair in spawn_closure
        .capsules
        .iter()
        .chain(&spawn_closure.artifacts)
    {
        if !artifact_refs.contains(pair) {
            artifact_refs.push(pair.clone());
        }
    }
    // Step 7.1 sends the target every staged zip but the closure's capsules.
    let compiled = |name: &ArtifactName, version: &str| {
        !spawn_closure
            .capsules
            .iter()
            .any(|(capsule, at)| capsule == name && at == version)
    };
    let n_compile = artifact_refs
        .iter()
        .filter(|(name, version)| compiled(name, version))
        .count();
    let sources = Sources::load_global()?;
    let manifest_dir = manifest_path.parent().unwrap_or_else(|| Path::new("."));
    let manifest_files = collect_manifest_files(&runtime_manifest, manifest_dir)?;

    // ── 0.5. Pre-compute artifact cache flags ────────────────────────────────
    // Done before creating spinners so the group header can show accurate counts.
    let cached_flags: Vec<bool> = artifact_refs
        .iter()
        .map(|(name, version)| local_registry.artifact_path_for(name, version).exists())
        .collect();

    // ── 0.6. Pre-check mur binary cache ──────────────────────────────────────
    let mur_version = target_mur_version(&runtime_manifest);
    let is_mur_cached =
        check_mur_binary_cached(mur_binary_arg, mur_version, target_platform, &home);
    let is_mur_explicit = mur_binary_arg.is_some();
    let mur_source = if is_mur_explicit {
        MurSource::Explicit
    } else if is_mur_cached {
        MurSource::Cached
    } else {
        MurSource::Download
    };

    // ── Progress styles ───────────────────────────────────────────────────────
    // `--json` draws no progress at all: its stdout is the one JSON line.
    let multi = if json {
        MultiProgress::with_draw_target(ProgressDrawTarget::hidden())
    } else {
        MultiProgress::new()
    };
    let tick_chars = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏", " "];

    // Level-1 styles (main steps, 2-space indent)
    let pending_style = ProgressStyle::with_template("  {msg}").expect("valid pending style");
    let spinner_style = ProgressStyle::with_template("  {spinner:.cyan} {msg}")
        .expect("valid spinner style")
        .tick_strings(tick_chars);
    let done_style = ProgressStyle::with_template("  {msg}").expect("valid done style");

    // Level-2 styles (sub-items, 6-space indent for visual hierarchy)
    let pending_l2 = ProgressStyle::with_template("      {msg}").expect("valid l2 pending style");
    let spinner_l2 = ProgressStyle::with_template("      {spinner:.cyan} {msg}")
        .expect("valid l2 spinner style")
        .tick_strings(tick_chars);
    let download_l2 = ProgressStyle::with_template(
        "      {spinner:.cyan} {msg}  {bytes}/{total_bytes}  [{bar:12.cyan/dim}]",
    )
    .expect("valid l2 download style")
    .tick_strings(tick_chars)
    .progress_chars("█▒░");
    // mur binary download uses level-1 width (no indentation, bigger bar)
    let download_l1 = ProgressStyle::with_template(
        "  {spinner:.cyan} {msg}  {bytes}/{total_bytes}  [{bar:16.cyan/dim}]",
    )
    .expect("valid l1 download style")
    .tick_strings(tick_chars)
    .progress_chars("█▒░");
    let done_l2 = ProgressStyle::with_template("      {msg}").expect("valid l2 done style");

    // ── Create ALL spinners upfront (pending) ─────────────────────────────────
    // Two-level hierarchy:
    //   Level 1 (2 spaces): group headers + single steps — always visible
    //   Level 2 (6 spaces): per-artifact items — removed (collapsed) when group finishes
    //
    // This shows the whole plan before any work starts; the user can see all upcoming
    // steps even while downloads are running.

    let n_arts = artifact_refs.len();
    let s = |n: usize| if n == 1 { "" } else { "s" }; // plural suffix

    // ─ Download group ─────────────────────────────────────────────────────────
    let cached_count_pre = cached_flags.iter().filter(|&&c| c).count();
    let fetch_count_pre = n_arts - cached_count_pre;
    let dl_hint = if fetch_count_pre == 0 {
        "  all cached".to_string()
    } else if cached_count_pre == 0 {
        format!("  {} to fetch", fetch_count_pre)
    } else {
        format!("  {}↓  {} cached", fetch_count_pre, cached_count_pre)
    };
    let dl_header_pb: Option<ProgressBar> = if n_arts > 0 {
        Some(add_pending(
            &multi,
            &pending_style,
            format!(
                "{} ↓ {} artifact{}{}",
                style("·").dim(),
                n_arts,
                s(n_arts),
                style(&dl_hint).dim()
            ),
        ))
    } else {
        None
    };

    let dl_spinners: Vec<ProgressBar> = artifact_refs
        .iter()
        .map(|(name, version)| {
            add_pending(
                &multi,
                &pending_l2,
                format!("{} ↓ {name}@{version}", style("·").dim()),
            )
        })
        .collect();

    // ─ Single step spinners ───────────────────────────────────────────────────
    let mur_bin_pb = add_pending(
        &multi,
        &pending_style,
        format!(
            "{} {}",
            style("·").dim(),
            mur_resolve_text(mur_source, mur_version, None)
        ),
    );
    let ssh_pb = add_pending(&multi, &pending_style, format!("{} SSH", style("·").dim()));
    let binary_pb = add_pending(
        &multi,
        &pending_style,
        format!(
            "{} {}",
            style("·").dim(),
            mur_upload_text(MurUpload::Pending)
        ),
    );
    let roost_upload_pb = spawning.then(|| {
        add_pending(
            &multi,
            &pending_style,
            format!("{} ↑ mur-roost", style("·").dim()),
        )
    });
    let files_pb = add_pending(
        &multi,
        &pending_style,
        format!("{} ↑ files", style("·").dim()),
    );

    // ─ Upload group ───────────────────────────────────────────────────────────
    let ul_header_pb: Option<ProgressBar> = if n_arts > 0 {
        Some(add_pending(
            &multi,
            &pending_style,
            format!("{} ↑ {} artifact{}", style("·").dim(), n_arts, s(n_arts)),
        ))
    } else {
        None
    };

    // ─ Compile on the target ─────────────────────────────────────────────────
    let compile_pb: Option<ProgressBar> = if !no_precompile && n_compile > 0 {
        Some(add_pending(
            &multi,
            &pending_style,
            format!(
                "{} ⚙ compile {} artifact{}",
                style("·").dim(),
                n_compile,
                s(n_compile)
            ),
        ))
    } else {
        None
    };

    // ─ Start mur-roost, then the capsule ─────────────────────────────────────
    let roost_start_pb = spawning.then(|| {
        add_pending(
            &multi,
            &pending_style,
            format!("{} → start mur-roost", style("·").dim()),
        )
    });
    let start_pb = add_pending(
        &multi,
        &pending_style,
        format!("{} → start capsule", style("·").dim()),
    );

    // ── 1. Parallel artifact downloads ───────────────────────────────────────
    // Activate the download group header.
    if let Some(ref pb) = dl_header_pb {
        activate_step(
            pb,
            &spinner_style,
            format!("↓ {} artifact{}", n_arts, s(n_arts)),
        );
    }

    // LocalRegistry and Sources are Send + Sync; rayon par_iter collects
    // results in original order — staged[i] == artifact_refs[i] == dl_spinners[i].
    let dl_raw: Vec<Result<StagedArtifact, CliError>> = artifact_refs
        .par_iter()
        .enumerate()
        .map(|(i, (name, version))| {
            let pb = &dl_spinners[i];
            let is_cached = cached_flags[i];

            if is_cached {
                activate_step(pb, &spinner_l2, format!("{name}@{version}"));
            } else {
                pb.set_style(download_l2.clone());
                pb.set_message(format!("↓ {name}@{version}"));
                pb.enable_steady_tick(Duration::from_millis(80));
                crate::source::github::push_download_progress(pb.clone());
            }

            let result = ensure_artifact_for_deploy(name, version, &local_registry, &sources);

            if !is_cached {
                crate::source::github::pop_download_progress();
            }

            match &result {
                Ok(sa) => {
                    let info = if is_cached {
                        "cached".to_string()
                    } else {
                        format_bytes(sa.bytes.len() as u64)
                    };
                    finish_step(
                        pb,
                        &done_l2,
                        format!("{} ↓ {name}@{version}  {info}", style("✓").green().bold()),
                    );
                }
                Err(_) => {
                    abandon_step(
                        pb,
                        &done_l2,
                        format!("{} ↓ {name}@{version}  failed", style("✗").red().bold()),
                    );
                }
            }
            result
        })
        .collect();

    // Collapse level-2 download bars, then finish the group header with summary.
    for pb in &dl_spinners {
        multi.remove(pb);
    }

    let staged: Vec<StagedArtifact> = match dl_raw.into_iter().collect::<Result<Vec<_>, _>>() {
        Ok(staged) => {
            if let Some(ref pb) = dl_header_pb {
                let fetched_bytes: u64 = staged
                    .iter()
                    .zip(cached_flags.iter())
                    .filter(|(_, &c)| !c)
                    .map(|(sa, _)| sa.bytes.len() as u64)
                    .sum();
                let cached_n = cached_flags.iter().filter(|&&c| c).count();
                let summary = if cached_n == n_arts {
                    format!(
                        "{} ↓ {} artifact{}  all cached",
                        style("✓").green().bold(),
                        n_arts,
                        s(n_arts)
                    )
                } else {
                    let note = if cached_n > 0 {
                        format!("  {} cached", cached_n)
                    } else {
                        String::new()
                    };
                    format!(
                        "{} ↓ {} artifact{}  {}{}",
                        style("✓").green().bold(),
                        n_arts,
                        s(n_arts),
                        format_bytes(fetched_bytes),
                        note
                    )
                };
                finish_step(pb, &done_style, summary);
            }
            staged
        }
        Err(e) => {
            if let Some(ref pb) = dl_header_pb {
                abandon_step(
                    pb,
                    &done_style,
                    format!("{} ↓ artifacts  failed", style("✗").red().bold()),
                );
            }
            return Err(e);
        }
    };

    // ── 2. Resolve mur binary ─────────────────────────────────────────────────
    let local_mur_binary = if mur_source != MurSource::Download {
        let path =
            resolve_mur_binary_impl(mur_binary_arg, mur_version, target_platform, &home, None)?;
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        finish_step(
            &mur_bin_pb,
            &done_style,
            format!(
                "{} {}",
                style("✓").green().bold(),
                mur_resolve_text(mur_source, mur_version, Some(size))
            ),
        );
        path
    } else {
        // Not cached — activate with level-1 download style and stream progress.
        mur_bin_pb.set_style(download_l1.clone());
        mur_bin_pb.set_message(mur_resolve_text(mur_source, mur_version, None));
        mur_bin_pb.enable_steady_tick(Duration::from_millis(80));
        let path = resolve_mur_binary_impl(
            mur_binary_arg,
            mur_version,
            target_platform,
            &home,
            Some(&mur_bin_pb),
        )?;
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        finish_step(
            &mur_bin_pb,
            &done_style,
            format!(
                "{} {}",
                style("✓").green().bold(),
                mur_resolve_text(mur_source, mur_version, Some(size))
            ),
        );
        path
    };

    // ── 2.1. The SHA-256 of that binary ───────────────────────────────────────
    // Compared, in step 3.21, with the target's `mur`, which is kept when it is the same file.
    let local_mur_sha256 = std::fs::File::open(&local_mur_binary)
        .and_then(|mut file| murmur_artifact::sha256_hex_of_reader(&mut file))
        .map(|(_, digest)| digest)
        .map_err(|e| {
            CliError::new(
                E_IO_003,
                format!("reading {}: {e}", local_mur_binary.display()),
            )
        })?;

    // ── 2.2. mur-roost, for a capsule that spawns ─────────────────────────────
    let local_roost_binary = if spawning {
        Some(resolve_roost_binary(
            roost_binary_arg,
            mur_binary_arg,
            mur_version,
            target_platform,
            &home,
        )?)
    } else {
        None
    };

    // ── 2.3. The model limits `mur run` checks at staging ────────────────────
    // Made here on the staged drivers' own `murmur.yaml`, so a capsule the host's `mur run` would
    // refuse is refused before anything is sent to the host.
    check_model_limits(&runtime_manifest, &staged, host)?;

    // ── 3. One SSH connection: the host's key, then the login ─────────────────
    // Every `ssh` and `scp` from here goes through one control master, opened here and closed
    // when the session drops (after every guard below, which is declared after it). Its key is
    // checked before any command is sent: a key other than the one pinned for the host, or held by
    // this machine's records on --host, is refused (`E-DEPLOY-016`) with nothing sent, `--replace`'s
    // own steps included. A first contact pins the key in ~/.murmur/known_hosts, which every later
    // `ssh` and `scp` checks strictly. Until 3.25 a caught signal ends `mur` by that signal once
    // the `ssh` in flight returns, the connection closed first.
    activate_step(&ssh_pb, &spinner_style, "SSH  connecting...");
    // The host the capsule's URL names: the address an SSH config alias points to, which resolves
    // on any machine. Read locally from `ssh -G`, which connects to nothing; SSH, `scp`, the
    // record's `ip` and the host marker keep --host as typed.
    let url_host = resolve_url_host(host, key_ref, ssh_user);
    capsule_runtime::formation_launch::catch_launcher_signals().map_err(|error| {
        CliError::new(
            E_IO_003,
            format!("failed to catch SIGINT, SIGTERM and SIGHUP for the deploy: {error}"),
        )
    })?;
    let session = SshSession::new(host, ssh_user, key_ref)?;
    let expected: Vec<String> = on_host
        .iter()
        .filter_map(|record| record.host_key_fingerprint.clone())
        .collect();
    let print_note = |note: Option<String>| {
        if let Some(note) = note {
            multi.suspend(|| capsule_runtime::report_eprintln!("{note}"));
        }
    };
    if session.choose_mode(&expected, accept_host_key.is_some())? == HostKeyMode::ProbeFirst {
        let (_, note) = await_host_key(
            ssh_user,
            host,
            SSH_READY_TIMEOUT,
            || {
                let checked = host_key::check_host_key(
                    host,
                    ssh_user,
                    &expected,
                    accept_host_key,
                    Retry::Deploy { host },
                );
                session.die_if_interrupted();
                checked
            },
            |pause| session.sleep(pause),
        )?;
        print_note(note);
    }
    let key_check = KeyCheck {
        expected: &expected,
        accept: accept_host_key,
        retry: Retry::Deploy { host },
    };
    await_ssh(
        ssh_user,
        host,
        SSH_READY_TIMEOUT,
        || {
            let opened = session.try_open(&key_check);
            print_note(session.take_note());
            match opened? {
                MasterAttempt::Up => session.ready_attempt(&format!("echo {SSH_READY_MARKER}")),
                MasterAttempt::Failed(attempt) => Ok(attempt),
            }
        },
        |pause| session.sleep(pause),
    )?;
    let host_key = session.presented().ok_or_else(|| {
        CliError::new(
            E_DEPLOY_003,
            format!("the SSH connection to {host} named no host key"),
        )
    })?;
    finish_step(
        &ssh_pb,
        &done_style,
        format!("{} SSH  ready", style("✓").green().bold()),
    );
    multi.remove(&ssh_pb); // collapse SSH once ready — next step appears in its place

    // ── 3.1. The login must be root or have passwordless sudo ─────────────────
    // Asked as the login user, before anything is uploaded: deploy installs a system service.
    let elevation =
        match read_privilege_probe(&require_success(session.output(&build_privilege_probe())?)?) {
            Privilege::Root => Elevation::None,
            Privilege::Sudo => Elevation::Sudo,
            Privilege::Refused(answer) => {
                return Err(CliError::new(
                    E_DEPLOY_009,
                    privilege_refusal_message(ssh_user, host, Some(&answer)),
                ))
            }
            Privilege::NoSudo => {
                return Err(CliError::new(
                    E_DEPLOY_009,
                    privilege_refusal_message(ssh_user, host, None),
                ))
            }
        };
    let target = Target {
        host,
        user: ssh_user,
        session: &session,
        elevation,
    };

    // ── 3.2. The target must run systemd ──────────────────────────────────────
    // The capsule runs as a system service; a target without a system manager is refused before
    // anything is uploaded. An ssh failure here stops the deploy too (`E-DEPLOY-003`).
    if !read_systemd_probe(&target.exec(&build_systemd_probe())?) {
        return Err(CliError::new(
            E_DEPLOY_008,
            format!(
                "{host} has no systemd system manager (no /run/systemd/system, or no systemctl \
                 on its PATH); mur deploy runs the capsule as a systemd service, so nothing was \
                 uploaded"
            ),
        ));
    }

    // ── 3.205. The host holds no deployment, or --replace takes it over ───────
    // Read-only, and before 3.25, the first command that changes a file on the host: a refused
    // deploy changes nothing there. An answer that cannot be read stops the deploy. With
    // --replace, the deployments to take over are only noted here: they keep running through the
    // uploads, are parked just before step 7 and torn down once this deployment is recorded.
    let probe = target.exec_output(&build_host_deployments_probe())?;
    let probe_stdout = String::from_utf8_lossy(&probe.stdout);
    let Some(on_target) =
        read_host_deployments_probe(&probe_stdout).filter(|_| probe.status.success())
    else {
        return Err(CliError::new(
            E_DEPLOY_003,
            unknown_host_deployments_message(
                host,
                &probe_stdout,
                &String::from_utf8_lossy(&probe.stderr),
            ),
        ));
    };
    if !on_target.is_empty() && !replace {
        return Err(CliError::new(
            E_DEPLOY_012,
            host_holds_message(host, &on_target, &load_deployments()?),
        ));
    }
    let replaced = if replace {
        let replaced = deployments_to_replace(&on_host, &on_target, &load_deployments()?);
        // A deployment the host reported, recorded here under another --host with another key:
        // the name may reach a host other than the one that record trusts.
        if accept_host_key.is_none() {
            let other_key = replaced
                .iter()
                .filter_map(|deployment| deployment.record.as_ref())
                .find_map(|record| {
                    record
                        .host_key_fingerprint
                        .as_deref()
                        .filter(|fp| *fp != host_key.fingerprint)
                        .map(|fp| (record, fp))
                });
            if let Some((record, fp)) = other_key {
                return Err(host_key::record_mismatch_error(
                    host,
                    &record.deployment_id,
                    fp,
                    &host_key,
                    Retry::Deploy { host },
                ));
            }
        }
        replaced
    } else {
        Vec::new()
    };
    refuse_unmanaged(&replaced)?;
    // Declared before `cleanup`, so a panic drops that first and then puts these back.
    let mut replacement = Replacement::new(&target, &deployment_id, replaced, &on_target);

    // ── 3.21. Is the target's mur already this binary? ────────────────────────
    // Read-only, and after every refusal. Any doubt (a failed `ssh`, a non-zero exit, an answer
    // that is not a digest, another digest) uploads it as usual.
    let binary_unchanged = target
        .exec_output(&build_binary_probe())
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| read_binary_probe(&String::from_utf8_lossy(&output.stdout)))
        .is_some_and(|remote| remote == local_mur_sha256);

    // ── 3.25. From the first write to the host, a failure or an interrupt cleans up ─────
    // From here `SIGINT`, `SIGTERM` and `SIGHUP` do not end `mur`: the remote step in flight
    // fails or ends, the check after it stops the deploy, and the cleanup below runs before it
    // exits, over the session's connection. A step that changes the host must run through
    // `Target::exec_to_completion`, so it has finished by the time the cleanup looks.
    session.hand_signals_to_caller();
    let unit = deploy_unit_name(&deployment_id);
    let remote_deploy_dir = remote_deploy_dir(&deployment_id);
    let remote_state_dir = remote_state_dir(&deployment_id);
    let mut cleanup = HostCleanup {
        target: &target,
        deployment_id: deployment_id.clone(),
        unit: unit.clone(),
        dir: remote_deploy_dir.clone(),
        state_dir: remote_state_dir.clone(),
        port: None,
        started: false,
        stopped: false,
        roost_unit: spawning.then(|| deploy_roost_unit_name(&deployment_id)),
        roost_started: false,
        armed: false,
    };
    let mut staging_guard = RemoteStagingGuard {
        target: &target,
        path: String::new(),
        armed: false,
    };
    // Steps 3.3 to 10. Every error they return, `?` included, reaches `failed_deploy_error`,
    // which cleans up and says what it removed or left.
    let placed = (|| -> Result<Up, CliError> {
        // ── 3.3. A fresh staging directory in the login user's home ──────────────
        // Every upload lands in it, as the login user; one root command then places it. From here on,
        // any failure removes it.
        let staging_output = target.exec_as_login(&build_staging_command())?;
        let Some(remote_staging) = read_staging_command(&staging_output) else {
            return Err(CliError::new(
                E_DEPLOY_003,
                format!(
                    "could not create a staging directory in {ssh_user}'s home on {host}; the target \
                     printed: {}",
                    staging_output.trim()
                ),
            ));
        };
        staging_guard.path = remote_staging.clone();
        staging_guard.armed = true;
        stop_if_interrupted()?;

        // ── 4. Upload mur binary, unless the target already has it ─────────────────
        if binary_unchanged {
            finish_step(
                &binary_pb,
                &done_style,
                format!(
                    "{} {}",
                    style("✓").green().bold(),
                    mur_upload_text(MurUpload::Unchanged)
                ),
            );
            // Bar text is drawn only on a terminal; a pipe, a log or `--json` needs its own line.
            if multi.is_hidden() {
                multi.suspend(|| {
                    capsule_runtime::report_eprintln!(
                        "{host}: {REMOTE_MUR} is unchanged (sha256 {}), not uploaded",
                        &local_mur_sha256[..12]
                    );
                });
            }
        } else {
            let binary_size = std::fs::metadata(&local_mur_binary)
                .map(|m| m.len())
                .unwrap_or(0);

            // Level-1 upload bar with fake ticker (same pattern as artifact uploads).
            binary_pb.set_style(download_l1.clone());
            binary_pb.set_length(binary_size);
            binary_pb.set_message("↑ mur binary");
            binary_pb.enable_steady_tick(Duration::from_millis(80));
            let bin_running = Arc::new(AtomicBool::new(true));
            let bin_running2 = bin_running.clone();
            let bin_pb_tick = binary_pb.clone();
            let bin_ticker = std::thread::spawn(move || {
                let target = (binary_size as f64 * 0.85) as u64;
                let chunk = (target / 50).max(1024);
                loop {
                    std::thread::sleep(Duration::from_millis(200));
                    if !bin_running2.load(Ordering::Relaxed) {
                        break;
                    }
                    let pos = bin_pb_tick.position();
                    if pos < target {
                        bin_pb_tick.set_position((pos + chunk).min(target));
                    }
                }
            });

            let bin_result =
                target.upload(&local_mur_binary, &format!("{remote_staging}/mur"), false);

            bin_running.store(false, Ordering::Relaxed);
            let _ = bin_ticker.join();

            match bin_result {
                Ok(()) => {
                    binary_pb.set_position(binary_size);
                    finish_step(
                        &binary_pb,
                        &done_style,
                        format!(
                            "{} {}",
                            style("✓").green().bold(),
                            mur_upload_text(MurUpload::Sent(binary_size))
                        ),
                    );
                }
                Err(e) => {
                    abandon_step(
                        &binary_pb,
                        &done_style,
                        format!(
                            "{} {}",
                            style("✗").red().bold(),
                            mur_upload_text(MurUpload::Failed)
                        ),
                    );
                    return Err(e);
                }
            }
        }
        stop_if_interrupted()?;

        // ── 4.1. Upload mur-roost, for a capsule that spawns ──────────────────────
        // Never skipped as unchanged: each deployment runs its own copy.
        if let (Some(roost), Some(pb)) = (&local_roost_binary, &roost_upload_pb) {
            activate_step(pb, &spinner_style, "↑ mur-roost  uploading...");
            let size = std::fs::metadata(roost).map(|m| m.len()).unwrap_or(0);
            match target.upload(roost, &format!("{remote_staging}/{ROOST_FILE}"), false) {
                Ok(()) => finish_step(
                    pb,
                    &done_style,
                    format!(
                        "{} ↑ mur-roost  {}",
                        style("✓").green().bold(),
                        format_bytes(size)
                    ),
                ),
                Err(error) => {
                    abandon_step(
                        pb,
                        &done_style,
                        format!("{} ↑ mur-roost  failed", style("✗").red().bold()),
                    );
                    return Err(error);
                }
            }
            stop_if_interrupted()?;
        }

        // ── 5. Upload the capsule's files ─────────────────────────────────────────
        // Assembled here as `deploy/`: the manifest, the files it references and the `.env`, which is
        // written owner-only and travels as a file, never on a command line. The workdir follows into
        // `deploy/workdir`.
        let manifest_filename = manifest_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(MANIFEST_FILENAME);
        let remote_manifest = format!("{remote_deploy_dir}/{manifest_filename}");

        activate_step(
            &files_pb,
            &spinner_style,
            format!("↑ {manifest_filename}  uploading..."),
        );

        let local_deploy = staging_dir.join("deploy");
        let staging_error = |what: &dyn std::fmt::Display, e: std::io::Error| {
            CliError::new(E_IO_003, format!("staging {what}: {e}"))
        };
        std::fs::create_dir_all(&local_deploy)
            .map_err(|e| staging_error(&local_deploy.display(), e))?;
        std::fs::copy(&manifest_path, local_deploy.join(manifest_filename))
            .map_err(|e| staging_error(&manifest_path.display(), e))?;
        for (local_path, remote_name) in &manifest_files {
            std::fs::copy(local_path, local_deploy.join(remote_name))
                .map_err(|e| staging_error(&local_path.display(), e))?;
        }
        if !parsed_env.is_empty() {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let env_file_content = parsed_env
                .iter()
                .map(|(k, v)| format!("{k}={v}\n"))
                .collect::<String>();
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(local_deploy.join(".env"))
                .and_then(|mut file| file.write_all(env_file_content.as_bytes()))
                .map_err(|e| staging_error(&".env", e))?;
        }
        target.upload(&local_deploy, &format!("{remote_staging}/deploy"), true)?;
        if let Some(wd) = workdir_arg {
            target.upload(wd, &format!("{remote_staging}/deploy/workdir"), true)?;
        }
        stop_if_interrupted()?;

        let mut capsule_file_names: Vec<String> = vec![manifest_filename.to_string()];
        for (_, name) in &manifest_files {
            capsule_file_names.push(name.clone());
        }
        finish_step(
            &files_pb,
            &done_style,
            format!(
                "{} ↑ {}",
                style("✓").green().bold(),
                capsule_file_names.join(" · ")
            ),
        );

        // ── 6. Upload pre-staged artifacts ────────────────────────────────────────
        // Written here as `artifacts/`, laid out as a store, so each file's staged and placed paths
        // come from the same builders, and uploaded in one recursive copy.
        if !staged.is_empty() {
            if let Some(ref pb) = ul_header_pb {
                activate_step(
                    pb,
                    &spinner_style,
                    format!("↑ {} artifact{}", staged.len(), s(staged.len())),
                );
            }
            let local_artifacts = staging_dir.join("artifacts");
            let staging_store = LocalRegistry::new(&local_artifacts);
            for artifact in &staged {
                let staged_zip = artifact.payload_path_in(&staging_store);
                if let Some(parent) = staged_zip.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| staging_error(&artifact.name, e))?;
                }
                std::fs::write(&staged_zip, &artifact.bytes)
                    .map_err(|e| staging_error(&artifact.name, e))?;
                std::fs::write(
                    artifact.sha256_path_in(&staging_store),
                    artifact.sha256.as_bytes(),
                )
                .map_err(|e| staging_error(&format!("sha256 {}", artifact.name), e))?;
            }
            let result = target.upload(
                &local_artifacts,
                &format!("{remote_staging}/artifacts"),
                true,
            );
            if let Some(ref pb) = ul_header_pb {
                match &result {
                    Ok(()) => {
                        let total: u64 = staged.iter().map(|a| a.bytes.len() as u64).sum();
                        finish_step(
                            pb,
                            &done_style,
                            format!(
                                "{} ↑ {} artifact{}  {}",
                                style("✓").green().bold(),
                                staged.len(),
                                s(staged.len()),
                                format_bytes(total)
                            ),
                        );
                    }
                    Err(_) => abandon_step(
                        pb,
                        &done_style,
                        format!("{} ↑ artifacts  upload failed", style("✗").red().bold()),
                    ),
                }
            }
            result?;
            stop_if_interrupted()?;
        }

        // ── 6.5. Park the deployments --replace takes over ───────────────────────
        // Their units stop only now, once every upload is done, and the binary they run is kept
        // aside when step 7 replaces it. From here on, a failure starts them again.
        replacement.park(!binary_unchanged, &remote_staging)?;
        stop_if_interrupted()?;

        // ── 7. Place the uploads as root, then remove the staging directory ───────
        // Armed before the place command, which can fail half way with the `.env` already placed:
        // from here on, any failure tears down what this deploy put on the host.
        cleanup.armed = true;
        replacement.placing();
        target.exec_to_completion(&build_place_command(
            &remote_staging,
            &remote_deploy_dir,
            &remote_state_dir,
            &deployment_id,
            if binary_unchanged {
                PlacedBinary::Kept {
                    sha256: &local_mur_sha256,
                }
            } else {
                PlacedBinary::Staged
            },
            spawning,
        ))?;
        staging_guard.remove()?;
        stop_if_interrupted()?;

        // ── 7.1. Compile the uploaded artifacts on the target ─────────────────────
        // After the `.env` is placed and under its prefix, so the forms are keyed under the ceiling the capsule
        // launches with. Nothing here fails the deploy: a form the target did not store is compiled
        // on the capsule's first launch.
        if let Some(ref pb) = compile_pb {
            activate_step(
                pb,
                &spinner_style,
                format!("⚙ compile {} artifact{}", n_compile, s(n_compile)),
            );
            let remote_zips: Vec<String> = staged
                .iter()
                .filter(|artifact| compiled(&artifact.name, &artifact.version))
                .map(remote_payload_path)
                .collect();
            let command = build_precompile_command(&remote_deploy_dir, &remote_zips);
            let compile_start = Instant::now();
            let (report, stderr) = match target.exec_output(&command) {
                Ok(output) => (
                    read_precompile_report(&String::from_utf8_lossy(&output.stdout)),
                    String::from_utf8_lossy(&output.stderr).into_owned(),
                ),
                Err(e) => (None, e.message),
            };
            let elapsed = compile_start.elapsed().as_secs_f64();
            let warnings = precompile_warnings(
                report.as_ref(),
                &stderr,
                murmur_artifact::max_artifact_decompressed_bytes(),
            );
            match &report {
                Some(report) => {
                    let count = |outcome| {
                        report
                            .artifacts
                            .iter()
                            .filter(|file| file.outcome == outcome)
                            .count()
                    };
                    let failed = count(Precompiled::Failed);
                    let mark = if failed == 0 {
                        style("✓").green().bold()
                    } else {
                        style("!").yellow().bold()
                    };
                    finish_step(
                        pb,
                        &done_style,
                        format!(
                            "{mark} ⚙ compile {} artifact{}  {} compiled · {} stored · {} not wasm · {failed} failed  {elapsed:.1}s",
                            n_compile,
                            s(n_compile),
                            count(Precompiled::Compiled),
                            count(Precompiled::AlreadyStored),
                            count(Precompiled::NotWasm),
                        ),
                    );
                }
                None => abandon_step(
                    pb,
                    &done_style,
                    format!(
                        "{} ⚙ compile  skipped  {elapsed:.1}s",
                        style("!").yellow().bold()
                    ),
                ),
            }
            // Bar text is drawn only on a terminal; a warning must reach a pipe or a log too.
            multi.suspend(|| {
                for warning in &warnings {
                    capsule_runtime::report_eprintln!("{warning}");
                }
            });
            stop_if_interrupted()?;
        }

        // ── 8. Start capsule ──────────────────────────────────────────────────────
        activate_step(&start_pb, &spinner_style, "→ starting capsule...");

        // Fail closed: the probe always exits 0 on the target, so a non-zero status is ssh itself
        // failing, and it stops the deploy here. Reading it as `refused` would start a `mur` that
        // knows the flag without it, unconfined if the target's global config says so.
        let accepts_contained_launch =
            read_mur_run_probe(&target.exec(&build_contained_launch_probe(REMOTE_MUR))?);
        stop_if_interrupted()?;
        let which_mur = || match mur_binary_arg {
            Some(path) => format!("--mur-binary {}", path.display()),
            None => format!("mur v{mur_version} for {target_platform}, downloaded"),
        };
        // Asked for `--port`, and failing closed the same way: a target `mur` without
        // `mur run --port` would exit on the unknown flag, so it is refused before anything starts.
        if let Some(port) = port_arg {
            if !read_mur_run_probe(&target.exec(&build_port_probe(REMOTE_MUR))?) {
                abandon_step(
                    &start_pb,
                    &done_style,
                    format!("{} → capsule  not started", style("✗").red().bold()),
                );
                return Err(CliError::with_hint(
                    E_DEPLOY_011,
                    format!(
                        "the target's mur ({}) does not accept `mur run --port`, so the capsule \
                         cannot be published on port {port}; nothing was started",
                        which_mur()
                    ),
                    format!(
                        "pass a --mur-binary whose `mur run` takes --port, or deploy without --port \
                         and set network.internal_port: {port} in the manifest"
                    ),
                ));
            }
        }
        // What keeps the port and the door tokens across a restart, asked only when there is something
        // to keep: a port the OS assigns is pinned with `mur run --port` in the final unit, and an
        // authenticated capsule's key lives in the state directory. A target `mur` without the flag
        // still deploys, with `W-DEPLOY-005`.
        let mut restart_warnings = Vec::new();
        let os_assigns_port = port_arg.is_none()
            && runtime_manifest
                .network
                .as_ref()
                .and_then(|network| network.internal_port)
                .is_none();
        let pins_port = os_assigns_port && {
            let accepted = read_mur_run_probe(&target.exec(&build_port_probe(REMOTE_MUR))?);
            if !accepted {
                restart_warnings.push(format!(
                    "warning[{W_DEPLOY_005}]: the target's mur ({}) does not accept \
                     `mur run --port`, so the capsule's port is not kept across a restart: after \
                     a crash or a reboot it binds a port the OS assigns, which the port \
                     forwarding does not reach; pass a --mur-binary whose `mur run` takes --port, \
                     or deploy with --port or network.internal_port",
                    which_mur()
                ));
            }
            accepted
        };
        let door_key = format!("{remote_state_dir}/{DOOR_KEY_FILE}");
        let authenticated = runtime_manifest
            .network
            .as_ref()
            .is_some_and(|network| network.authentication.is_some());
        let keeps_door_key = authenticated && {
            let probe = build_door_key_probe(REMOTE_MUR, &door_key);
            let accepted = read_mur_run_probe(&target.exec(&probe)?);
            if !accepted {
                restart_warnings.push(format!(
                    "warning[{W_DEPLOY_005}]: the target's mur ({}) does not accept \
                     `mur run --door-key-file`, so the capsule's door tokens are not kept across \
                     a restart: after a crash or a reboot it mints new ones and every token read \
                     before stops working; pass a --mur-binary whose `mur run` takes \
                     --door-key-file",
                    which_mur()
                ));
            }
            accepted
        };
        stop_if_interrupted()?;

        // ── 8.1. mur-roost, for a capsule that spawns ─────────────────────────────
        // It answers before the capsule starts, since the capsule registers with it at once.
        let roost_unit = deploy_roost_unit_name(&deployment_id);
        let roost_capsule = format!("{}/{}", murmur_artifact::LOCAL_SCOPE, runtime_manifest.name);
        let roost_port = match &roost_start_pb {
            None => None,
            Some(pb) => {
                activate_step(pb, &spinner_style, "→ starting mur-roost...");
                let picked = target.exec(&build_roost_port_pick())?;
                let Some(port) = read_roost_port_pick(&picked) else {
                    abandon_step(
                        pb,
                        &done_style,
                        format!("{} → mur-roost  not started", style("✗").red().bold()),
                    );
                    return Err(CliError::new(
                        E_DEPLOY_003,
                        format!(
                            "no port in {}-{} on 127.0.0.1 of {host} is free for mur-roost, the \
                             daemon the capsule spawns through; the target printed: {}; nothing \
                             was started",
                            ROOST_PORTS.start(),
                            ROOST_PORTS.end(),
                            one_line(&picked)
                        ),
                    ));
                };
                // Both units are stopped, and mur-roost's stderr read, before the cleanup removes
                // the directory.
                let roost_not_up = |cleanup: &mut HostCleanup<'_>, what: String| -> CliError {
                    cleanup.stop_unit();
                    let tail = target
                        .exec_output(&build_log_tail(&remote_deploy_dir, ROOST_STDERR))
                        .map(|output| stderr_quote(&String::from_utf8_lossy(&output.stdout)))
                        .unwrap_or_default();
                    abandon_step(
                        pb,
                        &done_style,
                        format!("{} → mur-roost  not up", style("✗").red().bold()),
                    );
                    CliError::new(
                        E_DEPLOY_007,
                        tail_message(&what, "mur-roost", ROOST_STDERR, &tail, &remote_deploy_dir),
                    )
                };
                // Set before the unit file is written: from here on, the cleanup names the unit.
                cleanup.roost_started = true;
                let first_roost_unit = build_roost_unit(
                    &deployment_id,
                    &remote_deploy_dir,
                    &remote_state_dir,
                    &roost_capsule,
                    port,
                    false,
                );
                if let Err(error) =
                    target.exec_to_completion(&build_start_command(&roost_unit, &first_roost_unit))
                {
                    return Err(roost_not_up(
                        &mut cleanup,
                        format!(
                            "mur-roost, the daemon the capsule spawns through, did not start: {}",
                            error.message.trim_end()
                        ),
                    ));
                }
                stop_if_interrupted()?;
                let readiness = read_roost_readiness(
                    &target
                        .exec_output(&build_roost_readiness(port, &roost_unit))
                        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
                        .unwrap_or_default(),
                );
                stop_if_interrupted()?;
                match readiness {
                    RoostReadiness::Ready => {}
                    RoostReadiness::Exited => {
                        return Err(roost_not_up(
                            &mut cleanup,
                            format!(
                                "mur-roost, the daemon the capsule spawns through, exited before \
                                 it answered on 127.0.0.1:{port}; the capsule was not started"
                            ),
                        ))
                    }
                    RoostReadiness::Timeout => {
                        return Err(roost_not_up(
                            &mut cleanup,
                            format!(
                                "mur-roost, the daemon the capsule spawns through, is running but \
                                 did not answer GET /health on 127.0.0.1:{port} within {} s; the \
                                 capsule was not started",
                                ROOST_READY_TIMEOUT.as_secs()
                            ),
                        ))
                    }
                }
                finish_step(
                    pb,
                    &done_style,
                    format!(
                        "{} → mur-roost  started · 127.0.0.1:{port}",
                        style("✓").green().bold()
                    ),
                );
                Some(port)
            }
        };

        let mut capsule_command = CapsuleCommand {
            remote_deploy_dir: &remote_deploy_dir,
            remote_manifest: &remote_manifest,
            accepts_contained_launch,
            door_key_file: keeps_door_key.then_some(door_key.as_str()),
            port: port_arg,
            roost: roost_port.map(|port| RoostBinding {
                unit: &roost_unit,
                port,
            }),
        };
        let start_command =
            build_start_command(&unit, &build_first_unit(&deployment_id, &capsule_command));
        // The unit is stopped and the capsule's stderr read before the cleanup removes the directory.
        let not_up =
            |cleanup: &mut HostCleanup<'_>, code: &'static str, what: String| -> CliError {
                cleanup.stop_unit();
                let tail = target
                    .exec_output(&build_stderr_tail(&remote_deploy_dir))
                    .map(|output| stderr_quote(&String::from_utf8_lossy(&output.stdout)))
                    .unwrap_or_default();
                abandon_step(
                    &start_pb,
                    &done_style,
                    format!("{} → capsule  not up", style("✗").red().bold()),
                );
                CliError::new(code, not_up_message(&what, &tail, &remote_deploy_dir))
            };

        // Set before the unit file is written: from here on, the cleanup names the unit.
        cleanup.started = true;
        // `systemctl start` also fails for a capsule that exits at once, so a failed start quotes
        // the capsule's stderr like any capsule that is not up.
        if let Err(error) = target.exec_to_completion(&start_command) {
            return Err(not_up(
                &mut cleanup,
                error.code,
                error.message.trim_end().to_string(),
            ));
        }
        stop_if_interrupted()?;

        activate_step(
            &start_pb,
            &spinner_style,
            "→ waiting for the capsule's startup line...",
        );
        let startup = read_startup_wait(
            &target
                .exec_output(&build_startup_wait(&remote_deploy_dir, &unit))
                .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
                .unwrap_or_default(),
        );
        stop_if_interrupted()?;
        let json_line = match startup {
            StartupWait::Line(line) => line,
            StartupWait::Exited => {
                return Err(not_up(
                    &mut cleanup,
                    E_DEPLOY_007,
                    describe_not_up(NotUp::ExitedBeforeStartupLine, ""),
                ))
            }
            StartupWait::Timeout => {
                return Err(not_up(
                    &mut cleanup,
                    E_DEPLOY_004,
                    format!(
                        "the capsule is still running but printed no startup line within {} s",
                        START_LINE_TIMEOUT.as_secs()
                    ),
                ))
            }
        };

        // ── 9. Parse JSON ─────────────────────────────────────────────────────────
        let start_info: serde_json::Value = match serde_json::from_str(&json_line) {
            Ok(value) => value,
            Err(e) => {
                return Err(not_up(
                    &mut cleanup,
                    E_DEPLOY_004,
                    format!("could not parse capsule startup JSON '{json_line}': {e}"),
                ))
            }
        };
        let Some(url_field) = start_info["url"].as_str() else {
            return Err(not_up(
                &mut cleanup,
                E_DEPLOY_004,
                "startup JSON missing 'url' field".to_string(),
            ));
        };
        let Some(port) = url_field
            .rsplit(':')
            .next()
            .filter(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|port| port.parse::<u16>().ok())
        else {
            return Err(not_up(
                &mut cleanup,
                E_DEPLOY_004,
                format!("unexpected url shape '{url_field}'"),
            ));
        };

        // ── 9.1. The capsule stays up and its door answers ────────────────────────
        activate_step(
            &start_pb,
            &spinner_style,
            format!("→ capsule settling  {} s...", SETTLE.as_secs()),
        );
        let settled = target
            .exec_output(&build_settle_check(&unit))
            .map(|output| read_settle_check(&String::from_utf8_lossy(&output.stdout)))
            .unwrap_or(false);
        stop_if_interrupted()?;
        if !settled {
            return Err(not_up(
                &mut cleanup,
                E_DEPLOY_007,
                describe_not_up(NotUp::ExitedWhileSettling, &port.to_string()),
            ));
        }
        activate_step(
            &start_pb,
            &spinner_style,
            format!("→ probing the door  port {port}..."),
        );
        let answered = target
            .exec_output(&build_door_probe(&port.to_string()))
            .map(|output| read_door_probe(&String::from_utf8_lossy(&output.stdout)))
            .unwrap_or(false);
        stop_if_interrupted()?;
        if !answered {
            return Err(not_up(
                &mut cleanup,
                E_DEPLOY_007,
                describe_not_up(NotUp::DoorDidNotAnswer, &port.to_string()),
            ));
        }

        // ── 9.2. Make the capsule reachable from outside the target ──────────────
        // `mur run` binds the door on 127.0.0.1; a DNAT rule forwards the port to it, which needs
        // `route_localnet`, and `ufw allow` opens it in a host firewall. Each step reports.
        activate_step(
            &start_pb,
            &spinner_style,
            format!("→ opening port {port}..."),
        );
        let exposure = match target.exec_to_completion(&build_exposure_script(port, &deployment_id))
        {
            Ok(stdout) => {
                let exposure = read_exposure_script(&stdout);
                // A forwarding rule exists only once the iptables step went through. A parked
                // deployment's port keeps its rules: they are that deployment's.
                if !replacement.holds_port(port)
                    && exposure.iter().any(|(step, result)| {
                        *step == ExposureStep::Iptables && *result == StepResult::Ok
                    })
                {
                    cleanup.port = Some(port);
                }
                exposure
            }
            Err(error) => {
                // The script may have stopped anywhere: tear the port's rules down too, unless
                // they are a parked deployment's.
                if !replacement.holds_port(port) {
                    cleanup.port = Some(port);
                }
                abandon_step(
                    &start_pb,
                    &done_style,
                    format!(
                        "{} → capsule  port {port} not opened",
                        style("✗").red().bold()
                    ),
                );
                return Err(error);
            }
        };
        stop_if_interrupted()?;
        let mut warnings = Vec::new();
        for (step, result) in exposure {
            match (step, result) {
                (
                    _,
                    StepResult::Ok
                    | StepResult::Absent
                    | StepResult::Inactive
                    | StepResult::Existing,
                ) => {}
                (ExposureStep::Ufw, StepResult::Failed(line)) => {
                    warnings.push(ufw_warning(&line, port, host));
                }
                (step, StepResult::Failed(line)) => {
                    abandon_step(
                        &start_pb,
                        &done_style,
                        format!(
                            "{} → capsule  port {port} not opened",
                            style("✗").red().bold()
                        ),
                    );
                    return Err(CliError::new(
                        E_DEPLOY_010,
                        exposure_failure_message(step, &line, port, &target),
                    ));
                }
            }
        }

        // ── 9.3. The unit keeps the capsule running from now on ──────────────────
        // Every check passed: the unit file takes its final form, with the port the capsule bound
        // pinned when the OS assigned it, and is enabled for boot. The running capsule carries on.
        if pins_port {
            capsule_command.port = Some(port);
        }
        // mur-roost first: the capsule's final unit binds to a unit that is enabled for boot too.
        if let Some(roost_port) = roost_port {
            let final_roost_unit = build_roost_unit(
                &deployment_id,
                &remote_deploy_dir,
                &remote_state_dir,
                &roost_capsule,
                roost_port,
                true,
            );
            if let Err(error) =
                target.exec_to_completion(&build_durable_command(&roost_unit, &final_roost_unit))
            {
                abandon_step(
                    &start_pb,
                    &done_style,
                    format!("{} → mur-roost  not enabled", style("✗").red().bold()),
                );
                return Err(error);
            }
            stop_if_interrupted()?;
        }
        let durable = build_durable_command(
            &unit,
            &build_final_unit(&deployment_id, &capsule_command, &remote_state_dir, port),
        );
        if let Err(error) = target.exec_to_completion(&durable) {
            abandon_step(
                &start_pb,
                &done_style,
                format!("{} → capsule  not enabled", style("✗").red().bold()),
            );
            return Err(error);
        }
        stop_if_interrupted()?;
        warnings.extend(restart_warnings);

        let public_url = door_url(&url_host, port);

        // ── 9.4. The capsule answers at the URL deploy reports ───────────────────
        // Checked from outside the host: the door answered on 127.0.0.1 there, but a cloud
        // firewall, a host firewall or the network between can still drop the port.
        activate_step(
            &start_pb,
            &spinner_style,
            match reach_check {
                Some(_) => format!("→ checking {public_url} with --reach-check..."),
                None => format!("→ checking {public_url} from this machine..."),
            },
        );
        let reached =
            match reach_check {
                Some(command) => run_reach_check(command, &public_url, &url_host, port).map_err(
                    |(ended, stderr)| Unreached::Command {
                        command,
                        ended,
                        stderr,
                    },
                ),
                None => probe_reach(&public_url).map_err(Unreached::Probe),
            };
        stop_if_interrupted()?;
        if let Err(unreached) = reached {
            abandon_step(
                &start_pb,
                &done_style,
                format!(
                    "{} → capsule  not reachable at {public_url}",
                    style("✗").red().bold()
                ),
            );
            return Err(CliError::new(
                E_DEPLOY_015,
                unreachable_message(host, &url_host, port, &public_url, &unreached, &warnings),
            ));
        }

        // ── 9.5. Mark the deployment as complete on the host ───────────────────
        // The deploy's last command on the host, into its own ledger entry, never the capsule's
        // work folder: the next deploy's probe reads the port and --host here. A failure fails the
        // deploy, and the cleanup removes the entry with whatever was written.
        let marker = serde_json::to_string(&Deployed {
            deployment_id: &deployment_id,
            host,
            port,
            url: &public_url,
        })
        .map_err(|e| CliError::new(E_IO_003, format!("serialising the deployment: {e}")))?;
        let marked = match build_host_marker_command(&deployment_id, &marker) {
            Some(command) => target.exec_to_completion(&command).map(drop),
            None => Err(CliError::new(
                E_IO_003,
                format!("{deployment_id} is not a deployment id; no host marker was written"),
            )),
        };
        if let Err(error) = marked {
            abandon_step(
                &start_pb,
                &done_style,
                format!(
                    "{} → capsule  not marked on the host",
                    style("✗").red().bold()
                ),
            );
            return Err(error);
        }
        stop_if_interrupted()?;

        finish_step(
            &start_pb,
            &done_style,
            format!(
                "{} → capsule  started · port {port}",
                style("✓").green().bold()
            ),
        );
        // The port is on the network now, whatever the capsule bound: say who may call it. Warnings go
        // to stderr now; the token hint follows the deploy's output, once the record is written.
        let mut token_hints = Vec::new();
        for line in door_lines(&runtime_manifest, &public_url, ssh_user, host, elevation) {
            match line {
                DoorLine::Warning(warning) => warnings.push(warning),
                DoorLine::TokenHint(hint) => token_hints.push(hint),
            }
        }
        multi.suspend(|| {
            for warning in &warnings {
                capsule_runtime::report_eprintln!("{warning}");
            }
        });

        // ── 10. Persist deployment record ─────────────────────────────────────────
        // The last check: a signal after the record is written changes nothing.
        stop_if_interrupted()?;
        let record = DeploymentRecord {
            deployment_id: deployment_id.clone(),
            provider: "manual".to_string(),
            provider_vm_id: String::new(),
            provider_key_id: String::new(),
            region: String::new(),
            ip: host.to_string(),
            url: public_url.clone(),
            manifest_path: manifest_path.to_string_lossy().into_owned(),
            started_at: Utc::now().to_rfc3339(),
            status: "running".to_string(),
            ssh_user: ssh_user.to_string(),
            ssh_key: ssh_key_arg.map(|key| {
                std::path::absolute(key)
                    .unwrap_or_else(|_| key.to_path_buf())
                    .to_string_lossy()
                    .into_owned()
            }),
            host_key_fingerprint: Some(host_key.fingerprint.clone()),
        };
        append_deployment(record)?;
        // Recorded: the capsule stays up now, whatever happens to this process, and the parked
        // deployments are not put back.
        cleanup.armed = false;
        replacement.stage = ReplaceStage::Settled;
        Ok(Up {
            port,
            public_url,
            token_hints,
        })
    })();
    let Up {
        port,
        public_url,
        token_hints,
    } = match placed {
        Ok(up) => up,
        Err(error) => {
            return Err(failed_deploy_error(
                error,
                &mut cleanup,
                &mut staging_guard,
                &mut replacement,
            ))
        }
    };

    // ── 10.1. Tear down what --replace took over ──────────────────────────────
    // As `mur destroy` does, keeping what the deployments share and the rules of the port this
    // deployment now uses. Its lines come before the deploy's own output.
    if replace {
        multi.suspend(|| {
            replacement.tear_down(&deployment_id, &public_url, port, |line| {
                if json {
                    capsule_runtime::report_eprintln!("{line}");
                } else {
                    capsule_runtime::report_println!("{line}");
                }
            })
        })?;
    }

    // ── 11. Where the capsule is ──────────────────────────────────────────────
    // Every bar is finished; dropping the progress clears its line before stdout is written.
    drop(multi);
    let deployed = Deployed {
        deployment_id: &deployment_id,
        host,
        port,
        url: &public_url,
    };
    if json {
        let line = serde_json::to_string(&deployed)
            .map_err(|e| CliError::new(E_IO_003, format!("serialising the deployment: {e}")))?;
        capsule_runtime::report_println!("{line}");
        for hint in &token_hints {
            capsule_runtime::report_eprintln!("{hint}");
        }
        return Ok(());
    }
    if std::io::stdout().is_terminal() {
        for line in summary_box(
            &runtime_manifest.name,
            &deployed,
            deploy_start.elapsed().as_secs(),
        ) {
            capsule_runtime::report_println!("{line}");
        }
    } else {
        for line in plain_lines(&deployed) {
            capsule_runtime::report_println!("{line}");
        }
    }
    for hint in &token_hints {
        capsule_runtime::report_println!("{hint}");
    }
    Ok(())
}

/// The `E-DEPLOY-012` message for a deploy to `host`, which `existing` deployments already use.
fn host_taken_message(host: &str, existing: &[DeploymentRecord]) -> String {
    let mut message = format!("{host} already runs a deployment from this machine:");
    for record in existing {
        message.push_str(&format!("\n    {}  {}", record.deployment_id, record.url));
    }
    let first = &existing[0].deployment_id;
    message.push_str(&format!(
        "\n  remove it first with `mur destroy {first}`, or deploy with \
         `mur deploy run --replace` to tear it down and deploy in its place\n  nothing was sent \
         to {host}"
    ));
    message
}

/// The `E-DEPLOY-012` message for a deploy to `host`, which holds the deployments `on_target`;
/// `records` are this machine's, which say under which `--host` each was recorded here.
fn host_holds_message(
    host: &str,
    on_target: &[HostDeployment],
    records: &[DeploymentRecord],
) -> String {
    let mut message = format!("{host} already holds a deployment:");
    let mut destroyable = None;
    for deployment in on_target {
        let id = &deployment.deployment_id;
        let record = records.iter().find(|record| &record.deployment_id == id);
        let mut facts = vec![if deployment.running {
            "running".to_string()
        } else {
            "not running (stopped, failed or ended)".to_string()
        }];
        if !deployment.in_ledger {
            facts.push("made by a mur older than the host ledger".to_string());
        } else if !deployment.finished {
            facts.push("its deploy did not finish".to_string());
        }
        match deployment.port.or_else(|| record.and_then(record_port)) {
            Some(port) => facts.push(format!("port {port}")),
            None => facts.push("port unknown".to_string()),
        }
        if let Some(deployed_as) = &deployment.deployed_as {
            facts.push(format!("deployed as --host {deployed_as}"));
        }
        match record {
            Some(record) => {
                facts.push(format!("recorded on this machine under {}", record.ip));
                destroyable.get_or_insert(id);
            }
            None => facts.push("not recorded on this machine".to_string()),
        }
        message.push_str(&format!("\n    {id}  {}", facts.join(" · ")));
    }
    message.push_str(
        "\n  deploy with `mur deploy run --replace` to tear it down and deploy in its place",
    );
    if let Some(id) = destroyable {
        message.push_str(&format!(", or remove it first with `mur destroy {id}`"));
    }
    message.push_str(&format!("\n  nothing on {host} was changed"));
    message
}

/// Where a deploy put the capsule: what every output mode prints, and, in this field order, the
/// `--json` object and the host marker ([`build_host_marker_command`]).
#[derive(Debug, serde::Serialize)]
struct Deployed<'a> {
    deployment_id: &'a str,
    host: &'a str,
    port: u16,
    url: &'a str,
}

/// The lines a deploy prints when stdout is not a terminal: `url`, `port` and `deployment`, with
/// no styling.
fn plain_lines(deployed: &Deployed<'_>) -> [String; 3] {
    [
        format!("url:        {}", deployed.url),
        format!("port:       {}", deployed.port),
        format!("deployment: {}", deployed.deployment_id),
    ]
}

/// The summary box a deploy prints when stdout is a terminal: the capsule's name, then the `url`,
/// `port`, `deployment` and `time` rows.
fn summary_box(capsule_name: &str, deployed: &Deployed<'_>, elapsed_secs: u64) -> Vec<String> {
    let title = format!(
        "{}  {}",
        style("∞").green().bold(),
        style(capsule_name).cyan().bold()
    );
    let row =
        |label: &str, value: String| format!("{}  {value}", style(format!("{label:<10}")).dim());
    let rows = [
        title,
        String::new(),
        row("url", style(deployed.url).underlined().to_string()),
        row("port", deployed.port.to_string()),
        row("deployment", deployed.deployment_id.to_string()),
        row("time", format!("{elapsed_secs}s")),
    ];
    // measure_text_width strips ANSI codes, so styled rows pad to their visible width.
    let width = rows
        .iter()
        .map(|r| measure_text_width(r))
        .max()
        .unwrap_or(30);
    let bar = "─".repeat(width + 4);
    let mut lines = vec![format!("\n  ┌{bar}┐")];
    for r in &rows {
        let pad = " ".repeat(width - measure_text_width(r));
        lines.push(format!("  │  {r}{pad}  │"));
    }
    lines.push(format!("  └{bar}┘\n"));
    lines
}

/// What `E-DEPLOY-007` says happened, for the capsule whose door is on `port`.
fn describe_not_up(not_up: NotUp, port: &str) -> String {
    match not_up {
        NotUp::ExitedBeforeStartupLine => {
            "the capsule exited before printing its startup line".to_string()
        }
        NotUp::ExitedWhileSettling => format!(
            "the capsule printed its startup line, then exited within the {} s settle time",
            SETTLE.as_secs()
        ),
        NotUp::DoorDidNotAnswer => format!(
            "the capsule is running, but its door did not answer on 127.0.0.1:{port} on the \
             target within {} s",
            DOOR_PROBE_TIMEOUT.as_secs()
        ),
    }
}

/// One line `mur deploy` prints about the door it published.
#[derive(Debug, Clone, PartialEq, Eq)]
enum DoorLine {
    /// `W-SEC-032`, for stderr.
    Warning(String),
    /// The `door: bearer — …` line naming the command that reads a token on the target, for stdout.
    TokenHint(String),
}

/// What `mur deploy` says about who may call the capsule it published at `public_url`.
///
/// A manifest without `network.authentication` is `W-SEC-032`, since deploy publishes the
/// loopback-bound port through DNAT and no bind check ever sees it exposed. An authenticated one
/// is one line naming the `ssh … mur token` command that reads the newest live session's operator
/// token from its running record on the target: no token leaves the target, and the command keeps
/// working after every restart of the capsule, which mints the same tokens. The record lives under
/// root's `HOME`, so a sudo login's command runs `mur` through `sudo -H`.
fn door_lines(
    manifest: &RuntimeManifest,
    public_url: &str,
    ssh_user: &str,
    host: &str,
    elevation: Elevation,
) -> Vec<DoorLine> {
    if let Some(warning) = capsule_runtime::public_door_warning(
        manifest,
        capsule_runtime::DoorExposure::Published(public_url),
    ) {
        return vec![DoorLine::Warning(warning)];
    }
    let sudo = match elevation {
        Elevation::None => "",
        Elevation::Sudo => "sudo -H ",
    };
    vec![DoorLine::TokenHint(format!(
        "door: bearer — read a token on the target: ssh {ssh_user}@{host} {sudo}{REMOTE_MUR} token"
    ))]
}

#[cfg(test)]
mod tests {
    use std::fs;

    use murmur_artifact::RuntimeManifest;
    use tempfile::tempdir;

    use super::*;

    // ─── build_start_command ──────────────────────────────────────────────────

    const UNIT: &str = "mur-dep_0193ab.service";

    const ID: &str = "dep_0193ab";
    const STATE: &str = "/root/mur-abc123-state";
    const KEY: &str = "/root/mur-abc123-state/door.key";

    fn command(
        contained: bool,
        door_key_file: Option<&'static str>,
        port: Option<u16>,
    ) -> CapsuleCommand<'static> {
        CapsuleCommand {
            remote_deploy_dir: "/root/mur-abc123",
            remote_manifest: "/root/mur-abc123/murmur.yaml",
            accepts_contained_launch: contained,
            door_key_file,
            port,
            roost: None,
        }
    }

    fn start(contained: bool) -> String {
        build_start_command(UNIT, &build_first_unit(ID, &command(contained, None, None)))
    }

    #[test]
    fn start_script_passes_no_auto_pull_flag() {
        let script = start(true);
        assert!(
            !script.contains("--auto-pull"),
            "`mur run` has no --auto-pull flag; sending it makes the remote process \
             exit on argument parsing: {script}"
        );
    }

    #[test]
    fn start_script_uses_only_flags_mur_run_accepts() {
        let script = start(true);
        assert!(
            script.contains("mur run --manifest /root/mur-abc123/murmur.yaml"),
            "{script}"
        );
        assert!(script.contains("--workdir /root/mur-abc123"), "{script}");
        assert!(script.contains("--json"), "{script}");
        assert!(script.contains("--contained-launch"), "{script}");
        assert!(!script.contains("--unconfined"), "{script}");
    }

    /// The capsule runs as a system service of its own, never a child of the deploy's SSH session,
    /// never through a user manager and never as a scope. Its first unit file has no restart
    /// property; the final one keeps it running, comes back at boot with its port forwarded and
    /// marks an end on purpose. Neither holds an unescaped `$` or any `%`.
    #[test]
    fn the_unit_files_are_pinned_byte_for_byte() {
        let exec = "[ -f /root/mur-abc123/.env ] && set -a && . /root/mur-abc123/.env && set +a; \
                    exec /usr/local/bin/mur run --manifest /root/mur-abc123/murmur.yaml \
                    --workdir /root/mur-abc123 --json";
        let first = build_first_unit(ID, &command(true, Some(KEY), None));
        assert_eq!(
            first,
            format!(
                "[Unit]\nDescription=mur deploy capsule dep_0193ab\n\n[Service]\nType=exec\n\
                 Delegate=yes\nLimitNOFILE=65536\nWorkingDirectory=/root/mur-abc123\n\
                 Environment=HOME=/root\n\
                 StandardOutput=append:/root/mur-abc123/capsule.stdout\n\
                 StandardError=append:/root/mur-abc123/capsule.stderr\n\
                 ExecStart=/bin/sh -c '{exec} --contained-launch --door-key-file {KEY}'\n"
            )
        );
        let final_unit = build_final_unit(ID, &command(true, Some(KEY), Some(41873)), STATE, 41873);
        let rule = "-p tcp --dport 41873 -j DNAT --to-destination 127.0.0.1:41873";
        assert_eq!(
            final_unit,
            format!(
                "[Unit]\nDescription=mur deploy capsule dep_0193ab\n\
                 After=network-online.target\nWants=network-online.target\n\
                 StartLimitIntervalSec=300\nStartLimitBurst=5\n\
                 ConditionPathExists=!/root/mur-abc123-state/ended\n\
                 \n[Service]\nType=exec\nDelegate=yes\nLimitNOFILE=65536\n\
                 WorkingDirectory=/root/mur-abc123\nEnvironment=HOME=/root\n\
                 StandardOutput=append:/root/mur-abc123/capsule.stdout\n\
                 StandardError=append:/root/mur-abc123/capsule.stderr\n\
                 Restart=on-failure\nRestartSec=2\n\
                 ExecStartPre=-/bin/rm -f /root/mur-abc123-state/stop-requested\n\
                 ExecStartPre=-/bin/sh -c 'sysctl -w net.ipv4.conf.all.route_localnet=1 \
                 >/dev/null && {{ iptables -t nat -C PREROUTING {rule} 2>/dev/null \
                 || iptables -t nat -A PREROUTING {rule}; }}'\n\
                 ExecStart=/bin/sh -c '{exec} --contained-launch --door-key-file {KEY} \
                 --port 41873'\n\
                 ExecStop=/bin/sh -c '[ -n \"$$MAINPID\" ] && \
                 : > /root/mur-abc123-state/stop-requested; exit 0'\n\
                 ExecStopPost=/bin/sh -c 'if [ \"$$EXIT_CODE\" = exited ] && \
                 [ \"$$EXIT_STATUS\" = 0 ] && [ ! -e /root/mur-abc123-state/stop-requested ]; \
                 then : > /root/mur-abc123-state/ended; fi; \
                 rm -f /root/mur-abc123-state/stop-requested'\n\
                 \n[Install]\nWantedBy=multi-user.target\n"
            )
        );
        // `--door-key-file` and `--port` are each left out without a value; `--port` comes last.
        assert_eq!(
            build_exec_start(&command(false, None, None)),
            exec.to_string()
        );
        assert_eq!(
            build_exec_start(&command(false, None, Some(1))),
            format!("{exec} --port 1")
        );

        // A capsule that spawns: bound to its mur-roost, which it is told the address of after
        // the `.env` is sourced. The roost unit's first and final forms, port fixed in both.
        let roost = RoostBinding {
            unit: "mur-dep_0193ab-roost.service",
            port: 7701,
        };
        let spawning = |port| CapsuleCommand {
            roost: Some(roost),
            ..command(true, None, port)
        };
        let binding = "BindsTo=mur-dep_0193ab-roost.service\nAfter=mur-dep_0193ab-roost.service\n";
        let roost_exec = "[ -f /root/mur-abc123/.env ] && set -a && . /root/mur-abc123/.env && \
                          set +a; MURMUR_ROOST_URL=http://127.0.0.1:7701 \
                          exec /usr/local/bin/mur run --manifest /root/mur-abc123/murmur.yaml \
                          --workdir /root/mur-abc123 --json --contained-launch";
        assert_eq!(build_exec_start(&spawning(None)), roost_exec);
        let spawning_first = build_first_unit(ID, &spawning(None));
        assert_eq!(
            spawning_first,
            format!(
                "[Unit]\nDescription=mur deploy capsule dep_0193ab\n{binding}\n[Service]\n\
                 Type=exec\nDelegate=yes\nLimitNOFILE=65536\nWorkingDirectory=/root/mur-abc123\n\
                 Environment=HOME=/root\n\
                 StandardOutput=append:/root/mur-abc123/capsule.stdout\n\
                 StandardError=append:/root/mur-abc123/capsule.stderr\n\
                 ExecStart=/bin/sh -c '{roost_exec}'\n"
            )
        );
        let spawning_final = build_final_unit(ID, &spawning(Some(41873)), STATE, 41873);
        assert!(
            spawning_final.starts_with(&format!(
                "[Unit]\nDescription=mur deploy capsule dep_0193ab\n{binding}\
                 After=network-online.target\n"
            )),
            "{spawning_final}"
        );
        assert!(
            spawning_final.contains(&format!(
                "ExecStart=/bin/sh -c '{roost_exec} --port 41873'\n"
            )),
            "{spawning_final}"
        );
        let roost_first = build_roost_unit(
            ID,
            "/root/mur-abc123",
            STATE,
            "local/deployed-capsule",
            7701,
            false,
        );
        let roost_service = "\n[Service]\nType=exec\nWorkingDirectory=/root/mur-abc123\n\
                             Environment=HOME=/root\n\
                             StandardOutput=append:/root/mur-abc123/roost.stdout\n\
                             StandardError=append:/root/mur-abc123/roost.stderr\n";
        let roost_start = "ExecStart=/root/mur-abc123-state/mur-roost --port 7701 \
                           --registry-path /root/.murmur/artifacts \
                           --spawn-allow local/deployed-capsule\n";
        assert_eq!(
            roost_first,
            format!(
                "[Unit]\nDescription=mur deploy mur-roost dep_0193ab\n{roost_service}{roost_start}"
            )
        );
        let roost_final = build_roost_unit(
            ID,
            "/root/mur-abc123",
            STATE,
            "local/deployed-capsule",
            7701,
            true,
        );
        assert_eq!(
            roost_final,
            format!(
                "[Unit]\nDescription=mur deploy mur-roost dep_0193ab\n\
                 Wants=mur-dep_0193ab.service\n\
                 After=network-online.target\nWants=network-online.target\n\
                 StartLimitIntervalSec=300\nStartLimitBurst=5\n{roost_service}\
                 Restart=on-failure\nRestartSec=2\n{roost_start}\
                 \n[Install]\nWantedBy=multi-user.target\n"
            )
        );
        assert_eq!(
            deploy_roost_unit_name("dep_0193ab"),
            "mur-dep_0193ab-roost.service"
        );

        let units = [
            first.clone(),
            final_unit.clone(),
            build_first_unit(ID, &command(false, None, Some(65535))),
            spawning_first,
            spawning_final,
            roost_first,
            roost_final,
        ];
        for unit in &units {
            assert!(!unit.contains('%'), "{unit}");
            assert!(!unit.replace("$$", "").contains('$'), "{unit}");
            for word in ["--user", "--scope", "nohup", "mdt1."] {
                assert!(!unit.contains(word), "{word} in {unit}");
            }
        }

        // Written through a temporary file, reloaded, then started or enabled.
        let written = |then: &str, text: &str| {
            format!(
                "printf '%s' {} > /etc/systemd/system/.mur-dep_0193ab.service.new \
                 && mv -f /etc/systemd/system/.mur-dep_0193ab.service.new \
                 /etc/systemd/system/mur-dep_0193ab.service && systemctl daemon-reload \
                 && systemctl {then} mur-dep_0193ab.service",
                shell_quote(text)
            )
        };
        assert_eq!(build_start_command(UNIT, &first), written("start", &first));
        assert_eq!(
            build_durable_command(UNIT, &final_unit),
            written("enable", &final_unit)
        );
        // A root login sends it as built; a sudo login wraps it whole, its single quotes escaped.
        let start = build_start_command(UNIT, &first);
        assert_eq!(Elevation::None.apply(&start), start);
        assert_eq!(
            Elevation::Sudo.apply(&start),
            format!("sudo -n -H -- sh -c {}", shell_quote(&start))
        );

        let unit = deploy_unit_name("dep_0193ab");
        assert_eq!(unit, "mur-dep_0193ab.service");
        assert!(!unit.starts_with("murmur-"), "{unit}");
        assert_eq!(
            unit_file_path(&unit),
            "/etc/systemd/system/mur-dep_0193ab.service"
        );
        assert_eq!(
            remote_deploy_dir("dep_abc1234567890abcdef1234567890ab"),
            "/root/mur-7890ab"
        );
        assert_eq!(
            remote_state_dir("dep_abc1234567890abcdef1234567890ab"),
            "/root/mur-7890ab-state"
        );
    }

    /// The checks deploy runs on the target around the start, and how it reads each answer.
    #[test]
    fn the_target_checks_are_pinned_and_read_from_their_last_line() {
        assert_eq!(
            build_systemd_probe(),
            "[ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1 && echo systemd \
             || echo none"
        );
        assert!(read_systemd_probe("motd\nsystemd\n"));
        assert!(!read_systemd_probe("none\n"));
        assert!(!read_systemd_probe(""));

        assert_eq!(
            build_binary_probe(),
            "f=/usr/local/bin/mur; if [ -f \"$f\" ] && [ ! -L \"$f\" ] && [ -O \"$f\" ] \
             && [ \"$(stat -c %a \"$f\" 2>/dev/null)\" = 755 ] \
             && s=$(sha256sum \"$f\" 2>/dev/null) && [ -n \"$s\" ]; \
             then printf 'mur-sha256 %s\\n' \"${s%% *}\"; else echo 'mur-sha256 none'; fi"
        );
        let hex = "0123456789abcdef".repeat(4);
        for (stdout, read) in [
            (format!("motd\nmur-sha256 {hex}\n"), Some(hex.as_str())),
            ("mur-sha256 none\n".to_string(), None),
            (String::new(), None),
            (format!("mur-sha256 {}\n", &hex[1..]), None),
            (format!("mur-sha256 {}\n", hex.to_uppercase()), None),
            (format!("mur-sha256 {}\n", "g".repeat(64)), None),
            (format!("mur-sha256 {hex} extra\n"), None),
        ] {
            assert_eq!(read_binary_probe(&stdout).as_deref(), read, "{stdout:?}");
        }

        assert_eq!(
            build_startup_wait("/root/mur-abc123", UNIT),
            "f=/root/mur-abc123/capsule.stdout; end=$(( $(date +%s) + 120 )); \
             first() { [ \"$(wc -l 2>/dev/null < \"$f\" || echo 0)\" -ge 1 ] && head -n 1 \"$f\"; }; \
             while :; do \
             l=$(first) && { printf 'line %s\\n' \"$l\"; exit 0; }; \
             systemctl is-active --quiet mur-dep_0193ab.service || { l=$(first) && printf 'line %s\\n' \"$l\" || echo exited; exit 0; }; \
             [ $(date +%s) -ge $end ] && { echo timeout; exit 0; }; \
             sleep 0.2; done"
        );
        assert_eq!(
            read_startup_wait("line {\"url\":\"http://127.0.0.1:4100\"}\n"),
            StartupWait::Line("{\"url\":\"http://127.0.0.1:4100\"}".to_string())
        );
        assert_eq!(read_startup_wait("exited\n"), StartupWait::Exited);
        assert_eq!(read_startup_wait("timeout\n"), StartupWait::Timeout);
        assert_eq!(read_startup_wait(""), StartupWait::Exited);

        assert_eq!(
            build_settle_check(UNIT),
            "end=$(( $(date +%s) + 5 )); \
             while [ $(date +%s) -lt $end ]; do \
             systemctl is-active --quiet mur-dep_0193ab.service || { echo exited; exit 0; }; \
             sleep 0.2; done; \
             systemctl is-active --quiet mur-dep_0193ab.service && echo active || echo exited"
        );
        assert!(read_settle_check("active\n"));
        assert!(!read_settle_check("exited\n"));
        assert!(!read_settle_check(""));

        assert_eq!(
            build_door_probe("4100"),
            "timeout 5 bash -c 'exec 3<>/dev/tcp/127.0.0.1/4100 && \
             printf \"GET /.well-known/agent-card.json HTTP/1.0\\r\\nHost: 127.0.0.1\\r\\n\\r\\n\" >&3 && \
             head -c 5 <&3' 2>/dev/null; true"
        );
        assert!(read_door_probe("HTTP/"));
        assert!(!read_door_probe(""));

        assert_eq!(
            build_stderr_tail("/root/mur-abc123"),
            "tail -n 20 /root/mur-abc123/capsule.stderr 2>/dev/null; true"
        );
        assert_eq!(
            build_log_tail("/root/mur-abc123", ROOST_STDERR),
            "tail -n 20 /root/mur-abc123/roost.stderr 2>/dev/null; true"
        );

        // A capsule that spawns: its mur-roost's port, then whether the daemon answers.
        assert_eq!(
            build_roost_port_pick(),
            "for p in $(seq 7700 7799 | shuf); do \
             timeout 1 bash -c \"exec 3<>/dev/tcp/127.0.0.1/$p\" 2>/dev/null; \
             [ $? = 1 ] && { echo \"port $p\"; exit 0; }; done; echo none"
        );
        for (stdout, read) in [
            ("motd\nport 7701\n", Some(7701)),
            ("port 7799\n", Some(7799)),
            ("none\n", None),
            ("port 7800\n", None),
            ("port 80\n", None),
            ("port seven\n", None),
            ("", None),
        ] {
            assert_eq!(read_roost_port_pick(stdout), read, "{stdout:?}");
        }
        assert_eq!(
            build_roost_readiness(7701, "mur-dep_0193ab-roost.service"),
            "end=$(( $(date +%s) + 15 )); while :; do \
             timeout 2 bash -c 'exec 3<>/dev/tcp/127.0.0.1/7701 && \
             printf \"GET /health HTTP/1.0\\r\\nHost: 127.0.0.1\\r\\n\\r\\n\" >&3 && \
             head -n 1 <&3' 2>/dev/null | grep -q '^HTTP/1\\.[01] 200' && \
             systemctl is-active --quiet mur-dep_0193ab-roost.service && { echo ready; exit 0; }; \
             systemctl is-active --quiet mur-dep_0193ab-roost.service || { echo exited; exit 0; }; \
             [ $(date +%s) -ge $end ] && { echo timeout; exit 0; }; \
             sleep 0.2; done"
        );
        for (stdout, read) in [
            ("motd\nready\n", RoostReadiness::Ready),
            ("exited\n", RoostReadiness::Exited),
            ("timeout\n", RoostReadiness::Timeout),
            ("Connection closed\n", RoostReadiness::Exited),
            ("", RoostReadiness::Exited),
        ] {
            assert_eq!(read_roost_readiness(stdout), read, "{stdout:?}");
        }

        assert_eq!(
            build_host_deployments_probe(),
            concat!(
                "units=$(systemctl list-units --all --plain --no-legend --type=service ",
                "'mur-dep_*.service') || exit 0; ",
                "for u in $(printf '%s\\n' \"$units\" ",
                "| awk '{ for (i = 1; i <= NF; i++) if ($i ~ /^mur-dep_.*[.]service$/) ",
                "{ print $i; break } }'); do ",
                "wd=$(systemctl show -p WorkingDirectory --value \"$u\" 2>/dev/null); ",
                "case \"$wd\" in /root/mur-*) ",
                "st=$(systemctl show -p ActiveState --value \"$u\" 2>/dev/null); ",
                "printf 'unit %s %s\\n' \"$u\" \"${st:-unknown}\" ;; esac; done; ",
                "for f in /etc/systemd/system/mur-dep_*.service; do ",
                "[ -f \"$f\" ] && [ ! -L \"$f\" ] && grep -q '^WorkingDirectory=/root/mur-' \"$f\" ",
                "&& printf 'unit-file %s\\n' \"${f##*/}\"; done; ",
                "for e in /root/.murmur-deploy/dep_*; do [ -d \"$e\" ] && [ ! -L \"$e\" ] || continue; ",
                "n=${e##*/}; printf 'entry %s\\n' \"$n\"; ",
                "[ -f \"$e/ufw-port\" ] && [ ! -L \"$e/ufw-port\" ] ",
                "&& printf 'ufw-port %s %s\\n' \"$n\" \"$(head -n 1 \"$e/ufw-port\")\"; ",
                "[ -f \"$e/deployment.json\" ] && [ ! -L \"$e/deployment.json\" ] ",
                "&& printf 'marker %s %s\\n' \"$n\" \"$(tr '\\n' ' ' < \"$e/deployment.json\")\"; ",
                "done; echo mur-deployments-listed",
            )
        );
        let id = |n: u8| format!("dep_{}{n:02x}", "0193ab00000000000000000000c0ff");
        let found = |n: u8, running: bool, port: Option<u16>, finished: bool, in_ledger: bool| {
            HostDeployment {
                deployment_id: id(n),
                running,
                port,
                deployed_as: finished.then(|| "example.com".to_string()),
                url: port
                    .filter(|_| finished)
                    .map(|port| format!("http://example.com:{port}")),
                finished,
                in_ledger,
            }
        };
        let marker = |n: u8, port: u16| {
            format!(
                "marker {} {{\"deployment_id\":\"{}\",\"host\":\"example.com\",\"port\":{port}, \
                 \"url\":\"http://example.com:{port}\"}} ",
                id(n),
                id(n)
            )
        };
        let cases: Vec<(&str, String, Vec<HostDeployment>)> = vec![
            (
                "a ledger entry with its marker: a deploy that succeeded, the marker's port",
                format!(
                    "unit mur-{}.service active\nentry {}\nufw-port {} 4100\n{}\n",
                    id(1),
                    id(1),
                    id(1),
                    marker(1, 4200)
                ),
                vec![found(1, true, Some(4200), true, true)],
            ),
            (
                "a ledger entry with only ufw-port: a deploy that did not finish",
                format!("entry {}\nufw-port {} 4300\n", id(2), id(2)),
                vec![found(2, false, Some(4300), false, true)],
            ),
            (
                "a bare ledger entry: its port is unknown",
                format!("entry {}\n", id(3)),
                vec![found(3, false, None, false, true)],
            ),
            (
                "a unit file alone: a deployment by a mur that kept no ledger",
                format!("unit-file mur-{}.service\n", id(4)),
                vec![found(4, false, None, false, false)],
            ),
            (
                "loaded units: running in four states, not running in every other",
                [
                    (5, "active"),
                    (6, "activating"),
                    (7, "reloading"),
                    (8, "deactivating"),
                    (9, "inactive"),
                    (10, "failed"),
                    (11, "unknown"),
                ]
                .iter()
                .map(|(n, state)| format!("unit mur-{}.service {state}\n", id(*n)))
                .collect(),
                [(5, true), (6, true), (7, true), (8, true)]
                    .into_iter()
                    .chain([(9, false), (10, false), (11, false)])
                    .map(|(n, running)| found(n, running, None, false, false))
                    .collect(),
            ),
            (
                "only a -roost unit, active, and its file: the deployment, not running",
                format!(
                    "unit mur-{}-roost.service active\nunit-file mur-{}-roost.service\n",
                    id(12),
                    id(12)
                ),
                vec![found(12, false, None, false, false)],
            ),
            (
                "a marker naming another id is ignored; the entry still counts",
                format!(
                    "entry {}\nmarker {} {{\"deployment_id\":\"{}\",\"port\":22,\"host\":\"x\"}}\n",
                    id(13),
                    id(13),
                    id(14)
                ),
                vec![found(13, false, None, false, true)],
            ),
            (
                "names that are no deployment id, motd and unreadable lines are skipped",
                format!(
                    "Welcome to the host\n\
                     unit nginx.service active\n\
                     unit mur-dep_x;rm.service active\n\
                     unit mur-dep_0193AB00000000000000000000C0FF01.service active\n\
                     unit mur-{}.service\n\
                     unit-file mur-dep_01.service\n\
                     entry dep_../../etc\n\
                     entry {}x\n\
                     ufw-port {} not-a-port\n\
                     marker {} {{not json}}\n",
                    id(15),
                    id(16),
                    id(17),
                    id(18)
                ),
                vec![],
            ),
            ("nothing on the host", String::new(), vec![]),
        ];
        for (name, listing, expected) in cases {
            let answer = format!("{listing}{HOST_DEPLOYMENTS_END}\n");
            assert_eq!(
                read_host_deployments_probe(&answer),
                Some(expected),
                "{name}"
            );
        }
        // No closing line: an empty answer, a dropped connection, a script cut short.
        for answer in [
            String::new(),
            "\n\n".to_string(),
            format!("entry {}\n", id(1)),
            format!("{HOST_DEPLOYMENTS_END}\nentry {}\n", id(1)),
        ] {
            assert_eq!(read_host_deployments_probe(&answer), None, "{answer:?}");
        }

        assert_eq!(
            build_host_marker_command(&id(1), "{\"port\":4100,\"host\":\"it's\"}").as_deref(),
            Some(concat!(
                "L=/root/.murmur-deploy; e=\"$L\"/dep_0193ab00000000000000000000c0ff01; ",
                "[ ! -L \"$L\" ] && [ -d \"$e\" ] && [ ! -L \"$e\" ] ",
                "&& t=$(mktemp \"$e/.deployment.XXXXXXXXXX\") ",
                "&& printf '%s\\n' '{\"port\":4100,\"host\":\"it'\\''s\"}' > \"$t\" ",
                "&& chmod 600 \"$t\" && mv -fT \"$t\" \"$e/deployment.json\"",
            ))
        );
        // Only a deployment id reaches the marker's path.
        for bad in [
            "../etc/passwd",
            "dep_",
            "dep_a/b",
            "dep_0193ab00000000000000000000c0ff0",
            "dep_0193AB00000000000000000000C0FF01",
            "",
        ] {
            assert_eq!(build_host_marker_command(bad, "{}"), None, "{bad:?}");
        }
    }

    #[test]
    fn the_stderr_quote_puts_error_lines_first_and_keeps_each_line_whole() {
        let many: String = (1..=30).map(|n| format!("line {n}\n")).collect();
        let long = "é".repeat(500);
        let mixed = "warning[W-1]: a\nerror[E-1]: b\nwarning[W-2]: c\nerror[E-2]: d\n";
        let indented = "plain\n  error[E-1]: indented\n";
        let note = "note: error[E-1] is not an error line\nerror[E-2]: is\n";
        // Over the budget: a whole error line, then a filler line that passes it.
        let filler = "x".repeat(STDERR_QUOTE_CHARS);
        let over = format!("{filler}\nerror[E-1]: kept whole\ntail\n");
        let error_chars = "error[E-1]: kept whole".chars().count();
        let shown = STDERR_QUOTE_CHARS - error_chars;
        let cut = vec![
            "error[E-1]: kept whole".to_string(),
            format!(
                "{} … ({} more characters not shown)",
                "x".repeat(shown),
                error_chars + "tail".len()
            ),
        ];
        let lines = |lines: &[&str]| lines.iter().map(|l| l.to_string()).collect::<Vec<_>>();
        for (row, stderr, expected) in [
            (
                "last 20 of 30",
                many.as_str(),
                (11..=30).map(|n| format!("line {n}")).collect::<Vec<_>>(),
            ),
            ("trailing blanks", "one\n\n\n", lines(&["one"])),
            ("empty", "", Vec::new()),
            ("a long line whole", long.as_str(), vec![long.clone()]),
            (
                "errors first, each group in order",
                mixed,
                lines(&[
                    "error[E-1]: b",
                    "error[E-2]: d",
                    "warning[W-1]: a",
                    "warning[W-2]: c",
                ]),
            ),
            (
                "an indented error line",
                indented,
                lines(&["  error[E-1]: indented", "plain"]),
            ),
            (
                "error[ inside a line",
                note,
                lines(&["error[E-2]: is", "note: error[E-1] is not an error line"]),
            ),
            ("over the budget, cut once", over.as_str(), cut),
        ] {
            assert_eq!(stderr_quote(stderr), expected, "{row}");
        }
    }

    #[test]
    fn the_binary_steps_say_where_mur_came_from_and_whether_it_was_sent() {
        let resolve = |source, size| mur_resolve_text(source, "0.9.1", size);
        for (row, text, expected) in [
            (
                "explicit, pending",
                resolve(MurSource::Explicit, None),
                "mur binary  from --mur-binary",
            ),
            (
                "explicit, done",
                resolve(MurSource::Explicit, Some(31_000_000)),
                "mur binary  31 MB  from --mur-binary",
            ),
            (
                "cached, pending",
                resolve(MurSource::Cached, None),
                "mur v0.9.1",
            ),
            (
                "cached, done",
                resolve(MurSource::Cached, Some(31_000_000)),
                "mur v0.9.1  cached",
            ),
            (
                "download, pending",
                resolve(MurSource::Download, None),
                "↓ mur v0.9.1",
            ),
            (
                "download, done",
                resolve(MurSource::Download, Some(31_000_000)),
                "↓ mur v0.9.1  31 MB",
            ),
            (
                "upload pending",
                mur_upload_text(MurUpload::Pending),
                "mur binary  to the host",
            ),
            (
                "upload skipped",
                mur_upload_text(MurUpload::Unchanged),
                "mur binary  unchanged, not uploaded",
            ),
            (
                "upload sent",
                mur_upload_text(MurUpload::Sent(31_000_000)),
                "↑ mur binary  31 MB",
            ),
            (
                "upload failed",
                mur_upload_text(MurUpload::Failed),
                "↑ mur binary  failed",
            ),
        ] {
            assert_eq!(text, expected, "{row}");
        }
    }

    #[test]
    fn the_contained_launch_probe_is_pinned_and_read_from_its_last_line() {
        assert_eq!(
            build_contained_launch_probe(REMOTE_MUR),
            "/usr/local/bin/mur run --contained-launch --help >/dev/null 2>&1 \
             && echo accepted || echo refused"
        );
        assert_eq!(
            build_port_probe(REMOTE_MUR),
            "/usr/local/bin/mur run --port 1 --help >/dev/null 2>&1 \
             && echo accepted || echo refused"
        );
        assert_eq!(
            build_door_key_probe(REMOTE_MUR, KEY),
            "/usr/local/bin/mur run --door-key-file /root/mur-abc123-state/door.key --help \
             >/dev/null 2>&1 && echo accepted || echo refused"
        );
        assert!(read_mur_run_probe("accepted\n"));
        assert!(read_mur_run_probe("motd\naccepted\n\n"));
        assert!(!read_mur_run_probe("refused\n"));
        assert!(!read_mur_run_probe(""));
        assert!(!read_mur_run_probe("accepted\nrefused\n"));
    }

    /// A stand-in target `mur` that, like clap, exits 2 on a flag it does not know: one that
    /// predates `--contained-launch` and one that knows it. Each is probed, and the `mur run`
    /// command of the start script built from the answer is run against it.
    #[cfg(unix)]
    #[test]
    fn a_target_mur_that_predates_contained_launch_still_starts() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let stand_in = |name: &str, known: &str| {
            let path = dir.path().join(name);
            std::fs::write(
                &path,
                format!(
                    "#!/bin/sh\n\
                     for arg in \"$@\"; do\n\
                     case \"$arg\" in\n\
                     run|--help|--manifest|--workdir|--json{known}) ;;\n\
                     --*) echo \"error: unexpected argument '$arg' found\" >&2; exit 2 ;;\n\
                     esac\n\
                     done\n"
                ),
            )
            .unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path.display().to_string()
        };
        let sh = |command: &str| {
            std::process::Command::new("sh")
                .arg("-c")
                .arg(command)
                .output()
                .unwrap()
        };
        for (mur, expect_accepted) in [
            (stand_in("mur-old", ""), false),
            (stand_in("mur-new", "|--contained-launch"), true),
        ] {
            let probe = sh(&build_contained_launch_probe(&mur));
            let accepted = read_mur_run_probe(&String::from_utf8_lossy(&probe.stdout));
            assert_eq!(accepted, expect_accepted, "{mur}");
            let unit = build_first_unit(
                ID,
                &CapsuleCommand {
                    remote_deploy_dir: "/srv/dep",
                    remote_manifest: "/srv/dep/murmur.yaml",
                    accepts_contained_launch: accepted,
                    door_key_file: None,
                    port: None,
                    roost: None,
                },
            );
            assert_eq!(unit.contains("--contained-launch"), accepted, "{unit}");
            let run = unit
                .lines()
                .find_map(|line| line.strip_prefix("ExecStart=/bin/sh -c '"))
                .and_then(|rest| rest.strip_suffix('\''))
                .map(|run| run.replacen(REMOTE_MUR, &mur, 1))
                .expect("the unit's ExecStart runs mur under /bin/sh -c");
            let started = sh(&run);
            assert!(
                started.status.success(),
                "{run}: {}",
                String::from_utf8_lossy(&started.stderr)
            );
        }
    }

    // ─── opening the port ─────────────────────────────────────────────────────

    /// The exposure script is pinned, and its reader turns each answer into per-step results that
    /// stop at the first failed `route_localnet` or `iptables` step; anything missing or unreadable
    /// is a failure of the first step without its line.
    #[test]
    fn the_exposure_script_is_pinned_and_read_step_by_step() {
        let first_line = |word: &str| {
            format!("printf \"{word} failed %s\\n\" \"$(printf \"%s\\n\" \"$out\" | head -n 1)\"")
        };
        let rule = "-p tcp --dport 9000 -j DNAT --to-destination 127.0.0.1:9000";
        let ledger = "/root/.murmur-deploy";
        let id = "dep_0193ab00000000000000000000abc123";
        assert_eq!(
            build_exposure_script(9000, id),
            format!(
                "v=$(sysctl -n net.ipv4.conf.all.route_localnet 2>/dev/null); \
                 case \"$v\" in ''|1|*[!0-9]*) ;; *) [ -e {ledger}/host/route_localnet ] \
                 || printf '%s\\n' \"$v\" > {ledger}/host/route_localnet 2>/dev/null ;; esac; \
                 out=$(sysctl -w net.ipv4.conf.all.route_localnet=1 2>&1) && echo route_localnet ok \
                 || {{ {}; exit 0; }}; \
                 out=$(iptables -t nat -C PREROUTING {rule} 2>/dev/null \
                 || iptables -t nat -A PREROUTING {rule} 2>&1) && echo iptables ok \
                 || {{ {}; exit 0; }}; \
                 if ! command -v ufw >/dev/null 2>&1; then echo ufw absent; \
                 elif ! out=$(LC_ALL=C ufw status 2>&1); then {}; \
                 elif [ \"$(printf '%s\\n' \"$out\" | head -n 1)\" != 'Status: active' ]; then \
                 echo ufw inactive; \
                 elif out=$(LC_ALL=C ufw allow 9000/tcp 2>&1); then \
                 case \"$out\" in *'Skipping adding existing rule'*) echo ufw existing ;; \
                 *) printf '%s\\n' 9000 > {ledger}/{id}/ufw-port; echo ufw ok ;; esac; \
                 else {}; fi; exit 0",
                first_line("route_localnet"),
                first_line("iptables"),
                first_line("ufw"),
                first_line("ufw"),
            )
        );

        use ExposureStep::{Iptables, RouteLocalnet, Ufw};
        use StepResult::{Absent, Existing, Failed, Inactive, Ok};
        let failed = |line: &str| Failed(line.to_string());
        for (stdout, expected) in [
            (
                "route_localnet ok\niptables ok\nufw ok\n",
                vec![(RouteLocalnet, Ok), (Iptables, Ok), (Ufw, Ok)],
            ),
            (
                "route_localnet failed sysctl: permission denied on key\n",
                vec![(RouteLocalnet, failed("sysctl: permission denied on key"))],
            ),
            (
                "motd\nroute_localnet ok\niptables failed iptables v1.8: can't initialize\n",
                vec![
                    (RouteLocalnet, Ok),
                    (Iptables, failed("iptables v1.8: can't initialize")),
                ],
            ),
            (
                "route_localnet ok\niptables ok\nufw failed ERROR: You need to be root\n",
                vec![
                    (RouteLocalnet, Ok),
                    (Iptables, Ok),
                    (Ufw, failed("ERROR: You need to be root")),
                ],
            ),
            (
                "route_localnet ok\niptables ok\nufw absent\n",
                vec![(RouteLocalnet, Ok), (Iptables, Ok), (Ufw, Absent)],
            ),
            (
                "route_localnet ok\niptables ok\nufw inactive\n",
                vec![(RouteLocalnet, Ok), (Iptables, Ok), (Ufw, Inactive)],
            ),
            (
                "route_localnet ok\niptables ok\nufw existing\n",
                vec![(RouteLocalnet, Ok), (Iptables, Ok), (Ufw, Existing)],
            ),
            (
                "route_localnet inactive\n",
                vec![(
                    RouteLocalnet,
                    failed("unreadable answer: route_localnet inactive"),
                )],
            ),
            (
                "",
                vec![(
                    RouteLocalnet,
                    failed("no route_localnet line; the target printed nothing"),
                )],
            ),
            (
                "route_localnet ok\niptables maybe\n",
                vec![
                    (RouteLocalnet, Ok),
                    (Iptables, failed("unreadable answer: iptables maybe")),
                ],
            ),
            (
                "route_localnet ok\niptables ok\n",
                vec![
                    (RouteLocalnet, Ok),
                    (Iptables, Ok),
                    (
                        Ufw,
                        failed("no ufw line; the target printed: route_localnet ok | iptables ok"),
                    ),
                ],
            ),
            (
                "route_localnet failed\n",
                vec![(RouteLocalnet, failed("(no output)"))],
            ),
        ] {
            assert_eq!(read_exposure_script(stdout), expected, "{stdout:?}");
        }
    }

    // ─── precompile on the target ─────────────────────────────────────────────

    #[test]
    fn the_compile_and_the_start_script_share_one_env_prefix() {
        let prefix = remote_env_prefix("/root/mur-abc123");
        assert_eq!(
            prefix,
            "[ -f /root/mur-abc123/.env ] && set -a && . /root/mur-abc123/.env && set +a; "
        );
        let start = build_exec_start(&command(true, None, None));
        let compile = build_precompile_command(
            "/root/mur-abc123",
            &["/root/.murmur/artifacts/local/a/0.1.0/a-0.1.0.mur.zip".to_string()],
        );
        assert!(start.starts_with(&prefix), "{start}");
        assert!(compile.starts_with(&prefix), "{compile}");
    }

    fn staged(name: &str, version: &str) -> StagedArtifact {
        StagedArtifact {
            name: ArtifactName::parse(name).unwrap(),
            version: version.to_string(),
            bytes: Vec::new(),
            sha256: String::new(),
        }
    }

    #[test]
    fn a_payload_uploads_under_its_scope_and_bare_name() {
        assert_eq!(
            remote_payload_path(&staged("murmur/tool-git", "0.2.0")),
            "/root/.murmur/artifacts/murmur/tool-git/0.2.0/tool-git-0.2.0.mur.zip"
        );
    }

    #[test]
    fn the_compile_command_names_every_payload_under_the_start_scripts_workdir() {
        let paths = [
            remote_payload_path(&staged("local/a", "0.1.0")),
            remote_payload_path(&staged("murmur/b", "1.2.3")),
        ];
        assert_eq!(
            build_precompile_command("/root/mur-abc123", &paths),
            "[ -f /root/mur-abc123/.env ] && set -a && . /root/mur-abc123/.env && set +a; \
             /usr/local/bin/mur precompile --json --workdir /root/mur-abc123 \
             /root/.murmur/artifacts/local/a/0.1.0/a-0.1.0.mur.zip \
             /root/.murmur/artifacts/murmur/b/1.2.3/b-1.2.3.mur.zip"
        );
        let start = start(true);
        assert!(start.contains(" --workdir /root/mur-abc123 "), "{start}");
    }

    fn report_line(outcomes: &[(Option<&str>, &str)], ceiling: u64) -> String {
        let artifacts: Vec<serde_json::Value> = outcomes
            .iter()
            .enumerate()
            .map(|(i, (label, outcome))| {
                let (name, version) = match label.and_then(|l| l.split_once('@')) {
                    Some((name, version)) => (Some(name), Some(version)),
                    None => (None, None),
                };
                serde_json::json!({
                    "path": format!("/root/.murmur/artifacts/{i}.mur.zip"),
                    "name": name,
                    "version": version,
                    "outcome": outcome,
                })
            })
            .collect();
        serde_json::json!({
            "mur_version": "0.4.0",
            "decompression_ceiling": ceiling,
            "artifacts": artifacts,
        })
        .to_string()
    }

    #[test]
    fn a_clean_report_under_the_same_ceiling_warns_nothing() {
        let stdout = report_line(
            &[
                (Some("echo-tool@0.1.0"), "compiled"),
                (Some("skill@0.1.0"), "not_wasm"),
                (Some("driver@0.1.0"), "already_stored"),
            ],
            524_288_000,
        );
        let report = read_precompile_report(&format!("{stdout}\n\n")).unwrap();
        assert_eq!(report.artifacts.len(), 3);
        assert!(precompile_warnings(Some(&report), "", 524_288_000).is_empty());
    }

    #[test]
    fn a_failed_entry_is_named_in_one_w_deploy_001() {
        let stdout = report_line(
            &[
                (Some("echo-tool@0.1.0"), "compiled"),
                (Some("broken-tool@0.2.0"), "failed"),
                (None, "failed"),
            ],
            524_288_000,
        );
        let report = read_precompile_report(&stdout).unwrap();
        let warnings = precompile_warnings(Some(&report), "", 524_288_000);
        assert_eq!(
            warnings,
            [
                "warning[W-DEPLOY-001]: the target could not precompile broken-tool@0.2.0, \
              /root/.murmur/artifacts/2.mur.zip; the capsule compiles them on its first launch"
            ]
        );
    }

    #[test]
    fn no_report_and_a_failed_exit_is_the_skipped_w_deploy_001() {
        let stdout = "Usage: mur <COMMAND>\n";
        let stderr = "\nerror: unrecognized subcommand 'precompile'\n\nUsage: mur <COMMAND>\n";
        let report = read_precompile_report(stdout);
        assert!(report.is_none());
        assert_eq!(
            precompile_warnings(report.as_ref(), stderr, 524_288_000),
            ["warning[W-DEPLOY-001]: the target did not precompile \
              (error: unrecognized subcommand 'precompile'); \
              the capsule compiles its artifacts on its first launch"]
        );
    }

    #[test]
    fn a_long_error_line_is_cut_at_a_character_boundary() {
        let stderr = "é".repeat(500);
        let [warning] = &precompile_warnings(None, &stderr, 524_288_000)[..] else {
            panic!("one warning");
        };
        assert!(warning.contains(&"é".repeat(200)), "{warning}");
        assert!(!warning.contains(&"é".repeat(201)), "{warning}");
    }

    #[test]
    fn a_different_target_ceiling_is_one_w_deploy_002_naming_both_values() {
        let report = read_precompile_report(&report_line(
            &[(Some("echo-tool@0.1.0"), "compiled")],
            600_000_000,
        ))
        .unwrap();
        assert_eq!(
            precompile_warnings(Some(&report), "", 524_288_000),
            [
                "warning[W-DEPLOY-002]: the artifact decompression ceiling is 524288000 bytes on \
              this machine and 600000000 bytes on the target; the capsule runs, warm, under the \
              target's value. To align them, pass \
              --env MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES=524288000"
            ]
        );
    }

    // ─── parse_env_var ────────────────────────────────────────────────────────

    #[test]
    fn parse_env_var_splits_simple_key_value() {
        let (k, v) = parse_env_var("KEY=value").unwrap();
        assert_eq!(k, "KEY");
        assert_eq!(v, "value");
    }

    #[test]
    fn parse_env_var_preserves_equals_in_value() {
        let (k, v) = parse_env_var("KEY=val=with=equals").unwrap();
        assert_eq!(k, "KEY");
        assert_eq!(v, "val=with=equals");
    }

    #[test]
    fn parse_env_var_rejects_no_equals() {
        assert!(parse_env_var("NOEQUALS").is_err());
    }

    #[test]
    fn parse_env_var_rejects_empty_key() {
        assert!(parse_env_var("=value").is_err());
    }

    #[test]
    fn parse_env_var_accepts_empty_value() {
        let (k, v) = parse_env_var("KEY=").unwrap();
        assert_eq!(k, "KEY");
        assert_eq!(v, "");
    }

    // ─── collect_manifest_files ───────────────────────────────────────────────

    #[test]
    fn collect_manifest_files_returns_empty_for_no_file_path_fields() {
        let manifest =
            RuntimeManifest::from_yaml_str("name: cap\nversion: 0.1.0\nartifacts: []\n").unwrap();
        let dir = tempdir().unwrap();
        let files = collect_manifest_files(&manifest, dir.path()).unwrap();
        assert!(
            files.is_empty(),
            "expected no files for a manifest with no file-path fields"
        );
    }

    #[test]
    fn collect_manifest_files_includes_existing_system_prompt_file() {
        let dir = tempdir().unwrap();
        let instructions = dir.path().join("instructions.md");
        fs::write(&instructions, "You are an assistant.").unwrap();

        let yaml = "name: cap\nversion: 0.1.0\nartifacts:\n  - name: murmur/driver-anthropic\n    \
             version: 0.1.0\n    runtime: driver\n    gateway:\n      \
             endpoint: http://localhost:8080\n      keyless: true\n\
             inference:\n  model: test\n  \
             system_prompt_file: instructions.md\n  \
             driver:\n    artifact: murmur/driver-anthropic\n"
            .to_string();
        let manifest = RuntimeManifest::from_yaml_str(&yaml).unwrap();

        let files = collect_manifest_files(&manifest, dir.path()).unwrap();

        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, instructions);
        assert_eq!(files[0].1, "instructions.md");
    }

    #[test]
    fn collect_manifest_files_errors_for_missing_system_prompt_file() {
        let dir = tempdir().unwrap();
        // Do NOT create instructions.md

        let yaml = "name: cap\nversion: 0.1.0\nartifacts:\n  - name: murmur/driver-anthropic\n    \
                    version: 0.1.0\n    runtime: driver\n    gateway:\n      \
                    endpoint: http://localhost:8080\n      keyless: true\n\
                    inference:\n  model: test\n  \
                    system_prompt_file: instructions.md\n  \
                    driver:\n    artifact: murmur/driver-anthropic\n";
        let manifest = RuntimeManifest::from_yaml_str(yaml).unwrap();

        let err = collect_manifest_files(&manifest, dir.path()).unwrap_err();
        assert!(
            err.message.contains("instructions.md"),
            "error should mention the missing filename, got: {}",
            err.message
        );
    }

    /// `instructions.md` ships beside the manifest only when it is the default system prompt.
    #[test]
    fn collect_manifest_files_ships_instructions_md_only_as_the_default_prompt() {
        let yaml = |prompt: &str| {
            format!(
                "name: cap\nversion: 0.1.0\nartifacts:\n  - name: murmur/driver-anthropic\n    \
                 version: 0.1.0\n    runtime: driver\n    gateway:\n      \
                 endpoint: http://localhost:8080\n      keyless: true\n\
                 inference:\n  model: test\n{prompt}  driver:\n    artifact: murmur/driver-anthropic\n"
            )
        };
        let cases = [
            ("no prompt key", yaml(""), true, true),
            (
                "inline system_prompt",
                yaml("  system_prompt: Be brief.\n"),
                true,
                false,
            ),
            ("no instructions.md", yaml(""), false, false),
        ];
        for (label, yaml, write_file, shipped) in cases {
            let dir = tempdir().unwrap();
            let instructions = dir.path().join("instructions.md");
            if write_file {
                fs::write(&instructions, "You are an assistant.").unwrap();
            }
            let manifest = RuntimeManifest::from_yaml_str(&yaml).unwrap();

            let files = collect_manifest_files(&manifest, dir.path())
                .unwrap_or_else(|error| panic!("{label}: {}", error.message));

            let expected = if shipped {
                vec![(instructions, "instructions.md".to_string())]
            } else {
                Vec::new()
            };
            assert_eq!(files, expected, "{label}");
        }
    }

    #[test]
    fn collect_manifest_files_includes_existing_compaction_system_prompt_file() {
        let dir = tempdir().unwrap();
        let instructions = dir.path().join("compaction-instructions.md");
        fs::write(&instructions, "Summarize aggressively.").unwrap();

        let yaml = "name: cap\nversion: 0.1.0\nartifacts:\n  - name: murmur/driver-anthropic\n    \
                    version: 0.1.0\n    runtime: driver\n    gateway:\n      \
                    endpoint: http://localhost:8080\n      keyless: true\n\
                    inference:\n  model: test\n  \
                    compaction:\n    system_prompt_file: compaction-instructions.md\n  \
                    driver:\n    artifact: murmur/driver-anthropic\n";
        let manifest = RuntimeManifest::from_yaml_str(yaml).unwrap();

        let files = collect_manifest_files(&manifest, dir.path()).unwrap();

        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, instructions);
        assert_eq!(files[0].1, "compaction-instructions.md");
    }

    #[test]
    fn collect_manifest_files_errors_for_missing_compaction_system_prompt_file() {
        let dir = tempdir().unwrap();
        // Do NOT create compaction-instructions.md

        let yaml = "name: cap\nversion: 0.1.0\nartifacts:\n  - name: murmur/driver-anthropic\n    \
                    version: 0.1.0\n    runtime: driver\n    gateway:\n      \
                    endpoint: http://localhost:8080\n      keyless: true\n\
                    inference:\n  model: test\n  \
                    compaction:\n    system_prompt_file: compaction-instructions.md\n  \
                    driver:\n    artifact: murmur/driver-anthropic\n";
        let manifest = RuntimeManifest::from_yaml_str(yaml).unwrap();

        let err = collect_manifest_files(&manifest, dir.path()).unwrap_err();
        assert!(
            err.message.contains("compaction-instructions.md")
                && err
                    .message
                    .contains("inference.compaction.system_prompt_file"),
            "error should name the field and the missing path, got: {}",
            err.message
        );
    }

    /// Both prompt-file fields set means both files ship — the primary one first.
    #[test]
    fn collect_manifest_files_includes_both_prompt_files() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("instructions.md"), "You are an assistant.").unwrap();
        fs::write(dir.path().join("compaction.md"), "Summarize.").unwrap();

        let yaml = "name: cap\nversion: 0.1.0\nartifacts:\n  - name: murmur/driver-anthropic\n    \
                    version: 0.1.0\n    runtime: driver\n    gateway:\n      \
                    endpoint: http://localhost:8080\n      keyless: true\n\
                    inference:\n  model: test\n  \
                    system_prompt_file: instructions.md\n  \
                    compaction:\n    system_prompt_file: compaction.md\n  \
                    driver:\n    artifact: murmur/driver-anthropic\n";
        let manifest = RuntimeManifest::from_yaml_str(yaml).unwrap();

        let files = collect_manifest_files(&manifest, dir.path()).unwrap();

        let names: Vec<&str> = files.iter().map(|(_, n)| n.as_str()).collect();
        assert_eq!(names, vec!["instructions.md", "compaction.md"]);
    }

    // ─── resolve_mur_binary_impl ─────────────────────────────────────────────

    #[test]
    fn resolve_mur_binary_returns_explicit_path_when_valid() {
        let dir = tempdir().unwrap();
        let binary = dir.path().join("my-mur");
        fs::write(&binary, b"fake-binary").unwrap();

        let result =
            resolve_mur_binary_impl(Some(&binary), "0.4.5", "linux-x86_64", dir.path(), None)
                .unwrap();
        assert_eq!(result, binary);
    }

    #[test]
    fn resolve_mur_binary_errors_for_missing_explicit_path() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("nonexistent-mur");

        let err =
            resolve_mur_binary_impl(Some(&missing), "0.4.5", "linux-x86_64", dir.path(), None)
                .unwrap_err();
        assert!(
            err.message.contains("--mur-binary not found"),
            "expected mur-binary-not-found error, got: {}",
            err.message
        );
    }

    #[test]
    fn target_mur_version_reads_the_deploy_pin() {
        let manifest = RuntimeManifest::from_yaml_str(
            "name: cap\nversion: 0.1.0\ndeploy:\n  mur_version: \"0.4.5\"\n",
        )
        .unwrap();
        assert_eq!(target_mur_version(&manifest), "0.4.5");
    }

    #[test]
    fn target_mur_version_is_the_running_version_without_a_pin() {
        for yaml in [
            "name: cap\nversion: 0.1.0\n",
            "name: cap\nversion: 0.1.0\ndeploy: {}\n",
            "name: cap\nversion: 0.1.0\ndeploy:\n  mur_version: \"\"\n",
        ] {
            let manifest = RuntimeManifest::from_yaml_str(yaml).unwrap();
            assert_eq!(
                target_mur_version(&manifest),
                env!("CARGO_PKG_VERSION"),
                "{yaml:?}"
            );
        }
    }

    #[test]
    fn resolve_mur_binary_returns_the_cached_binary_for_the_deploy_pin() {
        let manifest = RuntimeManifest::from_yaml_str(
            "name: cap\nversion: 0.1.0\ndeploy:\n  mur_version: \"0.4.5\"\n",
        )
        .unwrap();
        let dir = tempdir().unwrap();
        let cache_dir = dir.path().join(".murmur").join("bin");
        fs::create_dir_all(&cache_dir).unwrap();
        let cached = cache_dir.join("mur-0.4.5-linux-x86_64");
        fs::write(&cached, b"fake-cached-binary").unwrap();

        let version = target_mur_version(&manifest);
        assert!(check_mur_binary_cached(
            None,
            version,
            "linux-x86_64",
            dir.path()
        ));
        let result =
            resolve_mur_binary_impl(None, version, "linux-x86_64", dir.path(), None).unwrap();
        assert_eq!(result, cached);
    }

    // ─── staging path ─────────────────────────────────────────────────────────

    #[test]
    fn staging_lays_payloads_out_as_a_store_under_the_deployment_dir() {
        let staging_dir = std::path::PathBuf::from("/h/.murmur/deploy_staging/abc123-deployment");
        let store = LocalRegistry::new(&staging_dir);
        let generic = staged("murmur/driver-openai", "0.9.0");
        assert_eq!(
            generic.payload_path_in(&store),
            staging_dir.join("murmur/driver-openai/0.9.0/driver-openai-0.9.0.mur.zip")
        );
        assert_eq!(
            generic.sha256_path_in(&store),
            staging_dir.join("murmur/driver-openai/0.9.0/driver-openai-0.9.0.sha256")
        );
    }

    #[test]
    fn staging_guard_removes_dir_on_drop() {
        let home = tempdir().unwrap();
        let staging_dir = home.path().join("to-clean");
        fs::create_dir_all(&staging_dir).unwrap();
        fs::write(staging_dir.join("file.txt"), b"data").unwrap();
        assert!(staging_dir.exists());

        {
            let _guard = StagingGuard(staging_dir.clone());
        }

        assert!(
            !staging_dir.exists(),
            "StagingGuard must remove the dir on drop"
        );
    }

    // ─── parallel artifact resolution ─────────────────────────────────────────

    #[test]
    fn parallel_resolution_returns_all_six_artifacts() {
        use crate::source::Sources;
        use murmur_artifact::{sha256_hex, ArtifactMeta, LocalRegistry, RuntimeType};
        use std::io::Write;
        use zip::{
            write::{FileOptions, SimpleFileOptions},
            CompressionMethod, ZipWriter,
        };

        fn make_zip_bytes(name: &str, version: &str) -> Vec<u8> {
            let mut cursor = std::io::Cursor::new(Vec::new());
            let mut zip = ZipWriter::new(&mut cursor);
            let opts: SimpleFileOptions =
                FileOptions::default().compression_method(CompressionMethod::Deflated);
            zip.start_file("murmur.yaml", opts).unwrap();
            writeln!(zip, "name: {name}").unwrap();
            writeln!(zip, "version: {version}").unwrap();
            zip.start_file("tool.wasm", opts).unwrap();
            zip.write_all(b"fake-wasm").unwrap();
            zip.finish().unwrap();
            cursor.into_inner()
        }

        let dir = tempdir().unwrap();
        let registry = LocalRegistry::new(dir.path());

        let pairs: Vec<(&str, &str)> = vec![
            ("local/art-1", "1.0.0"),
            ("local/art-2", "1.0.0"),
            ("local/art-3", "1.0.0"),
            ("local/art-4", "1.0.0"),
            ("local/art-5", "1.0.0"),
            ("local/art-6", "1.0.0"),
        ];

        for (name, version) in &pairs {
            let name = ArtifactName::parse(name).unwrap();
            let bytes = make_zip_bytes(name.name(), version);
            let sha256 = sha256_hex(&bytes);
            registry
                .store_installed_overwrite(
                    ArtifactMeta {
                        name,
                        version: version.to_string(),
                        runtime: RuntimeType::Wasm,
                        artifact_runtime: "wasm".to_string(),
                        description: None,
                        tags: Vec::new(),
                        wit_contracts: None,
                        owner_id: None,
                        built_at_level: None,
                    },
                    &bytes,
                    &sha256,
                )
                .unwrap();
        }

        // No source at all: every artifact must come from the store.
        let sources = Sources::from_sources(Vec::new());

        let results: Vec<Result<StagedArtifact, CliError>> = pairs
            .par_iter()
            .map(|(name, version)| {
                let name = ArtifactName::parse(name).unwrap();
                ensure_artifact_for_deploy(&name, version, &registry, &sources)
            })
            .collect();

        let staged: Vec<StagedArtifact> =
            results.into_iter().collect::<Result<Vec<_>, _>>().unwrap();

        assert_eq!(staged.len(), 6, "all 6 artifacts must be returned");
        for artifact in &staged {
            assert!(
                pairs
                    .iter()
                    .any(|(n, v)| *n == artifact.name.as_str() && *v == artifact.version),
                "unexpected artifact in results: {}@{}",
                artifact.name,
                artifact.version
            );
        }
    }

    // ─── load_env_file ────────────────────────────────────────────────────────

    #[test]
    fn load_env_file_parses_key_value_entries() {
        let dir = tempdir().unwrap();
        let file = dir.path().join(".env");
        fs::write(&file, "FOO=bar\nBAZ=qux\n").unwrap();
        let entries = load_env_file(&file).unwrap();
        assert_eq!(entries, vec!["FOO=bar", "BAZ=qux"]);
    }

    #[test]
    fn load_env_file_skips_comments_and_blank_lines() {
        let dir = tempdir().unwrap();
        let file = dir.path().join(".env");
        fs::write(&file, "# comment\n\nKEY=val\n# another comment\n\n").unwrap();
        let entries = load_env_file(&file).unwrap();
        assert_eq!(entries, vec!["KEY=val"]);
    }

    #[test]
    fn load_env_file_strips_export_prefix() {
        let dir = tempdir().unwrap();
        let file = dir.path().join(".env");
        fs::write(
            &file,
            "export OPENAI_API_KEY=sk-xxx\nexport DB_URL=postgres://\n",
        )
        .unwrap();
        let entries = load_env_file(&file).unwrap();
        assert_eq!(entries, vec!["OPENAI_API_KEY=sk-xxx", "DB_URL=postgres://"]);
    }

    #[test]
    fn load_env_file_preserves_equals_in_value() {
        let dir = tempdir().unwrap();
        let file = dir.path().join(".env");
        fs::write(&file, "TOKEN=abc=def==\n").unwrap();
        let entries = load_env_file(&file).unwrap();
        assert_eq!(entries, vec!["TOKEN=abc=def=="]);
    }

    #[test]
    fn load_env_file_returns_error_for_missing_file() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("nonexistent.env");
        assert!(load_env_file(&missing).is_err());
    }

    // ─── check_mur_binary_cached ──────────────────────────────────────────────

    #[test]
    fn check_mur_binary_cached_returns_true_for_explicit_existing_path() {
        let dir = tempdir().unwrap();
        let binary = dir.path().join("mur");
        fs::write(&binary, b"fake").unwrap();
        assert!(check_mur_binary_cached(
            Some(&binary),
            "0.4.9",
            "linux-x86_64",
            dir.path()
        ));
    }

    #[test]
    fn check_mur_binary_cached_returns_false_for_missing_explicit_path() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("no-mur");
        assert!(!check_mur_binary_cached(
            Some(&missing),
            "0.4.9",
            "linux-x86_64",
            dir.path()
        ));
    }

    #[test]
    fn check_mur_binary_cached_returns_true_for_cached_version() {
        let dir = tempdir().unwrap();
        let bin_dir = dir.path().join(".murmur").join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::write(bin_dir.join("mur-0.4.9-linux-x86_64"), b"fake").unwrap();
        assert!(check_mur_binary_cached(
            None,
            "0.4.9",
            "linux-x86_64",
            dir.path()
        ));
    }

    #[test]
    fn check_mur_binary_cached_returns_false_for_uncached_version() {
        let dir = tempdir().unwrap();
        assert!(!check_mur_binary_cached(
            None,
            "0.4.9",
            "linux-x86_64",
            dir.path()
        ));
    }

    // ─── the SSH readiness probe ─────────────────────────────────────────────

    fn attempt(status: Option<i32>, stdout: &str, stderr: &str) -> SshAttempt {
        SshAttempt {
            status,
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
        }
    }

    const AWS_ROOT: &str = "Please login as the user \"ubuntu\" rather than the user \"root\".";
    const KNOWN_HOSTS: &str =
        "Warning: Permanently added '203.0.113.9' (ED25519) to the list of known hosts.";

    /// Every attempt, taken from real `ssh` output, lands in its class; each failure's message
    /// leads with `host unreachable` or `login refused`, quotes the server without ssh's own
    /// known-hosts notice, and names the `--ssh-user` to try.
    #[test]
    fn every_ssh_attempt_is_classified() {
        let long_line = "é".repeat(2000);
        let banner_then_refusal = format!(
            "{KNOWN_HOSTS}\r\nAuthorized access only.\nubuntu@203.0.113.9: Permission denied \
             (publickey).\n"
        );
        // (row, attempt, class, quoted text, suggested --ssh-user)
        let rows: Vec<(&str, SshAttempt, SshClass, &str, &str)> = vec![
            (
                "refused port",
                attempt(
                    Some(255),
                    "",
                    "ssh: connect to host 203.0.113.9 port 22: Connection refused\n",
                ),
                SshClass::Unreachable,
                "ssh: connect to host 203.0.113.9 port 22: Connection refused",
                "",
            ),
            (
                "timed out",
                attempt(
                    Some(255),
                    "",
                    "ssh: connect to host 203.0.113.9 port 22: Connection timed out\n",
                ),
                SshClass::Unreachable,
                "Connection timed out",
                "",
            ),
            (
                "no route",
                attempt(
                    Some(255),
                    "",
                    "ssh: connect to host 203.0.113.9 port 22: No route to host\n",
                ),
                SshClass::Unreachable,
                "No route to host",
                "",
            ),
            (
                "unresolvable",
                attempt(
                    Some(255),
                    "",
                    "ssh: Could not resolve hostname vm.invalid: Name or service not known\n",
                ),
                SshClass::Unreachable,
                "Could not resolve hostname vm.invalid",
                "",
            ),
            (
                "reset during key exchange",
                attempt(
                    Some(255),
                    "",
                    "kex_exchange_identification: read: Connection reset by peer\r\n\
                     Connection reset by 203.0.113.9 port 22\r\n",
                ),
                SshClass::Unreachable,
                "Connection reset by 203.0.113.9 port 22",
                "",
            ),
            (
                "silent exit 255",
                attempt(Some(255), "", ""),
                SshClass::Unreachable,
                "(ssh printed no error)",
                "",
            ),
            (
                "key not accepted",
                attempt(
                    Some(255),
                    "",
                    "ubuntu@203.0.113.9: Permission denied (publickey).\n",
                ),
                SshClass::KeyRefused,
                "ubuntu@203.0.113.9: Permission denied (publickey).",
                "<user>",
            ),
            (
                "key not accepted after a banner",
                attempt(Some(255), "", &banner_then_refusal),
                SshClass::KeyRefused,
                "Authorized access only.",
                "<user>",
            ),
            (
                "too many keys offered",
                attempt(
                    Some(255),
                    "",
                    "Received disconnect from 203.0.113.9 port 22:2: Too many authentication \
                     failures\n",
                ),
                SshClass::KeyRefused,
                "Too many authentication failures",
                "<user>",
            ),
            (
                "AWS root login",
                attempt(Some(142), &format!("{AWS_ROOT}\n\n"), ""),
                SshClass::AccountRefusesCommands,
                AWS_ROOT,
                "ubuntu",
            ),
            (
                "nologin shell",
                attempt(Some(1), "This account is currently not available.\n", ""),
                SshClass::AccountRefusesCommands,
                "This account is currently not available.",
                "<user>",
            ),
            (
                "forced command exiting 0",
                attempt(Some(0), "hello from a forced command\n", ""),
                SshClass::AccountRefusesCommands,
                "hello from a forced command",
                "<user>",
            ),
            (
                "a 2 000-character line",
                attempt(Some(1), &long_line, ""),
                SshClass::AccountRefusesCommands,
                &long_line[..SERVER_LINE_CHARS * 'é'.len_utf8()],
                "<user>",
            ),
        ];
        for (row, attempt, class, quoted, suggested) in rows {
            assert_eq!(classify_ssh_attempt(&attempt), class, "{row}");
            let message =
                ssh_failure_message(class, &attempt, "ubuntu", "203.0.113.9", SSH_READY_TIMEOUT);
            let lead = if class == SshClass::Unreachable {
                "host unreachable"
            } else {
                "login refused"
            };
            assert!(message.starts_with(lead), "{row}: {message}");
            assert!(message.contains(quoted), "{row}: {message}");
            assert!(!message.contains("Permanently added"), "{row}: {message}");
            if class == SshClass::Unreachable {
                assert!(!message.contains("--ssh-user"), "{row}: {message}");
            } else {
                assert!(
                    message.contains(&format!("--ssh-user {suggested}")),
                    "{row}: {message}"
                );
            }
            assert_eq!(
                message.contains("--ssh-key"),
                class == SshClass::KeyRefused,
                "{row}: {message}"
            );
        }
        // The 2 000-character line is quoted cut, not whole.
        let cut = ssh_failure_message(
            SshClass::AccountRefusesCommands,
            &attempt(Some(1), &long_line, ""),
            "root",
            "h",
            SSH_READY_TIMEOUT,
        );
        assert!(
            !cut.contains(&long_line[..(SERVER_LINE_CHARS + 1) * 2]),
            "{cut}"
        );
        assert_eq!(
            classify_ssh_attempt(&attempt(Some(0), "motd\nmur-ssh-ok\n", "")),
            SshClass::Ready
        );

        // The shared connection's master logs at DEBUG1; without its `debug` lines it reads, and
        // is worded, as the same failure of one `ssh` at INFO.
        for (row, master_log, info) in [
            ("refused port", MASTER_REFUSED_PORT, INFO_REFUSED_PORT),
            ("key not accepted", MASTER_KEY_REFUSED, INFO_KEY_REFUSED),
            (
                "key not accepted after a banner",
                MASTER_KEY_REFUSED_BANNER,
                INFO_KEY_REFUSED_BANNER,
            ),
        ] {
            let master = attempt(
                Some(255),
                "",
                &super::super::ssh_session::without_debug(master_log),
            );
            let info = attempt(Some(255), "", info);
            let class = classify_ssh_attempt(&info);
            assert_ne!(class, SshClass::Ready, "{row}");
            assert_eq!(classify_ssh_attempt(&master), class, "{row}");
            assert_eq!(
                ssh_failure_message(class, &master, "agape", "127.0.0.1", SSH_READY_TIMEOUT),
                ssh_failure_message(class, &info, "agape", "127.0.0.1", SSH_READY_TIMEOUT),
                "{row}"
            );
        }
    }

    const MASTER_REFUSED_PORT: &str = "\
debug1: Reading configuration data /dev/null\r
debug1: Connecting to 127.0.0.1 [127.0.0.1] port 22978.\r
debug1: connect to address 127.0.0.1 port 22978: Connection refused\r
ssh: connect to host 127.0.0.1 port 22978: Connection refused\r
";
    const INFO_REFUSED_PORT: &str =
        "ssh: connect to host 127.0.0.1 port 22978: Connection refused\r\n";
    const MASTER_KEY_REFUSED: &str = "\
debug1: Connecting to 127.0.0.1 [127.0.0.1] port 22977.\r
debug1: Connection established.\r
debug1: Authenticating to 127.0.0.1:22977 as 'agape'\r
debug1: Server host key: ssh-ed25519 SHA256:dGlWqtWYplUdqH4YOw8rkzLgvTB1A8YMSgSCd90D888\r
debug1: checking without port identifier\r
Warning: Permanently added '[127.0.0.1]:22977' (ED25519) to the list of known hosts.\r
debug1: SSH2_MSG_SERVICE_ACCEPT received\r
debug1: Authentications that can continue: publickey,password,keyboard-interactive\r
debug1: Offering public key: /tmp/c07ee/cap/client ED25519 SHA256:B7mdvlU0IBYT+wYtd6G/KxVM4YNkYqr/u0ZAHprJlzs explicit\r
debug1: No more authentication methods to try.\r
agape@127.0.0.1: Permission denied (publickey,password,keyboard-interactive).\r
";
    const INFO_KEY_REFUSED: &str = "\
Warning: Permanently added '[127.0.0.1]:22977' (ED25519) to the list of known hosts.\r
agape@127.0.0.1: Permission denied (publickey,password,keyboard-interactive).\r
";
    const MASTER_KEY_REFUSED_BANNER: &str = "\
debug1: Connecting to 127.0.0.1 [127.0.0.1] port 22977.\r
debug1: Server host key: ssh-ed25519 SHA256:dGlWqtWYplUdqH4YOw8rkzLgvTB1A8YMSgSCd90D888\r
Warning: Permanently added '[127.0.0.1]:22977' (ED25519) to the list of known hosts.\r
debug1: SSH2_MSG_SERVICE_ACCEPT received\r
Authorized access only.
debug1: SSH2_MSG_EXT_INFO received\r
debug1: Authentications that can continue: publickey,password,keyboard-interactive\r
debug1: No more authentication methods to try.\r
agape@127.0.0.1: Permission denied (publickey,password,keyboard-interactive).\r
";
    const INFO_KEY_REFUSED_BANNER: &str = "\
Warning: Permanently added '[127.0.0.1]:22977' (ED25519) to the list of known hosts.\r
Authorized access only.
agape@127.0.0.1: Permission denied (publickey,password,keyboard-interactive).\r
";

    /// The probe loop stops at once on a login that refuses commands or a refused host key,
    /// retries a refused login key and an unreachable host, and gives up on them once the bound
    /// has passed.
    #[test]
    fn the_ssh_probe_stops_at_once_only_for_a_login_that_refuses_commands() {
        let run = |attempts: Vec<SshAttempt>, bound: Duration| {
            let mut queue = attempts.into_iter();
            let mut tries = 0;
            let mut sleeps = 0;
            let result = await_ssh(
                "root",
                "203.0.113.9",
                bound,
                || {
                    tries += 1;
                    Ok(queue.next().expect("the probe tried once too often"))
                },
                |_| sleeps += 1,
            );
            (result, tries, sleeps)
        };
        let hour = Duration::from_secs(3600);
        let unreachable = attempt(
            Some(255),
            "",
            "ssh: connect to host h port 22: Connection refused",
        );
        let key_refused = attempt(Some(255), "", "root@h: Permission denied (publickey).");
        let aws = attempt(Some(142), AWS_ROOT, "");
        let ready = attempt(Some(0), "mur-ssh-ok\n", "");

        let (result, tries, sleeps) = run(vec![unreachable.clone(), aws], hour);
        let error = result.unwrap_err();
        assert_eq!(error.code, E_DEPLOY_003);
        assert!(
            error.message.starts_with("login refused"),
            "{}",
            error.message
        );
        assert_eq!((tries, sleeps), (2, 1));

        let (result, tries, _) = run(vec![key_refused, unreachable.clone(), ready], hour);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(tries, 3);

        let (result, tries, sleeps) = run(vec![unreachable], Duration::ZERO);
        assert!(result.unwrap_err().message.starts_with("host unreachable"));
        assert_eq!((tries, sleeps), (1, 0));

        // A refused host key is never retried as an unreachable host.
        let key_changed = attempt(
            Some(255),
            "",
            "Host key for h has changed and you have requested strict checking.\n\
             Host key verification failed.\n",
        );
        let (result, tries, sleeps) = run(vec![key_changed], hour);
        assert_eq!(result.unwrap_err().code, host_key::E_DEPLOY_016);
        assert_eq!((tries, sleeps), (1, 0));
    }

    // ─── the privilege probe, the elevation and the staging directory ─────────

    #[test]
    fn the_privilege_probe_its_reader_and_the_elevation_are_pinned() {
        assert_eq!(
            build_privilege_probe(),
            "if [ \"$(id -u)\" = 0 ]; then echo root; \
             elif ! command -v sudo >/dev/null 2>&1; then echo no-sudo; \
             elif out=$(sudo -n true 2>&1); then echo sudo; \
             else printf 'refused %s\\n' \"$out\"; fi"
        );
        let refused = |text: &str| Privilege::Refused(text.to_string());
        for (stdout, read) in [
            ("root\n", Privilege::Root),
            ("sudo\n", Privilege::Sudo),
            ("no-sudo\n", Privilege::NoSudo),
            (
                "refused sudo: a password is required\n",
                refused("sudo: a password is required"),
            ),
            (
                "refused sudo: sorry, you must have a tty to run sudo\n",
                refused("sudo: sorry, you must have a tty to run sudo"),
            ),
            (
                "a profile's echo\nrefused sudo: first\nsecond\n",
                refused("sudo: first\nsecond"),
            ),
            ("welcome\n", refused("the privilege probe printed: welcome")),
            ("", refused("the privilege probe printed nothing")),
        ] {
            assert_eq!(read_privilege_probe(stdout), read, "{stdout:?}");
        }
        let message = privilege_refusal_message(
            "deployer",
            "203.0.113.9",
            Some("sudo: a password is required"),
        );
        for part in [
            "sudo: a password is required",
            "--ssh-user root",
            "deployer ALL=(ALL) NOPASSWD:ALL",
            "nothing was uploaded",
        ] {
            assert!(message.contains(part), "{part} missing from {message}");
        }

        // The elevation quotes the whole command as one word: a shell that runs it hands the
        // original command, byte for byte, to what stands in the place of `sudo`.
        let command = start(true);
        let elevated = Elevation::Sudo.apply(&command);
        let quoted = elevated
            .strip_prefix("sudo -n -H -- sh -c ")
            .expect(&elevated);
        assert_eq!(quoted, shell_quote(&command));
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        let output = Command::new("sh")
            .arg("-c")
            .arg(format!("printf '%s\\n' {quoted}"))
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{command}\n")
        );
        assert_eq!(Elevation::None.apply(&command), command);

        assert_eq!(
            build_staging_command(),
            "find \"$HOME\" -maxdepth 1 -name '.mur-deploy-*' -user \"$(id -un)\" -mmin +1440 \
             -exec rm -rf {} + 2>/dev/null; mktemp -d \"$HOME/.mur-deploy-XXXXXXXXXX\""
        );
        for (stdout, read) in [
            (
                "/home/ubuntu/.mur-deploy-Ab3dE6gH9j\n",
                Some("/home/ubuntu/.mur-deploy-Ab3dE6gH9j"),
            ),
            (
                "/root/.mur-deploy-0123456789\n",
                Some("/root/.mur-deploy-0123456789"),
            ),
            ("mktemp: failed to create directory\n", None),
            ("/home/a b/.mur-deploy-0123456789\n", None),
            ("/home/ubuntu/elsewhere\n", None),
            ("", None),
        ] {
            assert_eq!(read_staging_command(stdout).as_deref(), read, "{stdout:?}");
        }

        assert_eq!(
            build_place_command(
                "/home/ubuntu/.mur-deploy-Ab3dE6gH9j",
                "/root/mur-abc123",
                "/root/mur-abc123-state",
                "dep_0193ab00000000000000000000abc123",
                PlacedBinary::Staged,
                false,
            ),
            "set -e; mkdir -p -m 0700 /root/.murmur-deploy /root/.murmur-deploy/host \
             /root/.murmur-deploy/dep_0193ab00000000000000000000abc123; \
             [ -e /usr/local/bin/mur ] || [ -e /root/.murmur-deploy/host/mur ] \
             || : > /root/.murmur-deploy/host/mur; \
             [ -e /root/.murmur ] || [ -e /root/.murmur-deploy/host/murmur-home ] \
             || : > /root/.murmur-deploy/host/murmur-home; \
             mkdir -p -m 0755 /usr/local/bin; \
             cp /home/ubuntu/.mur-deploy-Ab3dE6gH9j/mur /usr/local/bin/.mur-abc123.new; \
             chmod 0755 /usr/local/bin/.mur-abc123.new; \
             mv -f /usr/local/bin/.mur-abc123.new /usr/local/bin/mur; mkdir -p /root/mur-abc123; \
             mkdir -p -m 0700 /root/mur-abc123-state; chmod 0700 /root/mur-abc123-state; \
             cp -R /home/ubuntu/.mur-deploy-Ab3dE6gH9j/deploy/. /root/mur-abc123/; \
             if [ -f /root/mur-abc123/.env ]; then chmod 0600 /root/mur-abc123/.env; fi; \
             if [ -d /home/ubuntu/.mur-deploy-Ab3dE6gH9j/artifacts ]; then \
             mkdir -p /root/.murmur/artifacts; \
             cp -R /home/ubuntu/.mur-deploy-Ab3dE6gH9j/artifacts/. /root/.murmur/artifacts/; fi"
        );
        // A capsule that spawns: the same, then mur-roost into the state directory.
        let staged = build_place_command(
            "/home/ubuntu/.mur-deploy-Ab3dE6gH9j",
            "/root/mur-abc123",
            "/root/mur-abc123-state",
            "dep_0193ab00000000000000000000abc123",
            PlacedBinary::Staged,
            false,
        );
        assert_eq!(
            build_place_command(
                "/home/ubuntu/.mur-deploy-Ab3dE6gH9j",
                "/root/mur-abc123",
                "/root/mur-abc123-state",
                "dep_0193ab00000000000000000000abc123",
                PlacedBinary::Staged,
                true,
            ),
            format!(
                "{staged}; cp /home/ubuntu/.mur-deploy-Ab3dE6gH9j/mur-roost \
                 /root/mur-abc123-state/mur-roost; chmod 0755 /root/mur-abc123-state/mur-roost"
            )
        );
        let sha = "0123456789abcdef".repeat(4);
        assert_eq!(
            build_place_command(
                "/home/ubuntu/.mur-deploy-Ab3dE6gH9j",
                "/root/mur-abc123",
                "/root/mur-abc123-state",
                "dep_0193ab00000000000000000000abc123",
                PlacedBinary::Kept { sha256: &sha },
                false,
            ),
            format!(
                "set -e; mkdir -p -m 0700 /root/.murmur-deploy /root/.murmur-deploy/host \
                 /root/.murmur-deploy/dep_0193ab00000000000000000000abc123; \
                 [ -e /usr/local/bin/mur ] || [ -e /root/.murmur-deploy/host/mur ] \
                 || : > /root/.murmur-deploy/host/mur; \
                 [ -e /root/.murmur ] || [ -e /root/.murmur-deploy/host/murmur-home ] \
                 || : > /root/.murmur-deploy/host/murmur-home; \
                 if [ -L /usr/local/bin/mur ] || ! printf '%s  %s\\n' {sha} \
                 /usr/local/bin/mur | sha256sum -c --status; then \
                 echo '/usr/local/bin/mur on the target changed since deploy checked it; \
                 nothing was placed' >&2; exit 1; fi; mkdir -p /root/mur-abc123; \
                 mkdir -p -m 0700 /root/mur-abc123-state; chmod 0700 /root/mur-abc123-state; \
                 cp -R /home/ubuntu/.mur-deploy-Ab3dE6gH9j/deploy/. /root/mur-abc123/; \
                 if [ -f /root/mur-abc123/.env ]; then chmod 0600 /root/mur-abc123/.env; fi; \
                 if [ -d /home/ubuntu/.mur-deploy-Ab3dE6gH9j/artifacts ]; then \
                 mkdir -p /root/.murmur/artifacts; \
                 cp -R /home/ubuntu/.mur-deploy-Ab3dE6gH9j/artifacts/. /root/.murmur/artifacts/; fi"
            )
        );

        // The kept form, run against a temp dir standing in for the target: a binary that is not
        // the one checked stops it before anything is placed; the checked one places the files.
        let host = tempdir().unwrap();
        let mur = host.path().join("mur");
        let staging = host.path().join("staging");
        fs::create_dir_all(staging.join("deploy")).unwrap();
        fs::write(staging.join("deploy/murmur.yaml"), "name: x\n").unwrap();
        let checked = murmur_artifact::sha256_hex(b"the checked binary");
        for (bytes, placed) in [
            (&b"another binary"[..], false),
            (b"the checked binary", true),
        ] {
            fs::write(&mur, bytes).unwrap();
            let dir = host.path().join("deploy-dir");
            let command = build_place_command(
                staging.to_str().unwrap(),
                dir.to_str().unwrap(),
                host.path().join("state").to_str().unwrap(),
                "dep_0193ab00000000000000000000abc123",
                PlacedBinary::Kept { sha256: &checked },
                false,
            )
            .replace(REMOTE_MUR, mur.to_str().unwrap())
            // The ledger and the global store, which share this prefix.
            .replace(
                "/root/.murmur",
                host.path().join(".murmur").to_str().unwrap(),
            );
            let output = Command::new("sh").arg("-c").arg(&command).output().unwrap();
            assert_eq!(output.status.success(), placed, "{output:?}");
            assert_eq!(dir.exists(), placed, "{output:?}");
            assert_eq!(dir.join("murmur.yaml").exists(), placed, "{output:?}");
            assert_eq!(fs::read(&mur).unwrap(), bytes, "the binary was touched");
        }
    }

    // ─── remote deploy dir name ───────────────────────────────────────────────

    #[test]
    fn short_id_is_six_hex_chars_after_the_four_char_prefix() {
        // deployment_id format: "dep_" + 32 hex chars (UUID v7 simple); the last six are random.
        let deployment_id = "dep_018f4b2c1234567890abcdef12345678";
        let remote_dir = remote_deploy_dir(deployment_id);
        assert_eq!(remote_dir, "/root/mur-345678");
        assert_ne!(
            remote_deploy_dir("dep_018f4b2c1234567890abcdef12aaaaaa"),
            remote_dir,
            "two deploys in the same millisecond get directories of their own"
        );
        assert!(
            !remote_dir.contains("deploy"),
            "dir must not contain 'deploy': {remote_dir}"
        );
    }

    // ─── scp stderr capture ───────────────────────────────────────────────────

    #[test]
    #[cfg(unix)]
    fn scp_failure_error_contains_captured_stderr() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir().unwrap();
        let fake_scp = dir.path().join("scp");
        fs::write(
            &fake_scp,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$0.args\"\n\
             printf '%s' 'scp-stderr-sentinel: connection refused' >&2\nexit 1\n",
        )
        .unwrap();
        let mut perms = fs::metadata(&fake_scp).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_scp, perms).unwrap();

        let local_file = dir.path().join("upload.txt");
        fs::write(&local_file, b"data").unwrap();

        let orig_path = std::env::var("PATH").unwrap_or_default();
        let patched = format!("{}:{orig_path}", dir.path().display());
        // SAFETY: test-only, and sound only while no other thread reads or writes PATH. nextest
        // runs each test in its own process; under `cargo test`, which runs a binary's tests on
        // parallel threads, this test must not share a run with another that touches PATH.
        unsafe { std::env::set_var("PATH", &patched) };

        let session = SshSession::new("127.0.0.1", "root", None).unwrap();
        let result = session.upload(&local_file, "/tmp/sentinel-test.txt", false);

        // SAFETY: as above; restores the PATH this test started with.
        unsafe { std::env::set_var("PATH", &orig_path) };

        let err = result.expect_err("an upload must fail when scp exits non-zero");
        assert!(
            err.message.contains("scp-stderr-sentinel"),
            "error must include captured scp stderr; got: {}",
            err.message
        );
        let args = fs::read_to_string(dir.path().join("scp.args")).unwrap();
        assert!(args.lines().any(|arg| arg == "BatchMode=yes"), "{args}");
    }

    // ─── ensure_artifact_for_deploy ───────────────────────────────────────────

    mod ensure_artifact {
        use std::{io::Write, sync::Arc};

        use murmur_artifact::{ArtifactMeta, LocalRegistry, RuntimeType};
        use tempfile::tempdir;
        use zip::{
            write::{FileOptions, SimpleFileOptions},
            CompressionMethod, ZipWriter,
        };

        use crate::source::{memory::MemorySource, ArtifactSource, Sources};

        use super::super::ensure_artifact_for_deploy;
        use murmur_artifact::{sha256_hex, ArtifactName};

        /// The full name every test here stages; its zip is packed under the bare part.
        fn tool() -> ArtifactName {
            ArtifactName::parse("ana/my-tool").unwrap()
        }

        fn make_zip(name: &str, version: &str) -> Vec<u8> {
            let mut cursor = std::io::Cursor::new(Vec::new());
            {
                let mut zip = ZipWriter::new(&mut cursor);
                let opts: SimpleFileOptions =
                    FileOptions::default().compression_method(CompressionMethod::Deflated);
                zip.start_file("murmur.yaml", opts).unwrap();
                writeln!(zip, "name: {name}").unwrap();
                writeln!(zip, "version: {version}").unwrap();
                writeln!(zip, "runtime: tool").unwrap();
                zip.start_file("tool.wasm", opts).unwrap();
                zip.write_all(b"fake-wasm").unwrap();
                zip.finish().unwrap();
            }
            cursor.into_inner()
        }

        /// A `.mur.zip` declaring a native tool, which no `mur build` writes.
        fn make_native_zip(name: &str, version: &str) -> Vec<u8> {
            let mut cursor = std::io::Cursor::new(Vec::new());
            {
                let mut zip = ZipWriter::new(&mut cursor);
                let opts: SimpleFileOptions =
                    FileOptions::default().compression_method(CompressionMethod::Deflated);
                zip.start_file("murmur.yaml", opts).unwrap();
                writeln!(zip, "name: {name}").unwrap();
                writeln!(zip, "version: {version}").unwrap();
                writeln!(zip, "runtime: tool").unwrap();
                writeln!(zip, "implementation: native").unwrap();
                zip.start_file(format!("bin/{name}"), opts).unwrap();
                zip.write_all(b"native-binary").unwrap();
                zip.finish().unwrap();
            }
            cursor.into_inner()
        }

        fn store_wasm(registry: &LocalRegistry, name: &ArtifactName, version: &str, bytes: &[u8]) {
            let sha256 = sha256_hex(bytes);
            registry
                .store_installed_overwrite(
                    ArtifactMeta {
                        name: name.clone(),
                        version: version.to_string(),
                        runtime: RuntimeType::Wasm,
                        artifact_runtime: "wasm".to_string(),
                        description: None,
                        tags: Vec::new(),
                        wit_contracts: None,
                        owner_id: None,
                        built_at_level: None,
                    },
                    bytes,
                    &sha256,
                )
                .unwrap();
        }

        /// A native payload filed the way an older mur filed one: at the generic path, under a
        /// sidecar recording `runtime: native`.
        fn store_native_at_generic_path(
            registry: &LocalRegistry,
            name: &ArtifactName,
            version: &str,
            bytes: &[u8],
        ) {
            let artifact_path = registry.artifact_path_for(name, version);
            std::fs::create_dir_all(artifact_path.parent().unwrap()).unwrap();
            std::fs::write(&artifact_path, bytes).unwrap();
            let sha256 = sha256_hex(bytes);
            let sha256_path = artifact_path
                .parent()
                .unwrap()
                .join(format!("{}-{version}.sha256", name.name()));
            std::fs::write(&sha256_path, sha256.as_bytes()).unwrap();
            let meta_path = artifact_path
                .parent()
                .unwrap()
                .join(format!("{}-{version}.meta.json", name.name()));
            let meta = serde_json::json!({
                "meta": {
                    "name": name.as_str(), "version": version,
                    "runtime": "native", "artifact_runtime": "tool",
                    "platforms": [], "description": null, "tags": []
                }
            });
            std::fs::write(&meta_path, serde_json::to_string_pretty(&meta).unwrap()).unwrap();
        }

        /// The `ana` scope's source, `ana/artifacts`, holding what `publish` puts on release
        /// `v1`. The returned handle shows what was fetched.
        fn ana_sources(publish: impl FnOnce(&mut MemorySource)) -> (Sources, Arc<MemorySource>) {
            let mut source = MemorySource::new("ana/artifacts", "ana", 1111, "v1");
            publish(&mut source);
            let source = Arc::new(source);
            let shared: Arc<dyn ArtifactSource> = source.clone();
            (Sources::from_sources(vec![shared]), source)
        }

        #[test]
        fn wasm_artifact_present_locally_staged_without_pull() {
            let dir = tempdir().unwrap();
            let registry = LocalRegistry::new(dir.path());
            let bytes = make_zip("my-tool", "1.0.0");
            store_wasm(&registry, &tool(), "1.0.0", &bytes);

            let (sources, source) = ana_sources(|_| {});

            let staged = ensure_artifact_for_deploy(&tool(), "1.0.0", &registry, &sources).unwrap();

            assert_eq!(staged.name, tool());
            assert_eq!(staged.version, "1.0.0");
            assert_eq!(staged.bytes, bytes);
            assert!(
                source.fetched().is_empty(),
                "the source must not be asked for a local WASM payload"
            );
        }

        #[test]
        fn wasm_artifact_missing_locally_pulled_and_staged() {
            let dir = tempdir().unwrap();
            let registry = LocalRegistry::new(dir.path());
            let bytes = make_zip("my-tool", "1.0.0");

            let (sources, source) = ana_sources(|source| {
                source.publish("v1", "my-tool", "1.0.0", &[], bytes.clone());
            });

            let staged = ensure_artifact_for_deploy(&tool(), "1.0.0", &registry, &sources).unwrap();

            assert_eq!(staged.bytes, bytes);
            assert_eq!(
                source.fetched(),
                [("v1".to_string(), "my-tool-1.0.0.mur.zip".to_string())]
            );
            let meta =
                std::fs::read_to_string(registry.metadata_path_for(&tool(), "1.0.0")).unwrap();
            assert!(meta.contains("\"owner_id\": 1111"), "{meta}");
        }

        #[test]
        fn pull_failure_returns_cli_error_with_artifact_name_and_version() {
            let dir = tempdir().unwrap();
            let registry = LocalRegistry::new(dir.path());

            let (sources, _) = ana_sources(|_| {});

            let err = ensure_artifact_for_deploy(
                &ArtifactName::parse("ana/missing-tool").unwrap(),
                "9.9.9",
                &registry,
                &sources,
            )
            .unwrap_err();

            assert_eq!(err.code, crate::error::E_REG_001);

            assert!(
                err.message.contains("missing-tool"),
                "error must name the artifact: {}",
                err.message
            );
            assert!(
                err.message.contains("9.9.9"),
                "error must include the version: {}",
                err.message
            );
        }

        /// No source serves the `local` scope, so a `local/` artifact missing from the store is
        /// refused without asking one.
        #[test]
        fn a_local_artifact_missing_from_the_store_is_refused_without_asking_a_source() {
            let dir = tempdir().unwrap();
            let registry = LocalRegistry::new(dir.path());
            let (sources, source) = ana_sources(|source| {
                source.publish("v1", "my-tool", "1.0.0", &[], make_zip("my-tool", "1.0.0"));
            });

            let err = ensure_artifact_for_deploy(
                &ArtifactName::parse("local/my-tool").unwrap(),
                "1.0.0",
                &registry,
                &sources,
            )
            .unwrap_err();

            assert_eq!(err.code, crate::error::E_REG_001);
            assert_eq!(
                err.message,
                "artifact local/my-tool@1.0.0 is not in the store, and no source serves the \
                 'local' scope"
            );
            assert_eq!(
                err.hint.as_deref(),
                Some(
                    "a local/ artifact is installed from its .mur.zip file: \
                     mur install ./my-tool-1.0.0.mur.zip"
                )
            );
            assert!(
                source.fetched().is_empty(),
                "no source may be asked for a local/ artifact"
            );
        }

        /// A native payload an older mur stored is refused with `E-RUN-061`, and no source is
        /// asked for a replacement.
        #[test]
        fn a_stored_native_payload_is_refused_without_asking_a_source() {
            let dir = tempdir().unwrap();
            let registry = LocalRegistry::new(dir.path());
            store_native_at_generic_path(
                &registry,
                &tool(),
                "1.0.0",
                &make_native_zip("my-tool", "1.0.0"),
            );
            let (sources, source) = ana_sources(|source| {
                source.publish("v1", "my-tool", "1.0.0", &[], make_zip("my-tool", "1.0.0"));
            });

            let err =
                ensure_artifact_for_deploy(&tool(), "1.0.0", &registry, &sources).unwrap_err();

            assert_eq!(err.code, crate::error::E_RUN_061);
            assert!(
                err.message.contains("ana/my-tool") && err.message.contains("implementation"),
                "{}",
                err.message
            );
            assert!(source.fetched().is_empty());
        }
    }

    #[test]
    fn lifecycle_end_warning_classifies_each_resolved_lifecycle() {
        let lifecycle = |acceptance: &str, after: &str| {
            format!("lifecycle:\n  task_acceptance: {acceptance}\n  after_task: {after}\n")
        };
        let script =
            RuntimeManifest::from_yaml_str("name: cap\nversion: 0.1.0\nartifacts: []\n").unwrap();
        // (case, manifest, deploy env, expected substrings; empty means no warning)
        type Case = (
            &'static str,
            RuntimeManifest,
            Vec<(&'static str, &'static str)>,
            Vec<&'static str>,
        );
        let cases: Vec<Case> = vec![
            (
                "queue+sleep",
                door_manifest(&lifecycle("queue", "sleep")),
                vec![],
                vec![],
            ),
            (
                "queue+exit",
                door_manifest(&lifecycle("queue", "exit")),
                vec![],
                vec![
                    "task_acceptance: queue",
                    "after_task: exit",
                    "30 s",
                    "MURMUR_A2A_TIMEOUT_SECS",
                ],
            ),
            (
                "single+exit",
                door_manifest(&lifecycle("single", "exit")),
                vec![],
                vec![
                    "task_acceptance: single",
                    "after_task: exit",
                    "30 s",
                    "MURMUR_A2A_TIMEOUT_SECS",
                ],
            ),
            (
                "single+sleep",
                door_manifest(&lifecycle("single", "sleep")),
                vec![],
                vec![
                    "task_acceptance: single",
                    "after_task: sleep",
                    "30 s",
                    "MURMUR_A2A_TIMEOUT_SECS",
                ],
            ),
            (
                "none+exit",
                door_manifest(&lifecycle("none", "exit")),
                vec![],
                vec!["task_acceptance: none", "after_task: exit"],
            ),
            (
                "none+sleep",
                door_manifest(&lifecycle("none", "sleep")),
                vec![],
                vec!["task_acceptance: none", "after_task: sleep"],
            ),
            (
                "no lifecycle block",
                door_manifest(""),
                vec![],
                vec![
                    "task_acceptance: single",
                    "after_task: exit",
                    "default",
                    "30 s",
                ],
            ),
            ("no inference", script, vec![], vec![]),
            (
                "deploy env sets the window",
                door_manifest(""),
                vec![
                    ("MURMUR_A2A_TIMEOUT_SECS", "15"),
                    ("MURMUR_A2A_TIMEOUT_SECS", "90"),
                ],
                vec!["90 s", "MURMUR_A2A_TIMEOUT_SECS"],
            ),
            (
                "unparseable window",
                door_manifest(""),
                vec![("MURMUR_A2A_TIMEOUT_SECS", "soon")],
                vec!["30 s", "MURMUR_A2A_TIMEOUT_SECS"],
            ),
        ];
        for (case, manifest, env, expected) in cases {
            let warning = lifecycle_end_warning(&manifest, &env);
            if expected.is_empty() {
                assert!(warning.is_none(), "{case}: {warning:?}");
                continue;
            }
            let warning = warning.unwrap_or_else(|| panic!("{case}: expected a warning"));
            for needle in ["W-DEPLOY-003", "queue", "sleep", "--allow-exit"]
                .into_iter()
                .chain(expected)
            {
                assert!(
                    warning.contains(needle),
                    "{case}: no {needle:?} in {warning}"
                );
            }
            if case.starts_with("none") {
                assert!(
                    !warning.contains("MURMUR_A2A_TIMEOUT_SECS"),
                    "{case}: {warning}"
                );
            }
            if !case.contains("no lifecycle") && !case.contains("window") {
                assert!(!warning.contains("default"), "{case}: {warning}");
            }
        }
    }

    fn door_manifest(extra: &str) -> RuntimeManifest {
        RuntimeManifest::from_yaml_str(&format!(
            "name: my-agent\nversion: 0.1.0\nartifacts:\n  - name: local/drv\n    version: 1.0.0\n    \
             runtime: driver\n    gateway:\n      endpoint: https://api.example.com\n      \
             api_key: k\ninference:\n  transport: http\n  model: m\n  driver:\n    \
             artifact: local/drv\n{extra}"
        ))
        .unwrap()
    }

    #[test]
    fn the_url_names_the_address_ssh_config_gives_the_host() {
        // As OpenSSH's `ssh -G ubuntu@murtest` prints it for `Host murtest` / `HostName …`.
        let alias = "user ubuntu\nhostname 98.93.229.50\nport 22\naddressfamily any\n\
                     batchmode yes\nconnecttimeout 10\nidentityfile ~/.ssh/id_ed25519\n";
        for (host, printed, url_host) in [
            ("murtest", alias, "98.93.229.50"),
            ("203.0.113.10", "hostname 203.0.113.10\n", "203.0.113.10"),
            (
                "EC2-1-2-3-4.compute-1.amazonaws.com",
                "user root\nhostname ec2-1-2-3-4.compute-1.amazonaws.com\nport 22\n",
                "EC2-1-2-3-4.compute-1.amazonaws.com",
            ),
            ("murtest", "user root\nport 22\n", "murtest"),
            ("murtest", "", "murtest"),
        ] {
            assert_eq!(
                choose_url_host(host, ssh_config_hostname(printed)),
                url_host,
                "--host {host}"
            );
        }
        assert_eq!(door_url("2001:db8::7", 8080), "http://[2001:db8::7]:8080");
        assert_eq!(door_url("98.93.229.50", 8080), "http://98.93.229.50:8080");
    }

    #[test]
    fn door_lines_warn_about_a_published_public_door() {
        let lines = door_lines(
            &door_manifest(""),
            "http://203.0.113.9:41873",
            "root",
            "203.0.113.9",
            Elevation::None,
        );
        assert_eq!(lines.len(), 1);
        let DoorLine::Warning(warning) = &lines[0] else {
            panic!("expected a warning: {lines:?}");
        };
        assert!(warning.starts_with("warning[W-SEC-032]: the door is published at http://203.0.113.9:41873 and network.authentication is not declared"), "{warning}");
        assert_eq!(
            warning,
            &capsule_runtime::public_door_warning(
                &door_manifest(""),
                capsule_runtime::DoorExposure::Published("http://203.0.113.9:41873")
            )
            .unwrap()
        );
    }

    /// The line names no session: `mur token` reads the newest live session, which every restart
    /// of the capsule replaces with one minting the same tokens.
    #[test]
    fn door_lines_name_the_command_that_reads_a_token_on_the_target() {
        let manifest = door_manifest(
            "network:\n  authentication:\n    scheme: bearer\n    credentials:\n      \
             watcher: {scopes: [GetTask]}\n      auditor: {scopes: [GetTask]}\n",
        );
        let lines = |user: &str, elevation: Elevation| {
            door_lines(
                &manifest,
                "http://203.0.113.9:41873",
                user,
                "203.0.113.9",
                elevation,
            )
        };
        assert_eq!(
            lines("root", Elevation::None),
            vec![DoorLine::TokenHint(
                "door: bearer — read a token on the target: ssh root@203.0.113.9 \
                 /usr/local/bin/mur token"
                    .to_string()
            )]
        );
        // The token lives under root's `HOME`, so a sudo login reads it through `sudo -H`.
        assert_eq!(
            lines("ubuntu", Elevation::Sudo),
            vec![DoorLine::TokenHint(
                "door: bearer — read a token on the target: ssh ubuntu@203.0.113.9 sudo -H \
                 /usr/local/bin/mur token"
                    .to_string()
            )]
        );
    }

    #[test]
    fn the_start_script_never_asks_for_the_tokens() {
        let script = start(true);
        assert!(script.contains(" --json "), "{script}");
        assert!(
            !script.contains(capsule_runtime::READINESS_TOKENS_FLAG),
            "{script}"
        );
    }

    /// A failed `--replace` starts again what the park stopped, and the capsule of a deployment
    /// that ran but was never stopped (its park failed first), so only a deployment that was not
    /// running is left as it was.
    #[test]
    fn a_failed_replace_starts_what_ran_before_it() {
        let parked = |running, capsule_stopped, roost_stopped| Parked {
            deployment_id: "dep_0193ab00000000000000000000c0ffee".to_string(),
            port: Some(9000),
            url: None,
            running,
            capsule_stopped,
            roost_stopped,
        };
        for (running, capsule_stopped, roost_stopped, expected) in [
            (true, true, true, (true, true)),
            (true, true, false, (false, true)),
            (true, false, false, (false, true)),
            (false, false, false, (false, false)),
        ] {
            assert_eq!(
                units_to_start(&parked(running, capsule_stopped, roost_stopped)),
                expected,
                "running {running}, capsule stopped {capsule_stopped}, roost stopped {roost_stopped}"
            );
        }
    }
}
