// `mur run` writes at and after the readiness line, when its reader may already have closed the
// pipe. Its lines go through `runtime_out!` and `runtime_err!`, which keep a refused line in the
// session's `logs/bootstrap.log`, rather than the report macros the rest of `mur` writes with.

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use capsule_runtime::session_status::{DeadlineSource, SessionDeadline};
use capsule_runtime::{
    capability_policy_from_runtime_manifest, configured_artifact_names, explain_scope,
    explain_scope_probe, launch_session_handling_sigterm, preopen_reports, stage_session,
    state_store_reports, AfterTask, ArtifactRequest, LaunchEnding, LaunchResult, LifecycleOverride,
    LockExpectation, ResumeMode, ResumeRequest, RuntimeError, StageRequest, TaskAcceptance,
    WorkdirError,
};
use murmur_artifact::warn_on_unknown_manifest_keys;
use murmur_artifact::{
    load_dotenv_non_override, load_runtime_manifest, read_lockfile, sha256_hex,
    write_lockfile_atomic, ArtifactName, ArtifactRuntime, ContainmentClass, InferenceConfig,
    LocalRegistry, LockOrigin, LockedArtifact, LockfileError, MurmurLock, Registry, RegistryError,
    ResolvedArtifact, LOCK_VERSION,
};
use murmur_artifact::{runtime_warning_link, W_RUN_007, W_RUN_014, W_RUN_017};

use crate::{
    commands::trace::{resolve_session_dir, trace_head},
    config::load_effective_mur_config_if_any_exists,
    error::{
        native_tool_launch_error, CliError, E_IO_003, E_RUN_003, E_RUN_004, E_RUN_008, E_RUN_015,
        E_RUN_016, E_RUN_019, E_RUN_047, E_RUN_051, E_RUN_053, LOCK_MISSING_ENTRY_HINT,
    },
    stores::{close_names_hint, installed_names, FallbackRegistry, InstalledName},
};

use super::run_output::{check_output_lifecycle, OutputFile};
use super::{
    fail_run, locked_sha256, lockfile_error_to_cli, manifest_error_naming_installed,
    print_run_output, runtime_manifest_error_to_cli, RunStatus,
};

/// In --json mode errors must not produce any stdout output — return the error as-is.
/// In human mode, delegate to fail_run which prints the status line.
fn fail(session_id: &str, workdir: &std::path::Path, error: CliError, json: bool) -> CliError {
    if json {
        error
    } else {
        fail_run(session_id, workdir, error)
    }
}

/// This launch's workdir root, which names the records group its sessions keep their records
/// in, and therefore where `--resume` looks for the one it names: `--workdir <dir>` itself, and
/// without it `<manifest_dir>/workdir`. Never `$CWD/workdir` — a `--manifest` pointing elsewhere
/// would then resolve `@1` against a group this capsule never wrote to.
pub(crate) fn workdir_root(project_dir: &Path, workdir_arg: Option<&Path>) -> PathBuf {
    match workdir_arg {
        Some(dir) => absolutise(dir),
        None => project_dir.join("workdir"),
    }
}

/// `dir` made absolute against the current directory, unchanged when it already is.
pub(crate) fn absolutise(dir: &Path) -> PathBuf {
    if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(dir)
    }
}

