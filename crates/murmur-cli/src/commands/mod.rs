pub(crate) mod auth;
pub(crate) mod beta;
pub(crate) mod build;
pub(crate) mod build_cache;
pub(crate) mod cancel;
pub(crate) mod capsule_class_check;
pub(crate) mod cgroup;
pub(crate) mod config_cmd;
pub(crate) mod control;
pub(crate) mod conversation;
pub(crate) mod credential_needs;
pub(crate) mod declared_needs;
pub(crate) mod deploy;
pub(crate) mod deploy_ls;
pub(crate) mod deploy_state;
pub(crate) mod destroy;
pub(crate) mod doctor;
pub(crate) mod eval;
pub(crate) mod host_key;
pub(crate) mod index;
pub(crate) mod install;
pub(crate) mod list;
pub(crate) mod mur_on_path;
#[cfg(feature = "beta-mur-new")]
pub(crate) mod new;
pub(crate) mod new_roster;
pub(crate) mod pinned_programs;
pub(crate) mod pins;
pub(crate) mod precompile;
pub(crate) mod ps;
pub(crate) mod publish;
pub(crate) mod records_discard;
pub(crate) mod run;
pub(crate) mod run_output;
pub(crate) mod run_roster;
pub(crate) mod search;
pub(crate) mod ssh_session;
pub(crate) mod stop;
pub(crate) mod token;
#[cfg(feature = "beta-mur-topology")]
pub(crate) mod topology;
pub(crate) mod trace;
pub(crate) mod trace_attach;
pub(crate) mod trace_export;
pub(crate) mod version;
pub(crate) mod watch;

use std::path::Path;

use capsule_runtime::model_limits::{
    resolve_model_limits, ChoiceModelLimits, DriverManifest, ModelLimitsError,
};
use capsule_runtime::ResolvedLockArtifact;
use murmur_artifact::{
    read_lockfile, tool_name_of, ContextConfig, InferenceConfig, LockedSha256, LockfileError,
    MurmurLock, RuntimeManifestError, MANIFEST_FILENAME, REGISTRY_BLOCK_HINT,
};

use crate::error::{
    CliError, E_CAP_018, E_IO_001, E_IO_003, E_MAN_001, E_MAN_002, E_MAN_003, E_MAN_004, E_RUN_003,
    GATEWAY_WITHOUT_CREDENTIAL_HINT, QUEUE_WITHOUT_ROOM_HINT, TOP_LEVEL_MUR_VERSION_HINT,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunStatus {
    Success,
    Failed,
    Trapped,
    /// The session's formation ended while it was running a task, which the wind-down cancelled.
    FormationEnded,
    /// The session reached its `mur run --deadline`.
    DeadlineReached,
    /// The session ran and its task did not complete. Carries the task's `exit_status`, never
    /// `"ok"`: `failed`, `max_turns_reached`, `spend_ceiling_reached` or `canceled`.
    TaskEnded(&'static str),
}

impl RunStatus {
    /// What `mur run` prints after `status:`.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Success => "ok",
            Self::Failed => "failed",
            Self::Trapped => "trapped",
            Self::FormationEnded => capsule_runtime::LaunchEnding::FormationEnded.as_str(),
            Self::DeadlineReached => capsule_runtime::LaunchEnding::DeadlineReached.as_str(),
            Self::TaskEnded(exit_status) => exit_status,
        }
    }
}

/// Print the post-completion status line. Session and workdir are shown at startup now,
/// so only `status:` is emitted here to avoid duplication.
pub(crate) fn print_run_output(_session_id: &str, _workdir: &Path, status: RunStatus) {
    capsule_runtime::runtime_out!("status:  {}", status.as_str());
}

/// Prints `status: failed` and returns the error, eliminating the
/// repeated print-then-return pattern throughout run_run.
pub(crate) fn fail_run(session_id: &str, workdir: &Path, error: CliError) -> CliError {
    print_run_output(session_id, workdir, RunStatus::Failed);
    error
}

/// [`runtime_manifest_error_to_cli`], except that a bare name in a field that takes a full name
/// is refused with a hint naming the installed artifacts close to it, when any is: the project
/// store under `project_root`, the global store and `project_root`'s `murmur.lock`, read best
/// effort. The message and code are unchanged.
pub(crate) fn manifest_error_naming_installed(
    error: RuntimeManifestError,
    project_root: &Path,
) -> CliError {
    if let RuntimeManifestError::InvalidArtifactName {
        unscoped: Some(bare),
        ..
    } = &error
    {
        let lock = read_lockfile(&project_root.join("murmur.lock")).ok();
        let installed = crate::stores::installed_names(project_root, lock.as_ref());
        if let Some(hint) = crate::stores::close_names_hint(bare, &installed) {
            let generic = runtime_manifest_error_to_cli(error);
            return CliError::with_hint(generic.code, generic.message, hint);
        }
    }
    runtime_manifest_error_to_cli(error)
}

