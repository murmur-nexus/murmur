//! Attaching a launch to the persistent user scope the operator names in `cgroup.user_scope`.
//!
//! Without root, a launch that has no delegated parent asks the systemd user manager for a
//! transient scope of its own ([`super::move_self_into_own_systemd_scope`]): one unit, one job and
//! one stop per launch, and two removed cgroups left dying behind each. An operator can instead
//! install one delegated user unit once, with a `holder` leaf keeping it alive and a `launches`
//! leaf ([`USER_SCOPE_LEAF`]), and name it in `~/.murmur/config.yaml`. [`join`] then asks the user
//! manager to attach this launch to that leaf (`AttachProcessesToUnit`), and the unit's cgroup
//! becomes the launch's delegated parent ([`super::parent::adopt_parent`]): its capsule cgroups go in
//! `<unit cgroup>/murmur-<pid>-p` exactly as under any delegated parent.
//!
//! [`decide`] is the whole fail-closed decision over [`UserScopeFacts`], read once per process by
//! [`super::host_setup::read_host_facts`]; every check must pass, and the first that fails is the
//! reason the unit is not used. The launch then takes the plain path, and its containment class
//! and tier are what they would have been without the setting.
//!
//! `mur` never creates, starts, stops or removes the unit, its `holder` or its `launches` leaf,
//! and writes no control file of the unit or the leaf: the only request it sends is the attach.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::parent::{self, ParentAdoption};
use super::unit_delegation::{self, Question, UnitAnswer};

/// The leaf of the unit's cgroup every attached `mur` lives in. The operator's setup creates it;
/// no launch removes it.
pub(super) const USER_SCOPE_LEAF: &str = "launches";

/// How long a launch waits for the user manager to attach it to the leaf, from just before the
/// request is sent until `/proc/self/cgroup` names the leaf: the bound a launch's own transient
/// scope move gets, for the same reason.
pub(super) const USER_SCOPE_ATTACH_DEADLINE: Duration = super::SCOPE_MOVE_DEADLINE;

/// The `cpu.weight` a cgroup gets from the kernel when nothing sets one. A unit above it would give
/// its launches together more CPU than the owner's other processes.
const DEFAULT_CPU_WEIGHT: u64 = 100;

/// What [`decide`] reads about the configured unit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct UserScopeFacts {
    /// `cgroup.user_scope` as configured; `None` when it is not set.
    pub setting: Option<String>,
    /// What the systemd user manager answered about the unit; `None` when it was not asked.
    pub answer: Option<UnitAnswer>,
    /// The unit's cgroup and leaf on disk; `None` when the answer named no cgroup below
    /// `user@<euid>.service`.
    pub cgroup: Option<UnitCgroupFacts>,
}

/// The unit's cgroup and its `launches` leaf as read from the cgroup2 hierarchy, for checks U8 to
/// U12. Whatever could not be read is recorded as absent, which fails its check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UnitCgroupFacts {
    /// The unit's cgroup, absolute under the cgroup2 mount.
    pub path: PathBuf,
    /// The uid owning it; `None` when it is not a directory or could not be read.
    pub owner: Option<u32>,
    /// Its `cgroup.subtree_control`; empty when it could not be read.
    pub subtree_control: String,
    /// Its `cpu.weight` as read; `None` when it could not be read.
    pub cpu_weight: Option<String>,
    /// Whether `<path>/launches` is a directory.
    pub leaf_exists: bool,
    /// The uid owning the leaf; `None` when it is not a directory or could not be read.
    pub leaf_owner: Option<u32>,
    /// The leaf's `cgroup.controllers`; empty when it could not be read.
    pub leaf_controllers: String,
}

/// Reads [`UnitCgroupFacts`] for the unit cgroup at `path`: metadata and three control files,
/// never `cgroup.procs`, and nothing is written.
pub(super) fn read_unit_cgroup(path: PathBuf) -> UnitCgroupFacts {
    let leaf = path.join(USER_SCOPE_LEAF);
    UnitCgroupFacts {
        owner: parent::directory_owner(&path),
        subtree_control: std::fs::read_to_string(path.join("cgroup.subtree_control"))
            .unwrap_or_default(),
        cpu_weight: std::fs::read_to_string(path.join("cpu.weight")).ok(),
        leaf_exists: std::fs::symlink_metadata(&leaf).is_ok_and(|metadata| metadata.is_dir()),
        leaf_owner: parent::directory_owner(&leaf),
        leaf_controllers: std::fs::read_to_string(leaf.join("cgroup.controllers"))
            .unwrap_or_default(),
        path,
    }
}

/// Which check of [`decide`] or which step of [`join`] left the unit unused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UserScopeCheck {
    /// U1: not a `.service` or `.scope` unit name.
    NotAUnitName,
    /// U2: a name starting with `murmur-`.
    MurmurName,
    /// U3: the user manager was not asked.
    NotAsked,
    /// U4 to U7: the user manager's answer does not confirm the unit, at this question.
    NotConfirmed(Question),
    /// U8: the unit's cgroup is not owned by the euid.
    CgroupNotOwned,
    /// U9: the unit's cgroup does not enable every controller for its children.
    SubtreeNotEnabled,
    /// U10: the unit's `cpu.weight` is above the default, or could not be read.
    CpuWeight,
    /// U11: the leaf is missing or not owned by the euid.
    Leaf,
    /// U12: the leaf does not list every controller.
    LeafControllers,
    /// The user manager answered the attach with an error.
    AttachRefused,
    /// This launch was not in the leaf by the deadline.
    NotAttached,
    /// This launch was attached, but the unit's cgroup was declined as its delegated parent.
    Declined,
}

impl UserScopeCheck {
    /// Whether the name itself fails (U1, U2): nothing is asked, and no setup is printed for it.
    pub(super) fn is_name(self) -> bool {
        matches!(self, Self::NotAUnitName | Self::MurmurName)
    }
}