/// `--resume <session>` turned into the context id the named session ran under, plus the request
/// the runtime stages under.
///
/// Resolved here, before `stage_session`, and therefore before this launch's own session
/// directory exists — which is what makes `@1` name the previous run rather than the one being
/// started. `--resume` is sugar over `--context`: the id this returns goes into the same
/// `StageRequest.context_id` field `--context` fills, and there is no second load path.
///
/// The session continued is the one the trace's own `session_start` names, so a `trace.jsonl`
/// copied into a folder of any name resumes as the session it records, and the runtime accounts
/// for its lost work in that copy. A trace with no `session_start` before its first task resumes
/// under its directory's name.
fn resolve_resume(
    resume_arg: &str,
    resume_mode: ResumeMode,
    project_dir: &Path,
    workdir_arg: Option<&Path>,
) -> Result<(ResumeRequest, String), CliError> {
    let root = workdir_root(project_dir, workdir_arg);
    let session_dir = resolve_session_dir(resume_arg, &root, "--resume")?;
    let head = trace_head(&session_dir)?;
    let session = head.session_id.unwrap_or_else(|| {
        session_dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| resume_arg.to_string())
    });
    let context_id = head.context_id.ok_or_else(|| {
        CliError::with_hint(
            E_RUN_016,
            format!(
                "cannot resume session {session}: its trace.jsonl records no task_start carrying \
                 a context id"
            ),
            concat!(
                "only a session that actually ran a task has a conversation to continue. Run `mur \
                 trace show <session>` to see what it did, and resume one that reached a task — \
                 see ",
                murmur_artifact::docs_reference_url!("cli/")
            ),
        )
    })?;
    Ok((
        ResumeRequest {
            from_session: session,
            trace_dir: absolutise(&session_dir),
            mode: resume_mode,
        },
        context_id,
    ))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_run(
    manifest_arg: &Path,
    capsule_arg: Option<&str>,
    capsule_version_arg: Option<&str>,
    capsule_sha256_arg: Option<&str>,
    store_root_arg: Option<&Path>,
    spawn_grant_stdin: bool,
    task_arg: Option<&str>,
    output_arg: Option<&Path>,
    system_prompt_arg: Option<&str>,
    deadline_arg: Option<u64>,
    inherited_deadline_arg: Option<u64>,
    parent_pid_arg: Option<u32>,
    context_id_arg: Option<&str>,
    resume_arg: Option<&str>,
    resume_mode: capsule_runtime::ResumeMode,
    forget_session: bool,
    lifecycle_task_acceptance: Option<&str>,
    lifecycle_after_task: Option<&str>,
    workdir_arg: Option<PathBuf>,
    json: bool,
    readiness_tokens: bool,
    workdir_identity_arg: Option<&str>,
    parent_workdir_snapshot: Option<capsule_runtime::WorkdirSnapshot>,
    lead_folder_arg: Option<&Path>,
    verbose: bool,
    bind_addr: &str,
    port_arg: Option<u16>,
    door_key_file_arg: Option<&Path>,
    no_env_file: bool,
    containment_arg: Option<&str>,
    stance_flags: crate::stance::StanceFlags,
    explain_scope_only: bool,
    roster_inference: murmur_artifact::RosterInference,
) -> Result<(), CliError> {
    // Read first, so the runtime's deadline is never later than a launcher's own timeout started
    // at the same moment. Both deadlines are read against the one start, so `earliest` compares
    // like with like.
    let (started, started_wall) = (std::time::Instant::now(), std::time::SystemTime::now());
    let own_deadline = deadline_arg.map(|secs| SessionDeadline::after(started, started_wall, secs));
    let inherited_deadline = inherited_deadline_arg
        .map(|millis| SessionDeadline::from_unix_millis(started, started_wall, millis));
    let mut session_id = "n/a".to_string();
    let mut workdir = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("/"))
        .join("workdir");

    // Ahead of every refusal below, so a stale answer from an earlier run is gone whatever this
    // run ends with: the file exists afterwards only if this run's task completed.
    let output = output_arg
        .map(|arg| OutputFile::prepare(arg, task_arg))
        .transpose()
        .map_err(|error| fail(&session_id, &workdir, error, json))?;

    // `--capsule NAME --capsule-version VERSION` runs an installed artifact rather than a project
    // directory: the manifest, and every relative path it names, are read from the artifact's own
    // package, and the only directory involved is the workdir. It is the path a delegated child
    // and a formation member are launched on.
    let installed_capsule = capsule_arg.zip(capsule_version_arg);
    if let Some(name) = capsule_arg {
        crate::error::artifact_name_arg(name)
            .map_err(|error| fail(&session_id, &workdir, error, json))?;
    }

    let (manifest_path, project_dir) = match installed_capsule {
        Some(_) => {
            // `--store-root` moves the stores and the lock away from `--workdir`, which then names
            // only where the session runs.
            let dir = match store_root_arg.or(workdir_arg.as_deref()) {
                Some(dir) => absolutise(dir),
                None => std::env::current_dir().map_err(|source| {
                    fail(
                        &session_id,
                        &workdir,
                        CliError::new(
                            E_IO_003,
                            format!("failed to determine current working directory: {source}"),
                        ),
                        json,
                    )
                })?,
            };
            // No manifest is read here: it, and the files it names by relative path, come out of
            // the package (`StageRequest::capsule_artifact`). `dir` is the project directory for
            // what is not the manifest's: the stores, `murmur.lock` and the default workdir root.
            (dir.join("murmur.yaml"), dir)
        }
        None => {
            let manifest_path = if manifest_arg.is_absolute() {
                manifest_arg.to_path_buf()
            } else {
                let cwd = std::env::current_dir().map_err(|source| {
                    fail(
                        &session_id,
                        &workdir,
                        CliError::new(
                            E_IO_003,
                            format!("failed to determine current working directory: {source}"),
                        ),
                        json,
                    )
                })?;
                cwd.join(manifest_arg)
            };
            let project_dir = manifest_path
                .parent()
                .map(|p| p.to_path_buf())
                .ok_or_else(|| {
                    fail(
                        &session_id,
                        &workdir,
                        CliError::new(E_IO_003, "failed to determine manifest directory"),
                        json,
                    )
                })?;
            (manifest_path, project_dir)
        }
    };
    workdir = project_dir.join("workdir");

    // Decided from the flags alone, ahead of the spawn approval's read and every other side
    // effect: a launch the runtime started contained never runs unconfined.
    crate::stance::refuse_unconfined_contained_launch(
        stance_flags.unconfined,
        stance_flags.contained_launch,
        spawn_grant_stdin,
    )
    .map_err(|error| fail(&session_id, &workdir, error, json))?;

    // Read before anything else this launch does, and read exactly once: the parent's runtime
    // writes one line and closes the pipe, so a launch that deferred the read past a refusal
    // would leave the parent blocked on a reader that never arrives.
    let spawn_grant = if spawn_grant_stdin {
        Some(read_spawn_grant().map_err(|error| fail(&session_id, &workdir, error, json))?)
    } else {
        None
    };

    // Before any artifact store, lockfile or registry read, and before `--explain-scope`: a launch
    // needs `~/.murmur` to hold its runtime and records directories, and a `HOME` that cannot hold
    // it is refused with what to set rather than surfacing later as an artifact-store error.
    // Creates nothing.
    if let Err(error) =
        capsule_runtime::runtime_dir_placement(&workdir_root(&project_dir, workdir_arg.as_deref()))
    {
        return Err(fail(&session_id, &workdir, CliError::from(error), json));
    }

    // Read here, ahead of staging, for the same reason the grant is: a child that cannot read
    // the handle its parent injected cannot report its outcome to anybody, and running it would
    // produce work whose result reaches nobody. Refusing before `stage_session` leaves no session
    // directory and no trace behind. The value itself is read a second time by `launch_session`,
    // which holds the reporting guard.
    if let Err(error) = capsule_runtime::SpawnerHandle::from_env() {
        return Err(fail(&session_id, &workdir, CliError::from(error), json));
    }
    // The formation this session is a member of, read once and carried on the session from here.
    // Ahead of the workspace `.env` load, so only the launcher — never a file in the project —
    // can place a session in a formation; a value that is not a formation id refuses before
    // staging, as an unreadable spawner handle does.
    let formation_id = capsule_runtime::FormationId::from_env()
        .map_err(|error| fail(&session_id, &workdir, CliError::from(error), json))?;
    // The callees' names reach a member's guests from its runtime alone, never from a process
    // environment, so a value found in this one is refused rather than silently ignored.
    capsule_runtime::formation::refuse_formation_peers_in_process_env()
        .map_err(|error| fail(&session_id, &workdir, CliError::from(error), json))?;
    // Beside the id and on the same terms: what a formation launcher handed this member on its
    // channel — its name, the key its door verifies formation tokens with, and the tokens and
    // addresses of the members it may call. Read before anything is staged or started, which is
    // also what marks the channel close-on-exec before any process could inherit it.
    let formation_member = capsule_runtime::FormationMember::from_env(formation_id.as_ref())
        .map_err(|error| fail(&session_id, &workdir, CliError::from(error), json))?;
    // And the lifeline its launcher holds the other end of, read once per process: a descriptor
    // belongs to the process, so it is attached to the staged session rather than carried on the
    // stage request. Read before anything is started, which is also what marks it close-on-exec.
    #[cfg(unix)]
    let formation_lifeline = capsule_runtime::FormationLifeline::from_env()
        .map_err(|error| fail(&session_id, &workdir, CliError::from(error), json))?;
    #[cfg(unix)]
    if formation_lifeline.is_some() && formation_id.is_none() {
        return Err(fail(
            &session_id,
            &workdir,
            CliError::from(RuntimeError::FormationLifelineUnreadable {
                reason: "it is set, but MURMUR_FORMATION_ID is not, and a lifeline is a \
                         formation's"
                    .to_string(),
            }),
            json,
        ));
    }
    // The spawner lifeline a parent capsule's runtime handed this child, read once per process on
    // the same terms. It needs no formation id and no spawn grant beside it: EOF on it means the
    // process that started this one has ended, whoever that was.
    #[cfg(unix)]
    let spawner_lifeline = capsule_runtime::SpawnerLifeline::from_env()
        .map_err(|error| fail(&session_id, &workdir, CliError::from(error), json))?;
    // The process `--parent-pid` names, pinned by its start time now: a launcher that has already
    // gone, or one whose start time cannot be read, refuses before anything is staged. From this
    // pin until the launch takes the watch over, the launcher's end exits this process.
    #[cfg(unix)]
    let launcher_watch = parent_pid_arg
        .map(capsule_runtime::LauncherWatch::pin)
        .transpose()
        .map_err(|error| fail(&session_id, &workdir, CliError::from(error), json))?;
    #[cfg(unix)]
    let has_lifeline = formation_lifeline.is_some();
    #[cfg(not(unix))]
    let has_lifeline = false;
    let started_by_hand =
        started_by_hand_in_a_formation(formation_id.is_some(), has_lifeline, spawn_grant_stdin);
    if let (true, Some(id)) = (started_by_hand, &formation_id) {
        capsule_runtime::runtime_err!(
            "warning[{W_RUN_007}]: this session is a member of formation {id} but was handed no \
             lifeline, so it will not wind down when that formation ends; end it with `mur stop` \
             ({})",
            runtime_warning_link(W_RUN_007)
        );
    }

    // Resolved here, ahead of everything staging does, for two reasons: `stage_session` is what
    // creates this launch's `ses_*` directory, so `@1` must be read while the most recent session
    // is still the *previous* run; and a refusal must leave nothing behind to clean up.
    if resume_arg.is_some() && context_id_arg.is_some() {
        return Err(fail(
            &session_id,
            &workdir,
            CliError::with_hint(
                E_RUN_015,
                "--resume and --context name the same thing two ways",
                concat!(
                    "--resume <session> resolves that session's context id for you; --context <id> \
                     names one directly. Pass whichever you have, not both — see ",
                    murmur_artifact::docs_reference_url!("cli/")
                ),
            ),
            json,
        ));
    }
    let resume = match resume_arg {
        Some(arg) => Some(
            resolve_resume(arg, resume_mode, &project_dir, workdir_arg.as_deref())
                .map_err(|error| fail(&session_id, &workdir, error, json))?,
        ),
        None => None,
    };
    // `--resume` is sugar over `--context`: one field, one record, one set of bookkeeping.
    let context_id = resume
        .as_ref()
        .map(|(_, context_id)| context_id.clone())
        .or_else(|| context_id_arg.map(str::to_string));

    let workspace_root = find_workspace_root(&project_dir);
    if !no_env_file {
        load_dotenv_non_override(&workspace_root).map_err(|source| {
            fail(
                &session_id,
                &workdir,
                CliError::new(E_IO_003, source.to_string()),
                json,
            )
        })?;
    }

    // In `--capsule` mode the artifact's own bytes are the manifest *and* the component, read in
    // memory: a capsule launched by name is staged from exactly what the registry holds rather
    // than from a directory somebody laid out.
    let (mut runtime_manifest, installed_bytes) = match installed_capsule {
        Some((name, version)) => {
            let resolved = resolve_installed_capsule(&project_dir, name, version)
                .map_err(|error| fail(&session_id, &workdir, error, json))?;
            // A formation member runs the bytes roster admission validated, or nothing: a
            // reinstall between admission and launch is a refusal, never a silent swap.
            if let Some(admitted) = capsule_sha256_arg {
                let resolved_sha256 = sha256_hex(&resolved.bytes);
                if resolved_sha256 != admitted {
                    return Err(fail(
                        &session_id,
                        &workdir,
                        CliError::with_hint(
                            E_RUN_047,
                            format!(
                                "capsule '{name}@{version}' resolved to bytes with sha256 \
                                 {resolved_sha256}, but it was admitted with sha256 {admitted}"
                            ),
                            "the installed artifact changed after the roster was admitted; \
                             launch the formation again so admission reads what is installed now",
                        ),
                        json,
                    ));
                }
            }
            let manifest_yaml =
                capsule_runtime::artifact::extract_manifest_yaml(name, version, &resolved.bytes)
                    .map_err(|error| fail(&session_id, &workdir, CliError::from(error), json))?;
            refuse_roster_as_capsule(name, version, &manifest_yaml)
                .and_then(|()| super::install::check_payload(name, version, &resolved.bytes))
                .map_err(|error| fail(&session_id, &workdir, error, json))?;
            let manifest = murmur_artifact::RuntimeManifest::from_yaml_str(&manifest_yaml)
                .map_err(|err| {
                    fail(
                        &session_id,
                        &workdir,
                        runtime_manifest_error_to_cli(err),
                        json,
                    )
                })?;
            (manifest, Some(resolved.bytes))
        }
        None => {
            let manifest = load_runtime_manifest(&manifest_path).map_err(|err| {
                fail(
                    &session_id,
                    &workdir,
                    manifest_error_naming_installed(err, &project_dir),
                    json,
                )
            })?;
            (manifest, None)
        }
    };

    // A formation member's `model`, `effort` and `thinking` from `roster.yaml`, through the one
    // merge admission checked, ahead of everything that reads the inference: `--explain-scope`,
    // staging's own driver checks and the session's requests.
    if !roster_inference.is_empty() {
        let Some(inference) = runtime_manifest.inference.as_mut() else {
            return Err(fail(
                &session_id,
                &workdir,
                CliError::with_hint(
                    E_IO_003,
                    format!(
                        "--roster-{} requires an agent capsule: this manifest has no inference: \
                         block",
                        roster_inference.keys()[0]
                    ),
                    "remove model, effort and thinking from this member in roster.yaml",
                ),
                json,
            ));
        };
        roster_inference.apply_to(inference);
    }
    let roster_keys = roster_inference.keys();

    // Keys the manifest declared that this build does not recognize, captured during parse rather
    // than dropped. Emitted here — at the seam that already holds the parsed manifest — rather
    // than from `stage_session`, so `--explain-scope` reports them without staging anything and so
    // `StageRequest` gains no field. `mur doctor` calls the same emitter, so the two surfaces
    // cannot word one ignored key differently. Never a refusal: the capsule launches regardless.
    warn_on_unknown_manifest_keys(&runtime_manifest);

    // A door bound off loopback with no `network.authentication` answers anyone who reaches it.
    // Same seam and same reasons as the warning above, and `mur doctor --bind` renders the same
    // line from the same manifest. Never a refusal.
    if let Some(line) = capsule_runtime::public_door_bind_warning(&runtime_manifest, bind_addr) {
        capsule_runtime::runtime_err!("{line}");
    }

    let mut capability_policy = capability_policy_from_runtime_manifest(&runtime_manifest);

    // `stage_session` refuses the same thing with the same checker; called here so
    // `--explain-scope` refuses exactly what a launch refuses, and ahead of the `W-SEC-024`
    // emitter so a refused manifest prints no grant warning about names it cannot hold.
    capsule_runtime::check_env_allow_reaches_guests(&capability_policy)
        .map_err(|error| fail(&session_id, &workdir, CliError::from(error), json))?;
    // Same checker and same label as `stage_session`, so `--explain-scope` refuses what a launch
    // refuses, in the words `mur doctor` uses.
    capsule_runtime::tool_names::check_provider_tool_names(
        &capsule_runtime::manifest_files::capsule_manifest_label(installed_capsule, &manifest_path),
        runtime_manifest
            .inference
            .as_ref()
            .map(|inference| inference.transport.as_str()),
        &capability_policy.shell_allow,
        runtime_manifest.code_mode.as_ref(),
    )
    .map_err(|error| fail(&session_id, &workdir, CliError::from(error), json))?;

    // Parsed ahead of the `--explain-scope` return because the warning below reads the resolved
    // lifecycle, and a diagnostic that describes a launch must describe the flags it was given.
    // A malformed value therefore refuses `--explain-scope` as it refuses a real run — the same
    // reason `check_no_reserved_tool_names` is placed ahead of it.
    let lifecycle_override = parse_lifecycle_override(
        lifecycle_task_acceptance,
        lifecycle_after_task,
        &session_id,
        &workdir,
        json,
    )?;

    // A session that can run a task after the --task one would leave that task's answer in
    // out/result.txt. A script capsule runs once, so it has no lifecycle to check.
    if output.is_some() && runtime_manifest.inference.is_some() {
        check_output_lifecycle(
            runtime_manifest.lifecycle.as_ref(),
            lifecycle_override.as_ref(),
        )
        .map_err(|error| fail(&session_id, &workdir, error, json))?;
    }

    // Before the first warning below can print one: the manifest's literal keys, the values its
    // `${NAME}` references and its secret-shaped `env.allow` names take from this environment.
    capsule_runtime::secret_mask::register_manifest_secrets(
        &capability_policy,
        runtime_manifest
            .artifacts
            .iter()
            .filter_map(|artifact| artifact.gateway.as_ref()?.api_key.as_ref()),
    );

    // The one grant whose value murmur never sees: `capabilities.env.allow` hands a capsule a host
    // secret nothing here brokers. Emitted at this seam for the same reasons as the ignored-key
    // warning above — `--explain-scope` reports it without staging anything, `StageRequest` gains
    // no field, and `mur doctor` calls the same emitter. Never a refusal.
    capsule_runtime::warn_on_secret_shaped_env_grants(
        &capability_policy,
        runtime_manifest.lifecycle.as_ref(),
        lifecycle_override.as_ref(),
    );

    // Same seam, same reasons: the runtime reaches every gateway's upstream itself, so an
    // allow-list entry naming a gateway host does not serve the gateway, and what it does grant
    // should be said before `--explain-scope` returns. Never a refusal.
    capsule_runtime::warn_on_gateway_endpoint_in_network_allow(
        &capability_policy,
        &runtime_manifest.artifacts,
    );

    // Same seam again: a key read only at launch is what an operator rotating keys needs to hear
    // about before the capsule is running, and `--explain-scope` should say it too. Never a
    // refusal.
    capsule_runtime::warn_on_launch_only_gateway_credential(
        &runtime_manifest.artifacts,
        crate::config::mur_config_path().ok().as_deref(),
        runtime_manifest.control.as_ref(),
    );

    // And a gateway nothing meters, so an operator does not read the spend ceilings as covering
    // it. Never a refusal.
    capsule_runtime::warn_on_unmetered_gateways(
        runtime_manifest.inference.as_ref(),
        &runtime_manifest.artifacts,
    );

    // The same set, and the same checker, `stage_session` consults — called here only because the
    // installed-artifact pre-flight below would otherwise report a colliding name as a missing
    // artifact, sending the operator to `mur install` for something no registry may serve. Placed
    // ahead of `--explain-scope` too, so the diagnostic refuses exactly what a real run refuses.
    capsule_runtime::check_no_reserved_tool_names(
        runtime_manifest
            .artifacts
            .iter()
            .map(|artifact| artifact.name.as_str()),
    )
    .map_err(|error| fail(&session_id, &workdir, CliError::from(error), json))?;
    // Two artifacts answering to one tool name would otherwise surface as whichever of them the
    // pre-flight found missing first; refused here on the terms staging refuses them.
    capsule_runtime::tool_names::check_unique_tool_names(
        runtime_manifest
            .artifacts
            .iter()
            .map(|artifact| artifact.name.as_str()),
    )
    .map_err(|error| fail(&session_id, &workdir, CliError::from(error), json))?;

    // The stance — unconfined, or contained at the strongest floor any source asked for — from
    // the flags, both config files and the manifest (`crate::stance`). This is one of two reasons
    // `mur run` reads a MurConfig at all; the machine spend ceiling below is the other.
    let cli_containment = parse_containment_flag(containment_arg, &session_id, &workdir, json)?;
    let effective_config = load_effective_mur_config_if_any_exists()
        .map_err(|error| fail(&session_id, &workdir, error, json))?;
    // The host folders the operator's global config lends a contained capsule, checked on this
    // host before anything is staged: an entry that cannot be honoured refuses the launch (and
    // `--explain-scope`) naming it, and one reaching a credential location warns.
    let host_paths = crate::config::launch_host_paths(
        effective_config.as_ref(),
        &workdir_root(&project_dir, workdir_arg.as_deref()),
    )
    .map_err(|error| fail(&session_id, &workdir, error, json))?;
    for host_path in &host_paths {
        if let Some(warning) = capsule_runtime::host_paths::credential_warning(host_path) {
            capsule_runtime::report_eprintln!("{warning}");
        }
    }
    capability_policy.host_paths = host_paths;
    // The formation lead's work folder a `reads_lead` member is lent read-only: refused when it
    // cannot be, and never warned about here, because the launcher warns once for the formation.
    if let Some(lead) = lead_folder_arg {
        let lead = crate::config::resolve_lead_folder(
            &absolutise(lead),
            &workdir_root(&project_dir, workdir_arg.as_deref()),
        )
        .and_then(|lead| {
            capsule_runtime::lead_folder::check_operator_overlap(
                &lead,
                &capability_policy.host_paths,
            )
            .map(|()| lead)
        })
        .map_err(|refusal| {
            fail(
                &session_id,
                &workdir,
                crate::error::lead_folder_refusal_to_cli(&refusal),
                json,
            )
        })?;
        capability_policy.lead_folder = Some(lead);
    }
    let machine_tokens_per_day = effective_config
        .as_ref()
        .and_then(|config| config.spend.as_ref())
        .and_then(|spend| spend.machine_tokens_per_day);
    let containment_config = crate::config::load_containment_config()
        .map_err(|error| fail(&session_id, &workdir, error, json))?;
    let stance = crate::stance::resolve_stance(crate::stance::StanceInputs {
        unconfined_flag: stance_flags.unconfined,
        containment_flag: cli_containment,
        contained_launch: stance_flags.contained_launch,
        spawn_grant_stdin,
        global: containment_config.global,
        project: containment_config.project,
        manifest: runtime_manifest
            .capabilities
            .as_ref()
            .and_then(|capabilities| capabilities.containment),
        effective_uid: None,
    })
    .map_err(|error| fail(&session_id, &workdir, error, json))?;
    let declared_containment_floor = stance.declared_floor();
    // As `stage_session` sets it, so the scope and the io.max report below describe this launch.
    capability_policy.containment_floor = declared_containment_floor;

    // A diagnostic, not an enforcement gate: it reports even when the floor is unmet and exits
    // 0. Placed ahead of every side effect — no PATH pre-flight, no registry, no workdir, no
    // staging — so it stays fast and read-only.
    if explain_scope_only {
        // Resolved from the manifest's own artifact entries, with `runtime_manifest.name` as the
        // store default — the same inputs, and the same resolver, `stage_session` uses, so the
        // report describes the launch rather than offering a second opinion about it. Resolution
        // creates nothing, so `--explain-scope` stays read-only; a malformed store name still
        // refuses here, exactly as it would refuse a real run.
        let state_stores = state_store_reports(
            runtime_manifest
                .artifacts
                .iter()
                .map(|artifact| (artifact.name.as_str(), artifact.capabilities.as_ref())),
            &runtime_manifest.name,
        )
        .map_err(|error| fail(&session_id, &workdir, CliError::from(error), json))?;
        // Same inputs and the same resolver `stage_session` uses, so a malformed `config:` block
        // refuses here exactly as it would refuse a real run: a diagnostic that describes a launch
        // must not tell an operator their manifest is fine and then refuse it.
        let configured_artifacts = configured_artifact_names(
            runtime_manifest
                .artifacts
                .iter()
                .map(|artifact| (artifact.name.as_str(), artifact.config.as_ref())),
        )
        .map_err(|error| fail(&session_id, &workdir, CliError::from(error), json))?;
        // Same inputs and the same resolver again, so the preopen this reports is the preopen a
        // launch opens, and an escaping `capabilities.filesystem.scope` refuses here exactly as it
        // refuses a real run. Resolving creates no directory — that is the staging path's job.
        let mut preopens = preopen_reports(runtime_manifest.artifacts.iter().map(|artifact| {
            (
                artifact.name.as_str(),
                &artifact.runtime,
                artifact.capabilities.as_ref(),
            )
        }))
        .map_err(|error| fail(&session_id, &workdir, CliError::from(error), json))?;
        // From the policy the launch stages with: its floor and its `host_paths`, both set above.
        capsule_runtime::attach_extra_roots(
            &mut preopens,
            &capsule_runtime::guest_roots::extra_guest_roots(&capability_policy),
        );
        // Answered by doing what a launch does, not by inferring it from a delegated controller
        // list: `explain_scope_probe` applies the unconfined stance's rules, then `probe_scope`
        // resolves the delegated base and creates a throwaway cgroup through the calls
        // `prepare_scope` makes, writes the same `io.max` line a launch writes, and removes the
        // directory again. A base or scope it cannot create is reported with the
        // reason `E-RUN-012` would print. The would-be workdir does not exist yet — this block
        // runs ahead of every side effect — so the probe resolves the backing device from its
        // nearest existing ancestor.
        //
        // A capsule that can reach no subprocess is given no scope at launch, so the diagnostic
        // reports `not-required` for it rather than exercising a scope the launch would never
        // create.
        //
        // The `not-required` reports come from the constructors `prepare_scope` uses rather than
        // being spelled out here, because `session_start.effective_grants` must be the
        // byte-for-byte object this prints — `trace.rs`'s
        // `session_start_effective_grants_match_explain_scope_json` asserts exactly that.
        let scope_probe = explain_scope_probe(&capability_policy, &workdir);
        // The interpreter runtimes and trust store `stage_session` would derive, through the same
        // functions and with the same trees excluded, so the report names the paths a launch
        // grants.
        let launch_workdir = workdir_root(&project_dir, workdir_arg.as_deref());
        let placement = capsule_runtime::runtime_dir_placement(&launch_workdir)
            .map_err(|error| fail(&session_id, &workdir, CliError::from(error), json))?;
        capability_policy.shell_derived_interpreter_runtime =
            capsule_runtime::derive_interpreter_runtimes(
                &capability_policy.shell_allow,
                &capability_policy.shell_staged_runtime,
                &capsule_runtime::capsule_writable_roots(&placement),
                &capsule_runtime::HostFactsCache::in_murmur_home(),
            )
            .runtimes;
        capability_policy.shell_trust_store = capsule_runtime::derive_trust_store(
            &capability_policy.shell_allow,
            &capability_policy.network_allow,
            &capsule_runtime::capsule_writable_roots(&placement),
        );
        // The needs the tools this manifest pins declare, read from the stores and the lock a
        // launch reads, through the derivation `stage_session` runs. An installed capsule has no
        // lock, so its pins are the operator's.
        let lock = match installed_capsule {
            Some(_) => None,
            None => crate::commands::read_optional_lockfile(&project_dir)
                .map_err(|error| fail(&session_id, &workdir, error, json))?,
        };
        // Which copy of each pinned program download a launch would run, chosen first as
        // `stage_session` chooses it, so the declared needs resolve against that copy.
        capability_policy.shell_pinned_programs =
            crate::commands::pinned_programs::installed_pinned_programs(
                &runtime_manifest.artifacts,
                lock.as_ref(),
                &project_dir,
                &capability_policy.shell_allow,
            )
            .map_err(|error| fail(&session_id, &workdir, error, json))?;
        capability_policy.shell_declared_needs =
            crate::commands::declared_needs::installed_declared_needs(
                &runtime_manifest.artifacts,
                lock.as_ref(),
                &project_dir,
                &capability_policy.shell_allow,
                &capsule_runtime::capsule_writable_roots(&placement),
                &capability_policy.shell_pinned_programs,
            )
            .map_err(|error| fail(&session_id, &workdir, error, json))?;
        // Where each path the manifest names resolves, from the inputs `stage_session` reports:
        // the package bytes already in memory, or the project directory, and the inference
        // `--system-prompt` would leave, which names no `system_prompt_file`.
        let manifest_files = match (installed_capsule, &installed_bytes) {
            (Some((name, version)), Some(bytes)) => {
                capsule_runtime::ManifestFiles::Package(capsule_runtime::InstalledCapsule {
                    artifact: name.to_string(),
                    version: version.to_string(),
                    package: bytes.clone(),
                })
            }
            _ => capsule_runtime::ManifestFiles::Directory(project_dir.clone()),
        };
        let reported_inference = runtime_manifest.inference.clone().map(|mut inference| {
            if system_prompt_arg.is_some() {
                inference.system_prompt_file = None;
            }
            inference
        });
        // The default prompt `stage_session` would apply, which `--system-prompt` replaces.
        let default_system_prompt = match (&reported_inference, system_prompt_arg) {
            (Some(inference), None) => {
                capsule_runtime::default_system_prompt_file(&manifest_files, inference)
            }
            _ => None,
        };
        let manifest_file_rows = capsule_runtime::manifest_file_reports(
            &manifest_files,
            reported_inference.as_ref(),
            default_system_prompt,
            runtime_manifest.artifacts.iter().filter_map(|artifact| {
                artifact
                    .source
                    .as_deref()
                    .map(|source| (artifact.name.as_str(), source))
            }),
        );
        let mut report = explain_scope(
            &capability_policy,
            declared_containment_floor,
            runtime_manifest.exports.as_ref(),
            state_stores,
            configured_artifacts,
            preopens,
            scope_probe.io_max,
            &launch_workdir,
        )
        .map_err(|error| fail(&session_id, &workdir, CliError::from(error), json))?
        // What `session_start.effective_grants.parent_workdir` would record, so a child's report
        // is the object its launch writes.
        .with_parent_workdir(parent_workdir_snapshot.clone())
        // The primary's model, effort and thinking `session_start.effective_grants.inference`
        // records, read from the manifest with the roster's keys applied.
        .with_inference(runtime_manifest.inference.as_ref())
        .with_images(
            runtime_manifest
                .context
                .as_ref()
                .map(|context| context.images)
                .unwrap_or_default(),
            runtime_manifest
                .inference
                .as_ref()
                .map(|inference| inference.transport.as_str()),
        )
        // The route table `session_start.effective_grants.routes` records.
        .with_routes(
            runtime_manifest
                .inference
                .as_ref()
                .map(|inference| inference.transport.as_str()),
        )
        .with_cgroup_scope(scope_probe.cgroup_scope)
        .with_manifest_files(manifest_file_rows)
        // Each keyed gateway's credential source, predicted from the config path the launch
        // hands staging, through the function staging calls.
        .with_gateway_credentials({
            let alternates =
                capsule_runtime::alternate_drivers(runtime_manifest.inference.as_ref());
            capsule_runtime::gateway_credential_reports(
                runtime_manifest.artifacts.iter().filter_map(|artifact| {
                    artifact.gateway.as_ref().map(|gateway| {
                        (
                            artifact.name.as_str(),
                            gateway,
                            alternates.contains(artifact.name.as_str()),
                        )
                    })
                }),
                runtime_manifest.control.as_ref(),
                crate::config::mur_config_path().ok().as_deref(),
            )
        })
        // The harness's needs resolved against the manifest and this host, the same way staging
        // resolves them, read-only: `session_start.effective_grants.harness` carries this byte for
        // byte. `null` off process transport.
        .with_harness(
            crate::commands::declared_needs::installed_harness_report(
                &runtime_manifest,
                &capability_policy,
                &project_dir,
                lock.as_ref(),
                &launch_workdir,
            )
            .map_err(|error| fail(&session_id, &workdir, error, json))?,
        );
        report.set_inference_from_roster(&roster_keys);
        // The staging check on the tier this report names, so a read-write host path over
        // something the capsule may run refuses here as the launch would.
        capsule_runtime::host_paths::check_policy_execute_roots(
            &capability_policy,
            capsule_runtime::host_paths::HostPathMechanism::for_enforcement_tier(
                report.enforcement_tier,
            ),
        )
        .map_err(|refusal| {
            fail(
                &session_id,
                &workdir,
                crate::error::host_path_refusal_to_cli(&refusal),
                json,
            )
        })?;
        // The staging check a lent lead folder gets, on the tier this report names.
        if let Some(lead) = &capability_policy.lead_folder {
            capsule_runtime::lead_folder::check_lead_folder_tier(
                capsule_runtime::host_paths::HostPathMechanism::for_enforcement_tier(
                    report.enforcement_tier,
                ),
            )
            .map_err(|refusal| {
                let refusal = capsule_runtime::lead_folder::LeadFolderRefusal {
                    path: lead.path.clone(),
                    ..refusal
                };
                let error = crate::error::lead_folder_refusal_to_cli(&refusal);
                fail(
                    &session_id,
                    &workdir,
                    CliError {
                        message: format!(
                            "{refusal} (the applied tier is {})",
                            report.enforcement_tier
                        ),
                        ..error
                    },
                    json,
                )
            })?;
        }
        if json {
            let line = serde_json::to_string(&report).map_err(|source| {
                CliError::new(
                    E_IO_003,
                    format!("failed to serialize scope report: {source}"),
                )
            })?;
            capsule_runtime::runtime_out!("{line}");
        } else {
            capsule_runtime::diagnostic::raw_to_stdout(&report.render());
        }
        return Ok(());
    }

    // `--system-prompt` is applied here, to the `InferenceConfig` clone that becomes
    // `StageRequest.inference`, rather than inside the runtime's own prompt resolution: the tool
    // inventory and MURMUR.md's skill listing read `system_prompt_artifact` straight off this
    // same struct, so clearing the manifest's declaration here is what keeps every reader of it
    // agreeing with the override. Placed after the `--explain-scope` return above, which refuses
    // nothing for a system prompt: it applies the override's one effect on the report, dropping
    // the `inference.system_prompt_file` row, itself.
    let (staged_inference, system_prompt_overridden) = apply_system_prompt_override(
        runtime_manifest.inference.clone(),
        system_prompt_arg,
        &session_id,
        &workdir,
        json,
    )?;
    if own_deadline.is_some() && staged_inference.is_none() {
        // Under `--capsule` the manifest is the one inside the installed artifact: there is no
        // murmur.yaml beside the operator to add an inference: block to.
        let hint = match installed_capsule {
            Some((name, version)) => format!(
                "{name}@{version} is a script capsule, which takes no deadline; drop --deadline"
            ),
            None => "add an inference: block to murmur.yaml, or drop --deadline".to_string(),
        };
        return Err(fail(
            &session_id,
            &workdir,
            CliError::with_hint(
                E_IO_003,
                "--deadline requires an agent capsule: this manifest has no inference: block",
                hint,
            ),
            json,
        ));
    }
    // A script capsule has no termination routine to enforce an inherited deadline; launched as a
    // child, it ends with its parent through its spawner lifeline instead.
    let session_deadline = SessionDeadline::earliest(
        own_deadline,
        inherited_deadline.filter(|_| staged_inference.is_some()),
    );

    let mut allowlisted_tools = HashSet::new();
    let mut requested_artifacts = Vec::with_capacity(runtime_manifest.artifacts.len());

    for artifact in &runtime_manifest.artifacts {
        match artifact.runtime {
            ArtifactRuntime::Tool => {
                allowlisted_tools.insert(artifact.name.clone());
            }
            ArtifactRuntime::Driver | ArtifactRuntime::Hook | ArtifactRuntime::Skill => {}
        }
        requested_artifacts.push(ArtifactRequest {
            name: artifact.name.clone(),
            version: artifact.version.clone(),
            runtime: artifact.runtime.clone(),
            source: artifact.source.clone(),
            on_overflow: artifact.on_overflow,
            config: artifact.config.clone(),
            gateway: artifact.gateway.clone(),
            capabilities: artifact.capabilities.clone(),
        });
    }

    let lock_path = project_dir.join("murmur.lock");
    // An installed capsule carries no project directory, so there is no lockfile to honour and
    // none to write: its artifact set is whatever the published manifest declares.
    let (staged_artifacts, lock_expectations, write_lock_after_stage) =
        if installed_capsule.is_some() {
            (requested_artifacts, None, false)
        } else {
            match read_lockfile(&lock_path) {
                Ok(lock) => {
                    let mut pinned_artifacts = Vec::with_capacity(requested_artifacts.len());
                    let mut expectations = Vec::with_capacity(requested_artifacts.len());
                    for artifact in &requested_artifacts {
                        // Local-source skills and tools are not registry-resolved and not
                        // locked — pass them through untouched without requiring a lockfile
                        // entry.
                        if artifact.source.is_some() {
                            pinned_artifacts.push(artifact.clone());
                            continue;
                        }

                        let entry = lock.artifact_for(&artifact.name).ok_or_else(|| {
                            let hint = close_names_hint(
                                &artifact.name,
                                &installed_names(&project_dir, Some(&lock)),
                            )
                            .unwrap_or_else(|| LOCK_MISSING_ENTRY_HINT.to_string());
                            fail(
                                &session_id,
                                &workdir,
                                CliError::with_hint(
                                    E_RUN_003,
                                    format!(
                                        "murmur.lock missing artifact entry for '{}'",
                                        artifact.name
                                    ),
                                    hint,
                                ),
                                json,
                            )
                        })?;

                        pinned_artifacts.push(ArtifactRequest {
                            name: artifact.name.clone(),
                            version: entry.resolved_version.clone(),
                            runtime: artifact.runtime.clone(),
                            source: None,
                            on_overflow: artifact.on_overflow,
                            config: artifact.config.clone(),
                            gateway: artifact.gateway.clone(),
                            capabilities: artifact.capabilities.clone(),
                        });
                        expectations.push(LockExpectation {
                            name: artifact.name.clone(),
                            resolved_version: entry.resolved_version.clone(),
                            sha256: entry.sha256.any.clone(),
                            origin: entry.origin.clone(),
                        });
                    }
                    (pinned_artifacts, Some(expectations), false)
                }
                Err(LockfileError::NotFound(_)) => (requested_artifacts, None, true),
                Err(error) => {
                    return Err(fail(
                        &session_id,
                        &workdir,
                        lockfile_error_to_cli(error),
                        json,
                    ));
                }
            }
        };

    let project_store_path = project_dir.join(".murmur").join("artifacts");
    let local_registry = LocalRegistry::new(&project_store_path);
    let global_registry = LocalRegistry::from_default_home().map_err(CliError::from)?;

    check_artifacts_installed(
        &local_registry,
        &global_registry,
        &staged_artifacts,
        &project_dir,
    )
    .map_err(|error| fail(&session_id, &workdir, error, json))?;

    // Agent capsules are manifest-only — no WASM component to discover.
    // Script capsules require exactly one root *.wasm file in the project directory, or, in
    // `--capsule` mode, the root component of the artifact archive.
    let capsule_component_bytes = if runtime_manifest.inference.is_some() {
        Vec::new()
    } else if let Some((name, version)) = installed_capsule {
        let bytes = installed_bytes
            .as_deref()
            .expect("installed capsule mode always resolves artifact bytes");
        capsule_runtime::artifact::extract_root_wasm(name, version, bytes)
            .map_err(|error| fail(&session_id, &workdir, CliError::from(error), json))?
    } else {
        let capsule_path = discover_capsule_component(&project_dir)
            .map_err(|error| fail(&session_id, &workdir, error, json))?;

        fs::read(&capsule_path).map_err(|source| {
            fail(
                &session_id,
                &workdir,
                CliError::new(
                    E_IO_003,
                    format!(
                        "failed to read capsule component {}: {source}",
                        capsule_path.display()
                    ),
                ),
                json,
            )
        })?
    };

    // Read only for a capsule that may fetch from a source; a config file that cannot be read
    // then fails the launch rather than the first pull.
    let source_supply = crate::source::supply::CliSourceSupply::for_policy(&capability_policy)
        .map_err(|error| fail(&session_id, &workdir, error, json))?;

    let workdir_identity = workdir_identity_arg
        .map(capsule_runtime::parse_workdir_identity)
        .transpose()
        .map_err(|reason| {
            fail(
                &session_id,
                &workdir,
                CliError::new(E_RUN_051, reason),
                json,
            )
        })?;

    let stage_request = StageRequest {
        code_mode: runtime_manifest.code_mode.clone(),
        credentials_file: crate::config::mur_config_path().ok(),
        manifest_dir: project_dir.clone(),
        capsule_name: runtime_manifest.name.clone(),
        capsule_version: runtime_manifest.version.clone(),
        capsule_artifact: installed_capsule.zip(installed_bytes).map(
            |((name, version), package)| capsule_runtime::InstalledCapsule {
                artifact: name.to_string(),
                version: version.to_string(),
                package,
            },
        ),
        capsule_component_bytes,
        artifacts: staged_artifacts,
        allowlisted_tools,
        lock_expectations,
        capability_policy,
        inference: staged_inference,
        system_prompt_overridden,
        context: runtime_manifest.context.clone(),
        context_id,
        resume: resume.map(|(request, _)| request),
        forget_session,
        otel_endpoint: runtime_manifest
            .observability
            .as_ref()
            .and_then(|o| o.otel_endpoint.clone()),
        eval_config_json: runtime_manifest
            .observability
            .as_ref()
            .and_then(|o| o.eval.as_ref())
            .and_then(|e| serde_json::to_string(e).ok()),
        case_id: None,
        dataset_id: None,
        lifecycle: runtime_manifest.lifecycle.clone(),
        lifecycle_override,
        trace: runtime_manifest.trace,
        workdir: workdir_arg.as_deref().map(absolutise),
        bind_addr: bind_addr.to_string(),
        internal_port: port_arg.or_else(|| {
            runtime_manifest
                .network
                .as_ref()
                .and_then(|n| n.internal_port)
        }),
        declared_containment_floor,
        exports: runtime_manifest.exports.clone(),
        control: runtime_manifest.control.clone(),
        door_authentication: runtime_manifest
            .network
            .as_ref()
            .and_then(|network| network.authentication.clone()),
        door_key_file: door_key_file_arg.map(absolutise),
        spawn_grant,
        machine_tokens_per_day,
        formation_id,
        formation_member,
        source_supply,
        expected_workdir_identity: workdir_identity,
        parent_workdir_snapshot,
        session_deadline,
        // An installed capsule's manifest came out of the artifact, not off disk.
        manifest_file: installed_capsule.is_none().then(|| manifest_path.clone()),
    };

    // Stage against project-then-global, the order `check_artifacts_installed` pre-flights in,
    // so an artifact only the global store holds stages as surely as it passed the check.
    let staged = stage_session(
        Arc::new(FallbackRegistry {
            primary: local_registry,
            secondary: global_registry,
        }),
        stage_request,
    )
    .map_err(|error| {
        fail(
            &session_id,
            &workdir,
            crate::wit_level::staging_error(error),
            json,
        )
    })?;
    let mut staged = staged;
    // Staging records the inference it was handed; which of its keys the roster set is known
    // only here.
    staged.record_inference_from_roster(&roster_keys);
    #[cfg(unix)]
    if let Some(lifeline) = formation_lifeline {
        staged.attach_formation_lifeline(lifeline);
    }
    #[cfg(unix)]
    if let Some(lifeline) = spawner_lifeline {
        staged.attach_spawner_lifeline(lifeline);
    }
    #[cfg(unix)]
    if let Some(watch) = launcher_watch {
        staged.attach_launcher_watch(watch);
    }

    session_id = staged.session_id.clone();
    workdir = staged.accessible_workdir.clone();
    if let Some(build_cache) = &staged.build_cache {
        report_build_cache(build_cache);
    }

    if let Some(task_value) = task_arg {
        // Into the session's runtime directory, where the agent reads it at
        // `$MURMUR_RUNTIME_DIR/task.md` or `murmur-runtime/task.md`; the workdir is left alone.
        let written = task_input_bytes(task_value)
            .map_err(|source| {
                CliError::new(
                    E_IO_003,
                    format!("failed to read --task {task_value}: {source}"),
                )
            })
            .and_then(|bytes| {
                staged
                    .write_task_input(&bytes)
                    .map_err(|error| match error {
                        WorkdirError::Refused(refusal) => {
                            CliError::from(RuntimeError::WorkdirPathRefused { refusal })
                        }
                        WorkdirError::Io { .. } => CliError::new(
                            E_IO_003,
                            format!("failed to write --task to the runtime directory: {error}"),
                        ),
                    })
            });
        written.map_err(|error| fail(&session_id, &workdir, error, json))?;
    }

    if write_lock_after_stage {
        let lock = MurmurLock {
            lock_version: LOCK_VERSION,
            artifacts: staged
                .resolved_lock_artifacts
                .iter()
                .map(|entry| LockedArtifact {
                    name: entry.name.clone(),
                    resolved_version: entry.resolved_version.clone(),
                    sha256: locked_sha256(entry),
                    origin: LockOrigin::Operator,
                    owner_id: None,
                    signer: None,
                    download: None,
                })
                .collect(),
        };

        write_lockfile_atomic(&lock_path, &lock)
            .map_err(|error| fail(&session_id, &workdir, lockfile_error_to_cli(error), json))?;
    }

    // Read before `staged` moves into the launch. A run's output is often redirected to a file, so
    // no token is printed to it: every token is in the running record, where `mur token` reads
    // one. The values are kept only for `--readiness-tokens`, whose line a launcher reads on a
    // pipe of its own.
    let door_tokens = staged.door_tokens();
    let authenticated = !door_tokens.is_empty();
    let readiness_door_tokens = if json && readiness_tokens {
        door_tokens
    } else {
        Vec::new()
    };
    let formation_id = staged.formation_id().cloned();
    let script = runtime_manifest.inference.is_none();
    // Where the runtime created this launch's work folder, which `trace.records: on_failure`
    // removes after a run that succeeds; `None` under `--workdir`.
    let created_workdirs = staged.created_workdirs().map(Path::to_path_buf);

    if json {
        let session_id_for_closure = session_id.clone();
        let capsule_name = runtime_manifest.name.clone();
        let capsule_version = runtime_manifest.version.clone();
        let pid = std::process::id();
        let accessible_workdir_for_json = staged.accessible_workdir.clone();
        let records_dir_for_json = staged.records_dir.clone();
        launch_session_handling_sigterm(staged, move |url| {
            let mut ready = serde_json::json!({
                "url": url,
                "pid": pid,
                "session_id": session_id_for_closure,
                "name": capsule_name,
                "version": capsule_version,
                "workdir": accessible_workdir_for_json.to_string_lossy(),
                "records_dir": records_dir_for_json.to_string_lossy(),
            });
            // Present only for a formation member: a session in no formation has no id to name.
            if let Some(id) = &formation_id {
                ready["formation_id"] = serde_json::Value::from(id.as_str());
            }
            // A door exists to authenticate against only once it is bound.
            if !authenticated || url.is_empty() {
                capsule_runtime::runtime_out!("{ready}");
                return;
            }
            ready["auth"] = serde_json::Value::from("bearer");
            if readiness_door_tokens.is_empty() {
                capsule_runtime::runtime_out!("{ready}");
            } else {
                // A JSON object keeps no order, so a reader finds the operator token by name.
                ready["tokens"] = readiness_door_tokens
                    .iter()
                    .map(|(name, token)| (name.clone(), serde_json::Value::from(token.expose())))
                    .collect::<serde_json::Map<_, _>>()
                    .into();
                capsule_runtime::diagnostic::credential_to_stdout(&ready.to_string());
            }
        })
        .map_err(CliError::from)
        .and_then(|launched| {
            if launched.ending == LaunchEnding::Completed {
                if let Some(output) = &output {
                    if let Err(error) =
                        output.deliver(&launched.records_dir, &launched.workdir, script)
                    {
                        write_held_bootstrap_log(&launched);
                        return Err(error);
                    }
                }
                discard_records_after_success(&launched, created_workdirs.as_deref());
            }
            deadline_outcome(launched.ending, session_deadline)
        })
    } else {
        // Capture fields for the startup closure before `staged` is consumed by launch_session.
        let session_id_for_startup = session_id.clone();
        let workdir_for_startup = workdir.clone();
        let records_dir_for_startup = staged.records_dir.clone();
        let skill_count = runtime_manifest
            .artifacts
            .iter()
            .filter(|a| a.runtime == ArtifactRuntime::Skill)
            .count();
        let manifest_name = runtime_manifest.name.clone();
        let manifest_version = runtime_manifest.version.clone();
        let driver_line = runtime_manifest.inference.as_ref().map(|inf| {
            let artifact = inf
                .driver
                .as_ref()
                .map(|d| d.artifact.as_str())
                .unwrap_or("<driver>");
            if inf.transport == "process" {
                format!("{artifact} process ({})", inf.model)
            } else {
                format!("{artifact} ({})", inf.model)
            }
        });

        match launch_session_handling_sigterm(staged, move |url| {
            if !url.is_empty() {
                capsule_runtime::runtime_out!("murmur: url {url}");
                if authenticated {
                    capsule_runtime::runtime_out!(
                        "murmur: auth bearer (mur token {session_id_for_startup})"
                    );
                }
            }
            capsule_runtime::runtime_out!("session: {session_id_for_startup}");
            if verbose {
                capsule_runtime::runtime_out!("workdir: {}", workdir_for_startup.display());
                capsule_runtime::runtime_out!("records: {}", records_dir_for_startup.display());
                capsule_runtime::runtime_out!("manifest: {manifest_name} v{manifest_version}");
                if let Some(ref d) = driver_line {
                    capsule_runtime::runtime_out!("driver: {d}");
                }
                if skill_count > 0 {
                    capsule_runtime::runtime_out!("skills: {skill_count} installed");
                }
                if let Some(ref id) = formation_id {
                    capsule_runtime::runtime_out!("formation: {id}");
                }
            }
        }) {
            Ok(launched) => {
                let status = run_status_for_ending(launched.ending);
                if let (RunStatus::Success, Some(output)) = (status, &output) {
                    if let Err(error) =
                        output.deliver(&launched.records_dir, &launched.workdir, script)
                    {
                        write_held_bootstrap_log(&launched);
                        print_run_output(
                            &launched.session_id,
                            &launched.workdir,
                            RunStatus::Failed,
                        );
                        return Err(error);
                    }
                }
                if status == RunStatus::Success {
                    discard_records_after_success(&launched, created_workdirs.as_deref());
                }
                print_run_output(&launched.session_id, &launched.workdir, status);
                deadline_outcome(launched.ending, session_deadline)
            }
            Err(error) => {
                print_run_output(&session_id, &workdir, run_status_for(&error));
                Err(CliError::from(error))
            }
        }
    }
}

