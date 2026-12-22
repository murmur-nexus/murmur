//! `mur run --roster`: launch the formation a project's `roster.yaml` declares. With `--task` the
//! entry member runs that one task and the formation ends with it; without, the entry member takes
//! tasks at its door until the formation is stopped.
//!
//! The launcher admits the roster, mints one formation id, starts every peer and waits for each
//! door to answer, announces the formation, starts the entry member last, and waits on the entry
//! member's process. It stages no session of its own and contacts no daemon: every member is a
//! `mur run` subprocess, owned by [`capsule_runtime::formation_launch`].

// The formation line goes to stdout ahead of the entry member's own output, which the entry member
// writes to the same inherited stream; a reader may close it at any point after that.

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use capsule_runtime::formation_launch::{
    self, render_stopped, signal_name, FormationEnding, FormationLaunchOptions,
    MemberLaunchFailure, RunningFormation,
};
use capsule_runtime::lead_folder::LeadFolderRefusal;
use capsule_runtime::session_status::SessionDeadline;
use capsule_runtime::{admit_roster, admit_roster_file, AdmittedRoster, FormationId};
use murmur_artifact::{
    load_roster, verify_sha256, LocalRegistry, MurmurLock, Registry, TraceRetainConfig,
    BUILD_INFO_FILE, ROSTER_FILENAME, ROSTER_RUNTIME, ROSTER_SUMMARY_FILE,
};

use crate::error::{
    artifact_name_arg, CliError, E_IO_003, E_ROS_001, E_RUN_008, E_RUN_045, E_RUN_046, E_RUN_053,
};
use crate::stores::FallbackRegistry;

use super::read_optional_lockfile;
use super::run::absolutise;

/// What `mur run --roster` was given: the roster, and the flags it passes through.
pub(crate) struct RosterLaunch<'a> {
    /// A project directory or its `roster.yaml`; with `roster_version`, an installed roster's
    /// `<scope>/<name>`.
    pub(crate) roster: &'a Path,
    /// `--roster-version`: run the installed roster `roster` names at this version.
    pub(crate) roster_version: Option<&'a str>,
    /// `--workdir`: the entry member's folder, as given.
    pub(crate) workdir: Option<&'a Path>,
    /// `--context`: the entry member's context id.
    pub(crate) context: Option<&'a str>,
    pub(crate) task: Option<&'a str>,
    pub(crate) json: bool,
    pub(crate) verbose: bool,
    pub(crate) no_env_file: bool,
    pub(crate) containment: Option<&'a str>,
    /// `--unconfined`: every member is passed it.
    pub(crate) unconfined: bool,
    /// The hidden `--contained-launch`: the roster runs contained whatever the global config says.
    pub(crate) contained_launch: bool,
    /// `--deadline`: seconds from this launcher's start to the formation's one deadline.
    pub(crate) deadline: Option<u64>,
}