/// What [`decide`] concluded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum UserScopeDecision {
    /// `cgroup.user_scope` is not set.
    Off,
    /// Every check passes: a launch is attached to `leaf`, under the unit's `cgroup`.
    Use {
        /// The unit's name.
        unit: String,
        /// The unit's cgroup, absolute.
        cgroup: PathBuf,
        /// `<cgroup>/launches`.
        leaf: PathBuf,
    },
    /// The unit is not used, for the reason the first failed check gives.
    NotUsed {
        /// The configured name.
        unit: String,
        /// The check that failed.
        check: UserScopeCheck,
        /// Its reason.
        reason: String,
    },
}

/// U1 and U2 on `name`: the reason it can never be used, judged before anything is asked.
pub(super) fn check_name(name: &str) -> Result<(), (UserScopeCheck, String)> {
    let stem = name
        .strip_suffix(".service")
        .or_else(|| name.strip_suffix(".scope"));
    if name.contains('/') || stem.is_none_or(str::is_empty) {
        return Err((
            UserScopeCheck::NotAUnitName,
            format!("cgroup.user_scope {name} is not a .service or .scope unit name"),
        ));
    }
    if name.starts_with("murmur-") {
        return Err((
            UserScopeCheck::MurmurName,
            format!(
                "cgroup.user_scope {name} starts with murmur-, the prefix of the cgroups mur \
                 creates and removes itself"
            ),
        ));
    }
    Ok(())
}

/// The unit `facts` name, used or not, by the first of these checks that fails, in order. The
/// controllers are [`parent::required_controllers`]; `<missing>` is comma-joined in the order
/// memory, pids, cpu, io; `<cgroup>` and `<leaf>` are absolute under `mount`.
///
/// | # | Check | Reason |
/// |---|---|---|
/// | U1 | non-empty, no `/`, ends `.service` or `.scope` | `cgroup.user_scope <name> is not a .service or .scope unit name` |
/// | U2 | does not start with `murmur-` | `cgroup.user_scope <name> starts with murmur-, the prefix of the cgroups mur creates and removes itself` |
/// | U3 | the user manager was asked | `the systemd user manager was not asked about <unit>: mur's parent cgroup is a delegation boundary this uid owns` |
/// | U4–U7 | its answer confirms the unit | [`unit_delegation::confirms_unit`]'s texts |
/// | U8 | the unit's cgroup is owned by the euid | `<cgroup> is not owned by uid <euid>` |
/// | U9 | its `cgroup.subtree_control` enables the controllers | `<cgroup> does not enable <missing> for the cgroups below it` |
/// | U10 | its `cpu.weight` is at most 100 | `unit <name> has cpu.weight <n>, above the default 100, so its launches together would outweigh the owner's other processes`, or `could not read <cgroup>/cpu.weight` |
/// | U11 | `<cgroup>/launches` is a directory owned by the euid | `<leaf> does not exist` / `<leaf> is not owned by uid <euid>` |
/// | U12 | the leaf's `cgroup.controllers` lists the controllers | `<leaf> does not list <missing>` |
pub(super) fn decide(
    facts: &UserScopeFacts,
    euid: u32,
    mount: &Path,
    declares_io_limit: bool,
) -> UserScopeDecision {
    let Some(unit) = facts.setting.as_deref() else {
        return UserScopeDecision::Off;
    };
    let not_used = |check: UserScopeCheck, reason: String| UserScopeDecision::NotUsed {
        unit: unit.to_string(),
        check,
        reason,
    };
    if let Err((check, reason)) = check_name(unit) {
        return not_used(check, reason);
    }
    let Some(answer) = facts.answer.as_ref() else {
        return not_used(
            UserScopeCheck::NotAsked,
            format!(
                "the systemd user manager was not asked about {unit}: mur's parent cgroup is a \
                 delegation boundary this uid owns"
            ),
        );
    };
    let wanted = parent::required_controllers(declares_io_limit);
    let relative = match unit_delegation::confirms_unit(answer, unit, euid, &wanted) {
        Ok(relative) => relative,
        Err((question, reason)) => {
            return not_used(UserScopeCheck::NotConfirmed(question), reason);
        }
    };
    let cgroup = parent::under_mount(mount, &relative);
    let leaf = cgroup.join(USER_SCOPE_LEAF);
    let read = facts
        .cgroup
        .clone()
        .filter(|read| read.path == cgroup)
        .unwrap_or_else(|| UnitCgroupFacts {
            path: cgroup.clone(),
            owner: None,
            subtree_control: String::new(),
            cpu_weight: None,
            leaf_exists: false,
            leaf_owner: None,
            leaf_controllers: String::new(),
        });
    if read.owner != Some(euid) {
        return not_used(
            UserScopeCheck::CgroupNotOwned,
            format!("{} is not owned by uid {euid}", cgroup.display()),
        );
    }
    let not_enabled = super::missing_controllers(&read.subtree_control, &wanted);
    if !not_enabled.is_empty() {
        return not_used(
            UserScopeCheck::SubtreeNotEnabled,
            format!(
                "{} does not enable {} for the cgroups below it",
                cgroup.display(),
                not_enabled.join(",")
            ),
        );
    }
    match read
        .cpu_weight
        .as_deref()
        .and_then(|weight| weight.trim().parse::<u64>().ok())
    {
        None => {
            return not_used(
                UserScopeCheck::CpuWeight,
                format!("could not read {}/cpu.weight", cgroup.display()),
            )
        }
        Some(weight) if weight > DEFAULT_CPU_WEIGHT => {
            return not_used(
                UserScopeCheck::CpuWeight,
                format!(
                    "unit {unit} has cpu.weight {weight}, above the default \
                     {DEFAULT_CPU_WEIGHT}, so its launches together would outweigh the owner's \
                     other processes"
                ),
            )
        }
        Some(_) => {}
    }
    if !read.leaf_exists {
        return not_used(
            UserScopeCheck::Leaf,
            format!("{} does not exist", leaf.display()),
        );
    }
    if read.leaf_owner != Some(euid) {
        return not_used(
            UserScopeCheck::Leaf,
            format!("{} is not owned by uid {euid}", leaf.display()),
        );
    }
    let not_listed = super::missing_controllers(&read.leaf_controllers, &wanted);
    if !not_listed.is_empty() {
        return not_used(
            UserScopeCheck::LeafControllers,
            format!("{} does not list {}", leaf.display(), not_listed.join(",")),
        );
    }
    UserScopeDecision::Use {
        unit: unit.to_string(),
        cgroup,
        leaf,
    }
}

