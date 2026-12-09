//! Adopting a delegated parent cgroup without asking systemd.
//!
//! When `mur` already sits in a cgroup whose parent is a delegated subtree its own uid owns — a
//! system unit with `Delegate=yes` and `User=` whose launcher moved itself into a leaf, or a
//! cgroup namespace rooted at a delegated cgroup — the parent is where the runtime's cgroups can
//! go directly. [`adopt`] creates `<parent>/murmur-<pid>-p` for the capsule's session and
//! guest-worker cgroups and never moves this process: `mur` stays in the cgroup its launcher
//! started it in, a sibling of `murmur-<pid>-p`, so nothing of it is ever in a cgroup the launch
//! removes. [`super::delegated_base`] takes the created directory as the base.
//!
//! [`decide`] is the whole fail-closed decision, over [`ParentFacts`] read by
//! [`read_parent_facts_from`] and [`super::host_setup::read_host_facts`]: every check must pass,
//! and the first that fails is the decline reason. Nothing a capsule can write takes part in it.
//! Ownership alone is not enough: under a systemd user manager every cgroup below
//! `user@<uid>.service` is owned by the user, though the user manager never delegated it, so the
//! parent must also be where delegation to this uid begins (check 6). Below `user@<euid>.service`
//! the owner cannot show that, so there the user manager's own answer
//! ([`super::unit_delegation`]) can: a unit of this user with `Delegate=yes`.
//!
//! When `mur` sits directly in such a unit — `systemd-run --user --scope -p Delegate=yes mur …` —
//! there is no parent to adopt, but its own cgroup is a delegated scope: [`decide_own_scope`]
//! adopts it with no `mkdir` at all, and the base is found exactly as a joined transient scope is.
//! The same holds for a system unit the systemd system manager confirms has `Delegate=yes`, such
//! as the `mur-<deployment id>.service` `mur deploy run` starts `mur` in as root: there the owner
//! test cannot show a boundary (root owns every cgroup), and the system manager's answer can.
//!
//! A launch never lists the parent on its way in: it creates its own name and never enters it.
//! What launches leave behind is removed four ways:
//!
//! | Remover | Removes |
//! |---|---|
//! | the exit hook [`adopt`] registers | the process's own `murmur-<pid>-p` |
//! | [`sweep_stale`], run by a launch whose own name already exists | every empty `murmur-<pid>-p` of a gone launch, the stale own name among them |
//! | [`sweep_stale`], run by `mur cgroup sweep` | every empty `murmur-<pid>-p` of a gone launch |
//! | the unit's stop | whatever is left when the unit ends |
//!
//! A launch killed with `SIGKILL` runs no exit hook, so its directory stays until one of the last
//! three; `mur doctor` names such directories ([`stale_launch_cgroups`]) on its `stale cgroups:`
//! line. An own name that already exists means a dead launch with the same pid left it behind:
//! pids have wrapped, and the parent is likely to hold more leftovers.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use super::unit_delegation::{self, Manager, Question, UnitAnswer};

/// The controllers the parent must enable for its children and this process's cgroup must list,
/// in the order a decline names the missing ones.
const PARENT_CONTROLLERS: &[&str] = &["memory", "pids", "cpu"];

/// How long the exit hook waits for its killed `murmur-<pid>-p` to report `populated 0`.
const RELEASE_DEADLINE: Duration = Duration::from_secs(2);

/// What [`decide`] reads about this process's cgroup, its parent and its grandparent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParentFacts {
    /// The `0::` line's path in `/proc/self/cgroup`, relative to the visible hierarchy's root
    /// (`/launcher`); `None` without a cgroup v2 unified hierarchy.
    pub unified_path: Option<String>,
    /// Where the cgroup2 hierarchy is mounted.
    pub mount: PathBuf,
    /// This process's effective uid.
    pub euid: u32,
    /// Whether the parent has a `cgroup.type` file, which every cgroup but the hierarchy's true
    /// root has.
    pub parent_has_cgroup_type: bool,
    /// The uid owning the parent directory; `None` when it could not be read.
    pub parent_owner: Option<u32>,
    /// The uid owning the parent's own parent; `None` when it could not be read, or when the
    /// parent is the root of the visible hierarchy and has none.
    pub grandparent_owner: Option<u32>,
    /// The parent's `cgroup.subtree_control`; empty when it could not be read.
    pub parent_subtree_control: String,
    /// This process's own `cgroup.controllers`; empty when it could not be read.
    pub own_controllers: String,
    /// The uid owning this process's own cgroup directory; `None` when it could not be read.
    pub own_owner: Option<u32>,
    /// The pids this process's own `cgroup.procs` lists, read only when [`decide_own_scope`]
    /// reaches S5.
    pub own_procs: OwnProcs,
    /// What the systemd user manager answered about the parent; `None` when it was not asked
    /// ([`parent_to_ask`]).
    pub parent_unit: Option<UnitAnswer>,
    /// What the systemd user manager answered about this process's own cgroup; `None` when it was
    /// not asked ([`own_cgroup_to_ask`]).
    pub own_unit: Option<UnitAnswer>,
    /// What the systemd system manager answered about this process's own cgroup; `None` when it
    /// was not asked ([`own_cgroup_to_ask_system`]).
    pub own_system_unit: Option<UnitAnswer>,
}

/// This process's own `cgroup.procs`: read at most once, and only when the own-scope check
/// reaches S5. `None` inside means the file could not be read.
///
/// Under a delegated parent that cgroup is the launcher's, which lists every launch in flight;
/// reading it walks all of their tasks under the kernel's global `css_set_lock`, so a launch that
/// adopts the parent never reads it. Clones carry what was read; two values compare equal when
/// both are unread or both read the same pids.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct OwnProcs(OnceLock<Option<Vec<u32>>>);

impl OwnProcs {
    /// The pids, read from `path` with `read` on the first call; every later call returns that
    /// first result and calls nothing.
    fn get_or_read(
        &self,
        path: &Path,
        read: impl FnOnce(&Path) -> Option<Vec<u32>>,
    ) -> Option<&[u32]> {
        self.0.get_or_init(|| read(path)).as_deref()
    }

    /// Pids taken as already read: `None` for a `cgroup.procs` that could not be read.
    #[cfg(test)]
    pub(super) fn known(pids: Option<Vec<u32>>) -> Self {
        Self(OnceLock::from(pids))
    }

    /// Whether the pids have been read, or were given as [`Self::known`].
    #[cfg(test)]
    pub(super) fn is_read(&self) -> bool {
        self.0.get().is_some()
    }
}

/// The pids a `cgroup.procs` at `path` lists, skipping any token that is not one; `None` when it
/// could not be read.
fn read_own_procs(path: &Path) -> Option<Vec<u32>> {
    std::fs::read_to_string(path).ok().map(|contents| {
        contents
            .split_whitespace()
            .filter_map(|pid| pid.parse().ok())
            .collect()
    })
}

/// Whether a delegated parent was adopted. Decided at most once per process, by
/// [`super::delegated_base`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ParentAdoption {
    /// This `<parent>/murmur-<pid>-p` was created for the capsule's cgroups and the exit hook is
    /// registered. The process is where it was.
    Adopted(PathBuf),
    /// No parent was adopted, but this process's own cgroup, at this absolute path, is a delegated
    /// scope of this user's systemd user manager, or a delegated unit of the systemd system
    /// manager: the base is that cgroup, found by
    /// [`super::probe_delegation`]. Nothing was created and no exit hook is registered.
    OwnScope(PathBuf),
    /// Nothing was adopted, for this reason; the process is where it was.
    Declined(String),
}

/// The relative path of `unified_path`'s parent, `None` for the visible root itself.
pub(super) fn parent_of(unified_path: &str) -> Option<&str> {
    let trimmed = unified_path.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    Some(match trimmed.rfind('/') {
        Some(0) | None => "/",
        Some(index) => &trimmed[..index],
    })
}

/// `relative` (a path from `/proc/self/cgroup`) under `mount`.
pub(super) fn under_mount(mount: &Path, relative: &str) -> PathBuf {
    mount.join(relative.trim_start_matches('/'))
}

/// Whether `name` is a systemd user manager's own cgroup: `user@<digits>.service`.
pub(super) fn is_user_manager(name: &str) -> bool {
    name.strip_prefix("user@")
        .and_then(|rest| rest.strip_suffix(".service"))
        .is_some_and(|uid| !uid.is_empty() && uid.bytes().all(|byte| byte.is_ascii_digit()))
}

/// The controllers a parent must provide: memory, pids and cpu, plus io when the capsule declares
/// `capabilities.resources.cgroup_io_bytes_per_sec`.
pub(super) fn required_controllers(declares_io_limit: bool) -> Vec<&'static str> {
    let mut wanted = PARENT_CONTROLLERS.to_vec();
    if declares_io_limit {
        wanted.push("io");
    }
    wanted
}

/// The parent directory to adopt, or the reason it is declined: the first of the eight checks
/// that fails, in order.
///
/// | # | Check | Decline reason |
/// |---|---|---|
/// | 1 | a `0::` line | `no cgroup v2 unified hierarchy` |
/// | 2 | this process's cgroup is not the visible root | `this process's cgroup has no parent` |
/// | 3 | the parent has a `cgroup.type` file | `parent is the root cgroup` |
/// | 4 | the parent is owned by the euid | `parent not owned by this uid` |
/// | 5 | the parent is not `user@<n>.service` | `parent is a systemd user manager's own cgroup` |
/// | 6 | the parent is the visible root, or its parent is not owned by the euid, or the systemd user manager confirms it | `parent is not a delegation boundary: its parent is also owned by this uid` |
/// | 7 | the parent's `cgroup.subtree_control` lists the controllers | `parent does not enable <missing>` |
/// | 8 | this process's `cgroup.controllers` lists them | `this process's cgroup does not list <missing>` |
///
/// The controllers are memory, pids and cpu, and io when `declares_io_limit`; the missing ones are
/// comma-joined in that order. An owner that could not be read fails its check.
///
/// Check 6's last way through applies only to a parent strictly below `user@<euid>.service` whose
/// name does not start with `murmur-` ([`parent_to_ask`]), and only with an answer in
/// [`ParentFacts::parent_unit`] that [`unit_delegation::confirms`]; when that answer does not
/// confirm, the reason gains `, and the systemd user manager does not confirm it: <question>`.
/// With no answer the reason is check 6's own.
pub(super) fn decide(facts: &ParentFacts, declares_io_limit: bool) -> Result<PathBuf, String> {
    decide_with_check(facts, declares_io_limit).map_err(|(_, reason)| reason)
}