/// Launch the formation and run it to its end. `Ok` carries the launcher's exit status, and is
/// returned only once every member has been stopped and reaped.
pub(crate) fn run_roster(launch: RosterLaunch<'_>) -> Result<i32, CliError> {
    // Read first: the formation's deadline counts from the moment the launcher started.
    let deadline = launch
        .deadline
        .map(|secs| SessionDeadline::after(Instant::now(), SystemTime::now(), secs));
    refuse_inside_a_formation()?;
    // The roster's own stance, from its flags and both config files. An unconfined roster passes
    // `--unconfined` to every member, which resolves it against its own manifest; a contained one
    // passes the contained-launch flag. Decided before anything is read or started.
    let containment_config = crate::config::load_containment_config()?;
    let stance = crate::stance::resolve_stance(crate::stance::StanceInputs {
        unconfined_flag: launch.unconfined,
        containment_flag: launch
            .containment
            .map(crate::stance::parse_containment_value)
            .transpose()?,
        contained_launch: launch.contained_launch,
        spawn_grant_stdin: false,
        global: containment_config.global,
        project: containment_config.project,
        manifest: None,
        effective_uid: None,
    })?;
    // Refused here, before admission, so a bad value starts and writes nothing.
    let entry_workdir = launch.workdir.map(entry_workdir).transpose()?;
    if let Some(context) = launch.context {
        capsule_runtime::validate_context_id(context).map_err(CliError::from)?;
    }
    // By name, the project directory is the current one, as for `mur run --capsule`.
    let installed = launch
        .roster_version
        .map(|version| {
            let name = launch.roster.to_str().unwrap_or_default();
            artifact_name_arg(name).map(|name| (name, version))
        })
        .transpose()?;
    let project_dir = match installed {
        Some(_) => std::env::current_dir().map_err(|source| {
            CliError::new(
                E_IO_003,
                format!("failed to determine current working directory: {source}"),
            )
        })?,
        None => roster_project_dir(launch.roster)?,
    };

    // The stores and the lock `mur run --capsule` resolves a member from, in the same order.
    let registry = FallbackRegistry {
        primary: LocalRegistry::new(project_dir.join(".murmur").join("artifacts")),
        secondary: LocalRegistry::from_default_home().map_err(CliError::from)?,
    };
    let lock = read_optional_lockfile(&project_dir)?;
    let formation_id = FormationId::mint();
    // An installed roster is unpacked into the formation's own directory, removed again when the
    // launch is refused before any member starts.
    let mut unpacked = FormationDirGuard(None);
    let roster = match &installed {
        None => {
            admit_roster_file(&project_dir, &registry, lock.as_ref()).map_err(CliError::from)?
        }
        Some((name, version)) => admit_installed_roster(
            name,
            version,
            &formation_id,
            &project_dir,
            &registry,
            lock.as_ref(),
            &mut unpacked,
        )?,
    };
    // A warning only: calls may never overlap, so the formation launches regardless.
    for overflow in roster.caller_overflows() {
        capsule_runtime::runtime_err!(
            "[mur run] {}",
            capsule_runtime::caller_overflow_warning(&overflow)
        );
    }

    // The folder lent to every `reads_lead` member, checked before anything is minted or started.
    let lent_lead_folder = lend_lead_folder(
        &roster,
        entry_workdir.as_deref().unwrap_or(&project_dir),
        stance.is_unconfined(),
    )?;

    // The entry member's `trace.retain` bounds this project's formation directories as it bounds
    // the entry member's own sessions. Without one, nothing is removed.
    let retain = roster
        .entry()
        .manifest
        .trace
        .as_ref()
        .and_then(|trace| trace.retain);
    let prune = || {
        if let Some(policy) = &retain {
            prune_formation_directories(&formation_id, &project_dir, policy);
        }
    };

    let mut options = FormationLaunchOptions::new(formation_id.clone(), project_dir.clone());
    options.task = launch.task.map(str::to_string);
    options.json = launch.json;
    options.verbose = launch.verbose;
    options.no_env_file = launch.no_env_file;
    options.containment = launch.containment.map(str::to_string);
    options.unconfined = stance.is_unconfined();
    options.deadline = deadline;
    options.entry_workdir = entry_workdir;
    options.context = launch.context.map(str::to_string);
    options.lent_lead_folder = lent_lead_folder;

    formation_launch::catch_launcher_signals().map_err(|error| {
        CliError::new(
            E_IO_003,
            format!("failed to catch SIGINT, SIGTERM and SIGHUP for the formation: {error}"),
        )
    })?;

    // The host-level warnings, once for the whole formation and before any member starts: every
    // member is started with `HOST_WARNINGS_REPORTED_ENV` set and does not repeat them. The
    // launcher answers to the same variable as any other `mur run`.
    if !capsule_runtime::host_warnings_reported() {
        capsule_runtime::warn_on_userns_restriction_disabled_host_wide(
            capsule_runtime::detect_userns_grant(),
        );
    }

    // From here the directory is the formation's: retention removes it with its marker.
    unpacked.0 = None;
    // Every return below runs the pass once, after every member of this launch is reaped: a
    // refused launch has stopped what it started, and `wait` stops every member before it returns.
    let mut formation = match formation_launch::launch_formation(&roster, options) {
        Ok(formation) => formation,
        Err(failure) => {
            prune();
            return refused(&failure, deadline);
        }
    };
    announce(&formation, deadline, launch.json);
    if let Err(failure) = formation.start_entry() {
        prune();
        return refused(&failure, deadline);
    }
    let exit = formation.wait();
    if let FormationEnding::Signalled(signal) = exit.ending {
        capsule_runtime::runtime_err!(
            "[mur run] {}: the formation was stopped; stopped: {}",
            signal_name(signal),
            render_stopped(&exit.stopped)
        );
    }
    prune();
    Ok(exit.exit_code())
}