/// Why the attach did not end in an answer that it was done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AttachFailure {
    /// The user manager answered with an error, or could not be reached to ask: nothing moved.
    Refused(String),
    /// The request was sent, but its answer was not received: the move may have happened.
    AnswerLost,
}

/// What [`join`] needs from the host: the one request to the systemd user manager, this process's
/// cgroup, and the delegated parent adoption. Tests stand in a fake user manager.
pub(super) trait JoinHost {
    /// `AttachProcessesToUnit(unit, subcgroup, pids)`.
    fn attach(&self, unit: &str, subcgroup: &str, pids: &[u32]) -> Result<(), AttachFailure>;
    /// The contents of `/proc/self/cgroup`, `None` when unreadable.
    fn proc_self_cgroup(&self) -> Option<String>;
    /// [`parent::adopt_parent`] of the facts read after the attach.
    fn adopt(&self, facts: &parent::ParentFacts, declares_io_limit: bool) -> ParentAdoption;
}

/// What [`join`] came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum JoinOutcome {
    /// This launch is in the leaf and `<unit cgroup>/murmur-<pid>-p`, at this path, was created
    /// for its capsule cgroups.
    Joined(PathBuf),
    /// The unit is not used, for this reason; the launch takes the plain path. Nothing was sent
    /// unless the check is one of the attach's own.
    NotUsed {
        /// The configured name.
        unit: String,
        /// The check or step that failed.
        check: UserScopeCheck,
        /// Its reason.
        reason: String,
    },
}

/// Attaches this launch to the unit `facts` name and adopts the unit's cgroup as its delegated
/// parent: [`decide`] (nothing is sent unless every check passes), then `host.attach(<unit>,
/// "/launches", pids)`, then a wait until `/proc/self/cgroup` names the leaf, polled as the
/// transient-scope move is ([`super::membership_sleep`]) until `deadline`, then
/// [`parent::adopt_parent`] of the parent facts read afresh, the unit's answer standing in for
/// check 6.
///
/// | Step fails | Reason |
/// |---|---|
/// | the attach is answered with an error | `the systemd user manager refused to attach this launch to <unit>: <error>` |
/// | not in the leaf by the deadline | `the systemd user manager did not attach this launch to <unit> within 30 s` |
/// | the adoption declines | `this launch was attached to <leaf>, but <unit>'s cgroup was declined as its delegated parent: <reason>` |
///
/// The bound in the second text is [`USER_SCOPE_ATTACH_DEADLINE`]'s. `pids` are this process
/// first, then its live companions ([`super::scope_pids`]).
pub(super) fn join(
    facts: &UserScopeFacts,
    euid: u32,
    mount: &Path,
    declares_io_limit: bool,
    pids: &[u32],
    host: &impl JoinHost,
    deadline: std::time::Instant,
) -> JoinOutcome {
    let (unit, leaf) = match decide(facts, euid, mount, declares_io_limit) {
        UserScopeDecision::Off => {
            return JoinOutcome::NotUsed {
                unit: String::new(),
                check: UserScopeCheck::NotAUnitName,
                reason: "cgroup.user_scope is not set".to_string(),
            }
        }
        UserScopeDecision::NotUsed {
            unit,
            check,
            reason,
        } => {
            return JoinOutcome::NotUsed {
                unit,
                check,
                reason,
            }
        }
        UserScopeDecision::Use { unit, leaf, .. } => (unit, leaf),
    };
    let not_used = |check: UserScopeCheck, reason: String| JoinOutcome::NotUsed {
        unit: unit.clone(),
        check,
        reason,
    };
    // `decide` confirmed the answer names this cgroup.
    let Some(UnitAnswer::Unit(unit_facts)) = facts.answer.as_ref() else {
        unreachable!("a used unit has an answer");
    };
    let leaf_relative = format!(
        "{}/{USER_SCOPE_LEAF}",
        unit_facts.control_group.as_deref().unwrap_or_default()
    );
    let subcgroup = format!("/{USER_SCOPE_LEAF}");
    if let Err(AttachFailure::Refused(error)) = host.attach(&unit, &subcgroup, pids) {
        return not_used(
            UserScopeCheck::AttachRefused,
            format!("the systemd user manager refused to attach this launch to {unit}: {error}"),
        );
    }
    // A lost answer may still have moved this process: the wait decides.
    let mut poll = 0_u32;
    let proc_self_cgroup = loop {
        let current = host.proc_self_cgroup();
        if current
            .as_deref()
            .and_then(super::parse_unified_cgroup_path)
            .is_some_and(|path| path == leaf_relative)
        {
            break current;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return not_used(
                UserScopeCheck::NotAttached,
                format!(
                    "the systemd user manager did not attach this launch to {unit} within {}",
                    super::display_bound(USER_SCOPE_ATTACH_DEADLINE)
                ),
            );
        }
        std::thread::sleep(super::membership_sleep(poll, now, deadline));
        poll = poll.saturating_add(1);
    };
    let mut parent_facts =
        parent::read_parent_facts_from(proc_self_cgroup.as_deref(), mount.to_path_buf(), euid);
    parent_facts.parent_unit = facts.answer.clone();
    let declined = |reason: &str| {
        not_used(
            UserScopeCheck::Declined,
            format!(
                "this launch was attached to {}, but {unit}'s cgroup was declined as its \
                 delegated parent: {reason}",
                leaf.display()
            ),
        )
    };
    match host.adopt(&parent_facts, declares_io_limit) {
        ParentAdoption::Adopted(own) => JoinOutcome::Joined(own),
        ParentAdoption::Declined(reason) => declined(&reason),
        // `parent::adopt_parent` never takes an own scope; a host that did would leave the base to
        // a probe of the leaf, not the unit's cgroup.
        ParentAdoption::OwnScope(_) => declined("the leaf was taken as mur's own scope instead"),
    }
}