/// Under `trace.records: on_failure`, removes the record of a run that succeeded and has delivered
/// its `--output`. A failed removal is one `W-RUN-017` warning naming what is left; it never
/// changes the run's exit status or stdout.
fn discard_records_after_success(launched: &LaunchResult, created_workdirs: Option<&Path>) {
    if let Err(error) = super::records_discard::discard_records(launched, created_workdirs) {
        capsule_runtime::runtime_err!(
            "warning[{W_RUN_017}]: trace.records: on_failure could not remove the records of a \
             session that succeeded; {error} ({})",
            runtime_warning_link(W_RUN_017)
        );
    }
}

/// Writes the bootstrap log a completed launch still holds, for a run that keeps its record after
/// all: its `--output` could not be delivered.
fn write_held_bootstrap_log(launched: &LaunchResult) {
    if let Some(held) = &launched.held_bootstrap_log {
        held.write();
    }
}

/// Whether a `mur run` is a formation member nothing will wind down when its formation ends: it
/// carries a formation id, was handed no lifeline, and is no delegated child — a delegated child
/// carries its parent's formation id without a lifeline, and its parent session contains it.
fn started_by_hand_in_a_formation(
    has_formation_id: bool,
    has_lifeline: bool,
    spawn_grant_stdin: bool,
) -> bool {
    has_formation_id && !has_lifeline && !spawn_grant_stdin
}