/// The formation directory of a launch that has not started a member yet: removed when dropped
/// while it still names one.
struct FormationDirGuard(Option<PathBuf>);

impl Drop for FormationDirGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// The folder under a formation's directory an installed roster is unpacked into. Member names
/// start with a letter, so it never collides with a peer's directory.
const UNPACKED_ROSTER_DIR: &str = "_roster";

/// The installed roster `name@version`, resolved from `registry`, checked, unpacked into
/// `<murmur home>/formations/<frm_id>/_roster/` and admitted from there. `guard` is given the
/// formation directory as soon as it exists.
fn admit_installed_roster(
    name: &murmur_artifact::ArtifactName,
    version: &str,
    formation_id: &FormationId,
    project_dir: &Path,
    registry: &FallbackRegistry,
    lock: Option<&MurmurLock>,
    guard: &mut FormationDirGuard,
) -> Result<AdmittedRoster, CliError> {
    let resolved = registry.resolve(name, version).map_err(|source| {
        CliError::with_hint(
            E_RUN_008,
            format!("roster '{name}@{version}' is not installed: {source}"),
            format!(
                "install it first — `mur install {name}@{version}` — then run `mur list` to \
                 confirm the coordinate"
            ),
        )
    })?;
    verify_sha256(name.as_str(), version, &resolved.bytes, &resolved.sha256)
        .map_err(CliError::from)?;
    let runtime = murmur_artifact::load_manifest_from_artifact_bytes(&resolved.bytes)
        .map(|manifest| manifest.runtime)
        .map_err(|error| {
            CliError::new(
                E_ROS_001,
                format!("artifact '{name}@{version}' has no readable murmur.yaml: {error}"),
            )
        })?;
    if runtime != ROSTER_RUNTIME {
        let hint = if runtime == murmur_artifact::PRESET_RUNTIME {
            crate::error::PRESET_RUN_HINT.to_string()
        } else {
            format!("run it with `mur run --capsule {name} --capsule-version {version}`")
        };
        return Err(CliError::with_hint(
            E_ROS_001,
            format!("artifact '{name}@{version}' is a {runtime}, not a roster"),
            hint,
        ));
    }
    super::install::check_payload(name.as_str(), version, &resolved.bytes)?;
    let files = murmur_artifact::read_package_files(&resolved.bytes)
        .map_err(|error| crate::error::roster_summary_refusal(name.as_str(), version, &error))?;

    let formation_dir = formation_launch::prepare_formation_dir(formation_id, project_dir)
        .map_err(|reason| {
            CliError::new(
                E_IO_003,
                format!("failed to make the formation directory: {reason}"),
            )
        })?;
    guard.0 = Some(formation_dir.clone());
    let roster_dir = formation_dir.join(UNPACKED_ROSTER_DIR);
    for (entry, bytes) in &files {
        if entry == ROSTER_SUMMARY_FILE || entry == BUILD_INFO_FILE {
            continue;
        }
        let path = murmur_artifact::resolve_within(&roster_dir, entry).map_err(|error| {
            CliError::new(E_IO_003, format!("roster '{name}@{version}': {error}"))
        })?;
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, bytes));
        written.map_err(|error| {
            CliError::new(
                E_IO_003,
                format!("failed to unpack {}: {error}", path.display()),
            )
        })?;
    }
    let roster = load_roster(&roster_dir.join(ROSTER_FILENAME))
        .map_err(|error| CliError::from(murmur_artifact::BuildError::Roster(error)))?;
    admit_roster(&roster, &roster_dir, registry, lock).map_err(CliError::from)
}