/// Which of [`decide`]'s checks declined the parent, where a caller words the decline itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DeclineCheck {
    /// Checks 1 to 6: there is no parent, or it is not a delegation boundary this uid owns.
    NotDelegated,
    /// Check 7: the parent does not enable every controller for its children.
    ParentDoesNotEnable,
    /// Check 8: this process's own cgroup does not list every controller.
    OwnDoesNotList,
}

/// [`decide`], with the check that declined beside the reason.
pub(super) fn decide_with_check(
    facts: &ParentFacts,
    declares_io_limit: bool,
) -> Result<PathBuf, (DeclineCheck, String)> {
    let not_delegated = |reason: &str| Err((DeclineCheck::NotDelegated, reason.to_string()));
    let (parent_relative, parent) =
        first_five_checks(facts).map_err(|reason| (DeclineCheck::NotDelegated, reason))?;
    let wanted = required_controllers(declares_io_limit);
    if !owner_shows_boundary(facts, parent_relative) {
        if !asks_about_parent(parent_relative, facts.euid) {
            return not_delegated(NOT_A_BOUNDARY);
        }
        let Some(answer) = facts.parent_unit.as_ref() else {
            return not_delegated(NOT_A_BOUNDARY);
        };
        if let Err(question) =
            unit_delegation::confirms(answer, parent_relative, facts.euid, &wanted)
        {
            return Err((
                DeclineCheck::NotDelegated,
                format!(
                    "{NOT_A_BOUNDARY}, and the systemd user manager does not confirm it: {question}"
                ),
            ));
        }
    }
    let not_enabled = super::missing_controllers(&facts.parent_subtree_control, &wanted);
    if !not_enabled.is_empty() {
        return Err((
            DeclineCheck::ParentDoesNotEnable,
            format!("parent does not enable {}", not_enabled.join(",")),
        ));
    }
    let not_listed = super::missing_controllers(&facts.own_controllers, &wanted);
    if !not_listed.is_empty() {
        return Err((
            DeclineCheck::OwnDoesNotList,
            format!(
                "this process's cgroup does not list {}",
                not_listed.join(",")
            ),
        ));
    }
    Ok(parent)
}

/// Check 6's reason when the owner shows no delegation boundary.
pub(super) const NOT_A_BOUNDARY: &str =
    "parent is not a delegation boundary: its parent is also owned by this uid";

/// Checks 1 to 5: the parent's relative path and absolute directory, or the first reason.
fn first_five_checks(facts: &ParentFacts) -> Result<(&str, PathBuf), String> {
    let Some(unified_path) = facts.unified_path.as_deref() else {
        return Err("no cgroup v2 unified hierarchy".to_string());
    };
    let Some(parent_relative) = parent_of(unified_path) else {
        return Err("this process's cgroup has no parent".to_string());
    };
    if !facts.parent_has_cgroup_type {
        return Err("parent is the root cgroup".to_string());
    }
    if facts.parent_owner != Some(facts.euid) {
        return Err("parent not owned by this uid".to_string());
    }
    let parent = under_mount(&facts.mount, parent_relative);
    if parent
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(is_user_manager)
    {
        return Err("parent is a systemd user manager's own cgroup".to_string());
    }
    Ok((parent_relative, parent))
}

/// Whether checks 1 to 6 pass on the filesystem facts alone, check 6 by its owner test: no answer
/// of the systemd user manager can change whether this parent is a delegation boundary. Says
/// nothing of checks 7 and 8.
pub(super) fn boundary_by_owner(facts: &ParentFacts) -> bool {
    first_five_checks(facts).is_ok_and(|(relative, _)| owner_shows_boundary(facts, relative))
}

/// Check 6's owner test: the parent is the visible root, or its own parent is readable and owned
/// by another uid.
fn owner_shows_boundary(facts: &ParentFacts, parent_relative: &str) -> bool {
    parent_relative == "/" || facts.grandparent_owner.is_some_and(|uid| uid != facts.euid)
}

/// Whether the systemd user manager may be asked about the parent at `parent_relative`: it lies
/// strictly below `user@<euid>.service`, and its name does not start with `murmur-`, so a launch
/// nested in another launch's cgroups is never asked about.
fn asks_about_parent(parent_relative: &str, euid: u32) -> bool {
    unit_delegation::below_user_manager(parent_relative, euid)
        && !unit_delegation::last_component(parent_relative).starts_with("murmur-")
}

/// The parent's relative path when check 6 needs the systemd user manager's answer: checks 1 to 5
/// pass, the owner test fails, and the parent may be asked about. `None` otherwise, which is
/// every system unit, cgroup namespace and nested launch.
pub(super) fn parent_to_ask(facts: &ParentFacts) -> Option<String> {
    let (parent_relative, _) = first_five_checks(facts).ok()?;
    (!owner_shows_boundary(facts, parent_relative)
        && asks_about_parent(parent_relative, facts.euid))
    .then(|| parent_relative.to_string())
}

/// The unit the systemd user manager confirms as the parent, when check 6 passed through that
/// answer rather than the owner test: checks 1 to 5 pass, the owner test fails and the answer
/// confirms. Says nothing of checks 7 and 8.
pub(super) fn parent_confirmed_unit(
    facts: &ParentFacts,
    declares_io_limit: bool,
) -> Option<String> {
    let relative = parent_to_ask(facts)?;
    let answer = facts.parent_unit.as_ref()?;
    unit_delegation::confirms(
        answer,
        &relative,
        facts.euid,
        &required_controllers(declares_io_limit),
    )
    .ok()
}

/// Which check of [`decide_own_scope`] declined this process's own cgroup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OwnScopeCheck {
    /// S1: not strictly below `user@<euid>.service`, and not a system unit
    /// ([`unit_delegation::system_unit_candidate`]).
    NotInUserManager,
    /// S2: a `murmur-*` cgroup another launch created.
    MurmurName,
    /// S3: not owned by the euid, or unreadable.
    NotOwned,
    /// S4: does not list every needed controller.
    Controllers,
    /// S6: the systemd manager asked (the user manager, or the system manager for a system unit)
    /// does not confirm it, at this question.
    NotConfirmed(Question),
    /// S5: holds processes other than this launch, or its `cgroup.procs` could not be read.
    Shared,
}

impl OwnScopeCheck {
    /// Whether the decline came past S1 and S2: the own cgroup is a candidate worth naming in a
    /// combined decline.
    pub(super) fn past_candidate_checks(self) -> bool {
        !matches!(self, Self::NotInUserManager | Self::MurmurName)
    }
}

/// This process's own cgroup's relative path when the systemd user manager is asked about it:
/// checks S1 to S3 pass. `None` otherwise.
pub(super) fn own_cgroup_to_ask(facts: &ParentFacts) -> Option<String> {
    let unified_path = facts.unified_path.as_deref()?;
    (unit_delegation::below_user_manager(unified_path, facts.euid)
        && !unit_delegation::last_component(unified_path).starts_with("murmur-")
        && facts.own_owner == Some(facts.euid))
    .then(|| unified_path.to_string())
}

/// This process's own cgroup's relative path when the systemd system manager is asked about it:
/// it is a system unit ([`unit_delegation::system_unit_candidate`], which holds S2) and S3 passes.
/// `None` otherwise, which is every login session, user manager and nested launch: a launch there
/// asks the system manager nothing.
pub(super) fn own_cgroup_to_ask_system(facts: &ParentFacts) -> Option<String> {
    let unified_path = facts.unified_path.as_deref()?;
    (unit_delegation::system_unit_candidate(unified_path) && facts.own_owner == Some(facts.euid))
        .then(|| unified_path.to_string())
}

/// Whether this process's own cgroup is a system unit
/// ([`unit_delegation::system_unit_candidate`]), whatever else is true of it: a launch there
/// stays in the unit and never asks a systemd user manager for a scope.
pub(super) fn in_system_unit(facts: &ParentFacts) -> bool {
    facts
        .unified_path
        .as_deref()
        .is_some_and(unit_delegation::system_unit_candidate)
}

/// This process's own cgroup as its delegated scope, or the reason it is not: the first of these
/// checks that fails, in the order listed.
///
/// | # | Check | Decline reason |
/// |---|---|---|
/// | S1 | the cgroup lies strictly below `user@<euid>.service`, or is shaped as a system unit ([`unit_delegation::system_unit_shaped`]) | `mur's cgroup is not in this user's systemd user manager` |
/// | S2 | its name does not start with `murmur-` | `mur's cgroup is one mur created for another launch` |
/// | S3 | its directory is owned by the euid | `mur's cgroup is not owned by this uid` |
/// | S4 | its `cgroup.controllers` lists the controllers | `mur's cgroup does not list <missing>` |
/// | S6 | the systemd user manager confirms it ([`ParentFacts::own_unit`]); for a system unit, the systemd system manager ([`ParentFacts::own_system_unit`]) | `the systemd <user\|system> manager does not confirm mur's cgroup: <question>` |
/// | S5 | its `cgroup.procs` lists no pid but `own_pid` and `companions` | `mur's cgroup holds processes other than this launch, so it cannot hand controllers to cgroups below it` |
///
/// S6 is asked before S5, so a shared cgroup the user manager never delegated (a terminal's or
/// login's scope) is named for what `systemd-run --user --scope -p Delegate=yes` fixes, and a
/// delegated one that is shared for what that command cannot. An unreadable `cgroup.procs` fails S5
/// with `could not read mur's cgroup.procs`; no answer in `own_unit` fails S6 as Q1 does. The
/// controllers are [`required_controllers`]. The reason names no count of the other processes:
/// it is printed on every launch, and a count of whatever else shares the cgroup would make a
/// launch's output differ from one run to the next.
///
/// Only S5 reads `cgroup.procs`, through [`ParentFacts::own_procs`]: once per facts value, from the
/// cgroup `facts.unified_path` names, however often the decision is asked.
pub(super) fn decide_own_scope(
    facts: &ParentFacts,
    declares_io_limit: bool,
    own_pid: u32,
    companions: &[u32],
) -> Result<PathBuf, (OwnScopeCheck, String)> {
    decide_own_scope_reading(
        facts,
        declares_io_limit,
        own_pid,
        companions,
        read_own_procs,
    )
}