/// The `status:` line `mur run` prints for a launch that ended `ending`.
fn run_status_for_ending(ending: LaunchEnding) -> RunStatus {
    match ending {
        LaunchEnding::Completed => RunStatus::Success,
        LaunchEnding::FormationEnded => RunStatus::FormationEnded,
        LaunchEnding::DeadlineReached => RunStatus::DeadlineReached,
    }
}

/// What `mur run` returns for a launch that ended `ending` under `deadline`, the session's
/// effective one: `E-RUN-053` for one its deadline ended, naming where that deadline came from,
/// and success for every other.
fn deadline_outcome(
    ending: LaunchEnding,
    deadline: Option<SessionDeadline>,
) -> Result<(), CliError> {
    if ending != LaunchEnding::DeadlineReached {
        return Ok(());
    }
    if let Some(deadline) = deadline.filter(|d| d.source() == DeadlineSource::Inherited) {
        return Err(CliError::with_hint(
            E_RUN_053,
            format!(
                "the session reached the deadline it inherited, at {}, from the formation or the \
                 capsule that launched it; the runtime stopped the running task and ended the \
                 session",
                deadline.at_rfc3339()
            ),
            "raise the --deadline the formation or the delegating capsule was launched with; \
             `mur trace show <session>` shows where the task was when the deadline fell",
        ));
    }
    let limit = deadline.map_or_else(String::new, |d| format!(" of {} seconds", d.secs()));
    Err(CliError::with_hint(
        E_RUN_053,
        format!(
            "the session reached its --deadline{limit}; the runtime stopped the running task \
             and ended the session"
        ),
        "raise --deadline, or set lifecycle.deadline_notice_secs so the agent is told sooner; \
         `mur trace show <session>` shows where the task was when the deadline fell",
    ))
}