/// Remove the ended formation directories of `project_dir` that `policy` expires, naming each on
/// stderr, newest first. `current` and every formation minted after it are kept.
fn prune_formation_directories(
    current: &FormationId,
    project_dir: &Path,
    policy: &TraceRetainConfig,
) {
    for pruned in formation_launch::prune_ended_formations(current, project_dir, policy) {
        capsule_runtime::runtime_err!(
            "[mur run] retention: removed formation {} ({})",
            pruned.formation_id,
            pruned.reason
        );
    }
}

/// The lead work folder `lead` (the entry member's `--workdir`, or the project directory) checked
/// for every member with `reads_lead: true`, canonical, or `None` when no member reads it.
///
/// `E-ROS-010` naming the first such member, in roster order, when the launch cannot keep the
/// folder read-only to it: an unconfined stance, a folder no contained tier reaches, or an
/// operator `host_paths` entry read-write over it. A member's own tier is checked at its staging.
fn lend_lead_folder(
    roster: &AdmittedRoster,
    lead: &Path,
    unconfined: bool,
) -> Result<Option<PathBuf>, CliError> {
    let Some(reader) = roster.members().iter().find(|member| member.reads_lead) else {
        return Ok(None);
    };
    let refused = |refusal: LeadFolderRefusal| {
        crate::error::lead_folder_refusal_to_cli(&LeadFolderRefusal {
            member: Some(reader.name.clone()),
            ..refusal
        })
    };
    if unconfined {
        return Err(refused(LeadFolderRefusal {
            member: None,
            path: lead.to_path_buf(),
            reason: "the formation runs unconfined, where no rule keeps any folder read-only"
                .to_string(),
        }));
    }
    // Every peer's work folder is made under it, so a lead folder inside it is refused here as
    // each member would refuse it.
    let formations = formation_launch::formations_dir()
        .map_err(|reason| CliError::new(E_IO_003, format!("failed to resolve {reason}")))?;
    let resolved = crate::config::resolve_lead_folder(lead, &formations).map_err(refused)?;
    let config = crate::config::load_effective_mur_config_if_any_exists()?;
    let operator = crate::config::launch_host_paths(config.as_ref(), &formations)?;
    capsule_runtime::lead_folder::check_operator_overlap(&resolved, &operator).map_err(refused)?;
    if let Some(warning) = capsule_runtime::lead_folder::credential_warning(&resolved) {
        capsule_runtime::report_eprintln!("{warning}");
    }
    Ok(Some(resolved.path))
}

/// `E-RUN-046` when this process is itself a formation member: a child joins its parent's
/// formation and never starts one, and a member is no different.
fn refuse_inside_a_formation() -> Result<(), CliError> {
    match FormationId::from_env() {
        Ok(None) => Ok(()),
        Ok(Some(_)) | Err(_) => Err(CliError::with_hint(
            E_RUN_046,
            "MURMUR_FORMATION_ID is set, so this process is already a member of a formation, and \
             a formation member cannot launch a formation",
            "a member joins the formation it was launched into and never starts one; unset \
             MURMUR_FORMATION_ID to launch this roster as a formation of its own",
        )),
    }
}