/// [`decide_own_scope`], with S5's pids read by `read` when they have not been read yet.
fn decide_own_scope_reading(
    facts: &ParentFacts,
    declares_io_limit: bool,
    own_pid: u32,
    companions: &[u32],
    read: impl FnOnce(&Path) -> Option<Vec<u32>>,
) -> Result<PathBuf, (OwnScopeCheck, String)> {
    let decline = |check: OwnScopeCheck, reason: String| Err((check, reason));
    let (unified_path, manager) = match facts.unified_path.as_deref() {
        Some(path) if unit_delegation::below_user_manager(path, facts.euid) => {
            (path, Manager::User)
        }
        Some(path) if unit_delegation::system_unit_shaped(path) => (path, Manager::System),
        _ => {
            return decline(
                OwnScopeCheck::NotInUserManager,
                "mur's cgroup is not in this user's systemd user manager".to_string(),
            )
        }
    };
    if unit_delegation::last_component(unified_path).starts_with("murmur-") {
        return decline(
            OwnScopeCheck::MurmurName,
            "mur's cgroup is one mur created for another launch".to_string(),
        );
    }
    if facts.own_owner != Some(facts.euid) {
        return decline(
            OwnScopeCheck::NotOwned,
            "mur's cgroup is not owned by this uid".to_string(),
        );
    }
    let wanted = required_controllers(declares_io_limit);
    let not_listed = super::missing_controllers(&facts.own_controllers, &wanted);
    if !not_listed.is_empty() {
        return decline(
            OwnScopeCheck::Controllers,
            format!("mur's cgroup does not list {}", not_listed.join(",")),
        );
    }
    let answer = match manager {
        Manager::User => facts.own_unit.clone(),
        Manager::System => facts.own_system_unit.clone(),
    }
    .unwrap_or(UnitAnswer::NoBus);
    if let Err((question, text)) =
        unit_delegation::confirms_by(manager, &answer, unified_path, facts.euid, &wanted)
    {
        return decline(
            OwnScopeCheck::NotConfirmed(question),
            format!(
                "the systemd {} does not confirm mur's cgroup: {text}",
                manager.name()
            ),
        );
    }
    let procs_file = under_mount(&facts.mount, unified_path).join("cgroup.procs");
    let Some(procs) = facts.own_procs.get_or_read(&procs_file, read) else {
        return decline(
            OwnScopeCheck::Shared,
            "could not read mur's cgroup.procs".to_string(),
        );
    };
    if procs
        .iter()
        .any(|pid| *pid != own_pid && !companions.contains(pid))
    {
        return decline(
            OwnScopeCheck::Shared,
            "mur's cgroup holds processes other than this launch, so it cannot hand controllers \
             to cgroups below it"
                .to_string(),
        );
    }
    Ok(under_mount(&facts.mount, unified_path))
}

/// The unit the systemd user manager confirms as this process's own cgroup, whatever the other
/// own-scope checks say.
pub(super) fn own_confirmed_unit(facts: &ParentFacts, declares_io_limit: bool) -> Option<String> {
    let relative = own_cgroup_to_ask(facts)?;
    let answer = facts.own_unit.as_ref()?;
    unit_delegation::confirms(
        answer,
        &relative,
        facts.euid,
        &required_controllers(declares_io_limit),
    )
    .ok()
}

/// The reason nothing was adopted: the parent's, then the own cgroup's when it got past S1 and S2.
pub(super) fn combined_decline(parent_reason: &str, own: &(OwnScopeCheck, String)) -> String {
    if own.0.past_candidate_checks() {
        format!(
            "{parent_reason}; mur's own cgroup was not adopted either: {}",
            own.1
        )
    } else {
        parent_reason.to_string()
    }
}

/// The uid owning `path`, when it is a directory whose metadata can be read.
pub(super) fn directory_owner(path: &Path) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;

    std::fs::symlink_metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_dir)
        .map(|metadata| metadata.uid())
}

/// The facts [`decide`] and [`decide_own_scope`] read from the filesystem: `proc_self_cgroup`
/// (the contents of `/proc/self/cgroup`, `None` when unreadable) parsed, and the cgroup
/// directories of the cgroup2 hierarchy at `mount` read. The systemd user manager's answers are
/// left unasked (`None`); [`super::host_setup::read_host_facts`] fills them. Needs no privilege;
/// whatever cannot be read is recorded as absent, which fails the check that needs it. The two
/// `/proc` reads are [`super::host_setup::read_host_facts`]'s, which every caller in a process
/// shares. The own `cgroup.procs` is not read: [`ParentFacts::own_procs`] reads it when
/// [`decide_own_scope`] reaches S5.
pub(super) fn read_parent_facts_from(
    proc_self_cgroup: Option<&str>,
    mount: PathBuf,
    euid: u32,
) -> ParentFacts {
    let unified_path = proc_self_cgroup.and_then(super::parse_unified_cgroup_path);
    let mut facts = ParentFacts {
        unified_path: unified_path.clone(),
        mount,
        euid,
        parent_has_cgroup_type: false,
        parent_owner: None,
        grandparent_owner: None,
        parent_subtree_control: String::new(),
        own_controllers: String::new(),
        own_owner: None,
        own_procs: OwnProcs::default(),
        parent_unit: None,
        own_unit: None,
        own_system_unit: None,
    };
    let Some(unified_path) = unified_path else {
        return facts;
    };
    let own = under_mount(&facts.mount, &unified_path);
    facts.own_owner = directory_owner(&own);
    let Some(parent_relative) = parent_of(&unified_path) else {
        return facts;
    };
    let parent = under_mount(&facts.mount, parent_relative);
    facts.parent_has_cgroup_type = std::fs::symlink_metadata(parent.join("cgroup.type")).is_ok();
    facts.parent_owner = directory_owner(&parent);
    facts.grandparent_owner =
        parent_of(parent_relative).and_then(|up| directory_owner(&under_mount(&facts.mount, up)));
    facts.parent_subtree_control =
        std::fs::read_to_string(parent.join("cgroup.subtree_control")).unwrap_or_default();
    facts.own_controllers = std::fs::read_to_string(
        under_mount(&facts.mount, &unified_path).join("cgroup.controllers"),
    )
    .unwrap_or_default();
    facts
}

/// The name of the cgroup a launch with `pid` creates under its parent.
fn own_cgroup_name(pid: u32) -> String {
    format!("murmur-{pid}-p")
}

/// The pid in a `murmur-<digits>-p` name, `None` for any other name.
fn launch_pid(name: &str) -> Option<u32> {
    let digits = name.strip_prefix("murmur-")?.strip_suffix("-p")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// `rmdir` of `path`'s subdirectories, depth first, then of `path` itself. Returns the error of
/// the last `rmdir`, `Ok` when `path` is gone. Never follows a symlink and never removes a file:
/// on cgroupfs the control files go with their directory, and anywhere else a file keeps the
/// directory it is in.
fn remove_tree(path: &Path) -> std::io::Result<()> {
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                let _ = remove_tree(&entry.path());
            }
        }
    }
    match std::fs::remove_dir(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// What [`sweep_stale`] found under a parent: absolute paths of `murmur-<digits>-p` directories.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct SweepReport {
    /// Stale directories removed, with every subdirectory.
    pub removed: Vec<PathBuf>,
    /// Directories named for a live pid, skipped.
    pub running: Vec<PathBuf>,
    /// Stale directories `rmdir` refused, with its error: a populated cgroup's `EBUSY`, or a
    /// regular file anywhere else.
    pub left: Vec<(PathBuf, String)>,
}

/// The `murmur-<digits>-p` directories directly under `parent`, with their pids; empty when
/// `parent` cannot be read. Symlinks, files and every other name are not listed.
fn launch_cgroups(parent: &Path) -> Vec<(PathBuf, u32)> {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str().and_then(launch_pid)?;
            entry
                .file_type()
                .is_ok_and(|kind| kind.is_dir())
                .then(|| (entry.path(), pid))
        })
        .collect()
}

/// Whether `pid` has a `/proc/<pid>` entry.
fn pid_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// Removes, with `rmdir` only, every `murmur-<digits>-p` directly under `parent` whose pid has no
/// `/proc/<pid>` entry, and the one named for `stale_own`, which the adoption that passes it knows
/// is stale though its own process is alive.
///
/// A directory named for a live pid is skipped, so a running launch's directory is never touched,
/// and no other name is ever matched: the launcher's cgroup and a `murmur-supervisor` leaf are left
/// alone. A populated cgroup refuses `rmdir` with `EBUSY` and is left: the sweep writes no control
/// file, so it neither kills nor moves another launch's processes. A missing or unreadable parent
/// gives an empty report; the `ENOENT` of two sweeps removing the same directory counts as removed.
pub(super) fn sweep_stale(parent: &Path, stale_own: Option<u32>) -> SweepReport {
    let mut report = SweepReport::default();
    for (path, pid) in launch_cgroups(parent) {
        if Some(pid) != stale_own && pid_alive(pid) {
            report.running.push(path);
            continue;
        }
        match remove_tree(&path) {
            Ok(()) => report.removed.push(path),
            Err(error) => report.left.push((path, error.to_string())),
        }
    }
    report.removed.sort();
    report.running.sort();
    report.left.sort();
    report
}

/// The `murmur-<digits>-p` directories directly under `parent` whose pid has no `/proc/<pid>`
/// entry, absolute and sorted: what [`sweep_stale`] would try to remove. Reads only; empty when
/// `parent` cannot be read.
pub(super) fn stale_launch_cgroups(parent: &Path) -> Vec<PathBuf> {
    let mut stale: Vec<PathBuf> = launch_cgroups(parent)
        .into_iter()
        .filter(|(_, pid)| !pid_alive(*pid))
        .map(|(path, _)| path)
        .collect();
    stale.sort();
    stale
}

/// What the exit hook needs: which process created the launch cgroup, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExitRecord {
    /// The process that created `own`; the hook does nothing in any other.
    pid: u32,
    /// `<parent>/murmur-<pid>-p`, which holds only capsule cgroups, never this process.
    own: PathBuf,
}

/// The launch cgroup the exit hook releases. Set once, by [`adopt`].
static EXIT_RECORD: OnceLock<ExitRecord> = OnceLock::new();

/// Creates `<parent>/murmur-<own_pid>-p`, writing no pid into it: the launch stays in the cgroup it
/// started in, and only the capsule cgroups built inside receive processes. Returns the created
/// directory, or the reason it could not be created.
///
/// The parent is listed only when the own name already exists: a dead launch with the same pid
/// left it, so the whole parent is swept ([`sweep_stale`], the own name treated as stale) before
/// the one retry of the `mkdir`.
fn take_parent(parent: &Path, own_pid: u32) -> Result<PathBuf, String> {
    let own = parent.join(own_cgroup_name(own_pid));
    let created = match std::fs::create_dir(&own) {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            sweep_stale(parent, Some(own_pid));
            std::fs::create_dir(&own)
        }
        created => created,
    };
    if let Err(error) = created {
        if error.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(format!("could not create {}: {error}", own.display()));
        }
        // The sweep could not remove it; once more for the reason why.
        if let Err(error) = remove_tree(&own) {
            return Err(format!(
                "{} already exists and could not be removed: {error}",
                own.display()
            ));
        }
        std::fs::create_dir(&own)
            .map_err(|error| format!("could not create {}: {error}", own.display()))?;
    }
    Ok(own)
}