/// The `status:` line `mur run` prints for a launch that returned `error`.
fn run_status_for(error: &RuntimeError) -> RunStatus {
    match error {
        RuntimeError::CapsuleTrap(_) => RunStatus::Trapped,
        RuntimeError::TaskDidNotComplete { exit_status, .. } => RunStatus::TaskEnded(exit_status),
        _ => RunStatus::Failed,
    }
}

/// Whether one declared artifact is available to a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ArtifactPresence {
    /// Declared with a local `source:` path — resolved from the filesystem at stage
    /// time, never from a registry, so there is nothing to look up in a store.
    LocalSource,
    /// Resolved from the project store or the global store. Carries the artifact that
    /// was resolved, so a caller that wants to inspect the bytes (e.g. `mur doctor`
    /// hashing them against `murmur.lock`) reads exactly the copy reported here rather
    /// than re-deriving the store order for itself.
    Installed(Box<ResolvedArtifact>),
    /// Held by a store, but its own `murmur.yaml` declares `field: native`, so no session
    /// stages it. A store an older mur filled can hold one.
    NativeTool { field: String },
    /// Resolved from neither store.
    Missing,
}

/// Resolve one artifact the way a session will: project store first, then global store. A
/// native-tool refusal from either store is the answer, never a miss to fall through.
pub(crate) fn artifact_presence(
    project_registry: &LocalRegistry,
    global_registry: &LocalRegistry,
    artifact: &ArtifactRequest,
) -> ArtifactPresence {
    if artifact.source.is_some() {
        return ArtifactPresence::LocalSource;
    }
    let Ok(name) = ArtifactName::parse(&artifact.name) else {
        return ArtifactPresence::Missing;
    };
    let resolved = match project_registry.resolve(&name, &artifact.version) {
        Err(error) if !matches!(error, RegistryError::NativeTool { .. }) => {
            global_registry.resolve(&name, &artifact.version)
        }
        project => project,
    };
    match resolved {
        Ok(resolved) => ArtifactPresence::Installed(Box::new(resolved)),
        Err(RegistryError::NativeTool { field, .. }) => ArtifactPresence::NativeTool { field },
        Err(_) => ArtifactPresence::Missing,
    }
}