/// `--workdir` made absolute as `mur run --workdir` makes it. `E-IO-003` when it is not an
/// existing directory, the code staging gives a member for it.
fn entry_workdir(arg: &Path) -> Result<PathBuf, CliError> {
    let path = absolutise(arg);
    if !path.is_dir() {
        return Err(CliError::new(
            E_IO_003,
            format!(
                "workdir '{}' does not exist or is not a directory",
                path.display()
            ),
        ));
    }
    Ok(path)
}

/// The project directory `--roster` names: the directory itself, or the one holding the
/// `roster.yaml` it names. A file under any other name is refused, because admission reads only
/// `<project>/roster.yaml`.
fn roster_project_dir(arg: &Path) -> Result<PathBuf, CliError> {
    let path = if arg.is_absolute() {
        arg.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|source| {
                CliError::new(
                    E_IO_003,
                    format!("failed to determine current working directory: {source}"),
                )
            })?
            .join(arg)
    };
    if path.is_dir() {
        return Ok(path);
    }
    if path.file_name().and_then(|name| name.to_str()) == Some(ROSTER_FILENAME) {
        if let Some(project_dir) = path.parent() {
            return Ok(project_dir.to_path_buf());
        }
    }
    Err(CliError::with_hint(
        E_ROS_001,
        format!(
            "{}: a roster is read from roster.yaml in its project directory, and this path is \
             neither a directory nor a file named roster.yaml",
            arg.display()
        ),
        "pass the project directory, or the roster.yaml inside it, to --roster; a bare --roster \
         means ./roster.yaml",
    ))
}

/// The formation line on stdout under `--json`, or the formation block on stderr. Printed once
/// every peer is ready and before the entry member starts. No door token appears in either.
fn announce(formation: &RunningFormation, deadline: Option<SessionDeadline>, json: bool) {
    if json {
        let peers: Vec<serde_json::Value> = formation
            .peers()
            .iter()
            .map(|peer| {
                serde_json::json!({
                    "name": peer.name,
                    "pid": peer.pid,
                    "session_id": peer.session_id,
                    "url": peer.url,
                    "workdir": peer.workdir.display().to_string(),
                    "lead_folder": peer
                        .lead_folder
                        .as_ref()
                        .map(|lead| lead.display().to_string()),
                })
            })
            .collect();
        let line = serde_json::json!({
            "deadline": deadline.map(|deadline| serde_json::json!({
                "at": deadline.at_rfc3339(),
                "secs": deadline.secs(),
            })),
            "entry": formation.entry_name(),
            "formation_id": formation.formation_id().as_str(),
            "peers": peers,
        });
        capsule_runtime::runtime_out!("{line}");
        return;
    }
    let width = formation
        .peers()
        .iter()
        .map(|peer| peer.name.len())
        .chain([formation.entry_name().len()])
        .max()
        .unwrap_or_default();
    let mut block = format!("formation: {}", formation.formation_id());
    if let Some(deadline) = deadline {
        block.push_str(&format!(
            "\n  deadline {}  ({}s after mur run started)",
            deadline.at_rfc3339(),
            deadline.secs()
        ));
    }
    for peer in formation.peers() {
        let reads_lead = if peer.lead_folder.is_some() {
            "  reads lead folder (read-only)"
        } else {
            ""
        };
        block.push_str(&format!(
            "\n  peer   {name:<width$}  {coordinate}  pid {pid}  {session}  {url}{reads_lead}\n         \
             {blank:<width$}  workdir {workdir}",
            name = peer.name,
            coordinate = capsule_runtime::member_coordinate(
                &peer.capsule,
                &peer.version,
                peer.source.as_deref()
            ),
            pid = peer.pid,
            session = peer.session_id,
            url = peer.url,
            blank = "",
            workdir = peer.workdir.display(),
        ));
    }
    block.push_str(&format!(
        "\n  entry  {name:<width$}  starting",
        name = formation.entry_name()
    ));
    capsule_runtime::runtime_err!("{block}");
}