pub(crate) fn runtime_manifest_error_to_cli(error: RuntimeManifestError) -> CliError {
    match error {
        RuntimeManifestError::NotFound(path) => {
            CliError::new(E_IO_001, format!("{MANIFEST_FILENAME} not found at {path}"))
        }
        RuntimeManifestError::YamlSyntax(message) => CliError::new(E_MAN_002, message),
        RuntimeManifestError::MissingField { field } => CliError::new(
            E_MAN_001,
            format!("{MANIFEST_FILENAME}: missing required field '{field}'"),
        ),
        RuntimeManifestError::InvalidArtifact { index, message } => CliError::new(
            E_MAN_003,
            format!(
                "{MANIFEST_FILENAME}: invalid artifact declaration at index {index}: {message}"
            ),
        ),
        RuntimeManifestError::InvalidInferenceConfig { field, message } => CliError::new(
            E_MAN_003,
            format!("{MANIFEST_FILENAME}: invalid inference config for '{field}': {message}"),
        ),
        RuntimeManifestError::InvalidCapabilities { field, message } => CliError::new(
            E_MAN_003,
            format!("{MANIFEST_FILENAME}: invalid capability config for '{field}': {message}"),
        ),
        error @ RuntimeManifestError::ShellAllowEntry { .. } => {
            CliError::with_hint(E_MAN_003, error.to_string(), SHELL_ALLOW_ENTRY_HINT)
        }
        RuntimeManifestError::InvalidExports { field, message } => CliError::new(
            E_MAN_003,
            format!("{MANIFEST_FILENAME}: invalid exports config for '{field}': {message}"),
        ),
        RuntimeManifestError::InvalidControl { field, message } => CliError::new(
            E_MAN_003,
            format!("{MANIFEST_FILENAME}: invalid control config for '{field}': {message}"),
        ),
        RuntimeManifestError::InvalidNetworkConfig { field, message } => CliError::new(
            E_MAN_003,
            format!("{MANIFEST_FILENAME}: invalid network config for '{field}': {message}"),
        ),
        RuntimeManifestError::RetiredDoorScope {
            field,
            scope,
            replacement,
        } => {
            let hint = retired_door_scope_hint(&scope, replacement);
            let error = RuntimeManifestError::RetiredDoorScope {
                field,
                scope,
                replacement,
            };
            CliError::with_hint(E_MAN_003, error.to_string(), hint)
        }
        error @ RuntimeManifestError::QueueWithoutRoom => {
            CliError::with_hint(E_MAN_003, error.to_string(), QUEUE_WITHOUT_ROOM_HINT)
        }
        error @ (RuntimeManifestError::ShellStallZero { .. }
        | RuntimeManifestError::MaxRunningOutOfRange { .. }
        | RuntimeManifestError::MaxRunningConflict { .. }
        | RuntimeManifestError::ShellStallStopWithoutStall
        | RuntimeManifestError::ShellStallStopNotAfterStall { .. }) => {
            CliError::new(E_MAN_003, error.to_string())
        }
        error @ RuntimeManifestError::TopLevelMurVersion => {
            CliError::with_hint(E_MAN_003, error.to_string(), TOP_LEVEL_MUR_VERSION_HINT)
        }
        RuntimeManifestError::InvalidArtifactName {
            field,
            message,
            hint,
            unscoped,
        } => {
            let message = RuntimeManifestError::InvalidArtifactName {
                field,
                message,
                hint: None,
                unscoped,
            }
            .to_string();
            match hint {
                Some(hint) => CliError::with_hint(E_MAN_003, message, hint),
                None => CliError::new(E_MAN_003, message),
            }
        }
        RuntimeManifestError::InvalidTraceConfig { field, message } => CliError::new(
            E_MAN_003,
            format!("{MANIFEST_FILENAME}: invalid trace config for '{field}': {message}"),
        ),
        RuntimeManifestError::InvalidLifecycleConfig { field, message } => CliError::new(
            E_MAN_003,
            format!("{MANIFEST_FILENAME}: invalid lifecycle config for '{field}': {message}"),
        ),
        error @ RuntimeManifestError::InvalidCodeMode { .. } => {
            CliError::new(E_MAN_004, error.to_string())
        }
        error @ RuntimeManifestError::GatewayWithoutCredential { .. } => CliError::with_hint(
            E_CAP_018,
            error.to_string(),
            GATEWAY_WITHOUT_CREDENTIAL_HINT,
        ),
        error @ RuntimeManifestError::RegistryBlock => {
            CliError::with_hint(E_MAN_003, error.to_string(), REGISTRY_BLOCK_HINT)
        }
        error @ RuntimeManifestError::HostPathsDeclared { .. } => {
            CliError::with_hint(E_MAN_003, error.to_string(), HOST_PATHS_IN_MANIFEST_HINT)
        }
        RuntimeManifestError::Io { path, source } => CliError::new(
            E_IO_003,
            format!("failed to read {MANIFEST_FILENAME} at {path}: {source}"),
        ),
    }
}

/// The hint under a manifest that names `host_paths`: the one file the key belongs in.
const HOST_PATHS_IN_MANIFEST_HINT: &str = "remove it from murmur.yaml; an operator lends a \
     contained capsule a host folder under host_paths: in ~/.murmur/config.yaml";