/// Resolve every declared artifact the way staging will, refusing the session with `E-RUN-061`
/// for the first one a store holds as a native tool, else with `E-RUN-008` naming every one
/// that is missing. The `E-RUN-008` hint is [`missing_artifacts_hint`] over the artifacts
/// installed in the project store under `project_root` and the global store.
fn check_artifacts_installed(
    project_registry: &LocalRegistry,
    global_registry: &LocalRegistry,
    artifacts: &[ArtifactRequest],
    project_root: &Path,
) -> Result<(), CliError> {
    let mut missing = Vec::new();

    for artifact in artifacts {
        match artifact_presence(project_registry, global_registry, artifact) {
            ArtifactPresence::Missing => {
                missing.push((artifact.name.as_str(), artifact.version.as_str()));
            }
            ArtifactPresence::NativeTool { field } => {
                return Err(native_tool_launch_error(&artifact.name, &field));
            }
            ArtifactPresence::Installed(_) | ArtifactPresence::LocalSource => {}
        }
    }

    if missing.is_empty() {
        return Ok(());
    }

    let installed = installed_names(project_root, None);
    let listed: Vec<String> = missing
        .iter()
        .map(|(name, version)| format!("{name}@{version}"))
        .collect();
    Err(CliError::with_hint(
        E_RUN_008,
        format!("missing artifacts: {}", listed.join(", ")),
        missing_artifacts_hint(&missing, &installed),
    ))
}