/// The real host: the systemd user manager on the session bus, `/proc/self/cgroup`, and
/// [`parent::adopt_parent`] with its exit hook.
pub(super) struct SystemdHost {
    /// When the attach and the wait for it give up.
    pub deadline: std::time::Instant,
}

impl JoinHost for SystemdHost {
    /// `org.freedesktop.systemd1.Manager.AttachProcessesToUnit(in s unit_name, in s subcgroup,
    /// in au pids)` over the session bus, on [`super::on_bus_thread`] bounded by the deadline: the
    /// one request [`join`] makes, and it creates, starts and changes no unit.
    fn attach(&self, unit: &str, subcgroup: &str, pids: &[u32]) -> Result<(), AttachFailure> {
        let (unit, subcgroup, pids) = (unit.to_string(), subcgroup.to_string(), pids.to_vec());
        let call = move || {
            zbus::block_on(async {
                let connection = zbus::Connection::session().await.map_err(|error| {
                    AttachFailure::Refused(format!("{}{error}", super::NO_SESSION_BUS))
                })?;
                connection
                    .call_method(
                        Some("org.freedesktop.systemd1"),
                        "/org/freedesktop/systemd1",
                        Some("org.freedesktop.systemd1.Manager"),
                        "AttachProcessesToUnit",
                        &(unit.as_str(), subcgroup.as_str(), pids),
                    )
                    .await
                    .map(|_| ())
                    .map_err(|error| match error {
                        zbus::Error::MethodError(..) | zbus::Error::FDO(_) => {
                            AttachFailure::Refused(error.to_string())
                        }
                        _ => AttachFailure::AnswerLost,
                    })
            })
        };
        match super::on_bus_thread(self.deadline, call) {
            Ok(result) => result,
            Err(super::BusWait::NotSpawned(reason)) => Err(AttachFailure::Refused(reason)),
            Err(super::BusWait::Unanswered) => Err(AttachFailure::AnswerLost),
        }
    }

    fn proc_self_cgroup(&self) -> Option<String> {
        std::fs::read_to_string("/proc/self/cgroup").ok()
    }

    fn adopt(&self, facts: &parent::ParentFacts, declares_io_limit: bool) -> ParentAdoption {
        parent::adopt_parent(facts, declares_io_limit)
    }
}

/// The commands that install `unit` once as a persistent delegated user unit with a `holder` leaf
/// holding its one process and a `launches` leaf, on the cgroup2 hierarchy at `mount`, enabling
/// `controllers` for the unit's children; `None` for a name that is not a `.service` or `.scope`.
///
/// A `.service` is written as a user unit file and enabled, so it comes back after a reboot. Its
/// contents are one single-quoted `printf` argument rather than a here-document: `mur doctor`
/// prints the lines indented, a pasted here-document's indented terminator never ends it, and
/// systemd strips the indentation from each line of a unit file. systemd expands `$` in
/// `ExecStart`, so every `$` meant for `sh` is doubled. A `.scope` is one `systemd-run` line,
/// gone at the next reboot.
pub(super) fn setup_text(unit: &str, mount: &str, controllers: &[&str]) -> Option<String> {
    let enable = controllers
        .iter()
        .map(|controller| format!("+{controller}"))
        .collect::<Vec<_>>()
        .join(" ");
    if unit.ends_with(".service") {
        Some(format!(
            "mkdir -p ~/.config/systemd/user && printf '%s\\n' '[Unit]\n\
             Description=Persistent delegated cgroup for mur launches\n\
             [Service]\n\
             Delegate=yes\n\
             TasksMax=infinity\n\
             ExecStart=/bin/sh -c \"C={mount}$$(cut -d: -f3 /proc/self/cgroup); mkdir -p \
             $$C/holder $$C/launches && echo $$$$ > $$C/holder/cgroup.procs && echo {enable} > \
             $$C/cgroup.subtree_control && exec sleep infinity\"\n\
             [Install]\n\
             WantedBy=default.target' > ~/.config/systemd/user/{unit}\n\
             systemctl --user daemon-reload && systemctl --user enable --now {unit}"
        ))
    } else if unit.ends_with(".scope") {
        Some(format!(
            "systemd-run --user --scope --unit={unit} -p Delegate=yes -p TasksMax=infinity sh -c \
             'C={mount}$(cut -d: -f3 /proc/self/cgroup); mkdir -p \"$C/holder\" \"$C/launches\" \
             && echo $$ > \"$C/holder/cgroup.procs\" && echo \"{enable}\" > \
             \"$C/cgroup.subtree_control\" && exec sleep infinity' > /dev/null 2>&1 &"
        ))
    } else {
        None
    }
}