/// Adopts the delegated parent `facts` describe, else this process's own cgroup as its delegated
/// scope, else declines with the reason why.
///
/// The parent: [`decide`], then [`take_parent`]'s `mkdir` of `murmur-<pid>-p`; on adoption the exit
/// hook is registered, and this process is never moved. The own cgroup: [`decide_own_scope`],
/// which creates and moves nothing; `companions` are the guest-worker processes it may hold beside
/// this process. The decline is the parent's reason, joined with the own cgroup's
/// ([`combined_decline`]).
pub(super) fn adopt(
    facts: &ParentFacts,
    declares_io_limit: bool,
    companions: &[u32],
) -> ParentAdoption {
    adopt_with(
        facts,
        declares_io_limit,
        companions,
        read_own_procs,
        |record| {
            if EXIT_RECORD.set(record).is_ok() {
                register_exit_hook();
            }
        },
    )
}

/// [`adopt`], with the own cgroup's pids read by `read` and the adopted parent's [`ExitRecord`]
/// handed to `on_adopted`, which [`adopt`] records for the exit hook.
fn adopt_with(
    facts: &ParentFacts,
    declares_io_limit: bool,
    companions: &[u32],
    read: impl FnOnce(&Path) -> Option<Vec<u32>>,
    on_adopted: impl FnOnce(ExitRecord),
) -> ParentAdoption {
    let parent_reason = match adopt_parent_with(facts, declares_io_limit, on_adopted) {
        ParentAdoption::Declined(reason) => reason,
        adopted => return adopted,
    };
    match decide_own_scope_reading(
        facts,
        declares_io_limit,
        std::process::id(),
        companions,
        read,
    ) {
        Ok(scope) => ParentAdoption::OwnScope(scope),
        Err(own) => ParentAdoption::Declined(combined_decline(&parent_reason, &own)),
    }
}

/// The parent half of [`adopt`] alone: [`decide`], then [`take_parent`], the exit hook registered
/// on adoption; never [`ParentAdoption::OwnScope`], and a decline carries the parent's reason
/// alone. What a launch attached to a persistent user scope's leaf asks of the unit's cgroup:
/// the leaf is never a candidate for its own delegated scope.
pub(super) fn adopt_parent(facts: &ParentFacts, declares_io_limit: bool) -> ParentAdoption {
    adopt_parent_with(facts, declares_io_limit, |record| {
        if EXIT_RECORD.set(record).is_ok() {
            register_exit_hook();
        }
    })
}

/// [`adopt_parent`], with the adopted parent's [`ExitRecord`] handed to `on_adopted`.
fn adopt_parent_with(
    facts: &ParentFacts,
    declares_io_limit: bool,
    on_adopted: impl FnOnce(ExitRecord),
) -> ParentAdoption {
    let pid = std::process::id();
    let reason = match decide(facts, declares_io_limit) {
        Ok(parent) => match take_parent(&parent, pid) {
            Ok(own) => {
                on_adopted(ExitRecord {
                    pid,
                    own: own.clone(),
                });
                return ParentAdoption::Adopted(own);
            }
            Err(reason) => reason,
        },
        Err(reason) => reason,
    };
    ParentAdoption::Declined(reason)
}

/// [`adopt_parent`] with no exit hook registered, for tests of the callers that adopt: an adopted
/// directory under a test's temporary tree is left to the test.
#[cfg(test)]
pub(super) fn adopt_parent_without_exit_hook(
    facts: &ParentFacts,
    declares_io_limit: bool,
) -> ParentAdoption {
    adopt_parent_with(facts, declares_io_limit, |_| {})
}

/// Registers [`release_at_exit`] with `atexit`, so it runs on every `std::process::exit` and on
/// return from `main`. A failed registration leaves the directory to a sweep or the unit's stop.
#[allow(unsafe_code)]
fn register_exit_hook() {
    // SAFETY: `atexit` stores a pointer to a function with the C ABI that takes no arguments and
    // returns nothing, which `release_at_exit` is; it lives for the whole program.
    let _ = unsafe { libc::atexit(release_at_exit) };
}

/// The exit hook: releases the launch cgroup [`EXIT_RECORD`] holds, in the process that created it
/// only.
extern "C" fn release_at_exit() {
    if let Some(record) = EXIT_RECORD.get() {
        release(record, std::process::id());
    }
}

/// Kills what is left in `murmur-<pid>-p`, waits up to [`RELEASE_DEADLINE`] for it to empty and
/// removes it depth first. Writes no `cgroup.procs`: this process was never inside.
///
/// Does nothing unless `current_pid` created the directory, so a forked child that calls `exit`
/// leaves the launch's cgroups alone.
fn release(record: &ExitRecord, current_pid: u32) {
    if current_pid != record.pid {
        return;
    }
    match super::write_existing(&record.own.join("cgroup.kill"), "1") {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            kill_tree_by_freezing(&record.own);
        }
        _ => {}
    }
    let deadline = std::time::Instant::now() + RELEASE_DEADLINE;
    while super::read_event_counter(&record.own.join("cgroup.events"), "populated") != 0
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(super::KILL_POLL_INTERVAL);
    }
    let _ = remove_tree(&record.own);
}