/// The `E-RUN-008` hint for the `missing` `(name, version)` pairs: the generic install advice
/// when none has an installed artifact with a close name; that one artifact's
/// [`close_names_hint`] when it is the only one missing; otherwise one line per missing artifact
/// with a close name, then the install advice for the rest when any has none.
fn missing_artifacts_hint(missing: &[(&str, &str)], installed: &[InstalledName]) -> String {
    let close: Vec<(&str, &str, Option<String>)> = missing
        .iter()
        .map(|(name, version)| (*name, *version, close_names_hint(name, installed)))
        .collect();
    if close.iter().all(|(_, _, hint)| hint.is_none()) {
        return MISSING_ARTIFACTS_HINT.to_string();
    }
    if let [(_, _, Some(hint))] = close.as_slice() {
        return hint.clone();
    }
    let mut lines: Vec<String> = close
        .iter()
        .filter_map(|(name, version, hint)| {
            hint.as_ref()
                .map(|hint| format!("'{name}@{version}': {hint}"))
        })
        .collect();
    if close.iter().any(|(_, _, hint)| hint.is_none()) {
        lines.push("run `mur install` to install the others".to_string());
    }
    lines.join("\n        ")
}

/// The `E-RUN-008` hint when no missing artifact has an installed artifact with a close name.
const MISSING_ARTIFACTS_HINT: &str = "run `mur install` to install all manifest dependencies";

/// Validates `--containment` against the declarable class names, with the same shape as
/// `parse_lifecycle_override` below: a bad value is an `E-IO-003` naming the accepted set and
/// the offending input, not a bespoke error code for this one flag. `None` in means the flag was
/// not passed, which contributes nothing to the floor.
fn parse_containment_flag(
    value: Option<&str>,
    session_id: &str,
    workdir: &std::path::Path,
    json: bool,
) -> Result<Option<ContainmentClass>, CliError> {
    let Some(value) = value else {
        return Ok(None);
    };

    crate::stance::parse_containment_value(value)
        .map(Some)
        .map_err(|error| fail(session_id, workdir, error, json))
}

/// Applies `--system-prompt` to the manifest's inference config, returning the config to stage
/// and whether the override was in effect — the latter being the only thing left afterwards that
/// distinguishes an overridden prompt from a manifest that declared the same text inline, which
/// is what `session_start.system_prompt_source` reports.
///
/// The override replaces all three manifest declaration forms at once: `system_prompt_file` and
/// `system_prompt_artifact` are cleared rather than left to lose a precedence contest, so a file
/// that does not exist or an artifact that was never installed cannot fail the launch that was
/// explicitly told not to use it.
fn apply_system_prompt_override(
    inference: Option<InferenceConfig>,
    value: Option<&str>,
    session_id: &str,
    workdir: &std::path::Path,
    json: bool,
) -> Result<(Option<InferenceConfig>, bool), CliError> {
    let Some(value) = value else {
        return Ok((inference, false));
    };

    let Some(mut inference) = inference else {
        return Err(fail(
            session_id,
            workdir,
            CliError::with_hint(
                E_IO_003,
                "--system-prompt requires an agent capsule: this manifest has no inference: block",
                "add an inference: block to murmur.yaml, or drop --system-prompt",
            ),
            json,
        ));
    };

    // Trimmed on the same terms `optional_trimmed_string` applies to `inference.system_prompt` at
    // manifest parse time, so `--system-prompt "$(cat prompt.md)"` and the inline manifest form
    // reach the model as the same bytes. An all-whitespace value therefore clears the prompt —
    // still an override, just one that resolves to nothing.
    let trimmed = value.trim();
    inference.system_prompt = (!trimmed.is_empty()).then(|| trimmed.to_string());
    inference.system_prompt_file = None;
    inference.system_prompt_artifact = None;

    Ok((Some(inference), true))
}

fn parse_lifecycle_override(
    task_acceptance: Option<&str>,
    after_task: Option<&str>,
    session_id: &str,
    workdir: &std::path::Path,
    json: bool,
) -> Result<Option<LifecycleOverride>, CliError> {
    if task_acceptance.is_none() && after_task.is_none() {
        return Ok(None);
    }

    let parsed_ta = match task_acceptance {
        None => None,
        Some("none") => Some(TaskAcceptance::None),
        Some("single") => Some(TaskAcceptance::Single),
        Some("queue") => Some(TaskAcceptance::Queue),
        Some(other) => {
            return Err(fail(
                session_id,
                workdir,
                CliError::new(
                    E_IO_003,
                    format!(
                        "--lifecycle-task-acceptance must be one of: none, single, queue; got '{other}'"
                    ),
                ),
                json,
            ));
        }
    };

    let parsed_at = match after_task {
        None => None,
        Some("exit") => Some(AfterTask::Exit),
        Some("sleep") => Some(AfterTask::Sleep),
        Some(other) => {
            return Err(fail(
                session_id,
                workdir,
                CliError::new(
                    E_IO_003,
                    format!("--lifecycle-after-task must be one of: exit, sleep; got '{other}'"),
                ),
                json,
            ));
        }
    };

    Ok(Some(LifecycleOverride {
        task_acceptance: parsed_ta,
        after_task: parsed_at,
    }))
}

/// The nearest directory at or above `start` holding a `murmur.yaml`, falling back to `start`.
///
/// The root a run's `.env` is read from. `--project-dir` may name a directory below it, so the
/// two are not always the same.
fn find_workspace_root(start: &Path) -> PathBuf {
    let mut current = start.to_path_buf();
    loop {
        if current.join("murmur.yaml").exists() {
            return current;
        }

        let Some(parent) = current.parent() else {
            return start.to_path_buf();
        };

        current = parent.to_path_buf();
    }
}

/// One line of standard input, as this launch's spawn approval.
///
/// The grant travels on a pipe rather than on the argument vector or in the environment: both of
/// those are readable through `/proc/<pid>` by any process running as the same user, which is
/// exactly what a sibling capsule's shell tool is.
fn read_spawn_grant() -> Result<capsule_runtime::SpawnApproval, CliError> {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).map_err(|source| {
        CliError::new(
            E_IO_003,
            format!("failed to read the spawn grant from standard input: {source}"),
        )
    })?;
    let line = line.trim();
    if line.is_empty() {
        return Err(CliError::with_hint(
            E_RUN_019,
            "--spawn-grant-stdin was given but standard input carried no grant",
            "the launching runtime writes one line and closes the pipe; run without \
             --spawn-grant-stdin to launch this capsule directly",
        ));
    }
    Ok(capsule_runtime::SpawnApproval::new(line.to_string()))
}

/// `E-ROS-001` when the packed `manifest_yaml` of `name@version` declares `runtime: roster` or
/// `runtime: preset`: artifact names are one space across types, a roster runs with `--roster`,
/// and nothing in a preset runs.
fn refuse_roster_as_capsule(
    name: &str,
    version: &str,
    manifest_yaml: &str,
) -> Result<(), CliError> {
    let Ok(packed) = murmur_artifact::Manifest::from_yaml_str(manifest_yaml) else {
        return Ok(());
    };
    let hint = match packed.runtime.as_str() {
        murmur_artifact::ROSTER_RUNTIME => {
            format!("run it with `mur run --roster {name} --roster-version {version}`")
        }
        murmur_artifact::PRESET_RUNTIME => crate::error::PRESET_RUN_HINT.to_string(),
        _ => return Ok(()),
    };
    Err(CliError::with_hint(
        crate::error::E_ROS_001,
        format!(
            "artifact '{name}@{version}' is a {}, not a capsule",
            packed.runtime
        ),
        hint,
    ))
}

/// Resolve an installed capsule from the project store, then the global one.
///
/// The same order `check_artifacts_installed` and staging use for every other artifact, so a
/// capsule published to either store runs by name. Through [`FallbackRegistry`], so that only a
/// *missing* artifact falls through to the global store: an artifact the project store holds but
/// cannot read is that error, not a lookup somewhere else.
fn resolve_installed_capsule(
    project_dir: &Path,
    name: &str,
    version: &str,
) -> Result<ResolvedArtifact, CliError> {
    let artifact_name = crate::error::artifact_name_arg(name)?;
    FallbackRegistry {
        primary: LocalRegistry::new(project_dir.join(".murmur").join("artifacts")),
        secondary: LocalRegistry::from_default_home().map_err(CliError::from)?,
    }
    .resolve(&artifact_name, version)
    .map_err(|source| {
        CliError::with_hint(
            E_RUN_008,
            format!("capsule '{name}@{version}' is not installed: {source}"),
            "publish or install it first — `mur install <artifact>.mur.zip` — then run \
             `mur list` to confirm the coordinate",
        )
    })
}