/// The launcher's answer to a launch that did not complete: `E-RUN-045`; `E-RUN-053` when the
/// formation's `deadline` fell before its entry member started; or — when what ended it was a
/// signal the launcher caught — the signal's exit status.
fn refused(
    failure: &MemberLaunchFailure,
    deadline: Option<SessionDeadline>,
) -> Result<i32, CliError> {
    if let Some(signal) = failure.interrupted_by {
        capsule_runtime::runtime_err!("[mur run] {failure}");
        return Ok(128 + signal);
    }
    if failure.deadline_reached {
        let limit = deadline.map_or_else(String::new, |d| format!(" of {} seconds", d.secs()));
        let mut message =
            format!("the formation reached its --deadline{limit} before its entry member started");
        for member in &failure.failed {
            message.push_str(&format!(
                "\n  '{}' ({}): {}",
                member.name,
                capsule_runtime::member_coordinate(
                    &member.capsule,
                    &member.version,
                    member.source.as_deref()
                ),
                member.reason
            ));
        }
        message.push_str(&format!(
            "\n  stopped: {}",
            render_stopped(&failure.stopped)
        ));
        return Err(CliError::with_hint(
            E_RUN_053,
            message,
            "raise --deadline so it covers the members' launch as well as the task; nothing the \
             formation started is still running",
        ));
    }
    Err(CliError::with_hint(
        E_RUN_045,
        failure.to_string(),
        "the formation was not launched, and nothing it started is still running; fix the member \
         named above and launch again. To see a member's whole output, run it on its own: `mur run \
         --capsule <capsule> --capsule-version <version>`, or `mur run --manifest \
         <source>/murmur.yaml` for a source member",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use capsule_runtime::formation_launch::StoppedMember;

    fn launch_failure(deadline_reached: bool, interrupted_by: Option<i32>) -> MemberLaunchFailure {
        MemberLaunchFailure {
            failed: Vec::new(),
            stopped: vec![
                StoppedMember {
                    name: "coder".to_string(),
                    pid: 41,
                },
                StoppedMember {
                    name: "reviewer".to_string(),
                    pid: 42,
                },
            ],
            interrupted_by,
            deadline_reached,
        }
    }

    #[test]
    fn run_roster_a_deadline_before_the_entry_member_is_e_run_053() {
        let deadline = SessionDeadline::after(Instant::now(), SystemTime::now(), 60);
        let error = refused(&launch_failure(true, None), Some(deadline)).unwrap_err();
        assert_eq!(error.code, E_RUN_053);
        assert_eq!(
            error.message,
            "the formation reached its --deadline of 60 seconds before its entry member \
             started\n  stopped: coder (pid 41), reviewer (pid 42)"
        );
        let hint = error.hint.as_deref().unwrap_or_default();
        assert!(hint.contains("raise --deadline"), "{hint}");

        // A signal the launcher caught keeps its own exit status.
        assert_eq!(
            refused(&launch_failure(true, Some(libc::SIGTERM)), Some(deadline)).unwrap(),
            128 + libc::SIGTERM
        );
        // Any other refusal stays E-RUN-045.
        let other = refused(&launch_failure(false, None), Some(deadline)).unwrap_err();
        assert_eq!(other.code, E_RUN_045);
    }

    #[test]
    fn a_roster_path_names_its_project_directory() {
        let project = tempfile::tempdir().unwrap();
        assert_eq!(roster_project_dir(project.path()).unwrap(), project.path());
        assert_eq!(
            roster_project_dir(&project.path().join("roster.yaml")).unwrap(),
            project.path()
        );
        let other = roster_project_dir(&project.path().join("other.yaml")).unwrap_err();
        assert_eq!(other.code, E_ROS_001);
        assert!(
            other
                .message
                .contains("a roster is read from roster.yaml in its project directory"),
            "{}",
            other.message
        );
    }
}