/// `cgroup.kill` for a kernel that has none, over a whole tree: every cgroup in it, depth first,
/// frozen, its processes `SIGKILL`ed and thawed, as [`super::CgroupScope::kill_all`] does for one.
fn kill_tree_by_freezing(path: &Path) {
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                kill_tree_by_freezing(&entry.path());
            }
        }
    }
    let _ = super::kill_cgroup_by_freezing(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    const UID: u32 = 1000;

    /// The system-unit shape: `/system.slice/launch.service/launcher`, the unit owned by the uid,
    /// `system.slice` by root, every controller enabled and listed.
    fn system_unit() -> ParentFacts {
        ParentFacts {
            unified_path: Some("/system.slice/launch.service/launcher".to_string()),
            mount: PathBuf::from("/sys/fs/cgroup"),
            euid: UID,
            parent_has_cgroup_type: true,
            parent_owner: Some(UID),
            grandparent_owner: Some(0),
            parent_subtree_control: "cpu io memory pids".to_string(),
            own_controllers: "cpu io memory pids".to_string(),
            own_owner: Some(UID),
            own_procs: OwnProcs::known(Some(vec![std::process::id()])),
            parent_unit: None,
            own_unit: None,
            own_system_unit: None,
        }
    }

    fn declined(facts: &ParentFacts, declares_io_limit: bool) -> String {
        decide(facts, declares_io_limit).expect_err("declined")
    }

    #[test]
    fn a_system_unit_with_delegate_and_user_is_adopted() {
        assert_eq!(
            decide(&system_unit(), true),
            Ok(PathBuf::from("/sys/fs/cgroup/system.slice/launch.service"))
        );
    }

    #[test]
    fn a_parent_at_the_root_of_the_visible_mount_is_adopted() {
        let facts = ParentFacts {
            unified_path: Some("/launcher".to_string()),
            grandparent_owner: None,
            ..system_unit()
        };
        assert_eq!(decide(&facts, false), Ok(PathBuf::from("/sys/fs/cgroup")));
    }

    #[test]
    fn no_unified_hierarchy_declines_first() {
        let facts = ParentFacts {
            unified_path: None,
            parent_owner: None,
            ..system_unit()
        };
        assert_eq!(declined(&facts, false), "no cgroup v2 unified hierarchy");
    }

    #[test]
    fn a_cgroup_at_the_visible_root_has_no_parent() {
        for path in ["/", ""] {
            let facts = ParentFacts {
                unified_path: Some(path.to_string()),
                ..system_unit()
            };
            assert_eq!(
                declined(&facts, false),
                "this process's cgroup has no parent",
                "{path:?}"
            );
        }
    }

    #[test]
    fn the_true_root_cgroup_is_never_adopted_even_by_root() {
        let facts = ParentFacts {
            unified_path: Some("/launcher".to_string()),
            euid: 0,
            parent_has_cgroup_type: false,
            parent_owner: Some(0),
            grandparent_owner: None,
            ..system_unit()
        };
        assert_eq!(declined(&facts, false), "parent is the root cgroup");
    }

    #[test]
    fn a_parent_of_another_uid_or_unreadable_is_not_owned() {
        for owner in [Some(0), Some(UID + 1), None] {
            let facts = ParentFacts {
                parent_owner: owner,
                ..system_unit()
            };
            assert_eq!(
                declined(&facts, false),
                "parent not owned by this uid",
                "{owner:?}"
            );
        }
    }

    #[test]
    fn a_user_managers_own_cgroup_is_declined() {
        let facts = ParentFacts {
            unified_path: Some("/user.slice/user-1000.slice/user@1000.service/init.scope".into()),
            grandparent_owner: Some(0),
            ..system_unit()
        };
        assert_eq!(
            declined(&facts, false),
            "parent is a systemd user manager's own cgroup"
        );
        assert!(!is_user_manager("user@.service"));
        assert!(!is_user_manager("user@10x.service"));
        assert!(is_user_manager("user@0.service"));
    }

    /// A desktop shape: a terminal's scope in `app.slice`, which the user owns as it owns
    /// `user@1000.service` above it, every controller enabled.
    #[test]
    fn a_desktop_scope_under_a_user_manager_is_not_a_delegation_boundary() {
        let facts = ParentFacts {
            unified_path: Some(
                "/user.slice/user-1000.slice/user@1000.service/app.slice/tmux-spawn-1.scope"
                    .to_string(),
            ),
            grandparent_owner: Some(UID),
            ..system_unit()
        };
        assert_eq!(declined(&facts, true), NOT_A_BOUNDARY);
    }

    #[test]
    fn a_launch_nested_in_an_adopted_launch_is_not_a_delegation_boundary() {
        for leaf in ["murmur-ses_abc-0", "murmur-ses_abc-workers-0"] {
            let facts = ParentFacts {
                unified_path: Some(format!("/system.slice/launch.service/murmur-4242-p/{leaf}")),
                grandparent_owner: Some(UID),
                ..system_unit()
            };
            assert_eq!(declined(&facts, false), NOT_A_BOUNDARY, "{leaf}");
        }
    }

    #[test]
    fn an_unreadable_grandparent_is_not_a_delegation_boundary() {
        let facts = ParentFacts {
            grandparent_owner: None,
            ..system_unit()
        };
        assert_eq!(declined(&facts, false), NOT_A_BOUNDARY);
    }

    #[test]
    fn missing_parent_controllers_are_named_in_order() {
        for (enabled, io, reason) in [
            ("", false, "parent does not enable memory,pids,cpu"),
            ("", true, "parent does not enable memory,pids,cpu,io"),
            ("cpu io", false, "parent does not enable memory,pids"),
            ("memory pids cpu", true, "parent does not enable io"),
            ("pids", true, "parent does not enable memory,cpu,io"),
        ] {
            let facts = ParentFacts {
                parent_subtree_control: enabled.to_string(),
                ..system_unit()
            };
            assert_eq!(declined(&facts, io), reason, "{enabled:?} io={io}");
        }
    }

    #[test]
    fn io_is_required_only_when_declared() {
        let facts = ParentFacts {
            parent_subtree_control: "cpu memory pids".to_string(),
            own_controllers: "cpu memory pids".to_string(),
            ..system_unit()
        };
        assert!(decide(&facts, false).is_ok());
        assert_eq!(declined(&facts, true), "parent does not enable io");
    }

    #[test]
    fn missing_own_controllers_are_named_in_order() {
        for (listed, io, reason) in [
            (
                "",
                false,
                "this process's cgroup does not list memory,pids,cpu",
            ),
            (
                "memory cpu",
                true,
                "this process's cgroup does not list pids,io",
            ),
        ] {
            let facts = ParentFacts {
                own_controllers: listed.to_string(),
                ..system_unit()
            };
            assert_eq!(declined(&facts, io), reason, "{listed:?} io={io}");
        }
    }

    const MANAGER: &str = "/user.slice/user-1000.slice/user@1000.service";

    fn scope_path() -> String {
        format!("{MANAGER}/app.slice/run-u42.scope")
    }

    /// The answer of a `systemd-run --user --scope -p Delegate=yes` scope at `relative`.
    fn delegated_unit(relative: &str) -> UnitAnswer {
        UnitAnswer::Unit(unit_delegation::UnitFacts {
            name: relative.rsplit('/').next().unwrap().to_string(),
            control_group: Some(relative.to_string()),
            delegate: Some(true),
            delegate_controllers: Some(
                ["cpu", "cpuset", "io", "memory", "pids"]
                    .iter()
                    .map(|controller| (*controller).to_string())
                    .collect(),
            ),
        })
    }

    /// The same unit answering `Delegate=no`, as `app.slice` and terminal scopes do.
    fn undelegated_unit(relative: &str) -> UnitAnswer {
        let UnitAnswer::Unit(unit) = delegated_unit(relative) else {
            unreachable!()
        };
        UnitAnswer::Unit(unit_delegation::UnitFacts {
            delegate: Some(false),
            ..unit
        })
    }

    /// The launcher shape: a wrapper in a delegated user scope moved itself into `launcher`, the
    /// user manager confirms the scope.
    fn launcher_in_user_scope() -> ParentFacts {
        ParentFacts {
            unified_path: Some(format!("{}/launcher", scope_path())),
            grandparent_owner: Some(UID),
            parent_unit: Some(delegated_unit(&scope_path())),
            ..system_unit()
        }
    }

    /// The own-scope shape: `mur` directly in a delegated user scope, alone; `app.slice` above it
    /// answers `Delegate=no`.
    fn mur_in_user_scope() -> ParentFacts {
        ParentFacts {
            unified_path: Some(scope_path()),
            grandparent_owner: Some(UID),
            parent_unit: Some(undelegated_unit(&format!("{MANAGER}/app.slice"))),
            own_unit: Some(delegated_unit(&scope_path())),
            ..system_unit()
        }
    }

    const NOT_CONFIRMED: &str = "parent is not a delegation boundary: its parent is also owned \
                                 by this uid, and the systemd user manager does not confirm it: ";

    #[test]
    fn a_parent_the_user_manager_confirms_is_adopted() {
        let facts = launcher_in_user_scope();
        assert_eq!(parent_to_ask(&facts), Some(scope_path()));
        assert_eq!(
            decide(&facts, true),
            Ok(PathBuf::from(format!("/sys/fs/cgroup{}", scope_path())))
        );
        assert_eq!(
            parent_confirmed_unit(&facts, true).as_deref(),
            Some("run-u42.scope")
        );
    }

    #[test]
    fn the_owner_test_adopts_a_system_unit_without_asking() {
        let facts = system_unit();
        assert_eq!(parent_to_ask(&facts), None);
        assert!(decide(&facts, true).is_ok());
        assert_eq!(parent_confirmed_unit(&facts, true), None);
        // A cgroup namespace's visible root is not asked about either.
        let namespaced = ParentFacts {
            unified_path: Some("/launcher".to_string()),
            grandparent_owner: None,
            ..system_unit()
        };
        assert_eq!(parent_to_ask(&namespaced), None);
        assert_eq!(own_cgroup_to_ask(&namespaced), None);
        assert!(boundary_by_owner(&facts));
        assert!(boundary_by_owner(&namespaced));
        // Checks 7 and 8 do not take part.
        let enables_nothing = ParentFacts {
            parent_subtree_control: String::new(),
            ..system_unit()
        };
        assert!(decide(&enables_nothing, false).is_err());
        assert!(boundary_by_owner(&enables_nothing));
        // A parent below the user manager needs its answer, and a missing parent fails.
        assert!(!boundary_by_owner(&launcher_in_user_scope()));
        assert!(!boundary_by_owner(&ParentFacts {
            unified_path: None,
            ..system_unit()
        }));
    }

    #[test]
    fn each_failed_question_ends_the_check_six_reason() {
        let scope = scope_path();
        let unit = |change: fn(&mut unit_delegation::UnitFacts)| {
            let UnitAnswer::Unit(mut unit) = delegated_unit(&scope_path()) else {
                unreachable!()
            };
            change(&mut unit);
            UnitAnswer::Unit(unit)
        };
        let cases = [
            (
                UnitAnswer::NoBus,
                "no session bus to ask the systemd user manager".to_string(),
            ),
            (
                UnitAnswer::NoAnswer(
                    "the systemd user manager did not answer within 2 s".to_string(),
                ),
                "the systemd user manager did not answer within 2 s".to_string(),
            ),
            (
                UnitAnswer::NoAnswer(
                    "could not ask the systemd user manager: Connection refused".to_string(),
                ),
                "could not ask the systemd user manager: Connection refused".to_string(),
            ),
            (
                UnitAnswer::NotThisUsersManager(Some(0)),
                "org.freedesktop.systemd1 on the session bus is not owned by uid 1000".to_string(),
            ),
            (
                UnitAnswer::NoUnit,
                format!("no unit of the systemd user manager owns {scope}"),
            ),
            (
                unit(|unit| unit.control_group = Some("/elsewhere/run-u42.scope".to_string())),
                format!("no unit of the systemd user manager owns {scope}"),
            ),
            (
                unit(|unit| unit.delegate = Some(false)),
                "unit run-u42.scope does not have Delegate=yes".to_string(),
            ),
            (
                unit(|unit| unit.delegate_controllers = Some(vec!["memory".to_string()])),
                "unit run-u42.scope does not delegate pids,cpu,io".to_string(),
            ),
        ];
        for (answer, question) in cases {
            let facts = ParentFacts {
                parent_unit: Some(answer.clone()),
                ..launcher_in_user_scope()
            };
            assert_eq!(
                declined(&facts, true),
                format!("{NOT_CONFIRMED}{question}"),
                "{answer:?}"
            );
            assert_eq!(parent_confirmed_unit(&facts, true), None);
        }
    }

    #[test]
    fn a_parent_below_the_user_manager_with_no_answer_keeps_todays_reason() {
        let facts = ParentFacts {
            parent_unit: None,
            ..launcher_in_user_scope()
        };
        assert_eq!(declined(&facts, false), NOT_A_BOUNDARY);
    }

    #[test]
    fn a_nested_launch_is_never_asked_about_and_keeps_todays_reason() {
        for parent in ["murmur-1-0.scope", "murmur-1-p"] {
            let relative = format!("{MANAGER}/app.slice/{parent}");
            let facts = ParentFacts {
                unified_path: Some(format!("{relative}/murmur-supervisor")),
                grandparent_owner: Some(UID),
                parent_unit: Some(delegated_unit(&relative)),
                ..system_unit()
            };
            assert_eq!(parent_to_ask(&facts), None, "{parent}");
            assert_eq!(declined(&facts, false), NOT_A_BOUNDARY, "{parent}");
            // The own cgroup is a supervisor leaf, also mur's: not asked about either.
            assert_eq!(own_cgroup_to_ask(&facts), None, "{parent}");
        }
    }

    #[test]
    fn a_parent_outside_this_users_manager_is_never_asked_about() {
        for unified_path in [
            "/user.slice/user-1001.slice/user@1001.service/app.slice/run-u1.scope/launcher",
            "/user.slice/user-1000.slice/session-3.scope/launcher",
            "/system.slice/launch.service/launcher",
            // The user manager's own cgroup is check 5's.
            "/user.slice/user-1000.slice/user@1000.service/init.scope",
        ] {
            let parent = parent_of(unified_path).unwrap();
            let facts = ParentFacts {
                unified_path: Some(unified_path.to_string()),
                grandparent_owner: Some(UID),
                parent_unit: Some(delegated_unit(parent)),
                ..system_unit()
            };
            assert_eq!(parent_to_ask(&facts), None, "{unified_path}");
            assert!(decide(&facts, false).is_err(), "{unified_path}");
            assert!(
                !declined(&facts, false).contains("systemd user manager does not confirm"),
                "{unified_path}"
            );
        }
    }

    #[test]
    fn a_confirmed_parent_still_needs_checks_seven_and_eight() {
        let facts = ParentFacts {
            parent_subtree_control: "memory pids".to_string(),
            ..launcher_in_user_scope()
        };
        assert_eq!(declined(&facts, false), "parent does not enable cpu");
        let facts = ParentFacts {
            own_controllers: "memory".to_string(),
            ..launcher_in_user_scope()
        };
        assert_eq!(
            declined(&facts, false),
            "this process's cgroup does not list pids,cpu"
        );
    }

    #[test]
    fn a_confirmed_parent_of_another_uid_declines_at_check_four() {
        for owner in [Some(0), Some(UID + 1), None] {
            let facts = ParentFacts {
                parent_owner: owner,
                ..launcher_in_user_scope()
            };
            assert_eq!(
                declined(&facts, false),
                "parent not owned by this uid",
                "{owner:?}"
            );
            assert_eq!(parent_to_ask(&facts), None);
        }
    }

    fn own_declined(facts: &ParentFacts, io: bool, companions: &[u32]) -> (OwnScopeCheck, String) {
        decide_own_scope(facts, io, std::process::id(), companions).expect_err("declined")
    }

    #[test]
    fn mur_alone_in_a_confirmed_user_scope_is_adopted() {
        let facts = mur_in_user_scope();
        assert_eq!(own_cgroup_to_ask(&facts), Some(scope_path()));
        assert_eq!(
            decide_own_scope(&facts, true, std::process::id(), &[]),
            Ok(PathBuf::from(format!("/sys/fs/cgroup{}", scope_path())))
        );
        assert_eq!(
            own_confirmed_unit(&facts, true).as_deref(),
            Some("run-u42.scope")
        );
        // The guest workers are part of the launch.
        let with_workers = ParentFacts {
            own_procs: OwnProcs::known(Some(vec![std::process::id(), 7, 8])),
            ..mur_in_user_scope()
        };
        assert!(decide_own_scope(&with_workers, false, std::process::id(), &[7, 8]).is_ok());
        assert!(matches!(
            adopt(&facts, true, &[]),
            ParentAdoption::OwnScope(path) if path == Path::new(&format!("/sys/fs/cgroup{}", scope_path()))
        ));
    }

    #[test]
    fn each_own_scope_check_declines_with_its_text() {
        let base = mur_in_user_scope();
        let pid = std::process::id();
        let cases: Vec<(ParentFacts, OwnScopeCheck, String)> = vec![
            (
                ParentFacts {
                    unified_path: Some("/user.slice/user-1000.slice/session-3.scope".into()),
                    ..base.clone()
                },
                OwnScopeCheck::NotInUserManager,
                "mur's cgroup is not in this user's systemd user manager".into(),
            ),
            (
                ParentFacts {
                    unified_path: Some(MANAGER.to_string()),
                    ..base.clone()
                },
                OwnScopeCheck::NotInUserManager,
                "mur's cgroup is not in this user's systemd user manager".into(),
            ),
            (
                ParentFacts {
                    unified_path: None,
                    ..base.clone()
                },
                OwnScopeCheck::NotInUserManager,
                "mur's cgroup is not in this user's systemd user manager".into(),
            ),
            (
                ParentFacts {
                    unified_path: Some(format!("{MANAGER}/app.slice/murmur-1-0.scope")),
                    ..base.clone()
                },
                OwnScopeCheck::MurmurName,
                "mur's cgroup is one mur created for another launch".into(),
            ),
            (
                ParentFacts {
                    own_owner: Some(UID + 1),
                    ..base.clone()
                },
                OwnScopeCheck::NotOwned,
                "mur's cgroup is not owned by this uid".into(),
            ),
            (
                ParentFacts {
                    own_owner: None,
                    ..base.clone()
                },
                OwnScopeCheck::NotOwned,
                "mur's cgroup is not owned by this uid".into(),
            ),
            (
                ParentFacts {
                    own_controllers: "cpu".into(),
                    ..base.clone()
                },
                OwnScopeCheck::Controllers,
                "mur's cgroup does not list memory,pids,io".into(),
            ),
            (
                ParentFacts {
                    own_procs: OwnProcs::known(Some(vec![pid, 1, 2])),
                    ..base.clone()
                },
                OwnScopeCheck::Shared,
                "mur's cgroup holds processes other than this launch, so it cannot hand \
                 controllers to cgroups below it"
                    .into(),
            ),
            (
                ParentFacts {
                    own_procs: OwnProcs::known(None),
                    ..base.clone()
                },
                OwnScopeCheck::Shared,
                "could not read mur's cgroup.procs".into(),
            ),
            (
                ParentFacts {
                    own_unit: Some(undelegated_unit(&scope_path())),
                    ..base.clone()
                },
                OwnScopeCheck::NotConfirmed(Question::NotDelegated),
                "the systemd user manager does not confirm mur's cgroup: unit run-u42.scope does \
                 not have Delegate=yes"
                    .into(),
            ),
            (
                ParentFacts {
                    own_unit: Some(UnitAnswer::NoUnit),
                    ..base.clone()
                },
                OwnScopeCheck::NotConfirmed(Question::NoUnit),
                format!(
                    "the systemd user manager does not confirm mur's cgroup: no unit of the \
                     systemd user manager owns {}",
                    scope_path()
                ),
            ),
            (
                ParentFacts {
                    own_unit: None,
                    ..base.clone()
                },
                OwnScopeCheck::NotConfirmed(Question::NoBus),
                "the systemd user manager does not confirm mur's cgroup: no session bus to ask \
                 the systemd user manager"
                    .into(),
            ),
        ];
        for (facts, check, reason) in cases {
            assert_eq!(
                own_declined(&facts, true, &[]),
                (check, reason.clone()),
                "{reason}"
            );
        }
    }

    const DEPLOY_UNIT: &str = "/system.slice/mur-dep_x.service";

    /// Root's `mur` as `mur deploy run` starts it: the main process of a system service with
    /// `Delegate=yes`, alone in it, and the system manager's answer about it.
    fn mur_in_a_system_unit() -> ParentFacts {
        ParentFacts {
            unified_path: Some(DEPLOY_UNIT.to_string()),
            euid: 0,
            parent_owner: Some(0),
            grandparent_owner: Some(0),
            own_owner: Some(0),
            own_system_unit: Some(delegated_unit(DEPLOY_UNIT)),
            ..system_unit()
        }
    }

    #[test]
    fn mur_in_a_system_unit_is_adopted_only_when_the_system_manager_confirms_it() {
        let facts = mur_in_a_system_unit();
        assert_eq!(
            decide(&facts, true),
            Err(NOT_A_BOUNDARY.to_string()),
            "root owns /system.slice and /, so no parent is a boundary"
        );
        assert_eq!(
            own_cgroup_to_ask_system(&facts).as_deref(),
            Some(DEPLOY_UNIT)
        );
        assert_eq!(own_cgroup_to_ask(&facts), None);
        let adopted = PathBuf::from(format!("/sys/fs/cgroup{DEPLOY_UNIT}"));
        assert_eq!(
            decide_own_scope(&facts, true, std::process::id(), &[]),
            Ok(adopted.clone())
        );
        assert_eq!(adopt(&facts, true, &[]), ParentAdoption::OwnScope(adopted));

        let UnitAnswer::Unit(delegated) = delegated_unit(DEPLOY_UNIT) else {
            unreachable!()
        };
        let answered = |answer: Option<UnitAnswer>| ParentFacts {
            own_system_unit: answer,
            ..mur_in_a_system_unit()
        };
        let pid = std::process::id();
        for (facts, check) in [
            (
                answered(Some(UnitAnswer::Unit(unit_delegation::UnitFacts {
                    delegate: Some(false),
                    ..delegated.clone()
                }))),
                OwnScopeCheck::NotConfirmed(Question::NotDelegated),
            ),
            (
                answered(Some(UnitAnswer::Unit(unit_delegation::UnitFacts {
                    control_group: Some("/system.slice/other.service".to_string()),
                    ..delegated.clone()
                }))),
                OwnScopeCheck::NotConfirmed(Question::NoUnit),
            ),
            (
                answered(Some(UnitAnswer::Unit(unit_delegation::UnitFacts {
                    delegate_controllers: Some(vec!["memory".to_string(), "pids".to_string()]),
                    ..delegated.clone()
                }))),
                OwnScopeCheck::NotConfirmed(Question::Controllers),
            ),
            (
                answered(Some(UnitAnswer::NotThisUsersManager(Some(1000)))),
                OwnScopeCheck::NotConfirmed(Question::NotThisUsersManager),
            ),
            (
                answered(Some(UnitAnswer::NoAnswer("timed out".to_string()))),
                OwnScopeCheck::NotConfirmed(Question::NoAnswer),
            ),
            (answered(None), OwnScopeCheck::NotConfirmed(Question::NoBus)),
            (
                // The user manager's answer is never read for a system unit.
                ParentFacts {
                    own_unit: Some(delegated_unit(DEPLOY_UNIT)),
                    ..answered(None)
                },
                OwnScopeCheck::NotConfirmed(Question::NoBus),
            ),
            (
                ParentFacts {
                    own_procs: OwnProcs::known(Some(vec![pid, 4242])),
                    ..mur_in_a_system_unit()
                },
                OwnScopeCheck::Shared,
            ),
            (
                ParentFacts {
                    unified_path: Some("/system.slice/murmur-7-0.scope".to_string()),
                    ..mur_in_a_system_unit()
                },
                OwnScopeCheck::MurmurName,
            ),
            (
                ParentFacts {
                    unified_path: Some("/user.slice/user-0.slice/session-3.scope".to_string()),
                    ..mur_in_a_system_unit()
                },
                OwnScopeCheck::NotInUserManager,
            ),
        ] {
            let path = facts.unified_path.clone();
            assert_eq!(
                decide_own_scope(&facts, true, pid, &[]).map_err(|(check, _)| check),
                Err(check),
                "{path:?} {:?}",
                facts.own_system_unit
            );
        }
        for not_a_candidate in [
            "/system.slice/murmur-7-0.scope",
            "/user.slice/user-0.slice/session-3.scope",
            "/user.slice/user-0.slice/user@0.service/app.slice/mur-dep_x.service",
        ] {
            let facts = ParentFacts {
                unified_path: Some(not_a_candidate.to_string()),
                ..mur_in_a_system_unit()
            };
            assert_eq!(own_cgroup_to_ask_system(&facts), None, "{not_a_candidate}");
        }
    }

    #[test]
    fn the_user_managers_answer_is_checked_before_the_cgroup_is_shared() {
        // A terminal's scope: shared, and Delegate=no; named for the answer.
        let terminal = ParentFacts {
            own_procs: OwnProcs::known(Some(vec![std::process::id(), 1, 2, 3])),
            own_unit: Some(undelegated_unit(&scope_path())),
            ..mur_in_user_scope()
        };
        assert_eq!(
            own_declined(&terminal, false, &[]).0,
            OwnScopeCheck::NotConfirmed(Question::NotDelegated)
        );
        // A delegated scope shared with another process: named for the sharing.
        let shared = ParentFacts {
            own_procs: OwnProcs::known(Some(vec![std::process::id(), 1])),
            ..mur_in_user_scope()
        };
        assert_eq!(
            own_declined(&shared, false, &[]).1,
            "mur's cgroup holds processes other than this launch, so it cannot hand \
             controllers to cgroups below it"
        );
        assert_eq!(
            own_confirmed_unit(&shared, false).as_deref(),
            Some("run-u42.scope")
        );
    }

    #[test]
    fn the_decline_names_the_own_cgroup_only_past_s1_and_s2() {
        let shared = ParentFacts {
            own_procs: OwnProcs::known(Some(vec![std::process::id(), 1])),
            ..mur_in_user_scope()
        };
        let ParentAdoption::Declined(reason) = adopt(&shared, false, &[]) else {
            panic!("declined");
        };
        assert_eq!(
            reason,
            format!(
                "{NOT_CONFIRMED}unit app.slice does not have Delegate=yes; mur's own cgroup was \
                 not adopted either: mur's cgroup holds processes other than this launch, so it \
                 cannot hand controllers to cgroups below it"
            )
        );
        // A system unit's launcher: S1, so the parent's reason alone.
        let system = ParentFacts {
            grandparent_owner: Some(UID),
            ..system_unit()
        };
        assert_eq!(
            adopt(&system, false, &[]),
            ParentAdoption::Declined(NOT_A_BOUNDARY.to_string())
        );
        // A nested launch in a user scope: S2, so the parent's reason alone.
        let nested = ParentFacts {
            unified_path: Some(format!(
                "{MANAGER}/app.slice/murmur-1-0.scope/murmur-supervisor"
            )),
            grandparent_owner: Some(UID),
            ..system_unit()
        };
        assert_eq!(
            adopt(&nested, false, &[]),
            ParentAdoption::Declined(NOT_A_BOUNDARY.to_string())
        );
        assert!(OwnScopeCheck::NotOwned.past_candidate_checks());
        assert!(!OwnScopeCheck::MurmurName.past_candidate_checks());
    }

    #[test]
    fn own_facts_are_read_from_the_cgroup_directory() {
        let root = tempfile::TempDir::new().unwrap();
        mkdirs(root.path(), "a/b");
        std::fs::write(root.path().join("a/b/cgroup.procs"), "12\n34\n").unwrap();
        let facts = read_parent_facts_from(
            Some("0::/a/b\n"),
            root.path().to_path_buf(),
            crate::murmur_home::current_euid(),
        );
        assert!(!facts.own_procs.is_read());
        assert_eq!(
            facts
                .own_procs
                .get_or_read(&root.path().join("a/b/cgroup.procs"), read_own_procs),
            Some(&[12, 34][..])
        );
        assert_eq!(facts.own_owner, Some(crate::murmur_home::current_euid()));
        assert_eq!((facts.parent_unit, facts.own_unit), (None, None));
        let unreadable = read_parent_facts_from(Some("0::/gone\n"), root.path().to_path_buf(), 0);
        assert!(!unreadable.own_procs.is_read());
        assert_eq!(
            (
                unreadable
                    .own_procs
                    .get_or_read(&root.path().join("gone/cgroup.procs"), read_own_procs),
                unreadable.own_owner
            ),
            (None, None)
        );
    }

    /// A reader that counts its calls and answers `pids`, for facts whose `cgroup.procs` must be
    /// read at most once.
    fn counting_reader(
        calls: &std::cell::Cell<u32>,
        pids: Option<Vec<u32>>,
    ) -> impl FnOnce(&Path) -> Option<Vec<u32>> + '_ {
        move |_| {
            calls.set(calls.get() + 1);
            pids
        }
    }

    #[test]
    fn an_adopted_parent_never_reads_its_own_cgroup_procs() {
        let root = tempfile::TempDir::new().unwrap();
        mkdirs(root.path(), "launcher");
        std::fs::write(root.path().join("cgroup.type"), "domain\n").unwrap();
        std::fs::write(
            root.path().join("cgroup.subtree_control"),
            "cpu io memory pids\n",
        )
        .unwrap();
        std::fs::write(
            root.path().join("launcher/cgroup.controllers"),
            "cpu io memory pids\n",
        )
        .unwrap();
        std::fs::write(root.path().join("launcher/cgroup.procs"), "1\n2\n").unwrap();
        let facts = read_parent_facts_from(
            Some("0::/launcher\n"),
            root.path().to_path_buf(),
            crate::murmur_home::current_euid(),
        );
        let calls = std::cell::Cell::new(0);
        let mut recorded = None;

        let adoption = adopt_with(
            &facts,
            true,
            &[],
            counting_reader(&calls, Some(vec![1, 2])),
            |record| recorded = Some(record),
        );

        let own = root.path().join(format!("murmur-{}-p", std::process::id()));
        assert_eq!(adoption, ParentAdoption::Adopted(own.clone()));
        assert_eq!(calls.get(), 0);
        assert!(!facts.own_procs.is_read());
        assert_eq!(recorded.map(|record| record.own), Some(own));
    }

    #[test]
    fn a_declined_parent_reads_its_own_cgroup_procs_once() {
        let pid = std::process::id();
        let shared = |cause: &str| {
            ParentAdoption::Declined(format!(
                "{NOT_CONFIRMED}unit app.slice does not have Delegate=yes; mur's own cgroup was \
                 not adopted either: {cause}"
            ))
        };
        let holds_others = "mur's cgroup holds processes other than this launch, so it cannot \
                            hand controllers to cgroups below it";
        let cases = [
            (
                Some(vec![pid]),
                ParentAdoption::OwnScope(PathBuf::from(format!("/sys/fs/cgroup{}", scope_path()))),
            ),
            (Some(vec![pid, 1]), shared(holds_others)),
            (None, shared("could not read mur's cgroup.procs")),
        ];
        for (pids, expected) in cases {
            let facts = ParentFacts {
                own_procs: OwnProcs::default(),
                ..mur_in_user_scope()
            };
            let calls = std::cell::Cell::new(0);
            let adoption = adopt_with(
                &facts,
                false,
                &[],
                counting_reader(&calls, pids.clone()),
                |_| panic!("the parent declines"),
            );
            assert_eq!(adoption, expected, "{pids:?}");
            let again = decide_own_scope_reading(
                &facts,
                false,
                pid,
                &[],
                counting_reader(&calls, Some(vec![pid])),
            );
            assert_eq!(again.is_ok(), pids == Some(vec![pid]), "{pids:?}");
            assert_eq!(calls.get(), 1, "{pids:?}");
            assert!(facts.own_procs.is_read());
        }
    }

    #[test]
    fn an_own_scope_declined_before_s5_reads_no_cgroup_procs() {
        let s1 = ParentFacts {
            grandparent_owner: Some(UID),
            own_procs: OwnProcs::default(),
            ..system_unit()
        };
        let s6 = ParentFacts {
            own_unit: Some(undelegated_unit(&scope_path())),
            own_procs: OwnProcs::default(),
            ..mur_in_user_scope()
        };
        let calls = std::cell::Cell::new(0);

        let s1_adoption = adopt_with(
            &s1,
            false,
            &[],
            counting_reader(&calls, Some(vec![1])),
            |_| panic!("the parent declines"),
        );
        let s6_decision = decide_own_scope_reading(
            &s6,
            false,
            std::process::id(),
            &[],
            counting_reader(&calls, Some(vec![1])),
        );

        assert_eq!(
            s1_adoption,
            ParentAdoption::Declined(NOT_A_BOUNDARY.to_string())
        );
        assert_eq!(
            s6_decision,
            Err((
                OwnScopeCheck::NotConfirmed(Question::NotDelegated),
                "the systemd user manager does not confirm mur's cgroup: unit run-u42.scope does \
                 not have Delegate=yes"
                    .to_string()
            ))
        );
        assert_eq!(calls.get(), 0);
        assert!(!s1.own_procs.is_read() && !s6.own_procs.is_read());
    }

    #[test]
    fn launch_pids_are_read_only_from_murmur_digits_p() {
        assert_eq!(launch_pid("murmur-12-p"), Some(12));
        for name in [
            "murmur-x-p",
            "murmur-12-q",
            "murmur-12",
            "murmur--p",
            "launcher",
        ] {
            assert_eq!(launch_pid(name), None, "{name}");
        }
    }

    /// A pid no process has: a short child spawned and reaped.
    fn dead_pid() -> u32 {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        pid
    }

    fn mkdirs(root: &Path, relative: &str) {
        std::fs::create_dir_all(root.join(relative)).unwrap();
    }

    /// Names beside the launch cgroups that no sweep touches: the launcher's cgroup, a supervisor
    /// leaf, and near misses of `murmur-<digits>-p`.
    const UNTOUCHED: [&str; 6] = [
        "launcher",
        "murmur-supervisor",
        "murmur-x-p",
        "murmur-12-q",
        "murmur-12",
        "murmur--p",
    ];

    #[test]
    fn sweep_removes_only_empty_trees_of_gone_launches_and_its_own() {
        let parent = tempfile::TempDir::new().unwrap();
        let root = parent.path();
        let dead = dead_pid();
        let live = std::os::unix::process::parent_id();
        let own = std::process::id();
        let busy = dead_pid();
        mkdirs(root, &format!("murmur-{dead}-p/murmur-ses_y-0"));
        mkdirs(root, &format!("murmur-{dead}-p/murmur-ses_x-0"));
        mkdirs(root, &format!("murmur-{live}-p/murmur-ses_y-0"));
        mkdirs(root, &format!("murmur-{own}-p/murmur-ses_y-0"));
        mkdirs(root, &format!("murmur-{busy}-p"));
        std::fs::write(root.join(format!("murmur-{busy}-p/cgroup.procs")), "1\n").unwrap();
        for untouched in UNTOUCHED {
            mkdirs(root, untouched);
        }

        sweep_stale(root, Some(own));

        assert!(!root.join(format!("murmur-{dead}-p")).exists());
        assert!(!root.join(format!("murmur-{own}-p")).exists());
        assert!(root
            .join(format!("murmur-{live}-p/murmur-ses_y-0"))
            .is_dir());
        assert!(root.join(format!("murmur-{busy}-p/cgroup.procs")).is_file());
        for untouched in UNTOUCHED {
            assert!(root.join(untouched).is_dir(), "{untouched}");
        }
    }

    #[test]
    fn sweep_of_a_missing_parent_returns() {
        let report = sweep_stale(
            Path::new("/nonexistent/murmur-sweep-parent"),
            Some(std::process::id()),
        );
        assert_eq!(report, SweepReport::default());
        assert!(stale_launch_cgroups(Path::new("/nonexistent/murmur-sweep-parent")).is_empty());
    }

    #[test]
    fn a_fresh_own_name_leaves_a_dead_neighbour_alone() {
        let parent = tempfile::TempDir::new().unwrap();
        let root = parent.path();
        let dead = dead_pid();
        mkdirs(root, &format!("murmur-{dead}-p/murmur-supervisor"));

        let own = take_parent(root, std::process::id()).expect("created");

        assert!(own.is_dir());
        assert!(root
            .join(format!("murmur-{dead}-p/murmur-supervisor"))
            .is_dir());
    }

    #[test]
    fn an_existing_own_name_sweeps_the_parent() {
        let parent = tempfile::TempDir::new().unwrap();
        let root = parent.path();
        let own = std::process::id();
        let dead = dead_pid();
        let busy = dead_pid();
        let file_named = dead_pid();
        let live = std::os::unix::process::parent_id();
        mkdirs(root, &format!("murmur-{own}-p/murmur-supervisor"));
        mkdirs(root, &format!("murmur-{dead}-p/murmur-supervisor"));
        mkdirs(root, &format!("murmur-{dead}-p/murmur-ses_x-0"));
        mkdirs(root, &format!("murmur-{live}-p/murmur-supervisor"));
        mkdirs(root, &format!("murmur-{busy}-p"));
        std::fs::write(root.join(format!("murmur-{busy}-p/held")), "").unwrap();
        mkdirs(root, "murmur-abc-p");
        std::fs::write(root.join(format!("murmur-{file_named}-p")), "").unwrap();

        let created = take_parent(root, own).expect("created");

        assert_eq!(created, root.join(format!("murmur-{own}-p")));
        assert_eq!(
            std::fs::read_dir(&created).unwrap().count(),
            0,
            "a fresh own cgroup"
        );
        assert!(!root.join(format!("murmur-{dead}-p")).exists());
        assert!(root
            .join(format!("murmur-{live}-p/murmur-supervisor"))
            .is_dir());
        assert!(root.join(format!("murmur-{busy}-p/held")).is_file());
        assert!(root.join("murmur-abc-p").is_dir());
        assert!(root.join(format!("murmur-{file_named}-p")).is_file());
    }

    #[test]
    fn a_sweep_reports_removed_running_and_left() {
        let parent = tempfile::TempDir::new().unwrap();
        let root = parent.path();
        let dead = dead_pid();
        let busy = dead_pid();
        let live = std::os::unix::process::parent_id();
        mkdirs(root, &format!("murmur-{dead}-p/murmur-supervisor"));
        mkdirs(root, &format!("murmur-{live}-p"));
        mkdirs(root, &format!("murmur-{busy}-p"));
        std::fs::write(root.join(format!("murmur-{busy}-p/held")), "").unwrap();
        mkdirs(root, "other");

        let report = sweep_stale(root, None);

        assert_eq!(report.removed, vec![root.join(format!("murmur-{dead}-p"))]);
        assert_eq!(report.running, vec![root.join(format!("murmur-{live}-p"))]);
        assert_eq!(report.left.len(), 1, "{report:?}");
        assert_eq!(report.left[0].0, root.join(format!("murmur-{busy}-p")));
        assert!(!report.left[0].1.is_empty());
        assert!(root.join("other").is_dir());
        assert!(root.join(format!("murmur-{live}-p")).is_dir());
    }

    #[test]
    fn a_sweep_without_an_own_pid_skips_this_process() {
        let parent = tempfile::TempDir::new().unwrap();
        let root = parent.path();
        let own = std::process::id();
        mkdirs(root, &format!("murmur-{own}-p"));

        let report = sweep_stale(root, None);

        assert_eq!(report.running, vec![root.join(format!("murmur-{own}-p"))]);
        assert!(root.join(format!("murmur-{own}-p")).is_dir());
    }

    #[test]
    fn stale_launch_cgroups_lists_only_dead_pid_directories_sorted() {
        let parent = tempfile::TempDir::new().unwrap();
        let root = parent.path();
        let mut dead = [dead_pid(), dead_pid(), dead_pid()];
        let live = std::os::unix::process::parent_id();
        mkdirs(root, &format!("murmur-{}-p/murmur-supervisor", dead[0]));
        mkdirs(root, &format!("murmur-{}-p", dead[1]));
        std::fs::write(root.join(format!("murmur-{}-p", dead[2])), "").unwrap();
        mkdirs(root, &format!("murmur-{live}-p"));
        mkdirs(root, "murmur-abc-p");
        mkdirs(root, "launcher");

        let stale = stale_launch_cgroups(root);

        dead[..2].sort_by_key(|pid| format!("murmur-{pid}-p"));
        assert_eq!(
            stale,
            vec![
                root.join(format!("murmur-{}-p", dead[0])),
                root.join(format!("murmur-{}-p", dead[1])),
            ]
        );
        assert!(
            root.join(format!("murmur-{}-p", dead[0])).is_dir(),
            "reads only"
        );
    }

    /// A launcher cgroup and an own cgroup whose `cgroup.procs` and `cgroup.kill` are plain files,
    /// so what the hook wrote can be read back.
    fn release_tree(root: &Path) -> ExitRecord {
        mkdirs(root, "launcher");
        mkdirs(root, "murmur-1-p/murmur-ses_x-0");
        mkdirs(root, "murmur-1-p/murmur-ses_x-workers-0");
        std::fs::write(root.join("launcher/cgroup.procs"), "").unwrap();
        std::fs::write(root.join("murmur-1-p/cgroup.procs"), "").unwrap();
        std::fs::write(root.join("murmur-1-p/cgroup.kill"), "").unwrap();
        ExitRecord {
            pid: std::process::id(),
            own: root.join("murmur-1-p"),
        }
    }

    #[test]
    fn release_does_nothing_in_a_process_that_did_not_adopt() {
        let parent = tempfile::TempDir::new().unwrap();
        let record = release_tree(parent.path());

        release(&record, record.pid + 1);

        assert_eq!(
            std::fs::read_to_string(record.own.join("cgroup.kill")).unwrap(),
            ""
        );
        assert!(record.own.join("murmur-ses_x-0").is_dir());
        assert!(record.own.join("murmur-ses_x-workers-0").is_dir());
    }

    /// The hook kills the launch cgroup unconditionally and moves nothing: no `cgroup.procs`
    /// anywhere is written, the launcher's included.
    #[test]
    fn release_kills_and_removes_without_moving() {
        let parent = tempfile::TempDir::new().unwrap();
        let record = release_tree(parent.path());

        release(&record, record.pid);

        assert_eq!(
            std::fs::read_to_string(record.own.join("cgroup.kill")).unwrap(),
            "1"
        );
        for procs in ["launcher/cgroup.procs", "murmur-1-p/cgroup.procs"] {
            assert_eq!(
                std::fs::read_to_string(parent.path().join(procs)).unwrap(),
                "",
                "{procs} was written"
            );
        }
        // On cgroupfs the control files go with the directory; here the plain files keep it, and
        // the empty children are gone.
        assert!(!record.own.join("murmur-ses_x-0").exists());
        assert!(!record.own.join("murmur-ses_x-workers-0").exists());
    }

    /// A persistent user scope's shape: the exit hook of a launch under it and a sweep of it
    /// remove only `murmur-<pid>-p` directories, never the unit's `holder` and `launches`.
    #[test]
    fn cleanup_under_a_user_scope_leaves_its_holder_and_launches() {
        let unit = tempfile::TempDir::new().unwrap();
        let root = unit.path();
        let dead = dead_pid();
        mkdirs(root, "holder");
        mkdirs(root, "launches");
        mkdirs(root, "murmur-1-p/murmur-ses_x-0");
        mkdirs(root, &format!("murmur-{dead}-p/murmur-ses_y-0"));
        std::fs::write(root.join("holder/cgroup.procs"), "").unwrap();
        std::fs::write(root.join("launches/cgroup.procs"), "").unwrap();
        let record = ExitRecord {
            pid: std::process::id(),
            own: root.join("murmur-1-p"),
        };

        release(&record, record.pid);
        let report = sweep_stale(root, None);

        assert!(!record.own.exists());
        assert_eq!(report.removed, vec![root.join(format!("murmur-{dead}-p"))]);
        assert!(root.join("holder").is_dir());
        assert!(root.join("launches").is_dir());
        for procs in ["holder/cgroup.procs", "launches/cgroup.procs"] {
            assert_eq!(
                std::fs::read_to_string(root.join(procs)).unwrap(),
                "",
                "{procs} was written"
            );
        }
    }

    /// Without `cgroup.kill` the hook freezes and kills instead, and still removes the tree.
    #[test]
    fn release_without_cgroup_kill_removes_the_tree() {
        let parent = tempfile::TempDir::new().unwrap();
        let root = parent.path();
        mkdirs(root, "murmur-1-p/murmur-ses_x-0");
        let record = ExitRecord {
            pid: std::process::id(),
            own: root.join("murmur-1-p"),
        };

        release(&record, record.pid);

        assert!(!record.own.exists());
    }

    /// The launch cgroup is created and nothing is written into it: in a plain directory a write
    /// to `cgroup.procs` would leave a file behind.
    #[test]
    fn take_parent_creates_the_launch_cgroup_and_moves_nothing_into_it() {
        let parent = tempfile::TempDir::new().unwrap();
        let own_pid = std::process::id();
        let own = take_parent(parent.path(), own_pid).expect("created");
        assert_eq!(own, parent.path().join(format!("murmur-{own_pid}-p")));
        assert!(own.is_dir());
        assert_eq!(
            std::fs::read_dir(&own).unwrap().count(),
            0,
            "no file was written into {}",
            own.display()
        );
        assert!(!own.join("murmur-supervisor").exists());
    }

    /// A stale directory of this pid left by an earlier launch is replaced by an empty one.
    #[test]
    fn take_parent_replaces_a_stale_directory_of_its_own_pid() {
        let parent = tempfile::TempDir::new().unwrap();
        let own_pid = std::process::id();
        mkdirs(parent.path(), &format!("murmur-{own_pid}-p/murmur-ses_x-0"));
        let own = take_parent(parent.path(), own_pid).expect("created");
        assert_eq!(std::fs::read_dir(&own).unwrap().count(), 0);
    }

    #[test]
    fn a_recycled_directory_that_cannot_be_removed_declines() {
        let parent = tempfile::TempDir::new().unwrap();
        let own = parent.path().join(own_cgroup_name(std::process::id()));
        std::fs::create_dir(&own).unwrap();
        std::fs::write(own.join("held"), "").unwrap();
        let reason = take_parent(parent.path(), std::process::id()).expect_err("declined");
        assert!(
            reason.starts_with(&format!(
                "{} already exists and could not be removed: ",
                own.display()
            )),
            "{reason}"
        );
        assert!(own.join("held").is_file());
    }

    #[test]
    fn a_failed_create_names_the_path() {
        let reason = take_parent(Path::new("/nonexistent/murmur-parent"), std::process::id())
            .expect_err("declined");
        assert!(
            reason.starts_with(&format!(
                "could not create /nonexistent/murmur-parent/murmur-{}-p: ",
                std::process::id()
            )),
            "{reason}"
        );
    }
}