fn discover_capsule_component(project_dir: &Path) -> Result<PathBuf, CliError> {
    let preferred = project_dir.join("capsule.wasm");
    if preferred.exists() {
        return Ok(preferred);
    }

    let mut candidates = Vec::new();
    for entry in fs::read_dir(project_dir).map_err(|source| {
        CliError::new(
            E_IO_003,
            format!(
                "failed to read project directory {}: {source}",
                project_dir.display()
            ),
        )
    })? {
        let entry = entry.map_err(CliError::from)?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if path.extension().and_then(|s| s.to_str()) == Some("wasm") {
            candidates.push(path);
        }
    }

    match candidates.len() {
        1 => Ok(candidates.remove(0)),
        0 => Err(CliError::new(
            E_RUN_004,
            format!(
                "no capsule component found in {} (expected capsule.wasm or exactly one root *.wasm)",
                project_dir.display()
            ),
        )),
        _ => {
            candidates.sort();
            let display = candidates
                .iter()
                .map(|path| {
                    path.file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("<unknown>")
                        .to_string()
                })
                .collect::<Vec<_>>()
                .join(", ");
            Err(CliError::new(
                E_RUN_004,
                format!(
                    "multiple root *.wasm files found in {}: {} (set capsule.wasm explicitly)",
                    project_dir.display(),
                    display
                ),
            ))
        }
    }
}

/// The task input `--task` names: the contents of the file at `value` when it names an existing
/// path, otherwise `value` itself as UTF-8 text. The write into the workdir is
/// [`capsule_runtime::StagedSession::write_task_input`]'s.
fn task_input_bytes(value: &str) -> std::io::Result<Vec<u8>> {
    if Path::new(value).exists() {
        fs::read(value)
    } else {
        Ok(value.as_bytes().to_vec())
    }
}

/// The one stderr line saying what the build cache gave this launch: the seed, or `W-RUN-014`
/// when the entry matching the work folder's `Cargo.lock` could not be used.
fn report_build_cache(report: &capsule_runtime::build_cache::BuildCacheReport) {
    use capsule_runtime::build_cache::SeedOutcome;
    match report.outcome {
        SeedOutcome::Seeded => capsule_runtime::report_eprintln!(
            "build cache: seeded {} files, {} bytes from {} in {} ms ({} reflinked, {} copied); \
             CARGO_TARGET_DIR={}",
            report.files,
            report.bytes,
            report.entry,
            report.duration_ms,
            report.reflinked,
            report.copied,
            report.target_dir.as_deref().unwrap_or_default()
        ),
        SeedOutcome::Skipped => capsule_runtime::runtime_err!(
            "warning[{W_RUN_014}]: build cache entry {} matches this work folder's Cargo.lock but \
             was not seeded: {}; this run builds without it ({})",
            report.entry,
            report.reason.as_deref().unwrap_or_default(),
            runtime_warning_link(W_RUN_014)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn installed(name: &str, version: &str) -> InstalledName {
        InstalledName {
            name: murmur_artifact::ArtifactName::parse(name).unwrap(),
            versions: vec![version.to_string()],
        }
    }

    #[test]
    fn missing_artifacts_hint_is_the_install_advice_when_nothing_is_close() {
        let held = [installed("local/echo-tool", "0.0.1")];
        assert_eq!(
            missing_artifacts_hint(&[("murmur/tool-editor", "0.6.0")], &held),
            "run `mur install` to install all manifest dependencies"
        );
        assert_eq!(
            missing_artifacts_hint(&[("murmur/tool-editor", "0.6.0")], &[]),
            "run `mur install` to install all manifest dependencies"
        );
    }

    #[test]
    fn missing_artifacts_hint_for_one_missing_artifact_is_its_close_names_hint() {
        let held = [installed("local/echo-tool", "0.0.1")];
        assert_eq!(
            missing_artifacts_hint(&[("murmur/echo-tool", "0.0.1")], &held),
            "installed under a close name: local/echo-tool (0.0.1) \u{2014} name it \
             'local/echo-tool' in murmur.yaml; an artifact installed from a .mur.zip file is \
             named local/<name>"
        );
    }

    #[test]
    fn missing_artifacts_hint_for_several_is_one_line_each_then_the_others() {
        let held = [
            installed("local/echo-tool", "0.0.1"),
            installed("ana/tool-x", "1.0.0"),
        ];
        assert_eq!(
            missing_artifacts_hint(
                &[
                    ("murmur/echo-tool", "0.0.1"),
                    ("murmur/driver-anthropic", "0.1.4"),
                    ("murmur/tool-x", "1.0.0"),
                ],
                &held
            ),
            "'murmur/echo-tool@0.0.1': installed under a close name: local/echo-tool (0.0.1) \
             \u{2014} name it 'local/echo-tool' in murmur.yaml; an artifact installed from a \
             .mur.zip file is named local/<name>\n        'murmur/tool-x@1.0.0': installed \
             under a close name: ana/tool-x (1.0.0) \u{2014} name it 'ana/tool-x' in \
             murmur.yaml\n        run `mur install` to install the others"
        );
        assert_eq!(
            missing_artifacts_hint(
                &[("murmur/echo-tool", "0.0.1"), ("murmur/tool-x", "1.0.0")],
                &held
            )
            .lines()
            .count(),
            2,
            "no install line when every missing artifact has a close name"
        );
    }

    /// `W-RUN-007` is for a formation member nothing contains: a formation id, no lifeline, and
    /// no spawn grant on stdin.
    #[test]
    fn only_a_hand_started_formation_member_is_warned() {
        assert!(started_by_hand_in_a_formation(true, false, false));
        assert!(!started_by_hand_in_a_formation(true, true, false));
        assert!(!started_by_hand_in_a_formation(true, false, true));
        assert!(!started_by_hand_in_a_formation(false, false, false));
        assert!(!started_by_hand_in_a_formation(false, true, true));
    }

    /// `--resume` continues the session a trace's own `session_start` names, wherever the trace
    /// sits: a copy in a folder not named for any session resolves to the session it records, read
    /// off the line as JSON even when it carries nothing else, and to its directory's name when it
    /// records no `session_start` at all.
    #[test]
    fn resume_reads_the_session_id_off_the_trace_not_its_directory() {
        let root = tempdir().unwrap();
        let copy = root.path().join("bench-attempt-1");
        fs::create_dir_all(&copy).unwrap();
        let task_start = r#"{"event_type":"task_start","event_id":"evt_2","session_id":"ses_killed","timestamp":2,"task_id":"tsk_1","context_id":"ctx_copied","source":"task_md","message_parts_bytes":9}"#;
        fs::write(
            copy.join("trace.jsonl"),
            format!(
                "{{\"event_type\":\"session_start\",\"event_id\":\"evt_1\",\"session_id\":\"ses_killed\",\"timestamp\":1}}\n{task_start}\n"
            ),
        )
        .unwrap();

        for address in [copy.clone(), copy.join("trace.jsonl")] {
            let (request, context_id) = resolve_resume(
                address.to_str().unwrap(),
                ResumeMode::Full,
                root.path(),
                None,
            )
            .unwrap();
            assert_eq!(request.from_session, "ses_killed");
            assert_eq!(request.trace_dir, copy);
            assert_eq!(context_id, "ctx_copied");
        }
        assert_eq!(
            trace_head(&copy).unwrap(),
            crate::commands::trace::TraceHead {
                session_id: Some("ses_killed".to_string()),
                context_id: Some("ctx_copied".to_string()),
            }
        );

        fs::write(copy.join("trace.jsonl"), format!("{task_start}\n")).unwrap();
        assert_eq!(trace_head(&copy).unwrap().session_id, None);
        let (request, _) =
            resolve_resume(copy.to_str().unwrap(), ResumeMode::Full, root.path(), None).unwrap();
        assert_eq!(request.from_session, "bench-attempt-1");

        fs::write(
            copy.join("trace.jsonl"),
            format!("not json\n{task_start}\n"),
        )
        .unwrap();
        let error = trace_head(&copy).unwrap_err();
        assert_eq!(error.code, "E-TRC-001", "{error:?}");
    }

    #[test]
    fn task_input_from_a_file_path_is_its_contents() {
        let src_dir = tempdir().unwrap();

        let src = src_dir.path().join("task.md");
        fs::write(&src, "hello from file").unwrap();

        assert_eq!(
            task_input_bytes(src.to_str().unwrap()).unwrap(),
            b"hello from file"
        );
    }

    #[test]
    fn task_input_inline_text_is_verbatim() {
        assert_eq!(
            task_input_bytes("Run: echo hello").unwrap(),
            b"Run: echo hello"
        );
    }

    #[test]
    fn task_input_empty_string_is_empty() {
        assert_eq!(task_input_bytes("").unwrap(), b"");
    }

    #[test]
    fn a_task_that_did_not_complete_prints_its_exit_status() {
        for exit_status in [
            "failed",
            "max_turns_reached",
            "spend_ceiling_reached",
            "canceled",
        ] {
            let error = RuntimeError::TaskDidNotComplete {
                exit_status,
                reason: "why".to_string(),
            };
            assert_eq!(run_status_for(&error).as_str(), exit_status);
        }
    }

    #[test]
    fn a_canceled_task_is_error_e_run_040_naming_canceled() {
        let error = CliError::from(RuntimeError::TaskDidNotComplete {
            exit_status: "canceled",
            reason: "the task was canceled".to_string(),
        });
        let rendered = error.to_string();
        assert!(
            rendered
                .starts_with("error[E-RUN-040]: the task ended canceled: the task was canceled"),
            "{rendered}"
        );
        assert!(
            rendered.contains(
                "the task was canceled before it completed, so out/result.txt in the session's \
                 records directory holds no result"
            ),
            "{rendered}"
        );
        assert!(
            !rendered.contains("result text is in out/result.txt"),
            "{rendered}"
        );
        assert!(rendered.contains("mur trace show"), "{rendered}");
    }

    #[test]
    fn a_task_that_did_not_complete_otherwise_keeps_the_result_text_hint() {
        let rendered = CliError::from(RuntimeError::TaskDidNotComplete {
            exit_status: "failed",
            reason: "boom".to_string(),
        })
        .to_string();
        assert!(
            rendered.contains("the task's result text is in out/result.txt"),
            "{rendered}"
        );
    }

    #[test]
    fn a_launch_its_formation_ended_prints_formation_ended() {
        assert_eq!(
            run_status_for_ending(LaunchEnding::FormationEnded).as_str(),
            "formation_ended"
        );
        assert_eq!(
            run_status_for_ending(LaunchEnding::Completed).as_str(),
            "ok"
        );
    }

    #[test]
    fn other_launch_errors_keep_their_status() {
        assert_eq!(
            run_status_for(&RuntimeError::CapsuleTrap("x".into())).as_str(),
            "trapped"
        );
        assert_eq!(
            run_status_for(&RuntimeError::AgentLoopFailed("x".into())).as_str(),
            "failed"
        );
    }
}
