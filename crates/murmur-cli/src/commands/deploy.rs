use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

use capsule_runtime::precompile::Precompiled;
use chrono::Utc;
use clap::Subcommand;
use console::{measure_text_width, style};
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use murmur_artifact::{
    load_runtime_manifest, ArtifactName, LocalRegistry, RuntimeManifest, MANIFEST_FILENAME,
};
use rayon::prelude::*;
use uuid::Uuid;

use crate::{
    error::{CliError, E_IO_001, E_IO_003},
    source::Sources,
};

use super::deploy_state::{append_deployment, DeploymentRecord};
use super::precompile::PrecompileReport;

// ─── error codes ─────────────────────────────────────────────────────────────

const E_DEPLOY_003: &str = "E-DEPLOY-003";
const E_DEPLOY_004: &str = "E-DEPLOY-004";
const E_DEPLOY_006: &str = "E-DEPLOY-006";
/// The capsule was not up after its start: it exited before its startup line, exited during the
/// settle time, or its door did not answer on the target.
const E_DEPLOY_007: &str = "E-DEPLOY-007";
/// The target has no systemd system manager to run the capsule as a service.
const E_DEPLOY_008: &str = "E-DEPLOY-008";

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
/// How many characters of each quoted stderr line a failed deploy keeps.
const STDERR_LINE_CHARS: usize = 300;
/// The capsule's stdout and stderr, in the deploy directory on the target.
const CAPSULE_STDOUT: &str = "capsule.stdout";
const CAPSULE_STDERR: &str = "capsule.stderr";

/// The target stored no compiled form for some or all of the uploaded artifacts; those compile on
/// the capsule's first launch.
const W_DEPLOY_001: &str = "W-DEPLOY-001";
/// The target's artifact decompression ceiling differs from this machine's; the capsule runs, and
/// its forms were compiled, under the target's.
const W_DEPLOY_002: &str = "W-DEPLOY-002";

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

        /// SSH user on the target VM (default: root)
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
    },
    /// List all deployed capsules
    Ls,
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

fn base64_encode(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let second = *chunk.get(1).unwrap_or(&0);
        let third = *chunk.get(2).unwrap_or(&0);
        let bits = ((chunk[0] as u32) << 16) | ((second as u32) << 8) | third as u32;
        let encode = |shift: u32| ALPHABET[((bits >> shift) & 63) as usize] as char;
        output.extend([
            encode(18),
            encode(12),
            if chunk.len() > 1 { encode(6) } else { '=' },
            if chunk.len() > 2 { encode(0) } else { '=' },
        ]);
    }
    output
}

// ─── SSH helpers ──────────────────────────────────────────────────────────────

fn ssh_args_base(key_path: Option<&str>, user: &str, ip: &str) -> Vec<String> {
    let mut args = vec![
        "-o".into(),
        "StrictHostKeyChecking=no".into(),
        "-o".into(),
        "UserKnownHostsFile=/dev/null".into(),
        "-o".into(),
        "LogLevel=ERROR".into(),
        "-o".into(),
        "ConnectTimeout=10".into(),
    ];
    if let Some(key) = key_path {
        args.push("-i".into());
        args.push(key.to_string());
    }
    args.push(format!("{user}@{ip}"));
    args
}

fn wait_for_ssh(
    ip: &str,
    key_path: Option<&str>,
    user: &str,
    timeout: Duration,
) -> Result<(), CliError> {
    let start = Instant::now();
    let mut delay = Duration::from_secs(2);

    loop {
        let result = Command::new("ssh")
            .args(ssh_args_base(key_path, user, ip))
            .arg("true")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output();

        match result {
            Ok(o) if o.status.success() => return Ok(()),
            _ => {}
        }

        if start.elapsed() >= timeout {
            return Err(CliError::new(
                E_DEPLOY_003,
                format!("SSH not available on {ip} after {}s", timeout.as_secs()),
            ));
        }
        std::thread::sleep(delay);
        delay = (delay * 2).min(Duration::from_secs(10));
    }
}