/// The command that removes what [`setup_text`] installs for `unit`; `None` for a name that is
/// not a `.service` or `.scope`. Stopping the unit kills every launch attached to it.
pub(super) fn removal_text(unit: &str) -> Option<String> {
    if unit.ends_with(".service") {
        Some(format!(
            "systemctl --user disable --now {unit} && rm ~/.config/systemd/user/{unit} && \
             systemctl --user daemon-reload"
        ))
    } else if unit.ends_with(".scope") {
        Some(format!("systemctl --user stop {unit}"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const UNIT: &str = "capsules.service";

    fn euid() -> u32 {
        crate::murmur_home::current_euid()
    }

    /// A cgroup tree under a temporary directory: `user@<euid>.service/app.slice/capsules.service`
    /// with `holder` and `launches`, set up as the operator's setup leaves it.
    struct Tree {
        dir: tempfile::TempDir,
    }

    impl Tree {
        fn new() -> Self {
            let tree = Self {
                dir: tempfile::tempdir().expect("tempdir"),
            };
            let unit = tree.unit_relative();
            tree.file(&tree.app_relative(), "cgroup.type", "domain\n")
                .file(
                    &tree.app_relative(),
                    "cgroup.subtree_control",
                    "cpu io memory pids\n",
                )
                .file(&unit, "cgroup.type", "domain\n")
                .file(&unit, "cgroup.subtree_control", "cpu io memory pids\n")
                .file(&unit, "cpu.weight", "100\n")
                .file(&format!("{unit}/holder"), "cgroup.procs", "")
                .file(
                    &format!("{unit}/launches"),
                    "cgroup.controllers",
                    "cpu io memory pids\n",
                )
                .file(&format!("{unit}/launches"), "cgroup.type", "domain\n");
            tree
        }

        fn mount(&self) -> &Path {
            self.dir.path()
        }

        fn app_relative(&self) -> String {
            let uid = euid();
            format!("/user.slice/user-{uid}.slice/user@{uid}.service/app.slice")
        }

        fn unit_relative(&self) -> String {
            format!("{}/{UNIT}", self.app_relative())
        }

        fn unit_path(&self) -> PathBuf {
            parent::under_mount(self.mount(), &self.unit_relative())
        }

        fn leaf_path(&self) -> PathBuf {
            self.unit_path().join(USER_SCOPE_LEAF)
        }

        fn file(&self, relative: &str, name: &str, contents: &str) -> &Self {
            let directory = parent::under_mount(self.mount(), relative);
            std::fs::create_dir_all(&directory).expect("mkdir");
            std::fs::write(directory.join(name), contents).expect("write");
            self
        }

        /// The facts as `read_host_facts` would leave them for `answer`.
        fn facts(&self, answer: Option<UnitAnswer>) -> UserScopeFacts {
            let cgroup = match &answer {
                Some(UnitAnswer::Unit(unit)) => unit
                    .control_group
                    .as_deref()
                    .filter(|group| unit_delegation::below_user_manager(group, euid()))
                    .map(|group| read_unit_cgroup(parent::under_mount(self.mount(), group))),
                _ => None,
            };
            UserScopeFacts {
                setting: Some(UNIT.to_string()),
                answer,
                cgroup,
            }
        }

        fn delegated(&self) -> UnitAnswer {
            UnitAnswer::Unit(unit_delegation::UnitFacts {
                name: UNIT.to_string(),
                control_group: Some(self.unit_relative()),
                delegate: Some(true),
                delegate_controllers: Some(
                    ["cpu", "cpuset", "io", "memory", "pids"]
                        .iter()
                        .map(|c| (*c).to_string())
                        .collect(),
                ),
            })
        }

        fn with_unit(&self, change: impl FnOnce(&mut unit_delegation::UnitFacts)) -> UnitAnswer {
            let UnitAnswer::Unit(mut unit) = self.delegated() else {
                unreachable!()
            };
            change(&mut unit);
            UnitAnswer::Unit(unit)
        }

        fn decided(&self, facts: &UserScopeFacts, io: bool) -> UserScopeDecision {
            decide(facts, euid(), self.mount(), io)
        }

        fn not_used(&self, facts: &UserScopeFacts, io: bool) -> (UserScopeCheck, String) {
            match self.decided(facts, io) {
                UserScopeDecision::NotUsed { check, reason, .. } => (check, reason),
                other => panic!("used: {other:?}"),
            }
        }
    }

    #[test]
    fn a_confirmed_unit_with_its_leaf_is_used() {
        let tree = Tree::new();
        assert_eq!(
            tree.decided(&tree.facts(Some(tree.delegated())), true),
            UserScopeDecision::Use {
                unit: UNIT.to_string(),
                cgroup: tree.unit_path(),
                leaf: tree.leaf_path(),
            }
        );
    }

    #[test]
    fn without_a_setting_the_decision_is_off() {
        let tree = Tree::new();
        let facts = UserScopeFacts {
            setting: None,
            ..tree.facts(Some(tree.delegated()))
        };
        assert_eq!(tree.decided(&facts, false), UserScopeDecision::Off);
    }

    #[test]
    fn names_are_judged_before_anything_is_asked() {
        for (name, check, reason) in [
            (
                "murmur-x.service",
                UserScopeCheck::MurmurName,
                "cgroup.user_scope murmur-x.service starts with murmur-, the prefix of the \
                 cgroups mur creates and removes itself",
            ),
            (
                "capsules.slice",
                UserScopeCheck::NotAUnitName,
                "cgroup.user_scope capsules.slice is not a .service or .scope unit name",
            ),
            (
                "capsules",
                UserScopeCheck::NotAUnitName,
                "cgroup.user_scope capsules is not a .service or .scope unit name",
            ),
            (
                "a/b.service",
                UserScopeCheck::NotAUnitName,
                "cgroup.user_scope a/b.service is not a .service or .scope unit name",
            ),
            (
                "",
                UserScopeCheck::NotAUnitName,
                "cgroup.user_scope  is not a .service or .scope unit name",
            ),
            (
                ".scope",
                UserScopeCheck::NotAUnitName,
                "cgroup.user_scope .scope is not a .service or .scope unit name",
            ),
        ] {
            assert_eq!(check_name(name), Err((check, reason.to_string())), "{name}");
            assert!(check.is_name());
            let facts = UserScopeFacts {
                setting: Some(name.to_string()),
                answer: None,
                cgroup: None,
            };
            assert_eq!(
                decide(&facts, euid(), Path::new("/sys/fs/cgroup"), false),
                UserScopeDecision::NotUsed {
                    unit: name.to_string(),
                    check,
                    reason: reason.to_string()
                },
                "{name}"
            );
        }
        assert_eq!(check_name("capsules.scope"), Ok(()));
        assert_eq!(check_name("capsules.service"), Ok(()));
    }

    #[test]
    fn each_check_declines_with_its_text() {
        let uid = euid();
        let tree = Tree::new();
        let unit = tree.unit_path().display().to_string();
        let leaf = tree.leaf_path().display().to_string();
        let fresh = |prepare: &dyn Fn(&Tree)| {
            let tree = Tree::new();
            prepare(&tree);
            tree
        };
        // The tree, the answer, whether io is declared, the check and the reason, spelled with
        // `tree`'s paths.
        type Case = (
            Tree,
            Option<fn(&Tree) -> UnitAnswer>,
            bool,
            UserScopeCheck,
            String,
        );
        let cases: Vec<Case> = vec![
            (
                Tree::new(),
                None,
                false,
                UserScopeCheck::NotAsked,
                format!(
                    "the systemd user manager was not asked about {UNIT}: mur's parent cgroup is \
                     a delegation boundary this uid owns"
                ),
            ),
            (
                Tree::new(),
                Some(|_| UnitAnswer::NoBus),
                false,
                UserScopeCheck::NotConfirmed(Question::NoBus),
                "no session bus to ask the systemd user manager".to_string(),
            ),
            (
                Tree::new(),
                Some(|_| {
                    UnitAnswer::NoAnswer(
                        "the systemd user manager did not answer within 2 s".to_string(),
                    )
                }),
                false,
                UserScopeCheck::NotConfirmed(Question::NoAnswer),
                "the systemd user manager did not answer within 2 s".to_string(),
            ),
            (
                Tree::new(),
                Some(|_| UnitAnswer::NotThisUsersManager(Some(0))),
                false,
                UserScopeCheck::NotConfirmed(Question::NotThisUsersManager),
                format!("org.freedesktop.systemd1 on the session bus is not owned by uid {uid}"),
            ),
            (
                Tree::new(),
                Some(|_| UnitAnswer::NoUnit),
                false,
                UserScopeCheck::NotConfirmed(Question::NoUnit),
                format!("no unit {UNIT} is loaded in the systemd user manager"),
            ),
            (
                Tree::new(),
                Some(|tree| tree.with_unit(|unit| unit.control_group = Some(String::new()))),
                false,
                UserScopeCheck::NotConfirmed(Question::NoUnit),
                format!("unit {UNIT} has no cgroup: it is not running"),
            ),
            (
                Tree::new(),
                Some(|tree| {
                    tree.with_unit(|unit| {
                        unit.control_group = Some(format!("/system.slice/{UNIT}"));
                    })
                }),
                false,
                UserScopeCheck::NotConfirmed(Question::NoUnit),
                format!("unit {UNIT} is not in this user's systemd user manager"),
            ),
            (
                Tree::new(),
                Some(|tree| tree.with_unit(|unit| unit.delegate = Some(false))),
                false,
                UserScopeCheck::NotConfirmed(Question::NotDelegated),
                format!("unit {UNIT} does not have Delegate=yes"),
            ),
            (
                Tree::new(),
                Some(|tree| {
                    tree.with_unit(|unit| {
                        unit.delegate_controllers = Some(vec![
                            "cpu".to_string(),
                            "memory".to_string(),
                            "pids".to_string(),
                        ]);
                    })
                }),
                true,
                UserScopeCheck::NotConfirmed(Question::Controllers),
                format!("unit {UNIT} does not delegate io"),
            ),
            (
                fresh(&|tree| {
                    tree.file(
                        &tree.unit_relative(),
                        "cgroup.subtree_control",
                        "memory pids\n",
                    );
                }),
                Some(Tree::delegated),
                false,
                UserScopeCheck::SubtreeNotEnabled,
                format!("{unit} does not enable cpu for the cgroups below it"),
            ),
            (
                fresh(&|tree| {
                    tree.file(
                        &tree.unit_relative(),
                        "cgroup.subtree_control",
                        "cpu memory pids\n",
                    );
                }),
                Some(Tree::delegated),
                true,
                UserScopeCheck::SubtreeNotEnabled,
                format!("{unit} does not enable io for the cgroups below it"),
            ),
            (
                fresh(&|tree| {
                    tree.file(&tree.unit_relative(), "cpu.weight", "200\n");
                }),
                Some(Tree::delegated),
                false,
                UserScopeCheck::CpuWeight,
                format!(
                    "unit {UNIT} has cpu.weight 200, above the default 100, so its launches \
                     together would outweigh the owner's other processes"
                ),
            ),
            (
                fresh(&|tree| {
                    std::fs::remove_file(tree.unit_path().join("cpu.weight")).unwrap();
                }),
                Some(Tree::delegated),
                false,
                UserScopeCheck::CpuWeight,
                format!("could not read {unit}/cpu.weight"),
            ),
            (
                fresh(&|tree| {
                    std::fs::remove_file(tree.leaf_path().join("cgroup.controllers")).unwrap();
                    std::fs::remove_file(tree.leaf_path().join("cgroup.type")).unwrap();
                    std::fs::remove_dir(tree.leaf_path()).unwrap();
                }),
                Some(Tree::delegated),
                false,
                UserScopeCheck::Leaf,
                format!("{leaf} does not exist"),
            ),
            (
                fresh(&|tree| {
                    tree.file(
                        &format!("{}/launches", tree.unit_relative()),
                        "cgroup.controllers",
                        "memory\n",
                    );
                }),
                Some(Tree::delegated),
                false,
                UserScopeCheck::LeafControllers,
                format!("{leaf} does not list pids,cpu"),
            ),
        ];
        for (case_tree, answer, io, check, reason) in cases {
            // Every case's paths are spelled for `tree`; re-root them to the case's own tree.
            let reason = reason.replace(
                &tree.mount().display().to_string(),
                &case_tree.mount().display().to_string(),
            );
            let facts = case_tree.facts(answer.map(|answer| answer(&case_tree)));
            assert_eq!(case_tree.not_used(&facts, io), (check, reason));
        }
    }

    #[test]
    fn a_cgroup_or_leaf_of_another_uid_declines() {
        let tree = Tree::new();
        let uid = euid();
        let mut facts = tree.facts(Some(tree.delegated()));
        let read = facts.cgroup.as_mut().expect("read");
        read.owner = Some(uid + 1);
        assert_eq!(
            tree.not_used(&facts, false),
            (
                UserScopeCheck::CgroupNotOwned,
                format!("{} is not owned by uid {uid}", tree.unit_path().display())
            )
        );
        let mut facts = tree.facts(Some(tree.delegated()));
        facts.cgroup.as_mut().expect("read").leaf_owner = None;
        assert_eq!(
            tree.not_used(&facts, false),
            (
                UserScopeCheck::Leaf,
                format!("{} is not owned by uid {uid}", tree.leaf_path().display())
            )
        );
        // Facts read for another cgroup than the answer names are no facts at all.
        let mut facts = tree.facts(Some(tree.delegated()));
        facts.cgroup.as_mut().expect("read").path = PathBuf::from("/elsewhere");
        assert_eq!(
            tree.not_used(&facts, false).0,
            UserScopeCheck::CgroupNotOwned
        );
    }

    #[test]
    fn reading_the_unit_cgroup_writes_nothing_and_reads_no_procs() {
        let tree = Tree::new();
        let before: Vec<(PathBuf, String)> = walk(tree.mount());
        let read = read_unit_cgroup(tree.unit_path());
        assert_eq!(read.owner, Some(euid()));
        assert_eq!(read.cpu_weight.as_deref(), Some("100\n"));
        assert!(read.leaf_exists);
        assert_eq!(walk(tree.mount()), before);
    }

    fn walk(root: &Path) -> Vec<(PathBuf, String)> {
        let mut entries = Vec::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(path) = pending.pop() {
            if path.is_dir() {
                for entry in std::fs::read_dir(&path).expect("read_dir").flatten() {
                    pending.push(entry.path());
                }
                entries.push((path, String::new()));
            } else {
                let contents = std::fs::read_to_string(&path).unwrap_or_default();
                entries.push((path, contents));
            }
        }
        entries.sort();
        entries
    }

    /// A user manager that records every attach and, when it agrees, moves this process into the
    /// leaf by changing what `/proc/self/cgroup` reads.
    struct FakeUserManager {
        calls: RefCell<Vec<(String, String, Vec<u32>)>>,
        reply: Result<(), AttachFailure>,
        /// The `0::` path after a successful attach; `None` leaves the process where it was.
        moves_to: Option<String>,
        current: RefCell<String>,
        adopts: RefCell<usize>,
    }

    impl FakeUserManager {
        fn new(reply: Result<(), AttachFailure>, moves_to: Option<String>) -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                reply,
                moves_to,
                current: RefCell::new("0::/user.slice/elsewhere.scope\n".to_string()),
                adopts: RefCell::new(0),
            }
        }
    }

    impl JoinHost for FakeUserManager {
        fn attach(&self, unit: &str, subcgroup: &str, pids: &[u32]) -> Result<(), AttachFailure> {
            self.calls
                .borrow_mut()
                .push((unit.to_string(), subcgroup.to_string(), pids.to_vec()));
            if let Some(path) = &self.moves_to {
                *self.current.borrow_mut() = format!("0::{path}\n");
            }
            self.reply.clone()
        }

        fn proc_self_cgroup(&self) -> Option<String> {
            Some(self.current.borrow().clone())
        }

        fn adopt(&self, facts: &parent::ParentFacts, declares_io_limit: bool) -> ParentAdoption {
            *self.adopts.borrow_mut() += 1;
            parent::adopt_parent_without_exit_hook(facts, declares_io_limit)
        }
    }

    fn soon() -> std::time::Instant {
        std::time::Instant::now() + Duration::from_millis(200)
    }

    #[test]
    fn a_confirmed_unit_is_attached_and_adopted_as_the_parent() {
        let tree = Tree::new();
        let pid = std::process::id();
        let pids = [pid, 4_000_001, 4_000_002];
        let manager = FakeUserManager::new(
            Ok(()),
            Some(format!("{}/{USER_SCOPE_LEAF}", tree.unit_relative())),
        );
        let outcome = join(
            &tree.facts(Some(tree.delegated())),
            euid(),
            tree.mount(),
            true,
            &pids,
            &manager,
            soon(),
        );
        let own = tree.unit_path().join(format!("murmur-{pid}-p"));
        assert_eq!(outcome, JoinOutcome::Joined(own.clone()));
        assert_eq!(
            manager.calls.borrow().as_slice(),
            &[(UNIT.to_string(), "/launches".to_string(), pids.to_vec())]
        );
        assert!(own.is_dir());
        assert!(tree.leaf_path().is_dir());
        assert!(tree.unit_path().join("holder").is_dir());
        // No control file of the unit or the leaf was written.
        assert_eq!(
            std::fs::read_to_string(tree.unit_path().join("cgroup.subtree_control")).unwrap(),
            "cpu io memory pids\n"
        );
        assert!(!tree.leaf_path().join("cgroup.procs").exists());
        assert_eq!(
            std::fs::read_to_string(tree.unit_path().join("holder/cgroup.procs")).unwrap(),
            ""
        );
    }

    #[test]
    fn a_unit_that_fails_a_check_sends_nothing() {
        let tree = Tree::new();
        for facts in [
            tree.facts(Some(tree.with_unit(|unit| unit.delegate = Some(false)))),
            tree.facts(None),
            UserScopeFacts {
                setting: Some("murmur-x.service".to_string()),
                ..tree.facts(Some(tree.delegated()))
            },
        ] {
            let manager = FakeUserManager::new(Ok(()), None);
            let outcome = join(&facts, euid(), tree.mount(), false, &[1], &manager, soon());
            assert!(
                matches!(outcome, JoinOutcome::NotUsed { .. }),
                "{outcome:?}"
            );
            assert!(manager.calls.borrow().is_empty());
            assert_eq!(*manager.adopts.borrow(), 0);
        }
    }

    #[test]
    fn a_refused_attach_is_not_used_with_its_error() {
        let tree = Tree::new();
        let manager = FakeUserManager::new(
            Err(AttachFailure::Refused(
                "org.freedesktop.DBus.Error.AccessDenied: no".to_string(),
            )),
            None,
        );
        let outcome = join(
            &tree.facts(Some(tree.delegated())),
            euid(),
            tree.mount(),
            false,
            &[std::process::id()],
            &manager,
            soon(),
        );
        assert_eq!(
            outcome,
            JoinOutcome::NotUsed {
                unit: UNIT.to_string(),
                check: UserScopeCheck::AttachRefused,
                reason: format!(
                    "the systemd user manager refused to attach this launch to {UNIT}: \
                     org.freedesktop.DBus.Error.AccessDenied: no"
                ),
            }
        );
        assert_eq!(manager.calls.borrow().len(), 1);
        assert_eq!(*manager.adopts.borrow(), 0);
    }

    #[test]
    fn an_attach_that_never_lands_is_not_used_at_the_deadline() {
        let tree = Tree::new();
        for reply in [Ok(()), Err(AttachFailure::AnswerLost)] {
            let manager = FakeUserManager::new(reply.clone(), None);
            let started = std::time::Instant::now();
            let outcome = join(
                &tree.facts(Some(tree.delegated())),
                euid(),
                tree.mount(),
                false,
                &[std::process::id()],
                &manager,
                started + Duration::from_millis(100),
            );
            assert!(started.elapsed() >= Duration::from_millis(100));
            assert_eq!(
                outcome,
                JoinOutcome::NotUsed {
                    unit: UNIT.to_string(),
                    check: UserScopeCheck::NotAttached,
                    reason: format!(
                        "the systemd user manager did not attach this launch to {UNIT} within 30 s"
                    ),
                },
                "{reply:?}"
            );
            assert_eq!(*manager.adopts.borrow(), 0);
        }
        // A lost answer whose move landed anyway is used.
        let manager = FakeUserManager::new(
            Err(AttachFailure::AnswerLost),
            Some(format!("{}/{USER_SCOPE_LEAF}", tree.unit_relative())),
        );
        let outcome = join(
            &tree.facts(Some(tree.delegated())),
            euid(),
            tree.mount(),
            false,
            &[std::process::id()],
            &manager,
            soon(),
        );
        assert!(matches!(outcome, JoinOutcome::Joined(_)), "{outcome:?}");
    }

    #[test]
    fn an_attached_launch_whose_parent_is_declined_is_not_used() {
        let tree = Tree::new();
        let manager = FakeUserManager::new(
            Ok(()),
            Some(format!("{}/{USER_SCOPE_LEAF}", tree.unit_relative())),
        );
        // The facts say the unit enables io, but by the time the launch is attached it does not.
        let facts = tree.facts(Some(tree.delegated()));
        tree.file(
            &tree.unit_relative(),
            "cgroup.subtree_control",
            "cpu memory pids\n",
        );
        let outcome = join(
            &facts,
            euid(),
            tree.mount(),
            true,
            &[std::process::id()],
            &manager,
            soon(),
        );
        assert_eq!(
            outcome,
            JoinOutcome::NotUsed {
                unit: UNIT.to_string(),
                check: UserScopeCheck::Declined,
                reason: format!(
                    "this launch was attached to {}, but {UNIT}'s cgroup was declined as its \
                     delegated parent: parent does not enable io",
                    tree.leaf_path().display()
                ),
            }
        );
        assert_eq!(*manager.adopts.borrow(), 1);
    }

    #[test]
    fn the_attach_bound_is_the_transient_scope_move_bound() {
        assert_eq!(USER_SCOPE_ATTACH_DEADLINE, Duration::from_secs(30));
        assert_eq!(
            super::super::display_bound(USER_SCOPE_ATTACH_DEADLINE),
            "30 s"
        );
    }

    #[test]
    fn the_service_setup_and_removal_texts() {
        assert_eq!(
            setup_text(
                "capsules.service",
                "/sys/fs/cgroup",
                &["memory", "pids", "cpu", "io"]
            )
            .expect("setup"),
            "mkdir -p ~/.config/systemd/user && printf '%s\\n' '[Unit]\n\
             Description=Persistent delegated cgroup for mur launches\n\
             [Service]\n\
             Delegate=yes\n\
             TasksMax=infinity\n\
             ExecStart=/bin/sh -c \"C=/sys/fs/cgroup$$(cut -d: -f3 /proc/self/cgroup); mkdir -p \
             $$C/holder $$C/launches && echo $$$$ > $$C/holder/cgroup.procs && echo +memory +pids \
             +cpu +io > $$C/cgroup.subtree_control && exec sleep infinity\"\n\
             [Install]\n\
             WantedBy=default.target' > ~/.config/systemd/user/capsules.service\n\
             systemctl --user daemon-reload && systemctl --user enable --now capsules.service"
        );
        assert!(setup_text(
            "capsules.service",
            "/sys/fs/cgroup",
            &["memory", "pids", "cpu"]
        )
        .expect("setup")
        .contains("echo +memory +pids +cpu > $$C/cgroup.subtree_control"));
        assert_eq!(
            removal_text("capsules.service").as_deref(),
            Some(
                "systemctl --user disable --now capsules.service && rm \
                 ~/.config/systemd/user/capsules.service && systemctl --user daemon-reload"
            )
        );
    }

    #[test]
    fn the_scope_setup_and_removal_texts() {
        assert_eq!(
            setup_text(
                "capsules.scope",
                "/sys/fs/cgroup",
                &["memory", "pids", "cpu", "io"]
            )
            .as_deref(),
            Some(
                "systemd-run --user --scope --unit=capsules.scope -p Delegate=yes -p \
                 TasksMax=infinity sh -c 'C=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); \
                 mkdir -p \"$C/holder\" \"$C/launches\" && echo $$ > \"$C/holder/cgroup.procs\" \
                 && echo \"+memory +pids +cpu +io\" > \"$C/cgroup.subtree_control\" && exec sleep \
                 infinity' > /dev/null 2>&1 &"
            )
        );
        assert!(setup_text(
            "capsules.scope",
            "/sys/fs/cgroup",
            &["memory", "pids", "cpu"]
        )
        .expect("setup")
        .contains("echo \"+memory +pids +cpu\" >"));
        assert_eq!(
            removal_text("capsules.scope").as_deref(),
            Some("systemctl --user stop capsules.scope")
        );
        assert_eq!(setup_text("capsules.slice", "/sys/fs/cgroup", &[]), None);
        assert_eq!(removal_text("capsules"), None);
    }
}