/// The hint under a `capabilities.shell.allow` entry that is not a bare binary name. The
/// session finds each allowed binary on the `PATH` `mur run` was started with.
const SHELL_ALLOW_ENTRY_HINT: &str = "name the binary bare (uv, not /opt/uv/bin/uv) and put its \
     directory on PATH for mur run: PATH=/opt/uv/bin:$PATH mur run …";

/// The hint under a credential scope that names a retired door method: the scope to write instead,
/// or, for a method no scope gates, that the credential lists nothing for it.
fn retired_door_scope_hint(scope: &str, replacement: &str) -> String {
    if murmur_artifact::DOOR_SCOPES.contains(&replacement) {
        format!("write '{replacement}' in place of '{scope}'")
    } else {
        format!(
            "remove '{scope}': every authenticated caller may call {replacement}, so a credential \
             lists no scope for it"
        )
    }
}

pub(crate) fn lockfile_error_to_cli(error: LockfileError) -> CliError {
    match error {
        LockfileError::NotFound(path) => {
            CliError::new(E_RUN_003, format!("murmur.lock not found at {path}"))
        }
        LockfileError::Invalid(message) => {
            CliError::new(E_RUN_003, format!("invalid murmur.lock: {message}"))
        }
        LockfileError::ReadIo { path, source } => CliError::new(
            E_IO_003,
            format!("failed to read murmur.lock at {path}: {source}"),
        ),
        LockfileError::WriteIo { path, source } => CliError::new(
            E_IO_003,
            format!("failed to write murmur.lock at {path}: {source}"),
        ),
    }
}

/// [`resolve_model_limits`](capsule_runtime::model_limits::resolve_model_limits), the check
/// `mur run` makes at staging, on the driver manifests in `installed`: each artifact's name,
/// `name@version` and bundled `murmur.yaml`, a driver choice matching by tool name. `Err` is the
/// first choice's driver that `installed` lacks, and nothing is resolved.
pub(crate) fn resolve_installed_model_limits<'a>(
    inference: &'a InferenceConfig,
    context: Option<&ContextConfig>,
    installed: &[(String, String, String)],
) -> Result<Result<Vec<ChoiceModelLimits>, ModelLimitsError>, &'a str> {
    let primary = inference
        .driver
        .as_ref()
        .map(|driver| driver.artifact.as_str())
        .unwrap_or_default();
    let alternates = inference
        .alternates
        .iter()
        .map(|alternate| alternate.driver.as_str());
    if let Some(missing) = std::iter::once(primary)
        .chain(alternates)
        .find(|driver| find_installed(installed, driver).is_none())
    {
        return Err(missing);
    }
    Ok(resolve_model_limits(inference, context, |driver| {
        installed_driver_manifest(installed, driver)
    }))
}

/// The entry of `installed` for `driver`, matched by tool name.
fn find_installed<'a>(
    installed: &'a [(String, String, String)],
    driver: &str,
) -> Option<&'a (String, String, String)> {
    installed
        .iter()
        .find(|(name, _, _)| tool_name_of(name) == tool_name_of(driver))
}

/// `driver`'s label and bundled manifest in `installed`, both empty when it is not there.
fn installed_driver_manifest<'a>(
    installed: &'a [(String, String, String)],
    driver: &str,
) -> DriverManifest<'a> {
    let (label, manifest_yaml) = find_installed(installed, driver)
        .map_or(("", ""), |(_, label, yaml)| (label.as_str(), yaml.as_str()));
    DriverManifest {
        label,
        manifest_yaml,
    }
}

/// [`resolve_inference_settings`](capsule_runtime::inference_settings::resolve_inference_settings),
/// the check `mur run` makes at staging after the model limits, on the driver manifests in
/// `installed` as [`resolve_installed_model_limits`] reads them. A driver `installed` lacks
/// declares nothing.
pub(crate) fn resolve_installed_inference_settings(
    inference: &InferenceConfig,
    installed: &[(String, String, String)],
) -> Result<
    capsule_runtime::inference_settings::ResolvedInferenceSettings,
    Box<capsule_runtime::inference_settings::InferenceSettingsError>,
> {
    capsule_runtime::inference_settings::resolve_inference_settings(inference, |driver| {
        installed_driver_manifest(installed, driver)
    })
}

/// `<project_dir>/murmur.lock`, or `None` when the project has none. A lockfile that exists but
/// cannot be read is an error, never treated as absent.
pub(crate) fn read_optional_lockfile(project_dir: &Path) -> Result<Option<MurmurLock>, CliError> {
    match read_lockfile(&project_dir.join("murmur.lock")) {
        Ok(lock) => Ok(Some(lock)),
        Err(LockfileError::NotFound(_)) => Ok(None),
        Err(error) => Err(lockfile_error_to_cli(error)),
    }
}

/// The `murmur.lock` pin for a payload staging resolved.
pub(crate) fn locked_sha256(entry: &ResolvedLockArtifact) -> LockedSha256 {
    LockedSha256::any(entry.sha256.clone())
}