fn ssh_exec(
    ip: &str,
    key_path: Option<&str>,
    user: &str,
    command: &str,
) -> Result<String, CliError> {
    let mut args = ssh_args_base(key_path, user, ip);
    args.push(command.to_string());

    let output = Command::new("ssh")
        .args(&args)
        .output()
        .map_err(|e| CliError::new(E_IO_003, format!("ssh exec: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CliError::new(
            E_DEPLOY_003,
            format!("SSH command failed (exit {}): {stderr}", output.status),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Runs `command` on the target like [`ssh_exec`], but hands back its exit status, stdout and
/// stderr whatever the status. Fails only when `ssh` itself cannot be started.
fn ssh_exec_output(
    ip: &str,
    key_path: Option<&str>,
    user: &str,
    command: &str,
) -> Result<std::process::Output, CliError> {
    let mut args = ssh_args_base(key_path, user, ip);
    args.push(command.to_string());
    Command::new("ssh")
        .args(&args)
        .output()
        .map_err(|e| CliError::new(E_IO_003, format!("ssh exec: {e}")))
}

fn scp_upload(
    ip: &str,
    key_path: Option<&str>,
    user: &str,
    local: &str,
    remote: &str,
    recursive: bool,
) -> Result<(), CliError> {
    let mut args = vec![
        "-o".to_string(),
        "StrictHostKeyChecking=no".to_string(),
        "-o".to_string(),
        "UserKnownHostsFile=/dev/null".to_string(),
        "-o".to_string(),
        "LogLevel=ERROR".to_string(),
        "-o".to_string(),
        "ConnectTimeout=10".to_string(),
    ];
    if let Some(key) = key_path {
        args.push("-i".to_string());
        args.push(key.to_string());
    }
    if recursive {
        args.push("-r".to_string());
    }
    args.push(local.to_string());
    args.push(format!("{user}@{ip}:{remote}"));

    let output = Command::new("scp")
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| CliError::new(E_IO_003, format!("scp: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CliError::new(
            E_DEPLOY_003,
            format!(
                "scp upload to {user}@{ip}:{remote} failed: {}",
                stderr.trim()
            ),
        ));
    }
    Ok(())
}

// ─── artifact helpers ─────────────────────────────────────────────────────────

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

/// Returns `(local_absolute_path, remote_filename)` for every file that is
/// referenced by path in the manifest and must be uploaded alongside it.
///
/// Fields checked in `RuntimeManifest`:
///   - `inference.system_prompt_file` — path to a local file for the system prompt
///   - `inference.compaction.system_prompt_file` — path to a local file for the
///     compaction system prompt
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

/// Inner implementation of mur binary resolution; takes an explicit home directory so
/// unit tests can exercise cache-hit logic without mutating process environment variables.
/// `version` is [`target_mur_version`]'s answer; an explicit `--mur-binary` takes precedence over
/// it. `dl_progress`: optional ProgressBar to show download progress (pass `None` on cache hit
/// or in tests).
fn resolve_mur_binary_impl(
    explicit: Option<&Path>,
    version: &str,
    platform: &str,
    home: &Path,
    dl_progress: Option<&ProgressBar>,
) -> Result<std::path::PathBuf, CliError> {
    // Honour an explicitly supplied binary first.
    if let Some(p) = explicit {
        if !p.exists() {
            return Err(CliError::new(
                E_IO_001,
                format!("--mur-binary not found: {}", p.display()),
            ));
        }
        return Ok(p.to_path_buf());
    }

    let cache_dir = home.join(".murmur").join("bin");
    let cache_path = cache_dir.join(format!("mur-{version}-{platform}"));

    // Return cached copy if it exists and is non-empty.
    if cache_path.exists() && cache_path.metadata().map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(cache_path);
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
    let asset_name = format!("mur-{version}-{platform}");

    let mut release_req = client
        .get(&release_url)
        .header("User-Agent", "murmur-cli")
        .header("Accept", "application/vnd.github+json");
    if let Some(t) = &token {
        release_req = release_req.header("Authorization", format!("Bearer {t}"));
    }

    let mut release_resp = release_req.call().map_err(|e| {
        CliError::new(
            E_DEPLOY_006,
            format!(
                "could not fetch release v{version} from GitHub: {e}\n  \
                 Build from source or pass --mur-binary <path> to provide one manually."
            ),
        )
    })?;

    if !release_resp.status().is_success() {
        let status = release_resp.status();
        return Err(CliError::new(
            E_DEPLOY_006,
            format!(
                "could not fetch release v{version} from GitHub: HTTP {status}\n  \
                 Ensure GITHUB_TOKEN is exported and has repo read access.\n  \
                 Build from source or pass --mur-binary <path> to provide one manually."
            ),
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
            CliError::new(
                E_DEPLOY_006,
                format!(
                    "asset '{asset_name}' not found in release v{version}\n  \
                     Build from source or pass --mur-binary <path> to provide one manually."
                ),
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
        CliError::new(
            E_DEPLOY_006,
            format!(
                "could not download mur binary for {platform} v{version}: {e}\n  \
                 Build from source or pass --mur-binary <path> to provide one manually."
            ),
        )
    })?;

    if !asset_resp.status().is_success() {
        let status = asset_resp.status();
        return Err(CliError::new(
            E_DEPLOY_006,
            format!(
                "could not download mur binary for {platform} v{version}: HTTP {status}\n  \
                 Build from source or pass --mur-binary <path> to provide one manually."
            ),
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
                    format!("failed to read downloaded mur binary: {e}"),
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
                    format!("failed to read downloaded mur binary: {e}"),
                )
            })?
    };

    if bytes.is_empty() {
        return Err(CliError::new(
            E_DEPLOY_006,
            format!(
                "downloaded mur binary is empty — check that v{version} is released\n  \
                 Build from source or pass --mur-binary <path> to provide one manually."
            ),
        ));
    }

    std::fs::create_dir_all(&cache_dir).map_err(|e| {
        CliError::new(
            E_IO_003,
            format!("failed to create binary cache directory: {e}"),
        )
    })?;
    std::fs::write(&cache_path, &bytes)
        .map_err(|e| CliError::new(E_IO_003, format!("failed to write cached mur binary: {e}")))?;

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

/// The command that asks the target's `mur` whether it knows
/// [`capsule_runtime::child_launch::CONTAINED_LAUNCH_FLAG`], printing `accepted` or `refused`.
///
/// `mur run <flag> --help` prints help and exits 0 when clap knows the flag, and exits 2 on the
/// unknown argument before it reaches `--help` when it does not. `mur` is the target binary's
/// path.
fn build_contained_launch_probe(mur: &str) -> String {
    format!(
        "{mur} run {} --help >/dev/null 2>&1 && echo accepted || echo refused",
        capsule_runtime::child_launch::CONTAINED_LAUNCH_FLAG
    )
}

/// Whether the last non-empty line of [`build_contained_launch_probe`]'s stdout says the target's
/// `mur` accepts the flag.
fn read_contained_launch_probe(stdout: &str) -> bool {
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

/// The directory on the target a deployment's manifest, files, `.env` and capsule output live in:
/// `/root/mur-<short id>`, the short id being the first six hex characters after `dep_`.
pub(crate) fn remote_deploy_dir(deployment_id: &str) -> String {
    let hex = deployment_id.strip_prefix("dep_").unwrap_or(deployment_id);
    let short_id: String = hex.chars().take(6).collect();
    format!("/root/mur-{short_id}")
}

/// The command that asks the target whether it runs a systemd system manager that can start the
/// capsule as a service: `/run/systemd/system` exists and `systemd-run` and `systemctl` are on its
/// `PATH`. Prints `systemd` or `none`, and always exits 0.
fn build_systemd_probe() -> String {
    "[ -d /run/systemd/system ] && command -v systemd-run >/dev/null 2>&1 \
     && command -v systemctl >/dev/null 2>&1 && echo systemd || echo none"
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

/// The command that starts the capsule on the target as the transient system service `unit`
/// ([`deploy_unit_name`]), and returns once `mur` has been executed in it.
///
/// It asks the system manager (never `--user`, never `--scope`), so the capsule belongs to no login
/// session and outlives every SSH connection. `Delegate=yes` hands the unit's cgroup to `mur`,
/// which adopts it as its delegated scope; `LimitNOFILE=65536` is the open-file floor `mur doctor`
/// checks. stdout and stderr go to [`CAPSULE_STDOUT`] and [`CAPSULE_STDERR`] in the deploy
/// directory. `/bin/sh` sources the deploy's `.env` with the same [`remote_env_prefix`] the compile
/// used, so both share one `MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES`, then `exec`s `mur`, which
/// is the unit's only process and its main PID.
///
/// The `mur run` flags must stay a subset of what `mur run` accepts: an unknown flag makes the
/// remote `mur run` exit on argument parsing, which deploy reports as `E-DEPLOY-007`. Artifacts
/// are pre-staged by the upload step, so no fetch flag belongs here.
///
/// `accepts_contained_launch` is [`read_contained_launch_probe`]'s answer for the target's `mur`.
/// When it is `true` the command passes [`capsule_runtime::child_launch::CONTAINED_LAUNCH_FLAG`],
/// so a deployed capsule is contained whatever the target's global config says. A `mur` that does
/// not know the flag has no unconfined stance, so it runs contained without it.
///
/// `systemd-run` expands `$` in a service's command line, so nothing here may contain one.
fn build_start_command(
    remote_deploy_dir: &str,
    remote_manifest: &str,
    unit: &str,
    accepts_contained_launch: bool,
) -> String {
    format!(
        "systemd-run --unit={unit} --collect --quiet -p Type=exec -p Delegate=yes \
         -p LimitNOFILE=65536 -p StandardOutput=file:{remote_deploy_dir}/{CAPSULE_STDOUT} \
         -p StandardError=file:{remote_deploy_dir}/{CAPSULE_STDERR} \
         --working-directory={remote_deploy_dir} --setenv=HOME=/root \
         -- /bin/sh -c '{}'",
        build_exec_start(remote_deploy_dir, remote_manifest, accepts_contained_launch)
    )
}

/// The script the unit's `/bin/sh` runs: the `.env` prefix, then `exec mur run …`.
fn build_exec_start(
    remote_deploy_dir: &str,
    remote_manifest: &str,
    accepts_contained_launch: bool,
) -> String {
    let contained = if accepts_contained_launch {
        format!(" {}", capsule_runtime::child_launch::CONTAINED_LAUNCH_FLAG)
    } else {
        String::new()
    };
    format!(
        "{}exec {REMOTE_MUR} run --manifest {remote_manifest} --workdir {remote_deploy_dir} \
         --json{contained}",
        remote_env_prefix(remote_deploy_dir),
    )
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
fn read_door_probe(stdout: &str) -> bool {
    stdout.trim_start().starts_with("HTTP/")
}

/// The command that prints the last [`STDERR_TAIL_LINES`] lines of the capsule's stderr.
fn build_stderr_tail(remote_deploy_dir: &str) -> String {
    format!("tail -n {STDERR_TAIL_LINES} {remote_deploy_dir}/{CAPSULE_STDERR} 2>/dev/null; true")
}

/// The last [`STDERR_TAIL_LINES`] lines of `stderr`, each cut at a character boundary to
/// [`STDERR_LINE_CHARS`] characters, with trailing blank lines dropped.
fn stderr_tail(stderr: &str) -> Vec<String> {
    let lines: Vec<&str> = stderr.trim_end().lines().collect();
    lines[lines.len().saturating_sub(STDERR_TAIL_LINES)..]
        .iter()
        .map(|line| line.chars().take(STDERR_LINE_CHARS).collect())
        .collect()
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

/// The message of a deploy that stopped `unit` because the capsule is not up: `what` happened,
/// then the capsule's own last stderr lines, the command that reads the whole file, and that
/// nothing was recorded.
fn not_up_message(
    what: &str,
    unit: &str,
    stderr_lines: &[String],
    remote_deploy_dir: &str,
    ssh_user: &str,
    host: &str,
) -> String {
    let mut message = format!(
        "{what}; the unit {unit} was stopped and no deployment was recorded\n  capsule stderr \
         (last {} line{} of {remote_deploy_dir}/{CAPSULE_STDERR}):",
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
    message.push_str(&format!(
        "\n  read the whole file: ssh {ssh_user}@{host} cat {remote_deploy_dir}/{CAPSULE_STDERR}"
    ));
    message
}

/// Stops the capsule's unit on the target when dropped, unless disarmed: every failure after the
/// start, however it returns, leaves no capsule running unrecorded.
struct UnitGuard<'a> {
    host: &'a str,
    key: Option<&'a str>,
    user: &'a str,
    unit: String,
    armed: bool,
}

impl UnitGuard<'_> {
    /// Stops the unit now, once; a later drop does nothing.
    fn stop(&mut self) {
        if std::mem::take(&mut self.armed) {
            let _ = ssh_exec_output(
                self.host,
                self.key,
                self.user,
                &format!("systemctl stop {}", self.unit),
            );
        }
    }
}

impl Drop for UnitGuard<'_> {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Where the deploy installs `mur` on the target.
const REMOTE_MUR: &str = "/usr/local/bin/mur";

// ─── run_deploy ───────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_deploy(
    host: &str,
    ssh_key_arg: Option<&Path>,
    ssh_user: &str,
    manifest_arg: &Path,
    workdir_arg: Option<&Path>,
    mur_binary_arg: Option<&Path>,
    env_vars: &[String],
    env_file_arg: Option<&Path>,
    target_platform: &str,
    no_precompile: bool,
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
    let artifact_refs = collect_deploy_artifacts(&runtime_manifest);
    let local_registry = LocalRegistry::from_default_home().map_err(CliError::from)?;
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

    // ── Progress styles ───────────────────────────────────────────────────────
    let multi = MultiProgress::new();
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
        if is_mur_explicit {
            format!("{} ↑ mur binary", style("·").dim())
        } else {
            format!("{} ↓ mur v{mur_version}", style("·").dim())
        },
    );
    let ssh_pb = add_pending(&multi, &pending_style, format!("{} SSH", style("·").dim()));
    let binary_pb = add_pending(
        &multi,
        &pending_style,
        format!("{} ↑ mur binary", style("·").dim()),
    );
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

    let ul_spinners: Vec<ProgressBar> = artifact_refs
        .iter()
        .map(|(name, version)| {
            add_pending(
                &multi,
                &pending_l2,
                format!("{} ↑ {name}@{version}", style("·").dim()),
            )
        })
        .collect();

    // ─ Compile on the target ─────────────────────────────────────────────────
    let compile_pb: Option<ProgressBar> = if !no_precompile && n_arts > 0 {
        Some(add_pending(
            &multi,
            &pending_style,
            format!(
                "{} ⚙ compile {} artifact{}",
                style("·").dim(),
                n_arts,
                s(n_arts)
            ),
        ))
    } else {
        None
    };

    // ─ Start capsule ─────────────────────────────────────────────────────────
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
    let local_mur_binary = if is_mur_cached || is_mur_explicit {
        let path =
            resolve_mur_binary_impl(mur_binary_arg, mur_version, target_platform, &home, None)?;
        let done_label = if is_mur_explicit {
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            format!(
                "{} ↑ mur binary  {}  (explicit)",
                style("✓").green().bold(),
                format_bytes(size)
            )
        } else {
            format!("{} ↓ mur v{mur_version}  cached", style("✓").green().bold())
        };
        finish_step(&mur_bin_pb, &done_style, done_label);
        path
    } else {
        // Not cached — activate with level-1 download style and stream progress.
        mur_bin_pb.set_style(download_l1.clone());
        mur_bin_pb.set_message(format!("↓ mur v{mur_version}"));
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
                "{} ↓ mur v{mur_version}  {}",
                style("✓").green().bold(),
                format_bytes(size)
            ),
        );
        path
    };

    // ── 3. Wait for SSH ───────────────────────────────────────────────────────
    activate_step(&ssh_pb, &spinner_style, "SSH  connecting...");
    wait_for_ssh(host, key_ref, ssh_user, Duration::from_secs(30))?;
    finish_step(
        &ssh_pb,
        &done_style,
        format!("{} SSH  ready", style("✓").green().bold()),
    );
    multi.remove(&ssh_pb); // collapse SSH once ready — next step appears in its place

    // ── 3.1. The target must run systemd ──────────────────────────────────────
    // The capsule runs as a system service; a target without a system manager is refused before
    // anything is uploaded. An ssh failure here stops the deploy too (`E-DEPLOY-003`).
    if !read_systemd_probe(&ssh_exec(host, key_ref, ssh_user, &build_systemd_probe())?) {
        return Err(CliError::new(
            E_DEPLOY_008,
            format!(
                "{host} has no systemd system manager (no /run/systemd/system, or no systemd-run \
                 or systemctl on its PATH); mur deploy runs the capsule as a systemd service, so \
                 nothing was uploaded"
            ),
        ));
    }

    // ── 4. Upload mur binary ──────────────────────────────────────────────────
    // Upload to /tmp first; then move into /usr/local/bin.
    // Direct scp to /usr/local/bin/mur fails on some VPS with "dest open: Failure"
    // because SFTP-mode scp has restricted access to system dirs even as root.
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

    let bin_result = (|| -> Result<(), CliError> {
        scp_upload(
            host,
            key_ref,
            ssh_user,
            &local_mur_binary.to_string_lossy(),
            "/tmp/mur-upload",
            false,
        )?;
        ssh_exec(host, key_ref, ssh_user,
            "mkdir -p /usr/local/bin && mv /tmp/mur-upload /usr/local/bin/mur && chmod +x /usr/local/bin/mur")?;
        Ok(())
    })();

    bin_running.store(false, Ordering::Relaxed);
    let _ = bin_ticker.join();

    match bin_result {
        Ok(()) => {
            binary_pb.set_position(binary_size);
            finish_step(
                &binary_pb,
                &done_style,
                format!(
                    "{} ↑ mur binary  {}",
                    style("✓").green().bold(),
                    format_bytes(binary_size)
                ),
            );
        }
        Err(e) => {
            abandon_step(
                &binary_pb,
                &done_style,
                format!("{} ↑ mur binary  failed", style("✗").red().bold()),
            );
            return Err(e);
        }
    }

    // ── 5. Upload capsule manifest and workdir ────────────────────────────────
    let remote_deploy_dir = remote_deploy_dir(&deployment_id);
    ssh_exec(
        host,
        key_ref,
        ssh_user,
        &format!("mkdir -p {remote_deploy_dir}"),
    )?;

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

    scp_upload(
        host,
        key_ref,
        ssh_user,
        &manifest_path.to_string_lossy(),
        &remote_manifest,
        false,
    )?;

    for (local_path, remote_name) in &manifest_files {
        scp_upload(
            host,
            key_ref,
            ssh_user,
            &local_path.to_string_lossy(),
            &format!("{remote_deploy_dir}/{remote_name}"),
            false,
        )?;
    }

    if let Some(wd) = workdir_arg {
        scp_upload(
            host,
            key_ref,
            ssh_user,
            &wd.to_string_lossy(),
            &format!("{remote_deploy_dir}/workdir"),
            true,
        )?;
    }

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

    // ── 6. Upload pre-staged artifacts (parallel) ─────────────────────────────
    // Level-1 header activates; level-2 upload spinners run in parallel; collapse
    // the level-2 bars when all uploads finish, leaving only the header summary.
    if !staged.is_empty() {
        if let Some(ref pb) = ul_header_pb {
            activate_step(
                pb,
                &spinner_style,
                format!("↑ {} artifact{}", staged.len(), s(staged.len())),
            );
        }

        // Write all staging files to disk first (fast, sequential).
        // The staging directory is laid out as a store, so each file's local and remote paths
        // come from the same builders.
        let staging_store = LocalRegistry::new(&staging_dir);
        for artifact in &staged {
            let staged_zip = artifact.payload_path_in(&staging_store);
            if let Some(parent) = staged_zip.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    CliError::new(E_IO_003, format!("staging {}: {e}", artifact.name))
                })?;
            }
            std::fs::write(&staged_zip, &artifact.bytes)
                .map_err(|e| CliError::new(E_IO_003, format!("staging {}: {e}", artifact.name)))?;
            std::fs::write(
                artifact.sha256_path_in(&staging_store),
                artifact.sha256.as_bytes(),
            )
            .map_err(|e| {
                CliError::new(E_IO_003, format!("staging sha256 {}: {e}", artifact.name))
            })?;
        }

        // Parallel scp uploads — each artifact drives its own level-2 progress bar.
        // scp is a subprocess so we can't stream bytes; a background ticker fills
        // the bar 0→85% while scp runs, then jumps to 100% on completion.
        // Returns Ok(bytes_uploaded) on success for the group summary.
        let ul_raw: Vec<Result<u64, CliError>> = staged
            .par_iter()
            .enumerate()
            .map(|(i, artifact)| -> Result<u64, CliError> {
                let pb = &ul_spinners[i];
                let size = artifact.bytes.len() as u64;

                // Set up determinate bar (same template as downloads).
                pb.set_style(download_l2.clone());
                pb.set_length(size);
                pb.set_message(format!("↑ {}@{}", artifact.name, artifact.version));
                pb.enable_steady_tick(Duration::from_millis(80));

                // Fake ticker: fills 0 → 85% of file size over ~10s.
                let running = Arc::new(AtomicBool::new(true));
                let running2 = running.clone();
                let pb_tick = pb.clone();
                let ticker = std::thread::spawn(move || {
                    let target = (size as f64 * 0.85) as u64;
                    let chunk = (target / 50).max(1024); // ~50 ticks × 200ms = 10s to reach target
                    loop {
                        std::thread::sleep(Duration::from_millis(200));
                        if !running2.load(Ordering::Relaxed) {
                            break;
                        }
                        let pos = pb_tick.position();
                        if pos < target {
                            pb_tick.set_position((pos + chunk).min(target));
                        }
                    }
                });

                let result = (|| {
                    let staging_store = LocalRegistry::new(&staging_dir);
                    let remote_store = remote_store();
                    let remote_zip = artifact.payload_path_in(&remote_store);
                    let remote_dir = remote_zip
                        .parent()
                        .map(|dir| dir.display().to_string())
                        .unwrap_or_default();
                    ssh_exec(host, key_ref, ssh_user, &format!("mkdir -p {remote_dir}"))?;
                    scp_upload(
                        host,
                        key_ref,
                        ssh_user,
                        &artifact.payload_path_in(&staging_store).to_string_lossy(),
                        &remote_zip.to_string_lossy(),
                        false,
                    )?;
                    scp_upload(
                        host,
                        key_ref,
                        ssh_user,
                        &artifact.sha256_path_in(&staging_store).to_string_lossy(),
                        &artifact.sha256_path_in(&remote_store).to_string_lossy(),
                        false,
                    )?;
                    Ok(())
                })();

                // Stop ticker (waits at most one 200ms sleep cycle).
                running.store(false, Ordering::Relaxed);
                let _ = ticker.join();

                match result {
                    Ok(()) => {
                        pb.set_position(size); // fill bar to 100%
                        finish_step(
                            pb,
                            &done_l2,
                            format!(
                                "{} ↑ {}@{}  {}",
                                style("✓").green().bold(),
                                artifact.name,
                                artifact.version,
                                format_bytes(size)
                            ),
                        );
                        Ok(size)
                    }
                    Err(e) => {
                        abandon_step(
                            pb,
                            &done_l2,
                            format!(
                                "{} ↑ {}@{}  failed",
                                style("✗").red().bold(),
                                artifact.name,
                                artifact.version
                            ),
                        );
                        Err(e)
                    }
                }
            })
            .collect();

        // Collapse level-2 upload bars regardless of success/failure.
        for pb in &ul_spinners {
            multi.remove(pb);
        }

        match ul_raw.into_iter().collect::<Result<Vec<u64>, _>>() {
            Ok(sizes) => {
                if let Some(ref pb) = ul_header_pb {
                    let total: u64 = sizes.iter().sum();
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
            }
            Err(e) => {
                if let Some(ref pb) = ul_header_pb {
                    abandon_step(
                        pb,
                        &done_style,
                        format!("{} ↑ artifacts  upload failed", style("✗").red().bold()),
                    );
                }
                return Err(e);
            }
        }
    }

    // ── 7. Write .env file to VM ──────────────────────────────────────────────
    if !parsed_env.is_empty() {
        let env_file_content = parsed_env
            .iter()
            .map(|(k, v)| format!("{k}={v}\n"))
            .collect::<String>();
        let encoded = base64_encode(env_file_content.as_bytes());
        let cmd = format!(
            "printf '%s' '{encoded}' | base64 -d > {remote_deploy_dir}/.env && chmod 600 {remote_deploy_dir}/.env"
        );
        ssh_exec(host, key_ref, ssh_user, &cmd)?;
    }

    // ── 7.1. Compile the uploaded artifacts on the target ─────────────────────
    // After the `.env` and under its prefix, so the forms are keyed under the ceiling the capsule
    // launches with. Nothing here fails the deploy: a form the target did not store is compiled
    // on the capsule's first launch.
    if let Some(ref pb) = compile_pb {
        activate_step(
            pb,
            &spinner_style,
            format!("⚙ compile {} artifact{}", n_arts, s(n_arts)),
        );
        let remote_zips: Vec<String> = staged.iter().map(remote_payload_path).collect();
        let command = build_precompile_command(&remote_deploy_dir, &remote_zips);
        let compile_start = Instant::now();
        let (report, stderr) = match ssh_exec_output(host, key_ref, ssh_user, &command) {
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
                        n_arts,
                        s(n_arts),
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
    }

    // ── 8. Start capsule ──────────────────────────────────────────────────────
    activate_step(&start_pb, &spinner_style, "→ starting capsule...");

    // Fail closed: the probe always exits 0 on the target, so a non-zero status is ssh itself
    // failing, and it stops the deploy here. Reading it as `refused` would start a `mur` that
    // knows the flag without it, unconfined if the target's global config says so.
    let accepts_contained_launch = read_contained_launch_probe(&ssh_exec(
        host,
        key_ref,
        ssh_user,
        &build_contained_launch_probe(REMOTE_MUR),
    )?);
    let unit = deploy_unit_name(&deployment_id);
    let start_command = build_start_command(
        &remote_deploy_dir,
        &remote_manifest,
        &unit,
        accepts_contained_launch,
    );
    // Armed before the start: from here on, any failure stops the unit.
    let mut unit_guard = UnitGuard {
        host,
        key: key_ref,
        user: ssh_user,
        unit: unit.clone(),
        armed: true,
    };
    ssh_exec(host, key_ref, ssh_user, &start_command)?;

    let not_up = |guard: &mut UnitGuard<'_>, code: &'static str, what: String| -> CliError {
        guard.stop();
        let tail = ssh_exec_output(
            host,
            key_ref,
            ssh_user,
            &build_stderr_tail(&remote_deploy_dir),
        )
        .map(|output| stderr_tail(&String::from_utf8_lossy(&output.stdout)))
        .unwrap_or_default();
        abandon_step(
            &start_pb,
            &done_style,
            format!("{} → capsule  not up", style("✗").red().bold()),
        );
        CliError::new(
            code,
            not_up_message(&what, &unit, &tail, &remote_deploy_dir, ssh_user, host),
        )
    };

    activate_step(
        &start_pb,
        &spinner_style,
        "→ waiting for the capsule's startup line...",
    );
    let startup = read_startup_wait(
        &ssh_exec_output(
            host,
            key_ref,
            ssh_user,
            &build_startup_wait(&remote_deploy_dir, &unit),
        )
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default(),
    );
    let json_line = match startup {
        StartupWait::Line(line) => line,
        StartupWait::Exited => {
            return Err(not_up(
                &mut unit_guard,
                E_DEPLOY_007,
                describe_not_up(NotUp::ExitedBeforeStartupLine, ""),
            ))
        }
        StartupWait::Timeout => {
            return Err(not_up(
                &mut unit_guard,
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
                &mut unit_guard,
                E_DEPLOY_004,
                format!("could not parse capsule startup JSON '{json_line}': {e}"),
            ))
        }
    };
    let Some(url_field) = start_info["url"].as_str() else {
        return Err(not_up(
            &mut unit_guard,
            E_DEPLOY_004,
            "startup JSON missing 'url' field".to_string(),
        ));
    };
    let Some(port) = url_field
        .rsplit(':')
        .next()
        .filter(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_string)
    else {
        return Err(not_up(
            &mut unit_guard,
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
    let settled = ssh_exec_output(host, key_ref, ssh_user, &build_settle_check(&unit))
        .map(|output| read_settle_check(&String::from_utf8_lossy(&output.stdout)))
        .unwrap_or(false);
    if !settled {
        return Err(not_up(
            &mut unit_guard,
            E_DEPLOY_007,
            describe_not_up(NotUp::ExitedWhileSettling, &port),
        ));
    }
    activate_step(
        &start_pb,
        &spinner_style,
        format!("→ probing the door  port {port}..."),
    );
    let answered = ssh_exec_output(host, key_ref, ssh_user, &build_door_probe(&port))
        .map(|output| read_door_probe(&String::from_utf8_lossy(&output.stdout)))
        .unwrap_or(false);
    if !answered {
        return Err(not_up(
            &mut unit_guard,
            E_DEPLOY_007,
            describe_not_up(NotUp::DoorDidNotAnswer, &port),
        ));
    }

    // Make the capsule reachable from outside the VM.
    // mur run binds to 127.0.0.1 (loopback); iptables DNAT redirects external traffic
    // to that loopback address. route_localnet is required for DNAT to loopback to work.
    // ufw allow opens the port in the kernel firewall.
    // All three commands are silent/non-fatal — if a mechanism isn't available the others still apply.
    let _ = ssh_exec(host, key_ref, ssh_user, &format!(
        "sysctl -w net.ipv4.conf.all.route_localnet=1 >/dev/null 2>&1; \
         iptables -t nat -A PREROUTING -p tcp --dport {port} -j DNAT --to-destination 127.0.0.1:{port} >/dev/null 2>&1; \
         ufw allow {port}/tcp >/dev/null 2>&1; \
         true"
    ));

    let public_url = format!("http://{host}:{port}");

    finish_step(
        &start_pb,
        &done_style,
        format!(
            "{} → capsule  started · port {port}",
            style("✓").green().bold()
        ),
    );
    // The port is on the network now, whatever the capsule bound: say who may call it.
    multi.suspend(|| {
        for line in door_lines(&runtime_manifest, &start_info, &public_url, ssh_user, host) {
            match line {
                DoorLine::Warning(warning) => capsule_runtime::report_eprintln!("{warning}"),
                DoorLine::TokenHint(hint) => capsule_runtime::report_println!("{hint}"),
            }
        }
    });

    // ── 10. Persist deployment record ─────────────────────────────────────────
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
    };
    append_deployment(record)?;
    // Recorded: the capsule stays up now, whatever happens to this process.
    unit_guard.armed = false;

    // ── 11. Success summary box ────────────────────────────────────────────────
    let elapsed = deploy_start.elapsed().as_secs();
    let capsule_name = &runtime_manifest.name;

    // Build content lines; measure_text_width strips ANSI codes for accurate width.
    let title = format!(
        "{}  {}",
        style("∞").green().bold(),
        style(capsule_name).cyan().bold()
    );
    let blank = String::new();
    let row_url = format!(
        "{}  {}",
        style("url ").dim(),
        style(&public_url).underlined()
    );
    // Show "dep_" prefix + first 8 hex chars: "dep_01954a3b" (12 chars, self-describing)
    let row_job = format!("{}  {}", style("dep ").dim(), &deployment_id[..12]);
    let row_time = format!("{}  {}s", style("time").dim(), elapsed);
    let rows: &[&str] = &[&title, &blank, &row_url, &row_job, &row_time];

    let max_vis = rows
        .iter()
        .map(|l| measure_text_width(l))
        .max()
        .unwrap_or(30);
    let h_bar = "─".repeat(max_vis + 4); // 2-space padding each side
    multi.println(format!("\n  ┌{h_bar}┐"))?;
    for row in rows {
        let vis = measure_text_width(row);
        let pad = " ".repeat(max_vis - vis);
        multi.println(format!("  │  {row}{pad}  │"))?;
    }
    multi.println(format!("  └{h_bar}┘\n"))?;
    drop(multi); // ensure all bars finalize before returning
    Ok(())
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
/// is one line naming the `ssh … mur token` command that reads a token from the session's running
/// record on the target: no token leaves the target. The session id comes off the remote readiness
/// line; without one the command names none, which `mur token` reads as `@1`.
fn door_lines(
    manifest: &RuntimeManifest,
    start_info: &serde_json::Value,
    public_url: &str,
    ssh_user: &str,
    host: &str,
) -> Vec<DoorLine> {
    if let Some(warning) = capsule_runtime::public_door_warning(
        manifest,
        capsule_runtime::DoorExposure::Published(public_url),
    ) {
        return vec![DoorLine::Warning(warning)];
    }
    let mut command = format!("ssh {ssh_user}@{host} /usr/local/bin/mur token");
    if let Some(session_id) = start_info
        .get("session_id")
        .and_then(serde_json::Value::as_str)
        .filter(|session_id| !session_id.is_empty())
    {
        command.push(' ');
        command.push_str(session_id);
    }
    vec![DoorLine::TokenHint(format!(
        "door: bearer — read a token on the target: {command}"
    ))]
}

#[cfg(test)]
mod tests {
    use std::fs;

    use murmur_artifact::RuntimeManifest;
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn base64_encode_matches_rfc_4648_vectors() {
        for (plain, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64_encode(plain.as_bytes()), encoded);
        }
    }

    // ─── build_start_command ──────────────────────────────────────────────────

    const UNIT: &str = "mur-dep_0193ab.service";

    fn start(contained: bool) -> String {
        build_start_command(
            "/root/mur-abc123",
            "/root/mur-abc123/murmur.yaml",
            UNIT,
            contained,
        )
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

    /// The capsule starts as a transient system service of its own, never as a child of the
    /// deploy's SSH session, never through a user manager and never as a scope.
    #[test]
    fn the_start_script_is_pinned_byte_for_byte() {
        let head = "systemd-run --unit=mur-dep_0193ab.service --collect --quiet -p Type=exec \
                    -p Delegate=yes -p LimitNOFILE=65536 \
                    -p StandardOutput=file:/root/mur-abc123/capsule.stdout \
                    -p StandardError=file:/root/mur-abc123/capsule.stderr \
                    --working-directory=/root/mur-abc123 --setenv=HOME=/root -- /bin/sh -c \
                    '[ -f /root/mur-abc123/.env ] && set -a && . /root/mur-abc123/.env && set +a; \
                    exec /usr/local/bin/mur run --manifest /root/mur-abc123/murmur.yaml \
                    --workdir /root/mur-abc123 --json";
        assert_eq!(start(true), format!("{head} --contained-launch'"));
        assert_eq!(start(false), format!("{head}'"));
        for script in [start(true), start(false)] {
            for word in ["--user", "--scope", "nohup", "$"] {
                assert!(!script.contains(word), "{word} in {script}");
            }
        }
        let unit = deploy_unit_name("dep_0193ab");
        assert_eq!(unit, "mur-dep_0193ab.service");
        assert!(!unit.starts_with("murmur-"), "{unit}");
        assert_eq!(
            remote_deploy_dir("dep_abc1234567890abcdef1234567890ab"),
            "/root/mur-abc123"
        );
    }

    /// The checks deploy runs on the target around the start, and how it reads each answer.
    #[test]
    fn the_target_checks_are_pinned_and_read_from_their_last_line() {
        assert_eq!(
            build_systemd_probe(),
            "[ -d /run/systemd/system ] && command -v systemd-run >/dev/null 2>&1 \
             && command -v systemctl >/dev/null 2>&1 && echo systemd || echo none"
        );
        assert!(read_systemd_probe("motd\nsystemd\n"));
        assert!(!read_systemd_probe("none\n"));
        assert!(!read_systemd_probe(""));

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
    }

    #[test]
    fn the_stderr_tail_keeps_the_last_lines_cut_at_a_character_boundary() {
        let many: String = (1..=30).map(|n| format!("line {n}\n")).collect();
        let long = "é".repeat(500);
        for (stderr, expected) in [
            (
                many.as_str(),
                (11..=30).map(|n| format!("line {n}")).collect::<Vec<_>>(),
            ),
            ("one\n\n\n", vec!["one".to_string()]),
            ("", Vec::new()),
            (long.as_str(), vec!["é".repeat(STDERR_LINE_CHARS)]),
        ] {
            assert_eq!(stderr_tail(stderr), expected, "{stderr:?}");
        }
    }

    #[test]
    fn the_contained_launch_probe_is_pinned_and_read_from_its_last_line() {
        assert_eq!(
            build_contained_launch_probe(REMOTE_MUR),
            "/usr/local/bin/mur run --contained-launch --help >/dev/null 2>&1 \
             && echo accepted || echo refused"
        );
        assert!(read_contained_launch_probe("accepted\n"));
        assert!(read_contained_launch_probe("motd\naccepted\n\n"));
        assert!(!read_contained_launch_probe("refused\n"));
        assert!(!read_contained_launch_probe(""));
        assert!(!read_contained_launch_probe("accepted\nrefused\n"));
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
            let accepted = read_contained_launch_probe(&String::from_utf8_lossy(&probe.stdout));
            assert_eq!(accepted, expect_accepted, "{mur}");
            let script = build_start_command("/srv/dep", "/srv/dep/murmur.yaml", UNIT, accepted);
            assert_eq!(script.contains("--contained-launch"), accepted, "{script}");
            let run = script
                .split_once(" -- /bin/sh -c '")
                .and_then(|(_, rest)| rest.strip_suffix('\''))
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

    // ─── precompile on the target ─────────────────────────────────────────────

    #[test]
    fn the_compile_and_the_start_script_share_one_env_prefix() {
        let prefix = remote_env_prefix("/root/mur-abc123");
        assert_eq!(
            prefix,
            "[ -f /root/mur-abc123/.env ] && set -a && . /root/mur-abc123/.env && set +a; "
        );
        let start = build_exec_start("/root/mur-abc123", "/root/mur-abc123/murmur.yaml", true);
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

    // ─── remote deploy dir name ───────────────────────────────────────────────

    #[test]
    fn short_id_is_six_hex_chars_after_the_four_char_prefix() {
        // deployment_id format: "dep_" + 32 hex chars (UUID v7 simple)
        let deployment_id = "dep_018f4b2c1234567890abcdef12345678";
        let remote_dir = remote_deploy_dir(deployment_id);
        assert_eq!(remote_dir, "/root/mur-018f4b");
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
            "#!/bin/sh\nprintf '%s' 'scp-stderr-sentinel: connection refused' >&2\nexit 1\n",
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

        let result = scp_upload(
            "127.0.0.1",
            None,
            "root",
            &local_file.to_string_lossy(),
            "/tmp/sentinel-test.txt",
            false,
        );

        // SAFETY: as above; restores the PATH this test started with.
        unsafe { std::env::set_var("PATH", &orig_path) };

        let err = result.expect_err("scp_upload must fail when scp exits non-zero");
        assert!(
            err.message.contains("scp-stderr-sentinel"),
            "error must include captured scp stderr; got: {}",
            err.message
        );
    }

    // ─── ensure_artifact_for_deploy ───────────────────────────────────────────

    #[cfg(feature = "beta-mur-deploy")]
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
    fn door_lines_warn_about_a_published_public_door() {
        let lines = door_lines(
            &door_manifest(""),
            &serde_json::json!({"url": "localhost:41873"}),
            "http://203.0.113.9:41873",
            "root",
            "203.0.113.9",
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

    #[test]
    fn door_lines_name_the_command_that_reads_a_token_on_the_target() {
        let manifest = door_manifest(
            "network:\n  authentication:\n    scheme: bearer\n    credentials:\n      \
             watcher: {scopes: [GetTask]}\n      auditor: {scopes: [GetTask]}\n",
        );
        // A remote `mur` that still printed tokens is never echoed.
        let start_info = serde_json::json!({
            "url": "localhost:41873",
            "session_id": "ses_0199c4e2f1b7712a9d3e4f5061728394",
            "auth": "bearer",
            "tokens": {"watcher": "mdt1.w.w", "operator": "mdt1.o.o"},
        });
        let lines = door_lines(
            &manifest,
            &start_info,
            "http://203.0.113.9:41873",
            "root",
            "203.0.113.9",
        );
        assert_eq!(
            lines,
            vec![DoorLine::TokenHint(
                "door: bearer — read a token on the target: ssh root@203.0.113.9 \
                 /usr/local/bin/mur token ses_0199c4e2f1b7712a9d3e4f5061728394"
                    .to_string()
            )]
        );
        assert!(!format!("{lines:?}").contains("mdt1."), "{lines:?}");
    }

    #[test]
    fn door_lines_name_no_session_when_the_readiness_line_carries_none() {
        let manifest = door_manifest("network:\n  authentication:\n    scheme: bearer\n");
        assert_eq!(
            door_lines(
                &manifest,
                &serde_json::json!({"url": "localhost:41873"}),
                "http://203.0.113.9:41873",
                "ubuntu",
                "203.0.113.9",
            ),
            vec![DoorLine::TokenHint(
                "door: bearer — read a token on the target: ssh ubuntu@203.0.113.9 \
                 /usr/local/bin/mur token"
                    .to_string()
            )]
        );
    }

    #[test]
    fn the_start_script_never_asks_for_the_tokens() {
        let script = build_start_command(
            "/opt/murmur/dep_x",
            "/opt/murmur/dep_x/murmur.yaml",
            UNIT,
            true,
        );
        assert!(script.contains(" --json "), "{script}");
        assert!(
            !script.contains(capsule_runtime::READINESS_TOKENS_FLAG),
            "{script}"
        );
    }
}
