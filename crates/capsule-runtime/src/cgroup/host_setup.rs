//! Which host setup this process is in, and how a launch here would get its cgroup scope.
//!
//! [`read_host_facts`] reads what a launch's scope depends on — this process's cgroup, the
//! delegated parent above it ([`super::parent::ParentFacts`]), whether a session bus is reachable,
//! the systemd user manager's delegated controllers, its read-only answers about the candidate
//! cgroups ([`super::unit_delegation`]) and the open-file limit — with no privilege, no write and
//! no move. [`diagnose`] turns them into a [`LaunchHostReport`]:
//! the setup, where a launch would take its scope from, whether that works, and when it does not,
//! the cause found here and the commands that fix it. `mur doctor` prints the report
//! ([`render_launch_host`]); a launch refused with `E-RUN-012` names the same cause and carries
//! the same fix ([`refusal_cause_and_fix`]).
//!
//! The facts are read once per process, before it moves anywhere ([`super::launch_host_facts`]),
//! so a refusal that comes after the process moved into a scope still describes where it started.

#[cfg(target_os = "linux")]
use std::ffi::OsStr;
#[cfg(target_os = "linux")]
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
use super::parent::{self, DeclineCheck, OwnScopeCheck, ParentFacts};
#[cfg(target_os = "linux")]
use super::unit_delegation::{self, Ask, Question, UnitAnswer};
#[cfg(target_os = "linux")]
use super::user_scope::{self, UserScopeDecision, UserScopeFacts};
#[cfg(target_os = "linux")]
use super::{missing_controllers, REQUIRED_CONTROLLERS};

/// The docs section the delegated-parent fixes cite.
#[cfg(target_os = "linux")]
const URL_PARENT: &str = murmur_artifact::docs_reference_url!("resource-limits/#delegated-parent");

/// The docs section the delegated-scope warning cites.
#[cfg(target_os = "linux")]
pub(super) const URL_SCOPE: &str =
    murmur_artifact::docs_reference_url!("resource-limits/#delegated-scope");

/// The docs section the persistent user scope's warnings and doctor lines cite.
pub(super) const URL_USER_SCOPE: &str =
    murmur_artifact::docs_reference_url!("resource-limits/#persistent-user-scope");

/// What `mur doctor`'s `delegated scope:` line and `E-RUN-012`'s decline clause append when
/// starting `mur` in a delegated user scope would get that scope adopted ([`scope_hint`]).
pub const HINT_DELEGATED_SCOPE: &str = "start mur with systemd-run --user --scope -p Delegate=yes \
     <mur command> to have its scope adopted";

/// The controllers a report names, in the order it names them.
const NAMED_CONTROLLERS: &[&str] = &["memory", "pids", "cpu", "io"];

/// `E-RUN-012`'s fix for a process in a systemd user manager's tree when no cause particular to
/// this host was found.
#[cfg(target_os = "linux")]
const FIX_GENERIC: &str = concat!(
    "the systemd user unit `mur` runs under needs `Delegate=yes` for memory, pids, cpu and io \
     \u{2014} see ",
    murmur_artifact::docs_reference_url!("resource-limits/#platform-behavior")
);

/// `E-RUN-012`'s fix when no cause particular to this host was found, for a process outside a
/// systemd user manager's tree and a system unit, and off Linux.
pub(super) const FIX_ANY: &str = concat!(
    "`mur` needs a cgroup delegated to its uid with memory, pids, cpu and io: `Delegate=yes` on \
     the systemd unit it runs in, or a session bus to a systemd user manager that delegates them \
     \u{2014} see ",
    murmur_artifact::docs_reference_url!("resource-limits/#platform-behavior")
);

/// The soft open-file limit below which `mur doctor` warns with `W-RUN-016`: the value the fix it
/// prints sets, so applying the fix silences the warning.
pub const OPEN_FILES_FLOOR: u64 = 65_536;

#[cfg(target_os = "linux")]
const FIX_NO_CGROUP_V2: &str = concat!(
    "boot the host with the cgroup v2 unified hierarchy (systemd.unified_cgroup_hierarchy=1 on \
     the kernel command line) \u{2014} see ",
    murmur_artifact::docs_reference_url!("resource-limits/#platform-behavior")
);

#[cfg(target_os = "linux")]
const FIX_USER_MANAGER: &str = concat!(
    "give the systemd user manager memory, pids, cpu and io to delegate (see ",
    murmur_artifact::docs_reference_url!("resource-limits/#platform-behavior"),
    "), then restart it \u{2014} the restart ends this user's running processes; on a desktop, \
     log out and back in instead:\n",
    "    sudo mkdir -p /etc/systemd/system/user@.service.d\n",
    "    printf \"[Service]\\nDelegate=memory pids cpu io\\n\" | sudo tee \
     /etc/systemd/system/user@.service.d/delegate.conf\n",
    "    sudo systemctl daemon-reload && sudo systemctl restart user@$(id -u).service && sudo \
     loginctl enable-linger $(whoami)"
);

#[cfg(target_os = "linux")]
const FIX_LINGER: &str = concat!(
    "start a systemd user manager for this user, then log in again (see ",
    murmur_artifact::docs_reference_url!("resource-limits/#platform-behavior"),
    "):\n",
    "    sudo loginctl enable-linger $(whoami)"
);

#[cfg(target_os = "linux")]
const FIX_NO_BUS: &str = concat!(
    "start mur from a login that reaches the systemd user manager's session bus (an ssh or \
     desktop login sets DBUS_SESSION_BUS_ADDRESS or $XDG_RUNTIME_DIR/bus; su and sudo do not), \
     or run the launcher in a system unit with Delegate=yes \u{2014} see ",
    murmur_artifact::docs_reference_url!("resource-limits/#delegated-parent")
);

/// Which host setup this process runs in, read from its own cgroup path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum HostSetup {
    /// `/proc/self/cgroup` has no `0::` line.
    NoCgroupV2,
    /// The path has a `user@<digits>.service` component: a process of a systemd user manager.
    UserManager,
    /// `/user.slice/user-<n>.slice/session-<x>.scope[/…]`: a login session's scope.
    LoginSession,
    /// `/system.slice/<name>[/…]`: a system unit.
    SystemUnit,
    /// Any other path.
    Other,
    /// Not Linux: no cgroup scope is needed.
    NotLinux,
}

/// Where a launch here would take its cgroup scope from, in the order a launch tries them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScopeSource {
    /// The delegated parent this process sits in is adopted.
    DelegatedParent,
    /// This process's own cgroup, a delegated scope the systemd user manager confirms, is adopted.
    DelegatedScope,
    /// The launch is attached to the persistent user scope `cgroup.user_scope` names, whose cgroup
    /// is adopted as its delegated parent.
    UserScope,
    /// The systemd user manager is asked for a transient scope over the session bus.
    UserManager,
    /// The scope is built under this process's own cgroup.
    OwnCgroup,
    /// No delegated cgroup is reachable.
    None,
}

/// Whether the route a launch here takes suits a burst of launches, by the scope source of a
/// ready report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum BurstRoute {
    /// Every launch builds under the delegated parent, with no request to the systemd user
    /// manager: suits a burst.
    DelegatedParent,
    /// `mur` alone in its own delegated user scope ([`ScopeSource::DelegatedScope`]): one
    /// `systemd-run --user --scope` per launch, which a burst makes fail in `systemd-run` itself.
    PerLaunchScope,
    /// Every launch is attached to the persistent user scope by one request to the systemd user
    /// manager, with no scope of its own: suits a burst.
    UserScope,
    /// Every launch asks the systemd user manager for a transient scope of its own: slower in a
    /// burst than a delegated parent.
    UserManager,
}

/// The delegated parent check: the cgroup above this process's and whether a launch adopts it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DelegatedParentReport {
    /// The parent's absolute path under the cgroup2 mount, no trailing slash; `null` when this
    /// process's cgroup has no parent or there is no cgroup v2 hierarchy.
    pub path: Option<String>,
    /// The uid owning the parent; `null` when there is none or it could not be read.
    pub owner: Option<u32>,
    /// The parent's `cgroup.subtree_control`, as listed.
    pub subtree_control: Vec<String>,
    /// Whether a launch adopts the parent.
    pub adopts: bool,
    /// Why it does not; `null` when it does.
    pub reason: Option<String>,
    /// What the systemd user manager answered about the parent; `null` when it was not asked: the
    /// owner showed a delegation boundary, an earlier check failed, or the parent is not strictly
    /// below `user@<euid>.service` or is named `murmur-*`.
    pub systemd_answer: Option<SystemdAnswerReport>,
    /// The `murmur-<pid>-p` directories directly under the parent whose pid has no process: the
    /// leftovers of launches killed before their exit hook ran, which `mur cgroup sweep` removes.
    /// Absolute paths, sorted; empty when there are none or the parent cannot be read.
    pub stale_cgroups: Vec<String>,
}

/// What the systemd user manager answered about a candidate cgroup.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SystemdAnswerReport {
    /// The unit of that name the user manager has loaded; `null` when it has none or did not
    /// answer.
    pub unit: Option<String>,
    /// The unit's `Delegate`; `null` when there is no unit or it could not be read.
    pub delegate: Option<bool>,
    /// The unit's `DelegateControllers`, as answered; empty when there is no unit or it could not
    /// be read.
    pub delegate_controllers: Vec<String>,
    /// Whether the answer confirms the cgroup as a unit of this uid's user manager with
    /// `Delegate=yes` and every controller the capsule needs.
    pub confirms: bool,
    /// The first question the answer fails; `null` when it confirms.
    pub failed: Option<String>,
}

/// The delegated scope check: this process's own cgroup and whether a launch adopts it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DelegatedScopeReport {
    /// The cgroup's absolute path under the cgroup2 mount, no trailing slash.
    pub path: Option<String>,
    /// The uid owning it; `null` when it could not be read.
    pub owner: Option<u32>,
    /// Whether a launch adopts it.
    pub adopts: bool,
    /// Why it does not; `null` when it does.
    pub reason: Option<String>,
    /// [`HINT_DELEGATED_SCOPE`] when it applies; `null` otherwise.
    pub hint: Option<String>,
    /// What the systemd user manager answered about it; `null` when it was not asked.
    pub systemd_answer: Option<SystemdAnswerReport>,
    /// Whether the cgroup lies strictly below `user@<euid>.service`, which with
    /// [`Self::in_system_unit`] and [`Self::hint`] decides whether `mur doctor` prints the
    /// `delegated scope:` line.
    #[serde(skip)]
    pub in_user_manager: bool,
    /// Whether the cgroup is a system unit ([`parent::in_system_unit`]), whose answer is the
    /// systemd system manager's.
    #[serde(skip)]
    pub in_system_unit: bool,
}

/// The persistent user scope check: the unit `cgroup.user_scope` names and whether a launch is
/// attached to it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct UserScopeReport {
    /// The configured unit; `null` when `cgroup.user_scope` is not set.
    pub unit: Option<String>,
    /// The unit's cgroup, absolute under the cgroup2 mount; `null` when the systemd user manager
    /// named none.
    pub cgroup: Option<String>,
    /// `<cgroup>/launches`, the leaf a launch is attached to; `null` when `cgroup` is.
    pub leaf: Option<String>,
    /// Whether a launch is attached to the unit.
    pub adopts: bool,
    /// Why it is not: the first failed check, or `not needed: …` when another route adopts a
    /// cgroup first; `null` when it is attached or the setting is off.
    pub reason: Option<String>,
    /// What the systemd user manager answered about the unit; `null` when it was not asked.
    pub systemd_answer: Option<SystemdAnswerReport>,
    /// The commands that install the unit once; `null` when the setting is off, the name is not
    /// a `.service` or `.scope` or starts with `murmur-`, or the unit is used.
    pub setup: Option<String>,
    /// The command that removes it; `null` when the setting is off or the name is not a
    /// `.service` or `.scope` or starts with `murmur-`.
    pub remove: Option<String>,
}

impl UserScopeReport {
    /// The report when `cgroup.user_scope` is not set.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn not_configured() -> Self {
        Self {
            unit: None,
            cgroup: None,
            leaf: None,
            adopts: false,
            reason: None,
            systemd_answer: None,
            setup: None,
            remove: None,
        }
    }

    /// Whether another route adopts a cgroup first, so the unit is not needed.
    fn not_needed(&self) -> Option<&str> {
        self.reason.as_deref()?.strip_prefix(NOT_NEEDED)
    }
}

/// How [`UserScopeReport::reason`] starts when another route adopts a cgroup first.
const NOT_NEEDED: &str = "not needed: ";

/// `mur doctor`'s `W-RUN-020` for a configured `cgroup.user_scope` a launch here is not attached
/// to: the warning's one-line message and its `Fix:` text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnusedUserScopeWarning {
    /// The warning's headline, naming the unit and why it is not used.
    pub message: String,
    /// What to do about it.
    pub fix: String,
}

/// The `W-RUN-020` warning for `report`: `Some` when `cgroup.user_scope` is set and a launch here
/// is not attached to the unit, for any reason but another route adopting a cgroup first.
#[must_use]
pub fn unused_user_scope_warning(report: &LaunchHostReport) -> Option<UnusedUserScopeWarning> {
    let scope = report.user_scope.as_ref()?;
    let unit = scope.unit.as_deref()?;
    if scope.adopts || scope.not_needed().is_some() {
        return None;
    }
    let link = murmur_artifact::diagnostic_link(murmur_artifact::W_RUN_020);
    Some(UnusedUserScopeWarning {
        message: format!(
            "cgroup.user_scope names {unit}, but a launch here is not attached to it: {}",
            scope.reason.as_deref().unwrap_or_default()
        ),
        fix: format!(
            "install it once as mur doctor prints, or remove cgroup.user_scope \u{2014} see {link}"
        ),
    })
}

/// The systemd user manager's cgroup, when it exists.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct UserManagerReport {
    /// Its absolute path under the cgroup2 mount.
    pub cgroup: String,
    /// Its `cgroup.controllers`, as listed: what it can delegate to the scopes it creates.
    pub controllers: Vec<String>,
}

/// `RLIMIT_NOFILE`, soft and hard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub struct OpenFiles {
    /// The soft limit; `null` for unlimited or unreadable.
    pub soft: Option<u64>,
    /// The hard limit; `null` for unlimited or unreadable.
    pub hard: Option<u64>,
    /// Whether `getrlimit` answered: with it, `None` above means unlimited.
    #[serde(skip)]
    pub read: bool,
}

impl OpenFiles {
    /// Whether the soft limit was read, is finite and is below [`OPEN_FILES_FLOOR`].
    #[must_use]
    pub fn is_low(&self) -> bool {
        self.read && self.soft.is_some_and(|soft| soft < OPEN_FILES_FLOOR)
    }
}

/// `mur doctor`'s `W-RUN-016` for a low open-file limit: the warning's one-line message and its
/// `Fix:` text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenFilesWarning {
    /// The warning's headline, naming the soft and hard limits.
    pub message: String,
    /// Where to raise the limit; names `ulimit -n` as a fix only when the hard limit allows it.
    pub fix: String,
}

/// The `W-RUN-016` warning for `open_files`, `None` unless [`OpenFiles::is_low`].
#[must_use]
pub fn open_files_warning(open_files: &OpenFiles) -> Option<OpenFilesWarning> {
    let soft = open_files.soft.filter(|_| open_files.is_low())?;
    let hard = show_limit(open_files.hard);
    let link = murmur_artifact::diagnostic_link(murmur_artifact::W_RUN_016);
    let message = format!(
        "the open-file limit here is {soft} (hard {hard}), below {OPEN_FILES_FLOOR}: a launcher \
         started with it runs out of file descriptors with a few hundred capsules in flight"
    );
    let fix = if open_files.hard.is_none_or(|hard| hard >= OPEN_FILES_FLOOR) {
        format!(
            "raise it where the launcher starts: LimitNOFILE={OPEN_FILES_FLOOR} in its systemd \
             unit, or ulimit -n {OPEN_FILES_FLOOR} in its shell \u{2014} see {link}"
        )
    } else {
        format!(
            "raise it where the launcher starts: LimitNOFILE={OPEN_FILES_FLOOR} in its systemd \
             unit; ulimit -n {OPEN_FILES_FLOOR} needs a hard limit of at least \
             {OPEN_FILES_FLOOR}, and this one is {hard} \u{2014} see {link}"
        )
    };
    Some(OpenFilesWarning { message, fix })
}

/// `mur doctor`'s `W-RUN-018` for `mur` alone in a delegated user scope of its own: the
/// warning's one-line message and its `Fix:` text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BurstWarning {
    /// The warning's headline.
    pub message: String,
    /// The `systemd-run` line that starts a launcher in one delegated user scope.
    pub fix: String,
}

/// The `W-RUN-018` warning for `report`, `None` unless its [`LaunchHostReport::burst_route`] is
/// [`BurstRoute::PerLaunchScope`].
#[must_use]
pub fn burst_warning(report: &LaunchHostReport) -> Option<BurstWarning> {
    if report.burst_route != Some(BurstRoute::PerLaunchScope) {
        return None;
    }
    let command = report.burst_command.as_deref().unwrap_or_default();
    let link = murmur_artifact::diagnostic_link(murmur_artifact::W_RUN_018);
    Some(BurstWarning {
        message: "mur doctor runs alone in a delegated user scope: one systemd-run --user --scope \
                  per launch serves one launch, and a burst of them fails in systemd-run itself"
            .to_string(),
        fix: format!(
            "start the launcher once in one delegated user scope, so every launch adopts it as \
             its delegated parent: {command} \u{2014} see {link}"
        ),
    })
}

/// A limit as the reports show it: the number, or `unlimited` for `RLIM_INFINITY`.
fn show_limit(limit: Option<u64>) -> String {
    limit.map_or_else(|| "unlimited".to_string(), |n| n.to_string())
}

/// What [`diagnose`] found: `mur doctor --json`'s `cgroup_host`, and the lines of `mur doctor`'s
/// `Cgroup scope` block ([`render_launch_host`]). Serialized keys keep the field order.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LaunchHostReport {
    /// Which host setup this process runs in.
    pub setup: HostSetup,
    /// This process's cgroup path from `/proc/self/cgroup`, relative to the visible root;
    /// `null` without a cgroup v2 hierarchy and off Linux.
    pub cgroup: Option<String>,
    /// The unit the setup names (`user@1000.service`, `session-3.scope`, the system unit);
    /// `null` for the other setups.
    pub unit: Option<String>,
    /// This process's effective uid; `null` off Linux.
    pub euid: Option<u32>,
    /// Where a launch would take its scope from.
    pub scope_source: ScopeSource,
    /// Whether a launch would get its scope from there.
    pub ready: bool,
    /// Whether the route a launch here takes suits a burst; `null` when not ready, for the
    /// own-cgroup and no-cgroup sources, and off Linux.
    pub burst_route: Option<BurstRoute>,
    /// The one `systemd-run` line that starts a launcher in one delegated user scope, which every
    /// launch it starts adopts as its delegated parent; `Some` for [`BurstRoute::PerLaunchScope`]
    /// and [`BurstRoute::UserManager`].
    #[serde(skip)]
    pub burst_command: Option<String>,
    /// The delegated parent check; `null` off Linux.
    pub delegated_parent: Option<DelegatedParentReport>,
    /// The delegated scope check; `null` off Linux, without a cgroup v2 hierarchy, and when the
    /// delegated parent is adopted.
    pub delegated_scope: Option<DelegatedScopeReport>,
    /// The persistent user scope check; `null` off Linux and without a cgroup v2 hierarchy.
    pub user_scope: Option<UserScopeReport>,
    /// This process's own `cgroup.controllers`, as listed.
    pub own_controllers: Vec<String>,
    /// Whether a session bus is reachable, by the lookup a launch's systemd request makes.
    pub session_bus: bool,
    /// The systemd user manager's cgroup; `null` when it does not exist.
    pub user_manager: Option<UserManagerReport>,
    /// The controllers [`Self::cause`] names as missing, in the order memory, pids, cpu, io;
    /// empty when ready.
    pub missing: Vec<String>,
    /// Why a launch here gets no scope; `null` when ready.
    pub cause: Option<String>,
    /// The commands that fix it: one sentence line, then each command on its own line indented
    /// four spaces; `null` when ready.
    pub fix: Option<String>,
    /// The open-file limit.
    pub open_files: OpenFiles,
}

impl LaunchHostReport {
    /// The report off Linux, where no cgroup scope is needed.
    #[cfg(any(not(target_os = "linux"), test))]
    pub(super) fn not_linux() -> Self {
        Self {
            setup: HostSetup::NotLinux,
            cgroup: None,
            unit: None,
            euid: None,
            scope_source: ScopeSource::None,
            ready: true,
            burst_route: None,
            burst_command: None,
            delegated_parent: None,
            delegated_scope: None,
            user_scope: None,
            own_controllers: Vec::new(),
            session_bus: false,
            user_manager: None,
            missing: Vec::new(),
            cause: None,
            fix: None,
            open_files: OpenFiles::default(),
        }
    }

    /// The setup as `mur doctor` and the causes word it.
    fn setup_label(&self) -> String {
        let unit = self.unit.as_deref().unwrap_or_default();
        match self.setup {
            HostSetup::UserManager => format!("systemd user manager ({unit})"),
            HostSetup::LoginSession => format!("login session ({unit})"),
            HostSetup::SystemUnit => format!("system unit ({unit})"),
            HostSetup::Other => format!("cgroup {}", self.cgroup.as_deref().unwrap_or_default()),
            HostSetup::NoCgroupV2 => "no cgroup v2 unified hierarchy".to_string(),
            HostSetup::NotLinux => "not Linux".to_string(),
        }
    }
}

/// The lines `mur doctor` prints for `report` inside its `Cgroup scope` block, after the
/// `cgroup scope:` line, without the block's indentation: `host setup:`, `delegated parent:`,
/// `stale cgroups:` when there are any, `delegated scope:` when this process's cgroup is below
/// `user@<euid>.service` or the hint applies, `bursts:` when the report has a
/// [`LaunchHostReport::burst_route`] (its [`LaunchHostReport::burst_command`] on the next line,
/// indented four spaces, for the routes that do not suit a burst), `open files:`, and when not
/// ready `cause:` and `fix:`, the fix's command lines following it with their own four-space
/// indentation. Off Linux only the `host setup:` line.
#[must_use]
pub fn render_launch_host(report: &LaunchHostReport) -> Vec<String> {
    if report.setup == HostSetup::NotLinux {
        return vec!["host setup: not Linux \u{2014} no cgroup scope is needed".to_string()];
    }
    let how = match report.scope_source {
        ScopeSource::DelegatedParent => format!(
            "a launch adopts the delegated parent {}",
            report
                .delegated_parent
                .as_ref()
                .and_then(|parent| parent.path.as_deref())
                .unwrap_or_default()
        ),
        ScopeSource::DelegatedScope => format!(
            "a launch adopts mur's own delegated scope {}",
            report
                .delegated_scope
                .as_ref()
                .and_then(|scope| scope.path.as_deref())
                .unwrap_or_default()
        ),
        ScopeSource::UserScope => {
            let scope = report.user_scope.as_ref();
            format!(
                "a launch is attached to the persistent user scope {} ({})",
                scope
                    .and_then(|scope| scope.unit.as_deref())
                    .unwrap_or_default(),
                scope
                    .and_then(|scope| scope.leaf.as_deref())
                    .unwrap_or_default()
            )
        }
        ScopeSource::UserManager => format!(
            "a launch asks the systemd user manager for a scope; it delegates {}",
            report
                .user_manager
                .as_ref()
                .map(|manager| named_or_none(&manager.controllers))
                .unwrap_or_else(|| "no controllers".to_string())
        ),
        ScopeSource::OwnCgroup => format!(
            "a launch builds under mur's own cgroup, delegated to uid {}",
            report.euid.unwrap_or_default()
        ),
        ScopeSource::None => "no delegated cgroup is reachable".to_string(),
    };
    let mut lines = vec![format!(
        "host setup: {} \u{2014} {how}",
        report.setup_label()
    )];
    if let Some(parent) = &report.delegated_parent {
        lines.push(match (&parent.reason, &parent.path) {
            (None, Some(path)) => format!(
                "delegated parent: would be adopted \u{2014} {path}{}",
                confirmation(parent.systemd_answer.as_ref())
            ),
            (reason, _) => format!(
                "delegated parent: not adopted \u{2014} {}",
                reason.as_deref().unwrap_or_default()
            ),
        });
        if let Some(line) = render_stale_cgroups(parent) {
            lines.push(line);
        }
    }
    if let Some(scope) = report
        .delegated_scope
        .as_ref()
        .filter(|scope| scope.in_user_manager || scope.in_system_unit || scope.hint.is_some())
    {
        let manager = if scope.in_system_unit {
            "system manager"
        } else {
            "user manager"
        };
        lines.push(match (&scope.reason, &scope.path) {
            (None, Some(path)) => format!(
                "delegated scope: would be adopted \u{2014} {path}{}",
                confirmation_by(manager, scope.systemd_answer.as_ref())
            ),
            (reason, _) => {
                let mut line = format!(
                    "delegated scope: not adopted \u{2014} {}",
                    reason.as_deref().unwrap_or_default()
                );
                if let Some(hint) = &scope.hint {
                    line.push_str("; ");
                    line.push_str(hint);
                }
                line
            }
        });
    }
    lines.extend(render_user_scope(report));
    lines.extend(render_bursts(report));
    lines.push(render_open_files(&report.open_files));
    if let Some(cause) = &report.cause {
        lines.push(format!("cause: {cause}"));
    }
    if let Some(fix) = &report.fix {
        let mut fix_lines = fix.lines();
        lines.push(format!("fix: {}", fix_lines.next().unwrap_or_default()));
        lines.extend(fix_lines.map(str::to_string));
    }
    lines
}

/// The `user scope:` lines for `report`'s [`LaunchHostReport::user_scope`]: when the setting is off,
/// one line naming it on the user-manager route and nothing elsewhere; when it is set, whether the
/// unit is used, not needed or not used and why, then the commands that install it (when it is not
/// used) and remove it, indented.
fn render_user_scope(report: &LaunchHostReport) -> Vec<String> {
    let Some(scope) = &report.user_scope else {
        return Vec::new();
    };
    let Some(unit) = &scope.unit else {
        if report.scope_source != ScopeSource::UserManager {
            return Vec::new();
        }
        return vec![format!(
            "user scope: not configured \u{2014} set cgroup.user_scope in ~/.murmur/config.yaml \
             to a unit installed once, and every launch is attached to it instead of asking for a \
             scope of its own \u{2014} see {URL_USER_SCOPE}"
        )];
    };
    let mut lines = Vec::new();
    if scope.adopts {
        lines.push(format!(
            "user scope: {unit} is used \u{2014} a launch is attached to {} (the systemd user \
             manager confirms {unit} has Delegate=yes)",
            scope.leaf.as_deref().unwrap_or_default()
        ));
    } else if let Some(why) = scope.not_needed() {
        return vec![format!("user scope: {unit} is not needed \u{2014} {why}")];
    } else {
        lines.push(format!(
            "user scope: {unit} is not used \u{2014} {}; a launch asks the systemd user manager \
             for a scope of its own",
            scope.reason.as_deref().unwrap_or_default()
        ));
        if let Some(setup) = &scope.setup {
            lines.push("    install it once with:".to_string());
            lines.extend(setup.lines().map(|line| format!("        {line}")));
        }
    }
    if let Some(remove) = &scope.remove {
        lines.push(format!("    remove it with: {remove}"));
    }
    lines
}

/// The `bursts:` line for `report`'s [`LaunchHostReport::burst_route`], followed for the routes
/// that do not suit a burst by its [`LaunchHostReport::burst_command`] indented four spaces;
/// nothing without a route.
fn render_bursts(report: &LaunchHostReport) -> Vec<String> {
    let command = report.burst_command.as_deref().unwrap_or_default();
    match report.burst_route {
        None => Vec::new(),
        Some(BurstRoute::DelegatedParent) => vec![
            "bursts: suited \u{2014} every launch started here builds under the delegated parent, \
             with no request to the systemd user manager"
                .to_string(),
        ],
        Some(BurstRoute::UserScope) => vec![format!(
            "bursts: suited \u{2014} every launch is attached to {} by one request to the systemd \
             user manager, with no scope of its own",
            report
                .user_scope
                .as_ref()
                .and_then(|scope| scope.unit.as_deref())
                .unwrap_or_default()
        )],
        Some(BurstRoute::PerLaunchScope) => vec![
            "bursts: not suited \u{2014} this mur runs alone in a delegated user scope, one scope \
             per launch, and a burst of such scopes fails in systemd-run itself; for bursts, start \
             the launcher once in one delegated user scope:"
                .to_string(),
            format!("    {command}"),
        ],
        Some(BurstRoute::UserManager) => vec![
            "bursts: slower \u{2014} every launch asks the systemd user manager for a scope of its \
             own; for bursts, start the launcher once in one delegated user scope, so every \
             launch adopts it as its delegated parent:"
                .to_string(),
            format!("    {command}"),
        ],
    }
}

/// ` (the systemd user manager confirms <unit> has Delegate=yes)` for an answer that confirms,
/// else nothing.
fn confirmation(answer: Option<&SystemdAnswerReport>) -> String {
    confirmation_by("user manager", answer)
}

/// [`confirmation`] naming `manager` (`user manager` or `system manager`).
fn confirmation_by(manager: &str, answer: Option<&SystemdAnswerReport>) -> String {
    match answer {
        Some(SystemdAnswerReport {
            unit: Some(unit),
            confirms: true,
            ..
        }) => format!(" (the systemd {manager} confirms {unit} has Delegate=yes)"),
        _ => String::new(),
    }
}

/// How many stale cgroup names the `stale cgroups:` line spells out before `and <m> more`.
const STALE_NAMES_SHOWN: usize = 5;

/// The `stale cgroups:` line for `parent`'s [`DelegatedParentReport::stale_cgroups`], `None` when
/// there are none.
fn render_stale_cgroups(parent: &DelegatedParentReport) -> Option<String> {
    if parent.stale_cgroups.is_empty() {
        return None;
    }
    let names: Vec<&str> = parent
        .stale_cgroups
        .iter()
        .map(|path| path.rsplit('/').next().unwrap_or(path))
        .collect();
    let mut shown = names
        .iter()
        .take(STALE_NAMES_SHOWN)
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > STALE_NAMES_SHOWN {
        shown.push_str(&format!(" and {} more", names.len() - STALE_NAMES_SHOWN));
    }
    Some(format!(
        "stale cgroups: {} under {} left by launches that are gone ({shown}) \u{2014} mur cgroup \
         sweep removes them",
        names.len(),
        parent.path.as_deref().unwrap_or_default()
    ))
}

/// The `open files:` line, saying so when the limit [`OpenFiles::is_low`].
fn render_open_files(open_files: &OpenFiles) -> String {
    if !open_files.read {
        return "open files: unknown".to_string();
    }
    let line = format!(
        "open files: {} (hard {})",
        show_limit(open_files.soft),
        show_limit(open_files.hard)
    );
    if open_files.is_low() {
        format!("{line} \u{2014} below {OPEN_FILES_FLOOR}, too few to launch many capsules at once")
    } else {
        line
    }
}

/// The named controllers in `listed`, comma-space joined in [`NAMED_CONTROLLERS`]'s order, or
/// `no controllers`.
fn named_or_none(listed: &[String]) -> String {
    let named = named_in(listed);
    if named.is_empty() {
        "no controllers".to_string()
    } else {
        named.join(", ")
    }
}

/// Which of [`NAMED_CONTROLLERS`] `listed` has, in that order.
fn named_in(listed: &[String]) -> Vec<&'static str> {
    NAMED_CONTROLLERS
        .iter()
        .copied()
        .filter(|controller| listed.iter().any(|entry| entry == controller))
        .collect()
}

/// What [`diagnose`] reads: the delegated parent's and own cgroup's facts and what a launch's
/// other routes depend on. Read once per process by [`read_host_facts`].
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HostFacts {
    /// The facts [`parent::decide`] and [`parent::decide_own_scope`] read, the systemd user
    /// manager's answers among them.
    pub parent: ParentFacts,
    /// The session bus lookup ([`session_bus_at`]).
    pub session_bus: SessionBus,
    /// Whether a system bus socket exists ([`system_bus_at`]); read only when this process's own
    /// cgroup is a system unit ([`parent::own_cgroup_to_ask_system`]), `false` otherwise.
    pub system_bus: bool,
    /// The systemd user manager's cgroup and its `cgroup.controllers`, `None` when that directory
    /// does not exist.
    pub user_manager: Option<(PathBuf, String)>,
    /// `RLIMIT_NOFILE`.
    pub open_files: OpenFiles,
    /// The persistent user scope `cgroup.user_scope` names, and what was read about it.
    pub user_scope: UserScopeFacts,
}

/// This process's facts: `/proc/self/cgroup`, `/proc/mounts` (fallback `/sys/fs/cgroup`), the
/// effective uid, the session bus lookup and `RLIMIT_NOFILE`, then [`read_host_facts_at`], then
/// `cgroup.user_scope` ([`super::configure_user_scope`]), then the systemd user manager's answers
/// ([`ask_about_candidates`]). Writes nothing and needs no privilege. Opens a session-bus
/// connection only when a candidate needs the user manager's answer, and then only for reads
/// bounded by [`unit_delegation::DELEGATION_QUERY_DEADLINE`].
#[cfg(target_os = "linux")]
pub(super) fn read_host_facts() -> HostFacts {
    let proc_self_cgroup = std::fs::read_to_string("/proc/self/cgroup").ok();
    let mount = PathBuf::from(
        std::fs::read_to_string("/proc/mounts")
            .map(|contents| super::parse_cgroup2_mount(&contents))
            .unwrap_or_else(|_| super::DEFAULT_CGROUP2_MOUNT.to_string()),
    );
    let euid = crate::murmur_home::current_euid();
    let mut facts = read_host_facts_at(
        proc_self_cgroup.as_deref(),
        mount,
        euid,
        read_session_bus(euid),
        read_open_files(),
    );
    facts.user_scope.setting = super::user_scope_setting();
    ask_about_candidates(&mut facts, unit_delegation::ask_user_manager);
    ask_system_about_own_cgroup(&mut facts, || {
        system_bus_at(std::env::var_os("DBUS_SYSTEM_BUS_ADDRESS").as_deref())
    });
    facts
}

/// Fills [`ParentFacts::own_system_unit`] with `ask`'s answer, and [`HostFacts::system_bus`] with
/// `system_bus`'s verdict, only when this process's own cgroup is a system unit owned by the euid
/// ([`parent::own_cgroup_to_ask_system`]). Any other cgroup reads and asks nothing, so a launch from
/// a login session or below a user manager makes no extra D-Bus round trip.
#[cfg(target_os = "linux")]
fn ask_system_about_own_cgroup(facts: &mut HostFacts, system_bus: impl FnOnce() -> bool) {
    ask_system_about_own_cgroup_with(facts, system_bus, unit_delegation::ask_system_manager);
}

/// [`ask_system_about_own_cgroup`] with `ask` in place of
/// [`unit_delegation::ask_system_manager`].
#[cfg(target_os = "linux")]
pub(super) fn ask_system_about_own_cgroup_with(
    facts: &mut HostFacts,
    system_bus: impl FnOnce() -> bool,
    ask: impl FnOnce(&[Ask<'_>], bool) -> Vec<UnitAnswer>,
) {
    let Some(own) = parent::own_cgroup_to_ask_system(&facts.parent) else {
        return;
    };
    facts.system_bus = system_bus();
    facts.parent.own_system_unit = ask(&[Ask::Cgroup(&own)], facts.system_bus)
        .into_iter()
        .next();
}

/// Whether `zbus::Connection::system()` would find a bus to connect to, asked without connecting:
/// with `address` (the value of `DBUS_SYSTEM_BUS_ADDRESS`) set and not empty, yes (whether it
/// answers is Q2's to find out); unset, whether `/run/dbus/system_bus_socket` or
/// `/var/run/dbus/system_bus_socket` exists.
#[cfg(target_os = "linux")]
pub(super) fn system_bus_at(address: Option<&OsStr>) -> bool {
    match address {
        Some(address) => !address.is_empty(),
        None => [
            "/run/dbus/system_bus_socket",
            "/var/run/dbus/system_bus_socket",
        ]
        .iter()
        .any(|socket| std::fs::symlink_metadata(socket).is_ok()),
    }
}

/// Fills [`ParentFacts::parent_unit`], [`ParentFacts::own_unit`] and [`UserScopeFacts::answer`]
/// with `ask`'s answers, in one call for all three: the parent only when check 6 needs the answer
/// ([`parent::parent_to_ask`]), the own cgroup only when checks S1 to S3 pass
/// ([`parent::own_cgroup_to_ask`]), and last the unit `cgroup.user_scope` names only when it is set,
/// its name passes U1 and U2 ([`user_scope::check_name`]), and checks 1 to 6 do not already pass on
/// the filesystem facts alone ([`parent::boundary_by_owner`]). `ask` is
/// [`unit_delegation::ask_user_manager`]'s signature; it is not called when nothing is asked about.
///
/// When the unit's answer names a cgroup strictly below `user@<euid>.service`, that cgroup and its
/// leaf are read ([`user_scope::read_unit_cgroup`]); no `cgroup.procs` is read.
#[cfg(target_os = "linux")]
pub(super) fn ask_about_candidates(
    facts: &mut HostFacts,
    ask: impl FnOnce(&[Ask<'_>], u32, bool) -> Vec<UnitAnswer>,
) {
    let parent = parent::parent_to_ask(&facts.parent);
    let own = parent::own_cgroup_to_ask(&facts.parent);
    let unit = facts.user_scope.setting.clone().filter(|name| {
        user_scope::check_name(name).is_ok() && !parent::boundary_by_owner(&facts.parent)
    });
    let asks: Vec<Ask<'_>> = parent
        .iter()
        .chain(own.iter())
        .map(|cgroup| Ask::Cgroup(cgroup))
        .chain(unit.iter().map(|name| Ask::Unit(name)))
        .collect();
    if asks.is_empty() {
        return;
    }
    let mut answers = ask(&asks, facts.parent.euid, facts.session_bus.reachable).into_iter();
    if parent.is_some() {
        facts.parent.parent_unit = answers.next();
    }
    if own.is_some() {
        facts.parent.own_unit = answers.next();
    }
    if unit.is_some() {
        facts.user_scope.answer = answers.next();
        facts.user_scope.cgroup = match &facts.user_scope.answer {
            Some(UnitAnswer::Unit(unit)) => unit
                .control_group
                .as_deref()
                .filter(|group| unit_delegation::below_user_manager(group, facts.parent.euid))
                .map(|group| {
                    user_scope::read_unit_cgroup(parent::under_mount(&facts.parent.mount, group))
                }),
            _ => None,
        };
    }
}

/// Whether a session bus is reachable, and what the lookup checked to say so.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SessionBus {
    /// Whether the address a launch's systemd request connects to could be reached, as far as
    /// can be told without connecting.
    pub reachable: bool,
    /// One clause naming what was checked, which the causes quote in parentheses.
    pub detail: String,
}

/// [`session_bus_at`] for this process's `DBUS_SESSION_BUS_ADDRESS` and `XDG_RUNTIME_DIR`.
#[cfg(target_os = "linux")]
fn read_session_bus(euid: u32) -> SessionBus {
    session_bus_at(
        std::env::var_os("DBUS_SESSION_BUS_ADDRESS").as_deref(),
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
        euid,
    )
}

/// Whether `zbus::Connection::session()`, which a launch's systemd request connects with, would
/// find a bus to connect to, asked without connecting: with `address` (the value of
/// `DBUS_SESSION_BUS_ADDRESS`) set, whether one of its `;`-separated entries can be reached;
/// unset, whether `<runtime dir>/bus` exists, the runtime dir being `runtime_dir`
/// (`$XDG_RUNTIME_DIR`) or `/run/user/<euid>` when that is unset.
///
/// A `unix` entry with a `path=` key counts only when that path exists. Every other transport
/// (`unix:abstract=`, `tcp:` and the rest) counts, because it cannot be checked without
/// connecting. Reads metadata only: no socket is opened and nothing is written.
#[cfg(target_os = "linux")]
pub(super) fn session_bus_at(
    address: Option<&OsStr>,
    runtime_dir: Option<&OsStr>,
    euid: u32,
) -> SessionBus {
    let Some(address) = address else {
        let runtime_dir =
            runtime_dir.map_or_else(|| PathBuf::from(format!("/run/user/{euid}")), PathBuf::from);
        let bus = runtime_dir.join("bus");
        let reachable = std::fs::symlink_metadata(&bus).is_ok();
        let detail = if reachable {
            format!("{} exists", bus.display())
        } else {
            format!(
                "DBUS_SESSION_BUS_ADDRESS is unset and {} does not exist",
                bus.display()
            )
        };
        return SessionBus { reachable, detail };
    };
    if address.is_empty() {
        return SessionBus {
            reachable: false,
            detail: "DBUS_SESSION_BUS_ADDRESS is set but empty".to_string(),
        };
    }
    let value = address.to_string_lossy();
    let mut missing: Vec<PathBuf> = Vec::new();
    let mut reachable = false;
    for entry in value.split(';').filter(|entry| !entry.is_empty()) {
        let Some((transport, keys)) = entry.split_once(':') else {
            continue;
        };
        if transport.is_empty() {
            continue;
        }
        let path = (transport == "unix")
            .then(|| {
                keys.split(',')
                    .find_map(|pair| pair.strip_prefix("path="))
                    .map(percent_decoded)
            })
            .flatten();
        match path {
            Some(path) if std::fs::symlink_metadata(&path).is_err() => missing.push(path),
            _ => reachable = true,
        }
    }
    let detail = if reachable {
        format!("DBUS_SESSION_BUS_ADDRESS is {value}")
    } else if missing.is_empty() {
        format!(
            "DBUS_SESSION_BUS_ADDRESS is {value}, which names no transport a launch can connect to"
        )
    } else {
        let paths: Vec<String> = missing
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        let verb = if paths.len() == 1 { "does" } else { "do" };
        format!(
            "DBUS_SESSION_BUS_ADDRESS is {value}, and {} {verb} not exist",
            paths.join(", ")
        )
    };
    SessionBus { reachable, detail }
}

/// A D-Bus address value with its `%XX` escapes decoded, as a path.
#[cfg(target_os = "linux")]
fn percent_decoded(value: &str) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(std::ffi::OsString::from_vec(
        crate::resource_plane::percent_decode(value),
    ))
}

/// `getrlimit(RLIMIT_NOFILE)`, `RLIM_INFINITY` as `None`.
#[cfg(target_os = "linux")]
// `read_rlimit` takes `u32` for every platform; on glibc `RLIMIT_NOFILE` already is one, on musl
// it is `c_int`.
#[allow(clippy::unnecessary_cast)]
fn read_open_files() -> OpenFiles {
    let Ok(limit) = crate::resources::read_rlimit(libc::RLIMIT_NOFILE as u32) else {
        return OpenFiles::default();
    };
    let finite = |value: libc::rlim_t| (value != libc::RLIM_INFINITY).then_some(value);
    OpenFiles {
        soft: finite(limit.rlim_cur),
        hard: finite(limit.rlim_max),
        read: true,
    }
}

/// The facts for `proc_self_cgroup` (the contents of `/proc/self/cgroup`, `None` when unreadable)
/// on the cgroup2 hierarchy at `mount`, for `euid`, with the session bus and open-file facts as
/// given: the parent and own-cgroup facts and the user manager's controllers, read from the cgroup
/// directories alone. The user manager is not asked anything ([`ask_about_candidates`]).
#[cfg(target_os = "linux")]
pub(super) fn read_host_facts_at(
    proc_self_cgroup: Option<&str>,
    mount: PathBuf,
    euid: u32,
    session_bus: SessionBus,
    open_files: OpenFiles,
) -> HostFacts {
    let parent = parent::read_parent_facts_from(proc_self_cgroup, mount, euid);
    let user_manager = parent.unified_path.as_deref().and_then(|path| {
        let directory = parent::under_mount(&parent.mount, &user_manager_path(path, euid));
        directory.is_dir().then(|| {
            let controllers =
                std::fs::read_to_string(directory.join("cgroup.controllers")).unwrap_or_default();
            (directory, controllers)
        })
    });
    HostFacts {
        parent,
        session_bus,
        system_bus: false,
        user_manager,
        open_files,
        user_scope: UserScopeFacts::default(),
    }
}

/// The user manager's cgroup path for this process: `unified_path` through its
/// `user@<n>.service` component when it has one, else
/// `/user.slice/user-<euid>.slice/user@<euid>.service`.
#[cfg(target_os = "linux")]
fn user_manager_path(unified_path: &str, euid: u32) -> String {
    let mut prefix = String::new();
    for component in unified_path.split('/').filter(|part| !part.is_empty()) {
        prefix.push('/');
        prefix.push_str(component);
        if parent::is_user_manager(component) {
            return prefix;
        }
    }
    format!("/user.slice/user-{euid}.slice/user@{euid}.service")
}

/// The setup and its unit for this process's cgroup path, first match wins.
#[cfg(target_os = "linux")]
pub(super) fn classify(unified_path: Option<&str>) -> (HostSetup, Option<String>) {
    let Some(path) = unified_path else {
        return (HostSetup::NoCgroupV2, None);
    };
    let components: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    if let Some(unit) = components
        .iter()
        .find(|component| parent::is_user_manager(component))
    {
        return (HostSetup::UserManager, Some((*unit).to_string()));
    }
    match components.as_slice() {
        ["user.slice", user, session, ..]
            if is_user_slice(user)
                && session.starts_with("session-")
                && session.ends_with(".scope") =>
        {
            (HostSetup::LoginSession, Some((*session).to_string()))
        }
        ["system.slice", unit, ..] => (HostSetup::SystemUnit, Some((*unit).to_string())),
        _ => (HostSetup::Other, None),
    }
}

/// Whether `name` is `user-<digits>.slice`.
#[cfg(target_os = "linux")]
fn is_user_slice(name: &str) -> bool {
    name.strip_prefix("user-")
        .and_then(|rest| rest.strip_suffix(".slice"))
        .is_some_and(|uid| !uid.is_empty() && uid.bytes().all(|byte| byte.is_ascii_digit()))
}

/// `path` as the reports show it: no trailing slash, the root itself as `/`.
#[cfg(target_os = "linux")]
fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    let trimmed = text.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

/// The entries of a control file's contents.
#[cfg(target_os = "linux")]
fn listed(contents: &str) -> Vec<String> {
    contents.split_whitespace().map(str::to_string).collect()
}

/// The report for `facts` and a capsule that does or does not declare
/// `capabilities.resources.cgroup_io_bytes_per_sec`, which makes `io` a controller the delegated
/// parent must provide.
///
/// The scope source is the first of a launch's routes that applies: the delegated parent when
/// [`parent::decide`] passes; else this process's own cgroup as a delegated scope when
/// [`parent::decide_own_scope`] passes; else the systemd user manager when a session bus is
/// reachable and its cgroup exists, ready when that cgroup lists memory, pids and cpu; else this
/// process's own cgroup when the euid owns it and it lists them; else none.
///
/// The own-scope decision counts this process and its registered guest workers as the launch
/// ([`super::companion_pids`]).
#[cfg(target_os = "linux")]
pub(super) fn diagnose(facts: &HostFacts, declares_io_limit: bool) -> LaunchHostReport {
    diagnose_with(
        facts,
        declares_io_limit,
        std::process::id(),
        &super::companion_pids(),
    )
}

/// [`diagnose`] for a launch that is `own_pid` with `companions`.
#[cfg(target_os = "linux")]
pub(super) fn diagnose_with(
    facts: &HostFacts,
    declares_io_limit: bool,
    own_pid: u32,
    companions: &[u32],
) -> LaunchHostReport {
    let parent_facts = &facts.parent;
    let euid = parent_facts.euid;
    let unified_path = parent_facts.unified_path.as_deref();
    let (setup, unit) = classify(unified_path);
    let parent_path = unified_path
        .and_then(parent::parent_of)
        .map(|relative| parent::under_mount(&parent_facts.mount, relative));
    let decision = parent::decide_with_check(parent_facts, declares_io_limit);
    let wanted = parent::required_controllers(declares_io_limit);
    let delegated_parent = DelegatedParentReport {
        path: parent_path.as_deref().map(display_path),
        owner: parent_facts.parent_owner.filter(|_| parent_path.is_some()),
        subtree_control: listed(&parent_facts.parent_subtree_control),
        adopts: decision.is_ok(),
        reason: decision.as_ref().err().map(|(_, reason)| reason.clone()),
        systemd_answer: parent::parent_to_ask(parent_facts).and_then(|relative| {
            let answer = parent_facts.parent_unit.as_ref()?;
            Some(systemd_answer(answer, &relative, euid, &wanted))
        }),
        stale_cgroups: Vec::new(),
    };
    // Asked only when the parent declines, the one route that reports or uses it: its S5 reads
    // the own `cgroup.procs`, which an adopted parent's launch never reads.
    let own_decision = decision
        .is_err()
        .then(|| parent::decide_own_scope(parent_facts, declares_io_limit, own_pid, companions));
    let delegated_scope = match (unified_path, &own_decision) {
        (Some(relative), Some(own_decision)) => Some(DelegatedScopeReport {
            path: Some(display_path(&parent::under_mount(
                &parent_facts.mount,
                relative,
            ))),
            owner: parent_facts.own_owner,
            adopts: own_decision.is_ok(),
            reason: own_decision
                .as_ref()
                .err()
                .map(|(_, reason)| reason.clone()),
            hint: hint_for(facts, declares_io_limit, &decision, own_decision).map(str::to_string),
            systemd_answer: parent::own_cgroup_to_ask(parent_facts)
                .and_then(|relative| {
                    let answer = parent_facts.own_unit.as_ref()?;
                    Some(systemd_answer(answer, &relative, euid, &wanted))
                })
                .or_else(|| {
                    let relative = parent::own_cgroup_to_ask_system(parent_facts)?;
                    let answer = parent_facts.own_system_unit.as_ref()?;
                    Some(system_manager_answer(answer, &relative, &wanted))
                }),
            in_user_manager: unit_delegation::below_user_manager(relative, euid),
            in_system_unit: parent::in_system_unit(parent_facts),
        }),
        _ => None,
    };
    let user_manager =
        facts
            .user_manager
            .as_ref()
            .map(|(directory, controllers)| UserManagerReport {
                cgroup: display_path(directory),
                controllers: listed(controllers),
            });
    let user_manager_lacks = facts
        .user_manager
        .as_ref()
        .map(|(_, controllers)| missing_controllers(controllers, REQUIRED_CONTROLLERS));

    let user_scope_decision = user_scope::decide(
        &facts.user_scope,
        euid,
        &parent_facts.mount,
        declares_io_limit,
    );

    // A launch in a system unit stays in it: it never asks a systemd user manager for a scope.
    let may_ask_user_manager = !parent::in_system_unit(parent_facts);
    let (scope_source, ready) = if decision.is_ok() {
        (ScopeSource::DelegatedParent, true)
    } else if own_decision.as_ref().is_some_and(Result::is_ok) {
        (ScopeSource::DelegatedScope, true)
    } else if may_ask_user_manager && matches!(user_scope_decision, UserScopeDecision::Use { .. }) {
        (ScopeSource::UserScope, true)
    } else if let (true, true, Some(lacks)) = (
        may_ask_user_manager,
        facts.session_bus.reachable,
        &user_manager_lacks,
    ) {
        (ScopeSource::UserManager, lacks.is_empty())
    } else if parent_facts.own_owner == Some(euid)
        && missing_controllers(&parent_facts.own_controllers, REQUIRED_CONTROLLERS).is_empty()
    {
        (ScopeSource::OwnCgroup, true)
    } else {
        (ScopeSource::None, false)
    };

    let burst_route = match (scope_source, ready) {
        (ScopeSource::DelegatedParent, true) => Some(BurstRoute::DelegatedParent),
        (ScopeSource::DelegatedScope, true) => Some(BurstRoute::PerLaunchScope),
        (ScopeSource::UserScope, true) => Some(BurstRoute::UserScope),
        (ScopeSource::UserManager, true) => Some(BurstRoute::UserManager),
        _ => None,
    };
    let burst_command = matches!(
        burst_route,
        Some(BurstRoute::PerLaunchScope | BurstRoute::UserManager)
    )
    .then(|| {
        // A new user scope gets the controllers the user manager delegates; the scope this
        // process already runs in stands in when the user manager's cgroup was not read.
        let delegated = facts
            .user_manager
            .as_ref()
            .map_or(&parent_facts.own_controllers, |(_, controllers)| {
                controllers
            });
        burst_command_for(
            &display_path(&parent_facts.mount),
            &named_in(&listed(delegated)),
        )
    });
    let user_scope = unified_path
        .map(|_| user_scope_report(facts, &user_scope_decision, scope_source, declares_io_limit));

    let mut report = LaunchHostReport {
        setup,
        cgroup: unified_path.map(str::to_string),
        unit,
        euid: Some(euid),
        scope_source,
        ready,
        burst_route,
        burst_command,
        delegated_parent: Some(delegated_parent),
        delegated_scope,
        user_scope,
        own_controllers: listed(&parent_facts.own_controllers),
        session_bus: facts.session_bus.reachable,
        user_manager,
        missing: Vec::new(),
        cause: None,
        fix: None,
        open_files: facts.open_files,
    };
    if !ready {
        let (missing, cause, fix) = cause_and_fix(facts, &report, &decision, declares_io_limit);
        report.missing = missing;
        report.cause = Some(cause);
        report.fix = Some(fix);
    }
    report
}

/// The persistent user scope check for `facts`, given `decision` ([`user_scope::decide`]) and the
/// scope source the report chose: a unit another route makes unneeded says so, and the setup and
/// removal are printed for every name that can be installed.
#[cfg(target_os = "linux")]
fn user_scope_report(
    facts: &HostFacts,
    decision: &UserScopeDecision,
    scope_source: ScopeSource,
    declares_io_limit: bool,
) -> UserScopeReport {
    let Some(unit) = facts.user_scope.setting.as_deref() else {
        return UserScopeReport::not_configured();
    };
    let parent_facts = &facts.parent;
    let euid = parent_facts.euid;
    let wanted = parent::required_controllers(declares_io_limit);
    let named_cgroup = match &facts.user_scope.answer {
        Some(UnitAnswer::Unit(answer)) if answer.name == unit => answer
            .control_group
            .as_deref()
            .filter(|group| !group.is_empty())
            .map(|group| parent::under_mount(&parent_facts.mount, group)),
        _ => None,
    };
    let systemd_answer = facts.user_scope.answer.as_ref().map(|answer| {
        let verdict = unit_delegation::confirms_unit(answer, unit, euid, &wanted);
        let found = match answer {
            UnitAnswer::Unit(found) if found.name == unit => Some(found),
            _ => None,
        };
        SystemdAnswerReport {
            unit: found.map(|found| found.name.clone()),
            delegate: found.and_then(|found| found.delegate),
            delegate_controllers: found
                .and_then(|found| found.delegate_controllers.clone())
                .unwrap_or_default(),
            confirms: verdict.is_ok(),
            failed: verdict.err().map(|(_, text)| text),
        }
    });
    let not_needed = match scope_source {
        ScopeSource::DelegatedParent => Some("a launch adopts the delegated parent"),
        ScopeSource::DelegatedScope => Some("a launch adopts mur's own delegated scope"),
        _ => None,
    };
    let (adopts, reason, name_fails) = match (decision, not_needed) {
        (UserScopeDecision::Off, _) => (false, None, false),
        (UserScopeDecision::NotUsed { check, reason, .. }, _) if check.is_name() => {
            (false, Some(reason.clone()), true)
        }
        (_, Some(why)) => (false, Some(format!("{NOT_NEEDED}{why}")), false),
        (UserScopeDecision::Use { .. }, None) => (true, None, false),
        (UserScopeDecision::NotUsed { reason, .. }, None) => (false, Some(reason.clone()), false),
    };
    // A new unit gets the controllers the user manager delegates; the cgroup this process runs in
    // stands in when the user manager's cgroup was not read.
    let delegated = facts
        .user_manager
        .as_ref()
        .map_or(&parent_facts.own_controllers, |(_, controllers)| {
            controllers
        });
    let installable = !name_fails;
    UserScopeReport {
        unit: Some(unit.to_string()),
        cgroup: named_cgroup.as_deref().map(display_path),
        leaf: named_cgroup
            .as_deref()
            .map(|cgroup| display_path(&cgroup.join(user_scope::USER_SCOPE_LEAF))),
        adopts,
        reason,
        systemd_answer,
        setup: (installable && !adopts)
            .then(|| {
                user_scope::setup_text(
                    unit,
                    &display_path(&parent_facts.mount),
                    &named_in(&listed(delegated)),
                )
            })
            .flatten(),
        remove: installable
            .then(|| user_scope::removal_text(unit))
            .flatten(),
    }
}

/// The report of the systemd user manager's `answer` about the cgroup at `relative`, judged for
/// `wanted`.
#[cfg(target_os = "linux")]
fn systemd_answer(
    answer: &UnitAnswer,
    relative: &str,
    euid: u32,
    wanted: &[&str],
) -> SystemdAnswerReport {
    answer_report(
        answer,
        unit_delegation::confirms(answer, relative, euid, wanted),
    )
}

/// The report of the systemd system manager's `answer` about the system unit at `relative`, judged
/// for `wanted`.
#[cfg(target_os = "linux")]
fn system_manager_answer(
    answer: &UnitAnswer,
    relative: &str,
    wanted: &[&str],
) -> SystemdAnswerReport {
    answer_report(
        answer,
        unit_delegation::confirms_by(
            unit_delegation::Manager::System,
            answer,
            relative,
            0,
            wanted,
        )
        .map_err(|(_, text)| text),
    )
}

/// The report of `answer`, whose verdict is `verdict`.
#[cfg(target_os = "linux")]
fn answer_report(answer: &UnitAnswer, verdict: Result<String, String>) -> SystemdAnswerReport {
    let unit = match answer {
        UnitAnswer::Unit(unit) => Some(unit),
        _ => None,
    };
    SystemdAnswerReport {
        unit: unit.map(|unit| unit.name.clone()),
        delegate: unit.and_then(|unit| unit.delegate),
        delegate_controllers: unit
            .and_then(|unit| unit.delegate_controllers.clone())
            .unwrap_or_default(),
        confirms: verdict.is_ok(),
        failed: verdict.err(),
    }
}

/// [`HINT_DELEGATED_SCOPE`] when it applies to a launch whose parent decision is `parent` and
/// own-scope decision `own`: nothing was adopted, the own scope declined at S1 or at Q4 or Q5 of
/// S6 (what `systemd-run --user --scope -p Delegate=yes` fixes), a session bus is reachable, and
/// the systemd user manager's cgroup lists memory, pids and cpu, and io when declared.
#[cfg(target_os = "linux")]
fn hint_for(
    facts: &HostFacts,
    declares_io_limit: bool,
    parent: &Result<PathBuf, (DeclineCheck, String)>,
    own: &Result<PathBuf, (OwnScopeCheck, String)>,
) -> Option<&'static str> {
    let fixed_by_a_delegated_scope = matches!(
        own,
        Err((
            OwnScopeCheck::NotInUserManager
                | OwnScopeCheck::NotConfirmed(Question::NoUnit | Question::NotDelegated),
            _
        ))
    );
    let manager_delegates = facts.user_manager.as_ref().is_some_and(|(_, controllers)| {
        missing_controllers(
            controllers,
            &parent::required_controllers(declares_io_limit),
        )
        .is_empty()
    });
    (parent.is_err()
        && fixed_by_a_delegated_scope
        && !parent::in_system_unit(&facts.parent)
        && facts.session_bus.reachable
        && manager_delegates)
        .then_some(HINT_DELEGATED_SCOPE)
}

/// [`hint_for`] on `facts` for a launch that is `own_pid` with `companions`: what `E-RUN-012`'s
/// decline clause appends.
#[cfg(target_os = "linux")]
pub(super) fn scope_hint(
    facts: &HostFacts,
    declares_io_limit: bool,
    own_pid: u32,
    companions: &[u32],
) -> Option<&'static str> {
    hint_for(
        facts,
        declares_io_limit,
        &parent::decide_with_check(&facts.parent, declares_io_limit),
        &parent::decide_own_scope(&facts.parent, declares_io_limit, own_pid, companions),
    )
}

/// The missing controllers, cause and fix for a report that is not ready: the first of the
/// causes below that applies.
#[cfg(target_os = "linux")]
fn cause_and_fix(
    facts: &HostFacts,
    report: &LaunchHostReport,
    decision: &Result<PathBuf, (DeclineCheck, String)>,
    declares_io_limit: bool,
) -> (Vec<String>, String, String) {
    let parent_facts = &facts.parent;
    let euid = parent_facts.euid;
    let mount = display_path(&parent_facts.mount);
    let decline_reason = match decision {
        Err((_, reason)) => reason.as_str(),
        Ok(_) => "",
    };
    if report.setup == HostSetup::NoCgroupV2 {
        return (
            Vec::new(),
            "this host has no cgroup v2 unified hierarchy".to_string(),
            FIX_NO_CGROUP_V2.to_string(),
        );
    }
    let parent_path = report
        .delegated_parent
        .as_ref()
        .and_then(|parent| parent.path.clone())
        .unwrap_or_default();
    let wanted = parent::required_controllers(declares_io_limit);
    match decision {
        Err((DeclineCheck::ParentDoesNotEnable, _)) => {
            let missing = missing_controllers(&parent_facts.parent_subtree_control, &wanted);
            let cause = format!(
                "the cgroup above mur's ({parent_path}) is delegated to uid {euid} but does not \
                 enable {} for its children",
                missing.join(", ")
            );
            return (missing, cause, fix_parent(&parent_path));
        }
        Err((DeclineCheck::OwnDoesNotList, _)) => {
            let missing = missing_controllers(&parent_facts.own_controllers, &wanted);
            let cause = format!(
                "the cgroup above mur's ({parent_path}) is delegated to uid {euid} but mur's own \
                 cgroup does not list {}",
                missing.join(", ")
            );
            return (missing, cause, fix_parent(&parent_path));
        }
        _ => {}
    }
    let own = own_cgroup(facts);
    if report.setup == HostSetup::SystemUnit && !own.delegated {
        let unit = report.unit.as_deref().unwrap_or_default();
        let unit_does = if own.owned {
            "delegates too few controllers"
        } else {
            "does not delegate it"
        };
        let tail = match (facts.session_bus.reachable, &facts.user_manager) {
            (true, _) if parent::in_system_unit(parent_facts) => {
                "a launch in a system unit never asks a systemd user manager for a scope"
                    .to_string()
            }
            (false, _) => format!(
                "no session bus reaches a systemd user manager ({})",
                facts.session_bus.detail
            ),
            (true, Some((directory, controllers))) => format!(
                "the systemd user manager a session bus reaches ({}) delegates {}",
                unit_name(directory),
                delegated_controllers(controllers)
            ),
            (true, None) => format!("no systemd user manager runs for uid {euid}"),
        };
        let cause = format!(
            "mur runs in the system unit {unit}, whose cgroup {}, so the unit {unit_does}; no \
             delegated parent was adopted ({decline_reason}), and {tail}",
            own.phrase
        );
        return (own.missing, cause, fix_system_unit_for(unit, &mount));
    }
    if facts.session_bus.reachable && !parent::in_system_unit(parent_facts) {
        if let Some((directory, controllers)) = &facts.user_manager {
            let missing = missing_controllers(controllers, REQUIRED_CONTROLLERS);
            let cause = format!(
                "this host's systemd user manager ({}) delegates {} to the scopes it creates, and \
                 a launch needs memory, pids, cpu",
                unit_name(directory),
                delegated_controllers(controllers)
            );
            return (missing, cause, FIX_USER_MANAGER.to_string());
        }
        let cause = format!(
            "no systemd user manager runs for uid {euid} (no \
             {mount}/user.slice/user-{euid}.slice/user@{euid}.service), so no launch can ask it \
             for a scope"
        );
        return (Vec::new(), cause, FIX_LINGER.to_string());
    }
    match report.setup {
        HostSetup::UserManager | HostSetup::LoginSession => {
            let cause = format!(
                "mur runs in {} but no session bus reaches the systemd user manager ({}), and its \
                 own cgroup {}",
                report.setup_label(),
                facts.session_bus.detail,
                own.phrase
            );
            (own.missing, cause, FIX_NO_BUS.to_string())
        }
        _ => {
            let cause = format!(
                "mur's cgroup {}; no delegated parent was adopted ({decline_reason}), and no \
                 session bus reaches a systemd user manager ({})",
                own.phrase, facts.session_bus.detail
            );
            (own.missing, cause, FIX_ANY.to_string())
        }
    }
}

/// What the causes say about this process's own cgroup, read from its owner and its
/// `cgroup.controllers`.
#[cfg(target_os = "linux")]
struct OwnCgroup {
    /// `(<absolute path>) is …`: which uid owns it, and when the euid does, which of memory,
    /// pids, cpu it does not list.
    phrase: String,
    /// Those unlisted controllers when the euid owns it, else none.
    missing: Vec<String>,
    /// Whether the euid owns it.
    owned: bool,
    /// Whether the euid owns it and it lists memory, pids and cpu.
    delegated: bool,
}

#[cfg(target_os = "linux")]
fn own_cgroup(facts: &HostFacts) -> OwnCgroup {
    let parent_facts = &facts.parent;
    let euid = parent_facts.euid;
    let path = display_path(&parent::under_mount(
        &parent_facts.mount,
        parent_facts.unified_path.as_deref().unwrap_or("/"),
    ));
    let lacks = missing_controllers(&parent_facts.own_controllers, REQUIRED_CONTROLLERS);
    match parent_facts.own_owner {
        None => OwnCgroup {
            phrase: format!("({path}) is not owned by uid {euid}"),
            missing: Vec::new(),
            owned: false,
            delegated: false,
        },
        Some(owner) if owner != euid => OwnCgroup {
            phrase: format!("({path}) is owned by uid {owner}, not uid {euid}"),
            missing: Vec::new(),
            owned: false,
            delegated: false,
        },
        Some(_) => OwnCgroup {
            phrase: format!(
                "({path}) is owned by uid {euid} but does not list {}",
                lacks.join(", ")
            ),
            delegated: lacks.is_empty(),
            missing: lacks,
            owned: true,
        },
    }
}

/// The last component of a cgroup directory: the user manager's unit name.
#[cfg(target_os = "linux")]
fn unit_name(directory: &Path) -> String {
    directory
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// What a user manager whose `cgroup.controllers` is `controllers` delegates, as a cause words
/// it: `no controllers`, `only <named>`, or every named controller when it lacks none a launch
/// needs.
#[cfg(target_os = "linux")]
fn delegated_controllers(controllers: &str) -> String {
    let named = named_in(&listed(controllers));
    if named.is_empty() {
        "no controllers".to_string()
    } else if missing_controllers(controllers, REQUIRED_CONTROLLERS).is_empty() {
        named.join(", ")
    } else {
        format!("only {}", named.join(", "))
    }
}

/// The fix for a delegated parent that does not provide the controllers.
#[cfg(target_os = "linux")]
fn fix_parent(parent_path: &str) -> String {
    format!(
        "enable the controllers for the children of {parent_path}, with no process left directly \
         in it (see {URL_PARENT}):\n    echo \"+memory +pids +cpu +io\" > \
         {parent_path}/cgroup.subtree_control"
    )
}

/// The fix for a system unit whose cgroup is not delegated, for the cgroup2 hierarchy at `mount`:
/// a new transient unit with `Delegate=yes`. `systemd-run` without `--scope` puts the command in
/// the service's `ExecStart`, and systemd turns each `$$` there into `$` and each `$NAME` into the
/// unit's own value of `NAME`, so every `$` in the `sh -c` body is doubled to reach `sh` as the
/// body [`burst_command_for`] hands it. The `$(id -u)`, `$(id -g)`, `$HOME` and `$PATH` before the
/// body are unquoted: the operator's shell expands them before `systemd-run` sees the line.
#[cfg(target_os = "linux")]
fn fix_system_unit(mount: &str) -> String {
    let leaf = launcher_leaf_sh(mount, NAMED_CONTROLLERS).replace('$', "$$");
    format!(
        "run the launcher in a system unit with Delegate=yes as this user, moved into a leaf with \
         the controllers enabled for its children (see {URL_PARENT}):\n    sudo systemd-run \
         --uid=$(id -u) --gid=$(id -g) -p Delegate=yes -p LimitNOFILE=65536 --wait --collect \
         --pipe --setenv=HOME=$HOME --setenv=PATH=$PATH {leaf}"
    )
}

/// The `sh -c '…' sh <launcher command>` tail both launcher setups end with, for the cgroup2
/// hierarchy at `mount`: `sh` moves itself into a `launcher` leaf of its own cgroup, enables
/// `controllers` for that cgroup's children, then execs the launcher. A `cgroup.subtree_control`
/// write naming a controller the cgroup does not have fails as a whole, so `controllers` must
/// list only controllers the cgroup will have.
#[cfg(target_os = "linux")]
fn launcher_leaf_sh(mount: &str, controllers: &[&str]) -> String {
    let enable = controllers
        .iter()
        .map(|controller| format!("+{controller}"))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "sh -c 'U={mount}$(cut -d: -f3 /proc/self/cgroup); mkdir -p \"$U/launcher\" && echo $$ > \
         \"$U/launcher/cgroup.procs\" && echo \"{enable}\" > \"$U/cgroup.subtree_control\" && exec \
         \"$@\"' sh <launcher command>"
    )
}

/// The `systemd-run` line that starts a launcher in one delegated user scope of this user's
/// systemd user manager, for the cgroup2 hierarchy at `mount`: the launcher moves into a
/// `launcher` leaf of the scope, the scope enables `controllers` for its children, and every
/// launch the launcher starts adopts the scope as its delegated parent. `controllers` are the
/// ones a new user scope gets, the named controllers the user manager delegates. `systemd-run
/// --scope` runs the command itself, so `$$` reaches `sh` unchanged.
#[cfg(target_os = "linux")]
fn burst_command_for(mount: &str, controllers: &[&str]) -> String {
    format!(
        "systemd-run --user --scope -p Delegate=yes {}",
        launcher_leaf_sh(mount, controllers)
    )
}

/// The fix for the system unit `unit` whose cgroup is not delegated, on the cgroup2 hierarchy at
/// `mount`: a drop-in for a named `.service` unit ([`fix_named_unit`]); for a transient `run-*`
/// unit or any other, a new transient unit with `Delegate=yes` ([`fix_system_unit`]).
#[cfg(target_os = "linux")]
fn fix_system_unit_for(unit: &str, mount: &str) -> String {
    if unit.ends_with(".service") && !unit.starts_with("run-") {
        fix_named_unit(unit)
    } else {
        fix_system_unit(mount)
    }
}

/// The fix for the named system unit `unit`: a drop-in giving it `Delegate=yes`, then a restart.
#[cfg(target_os = "linux")]
fn fix_named_unit(unit: &str) -> String {
    format!(
        "give {unit} Delegate=yes, then restart it (see {URL_PARENT}):\n    sudo mkdir -p \
         /etc/systemd/system/{unit}.d\n    printf \
         \"[Service]\\nDelegate=yes\\nLimitNOFILE=65536\\n\" | sudo tee \
         /etc/systemd/system/{unit}.d/delegate.conf\n    sudo systemctl daemon-reload && sudo \
         systemctl restart {unit}"
    )
}

/// The fix `E-RUN-012` carries when the host looked ready, by the setup `report` names, on the
/// cgroup2 hierarchy at `mount`: a system unit's own fix ([`fix_system_unit_for`]), the systemd
/// user unit fix ([`FIX_GENERIC`]) for a process in a user manager's tree, else [`FIX_ANY`].
#[cfg(target_os = "linux")]
fn fix_for_setup(report: &LaunchHostReport, mount: &str) -> String {
    match report.setup {
        HostSetup::SystemUnit => {
            fix_system_unit_for(report.unit.as_deref().unwrap_or_default(), mount)
        }
        HostSetup::UserManager => FIX_GENERIC.to_string(),
        _ => FIX_ANY.to_string(),
    }
}

/// What a launch's request to the systemd user manager for its own transient scope came to, as
/// far as the refusal's cause depends on it.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum UserManagerRequest {
    /// No request was made.
    NotMade,
    /// The request could not connect to the session bus; the connection's error.
    NoBus(String),
    /// The request reached the bus, whatever systemd answered.
    Made,
}

/// The cause and fix `E-RUN-012` carries for a launch refused on the host `facts` describe, for a
/// capsule that does or does not declare an io limit, after the user-manager `request` the launch
/// made.
///
/// When the report chose the user-manager route and the launch could not connect to its bus, the
/// host is diagnosed again with the bus unreachable, so a stale socket or a dead address gets the
/// cause of a missing bus. A report that is not ready gives its own cause and fix. A ready one
/// names the route that looked usable, so the step the refusal names is what failed, with the fix
/// for the setup ([`fix_for_setup`]).
#[cfg(target_os = "linux")]
#[must_use]
pub(super) fn refusal_cause_and_fix(
    facts: &HostFacts,
    declares_io_limit: bool,
    request: &UserManagerRequest,
) -> (String, String) {
    let first = diagnose(facts, declares_io_limit);
    let rediagnosed;
    let (facts, report) = match request {
        UserManagerRequest::NoBus(error) if first.scope_source == ScopeSource::UserManager => {
            rediagnosed = HostFacts {
                session_bus: SessionBus {
                    reachable: false,
                    detail: format!("a launch's connection to it failed: {error}"),
                },
                ..facts.clone()
            };
            (&rediagnosed, diagnose(&rediagnosed, declares_io_limit))
        }
        _ => (facts, first),
    };
    if let (Some(cause), Some(fix)) = (&report.cause, &report.fix) {
        return (cause.clone(), fix.clone());
    }
    let euid = facts.parent.euid;
    let cause = match report.scope_source {
        ScopeSource::DelegatedParent => format!(
            "the cgroup above mur's ({}) is delegated to uid {euid} and enables memory, pids, cpu \
             for its children, so the step named above is what failed",
            report
                .delegated_parent
                .as_ref()
                .and_then(|parent| parent.path.as_deref())
                .unwrap_or_default()
        ),
        ScopeSource::UserManager => format!(
            "a session bus reaches the systemd user manager ({}), which delegates memory, pids, \
             cpu, so the step named above is what failed",
            facts
                .user_manager
                .as_ref()
                .map(|(directory, _)| unit_name(directory))
                .unwrap_or_default()
        ),
        ScopeSource::UserScope => {
            let scope = report.user_scope.as_ref();
            format!(
                "cgroup.user_scope {} is a persistent user scope the systemd user manager \
                 confirms, owned by uid {euid}, enabling memory, pids, cpu for its children and \
                 with its leaf {}, so the step named above is what failed",
                scope
                    .and_then(|scope| scope.unit.as_deref())
                    .unwrap_or_default(),
                scope
                    .and_then(|scope| scope.leaf.as_deref())
                    .unwrap_or_default()
            )
        }
        ScopeSource::DelegatedScope => format!(
            "mur's own cgroup ({}) is a delegated scope the systemd user manager confirms, owned \
             by uid {euid} and listing memory, pids, cpu, so the step named above is what failed",
            report
                .delegated_scope
                .as_ref()
                .and_then(|scope| scope.path.as_deref())
                .unwrap_or_default()
        ),
        ScopeSource::OwnCgroup => format!(
            "mur's own cgroup ({}) is owned by uid {euid} and lists memory, pids, cpu, so the step \
             named above is what failed",
            display_path(&parent::under_mount(
                &facts.parent.mount,
                facts.parent.unified_path.as_deref().unwrap_or("/"),
            ))
        ),
        ScopeSource::None => "no delegated cgroup is reachable".to_string(),
    };
    (
        cause,
        fix_for_setup(&report, &display_path(&facts.parent.mount)),
    )
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::time::SystemTime;

    /// A cgroup tree under a temporary directory standing in for the cgroup2 mount.
    struct FakeRoot {
        dir: tempfile::TempDir,
        /// Stands in for `$XDG_RUNTIME_DIR`, outside the cgroup tree.
        runtime: tempfile::TempDir,
    }

    impl FakeRoot {
        fn new() -> Self {
            Self {
                dir: tempfile::tempdir().expect("tempdir"),
                runtime: tempfile::tempdir().expect("tempdir"),
            }
        }

        fn runtime_text(&self) -> String {
            self.runtime.path().display().to_string()
        }

        /// The lookup with `DBUS_SESSION_BUS_ADDRESS` unset and a runtime dir holding no `bus`.
        fn no_bus(&self) -> SessionBus {
            session_bus_at(None, Some(self.runtime.path().as_os_str()), 0)
        }

        /// The lookup with `DBUS_SESSION_BUS_ADDRESS` a `unix:path=` naming a file that exists.
        fn bus(&self) -> SessionBus {
            let socket = self.runtime.path().join("session-socket");
            std::fs::write(&socket, "").expect("write");
            let address = format!("unix:path={}", socket.display());
            let bus = session_bus_at(Some(OsStr::new(&address)), None, 0);
            assert!(bus.reachable, "{bus:?}");
            bus
        }

        /// The lookup with `DBUS_SESSION_BUS_ADDRESS` a `unix:path=` naming a file that does not
        /// exist.
        fn missing_socket(&self) -> SessionBus {
            let address = format!("unix:path={}/nonexistent", self.runtime_text());
            session_bus_at(Some(OsStr::new(&address)), None, 0)
        }

        fn mount(&self) -> PathBuf {
            self.dir.path().to_path_buf()
        }

        fn mount_text(&self) -> String {
            self.dir.path().display().to_string()
        }

        /// Creates the cgroup at `relative` (and its parents).
        fn cgroup(&self, relative: &str) -> &Self {
            std::fs::create_dir_all(self.path(relative)).expect("mkdir");
            self
        }

        /// Writes `name` in the cgroup at `relative`, creating the cgroup.
        fn file(&self, relative: &str, name: &str, contents: &str) -> &Self {
            self.cgroup(relative);
            std::fs::write(self.path(relative).join(name), contents).expect("write");
            self
        }

        fn path(&self, relative: &str) -> PathBuf {
            parent::under_mount(self.dir.path(), relative)
        }

        /// The facts for a process in `own` (`None`: no `0::` line), as `euid`, with a soft
        /// open-file limit of 1024 and no hard limit.
        fn facts(&self, own: Option<&str>, euid: u32, session_bus: SessionBus) -> HostFacts {
            self.facts_with(
                own,
                euid,
                session_bus,
                OpenFiles {
                    soft: Some(1024),
                    hard: None,
                    read: true,
                },
            )
        }

        /// [`Self::facts`] with `open_files` as given.
        fn facts_with(
            &self,
            own: Option<&str>,
            euid: u32,
            session_bus: SessionBus,
            open_files: OpenFiles,
        ) -> HostFacts {
            let proc_self_cgroup = match own {
                Some(path) => format!("0::{path}\n"),
                None => "12:pids:/user.slice\n1:name=systemd:/user.slice\n".to_string(),
            };
            read_host_facts_at(
                Some(&proc_self_cgroup),
                self.mount(),
                euid,
                session_bus,
                open_files,
            )
        }
    }

    fn uid() -> u32 {
        crate::murmur_home::current_euid()
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    /// `/user.slice/user-<uid>.slice` with a login session and a user manager whose
    /// `cgroup.controllers` is `delegates`.
    fn login_session(root: &FakeRoot, delegates: Option<&str>) -> String {
        let uid = uid();
        let session = format!("/user.slice/user-{uid}.slice/session-3.scope");
        root.file(&session, "cgroup.controllers", "");
        if let Some(delegates) = delegates {
            root.file(
                &format!("/user.slice/user-{uid}.slice/user@{uid}.service"),
                "cgroup.controllers",
                delegates,
            );
        }
        session
    }

    #[test]
    fn no_delegation_names_the_user_manager_and_its_fix() {
        let root = FakeRoot::new();
        let own = login_session(&root, Some(""));
        let uid = uid();
        let report = diagnose(&root.facts(Some(&own), uid, root.bus()), false);
        assert_eq!(report.setup, HostSetup::LoginSession);
        assert_eq!(report.unit.as_deref(), Some("session-3.scope"));
        assert_eq!(report.scope_source, ScopeSource::UserManager);
        assert!(!report.ready);
        assert_eq!(report.missing, strings(&["memory", "pids", "cpu"]));
        assert_eq!(
            report.cause.as_deref(),
            Some(
                format!(
                    "this host's systemd user manager (user@{uid}.service) delegates no \
                     controllers to the scopes it creates, and a launch needs memory, pids, cpu"
                )
                .as_str()
            )
        );
        assert_eq!(report.fix.as_deref(), Some(FIX_USER_MANAGER));
        assert_eq!(
            FIX_USER_MANAGER,
            "give the systemd user manager memory, pids, cpu and io to delegate (see \
             https://docs.murmur.nexus/reference/resource-limits/#platform-behavior), then \
             restart it \u{2014} the restart ends this user's running processes; on a desktop, log \
             out and back in instead:\n    sudo mkdir -p /etc/systemd/system/user@.service.d\n    \
             printf \"[Service]\\nDelegate=memory pids cpu io\\n\" | sudo tee \
             /etc/systemd/system/user@.service.d/delegate.conf\n    sudo systemctl daemon-reload \
             && sudo systemctl restart user@$(id -u).service && sudo loginctl enable-linger \
             $(whoami)"
        );
        let manager = report.user_manager.as_ref().expect("user manager");
        assert_eq!(
            manager.cgroup,
            format!(
                "{}/user.slice/user-{uid}.slice/user@{uid}.service",
                root.mount_text()
            )
        );
        assert!(manager.controllers.is_empty());
    }

    #[test]
    fn delegation_without_cpu_and_io_names_what_the_user_manager_delegates() {
        let root = FakeRoot::new();
        let own = login_session(&root, Some("memory pids\n"));
        let uid = uid();
        let report = diagnose(&root.facts(Some(&own), uid, root.bus()), true);
        assert_eq!(report.scope_source, ScopeSource::UserManager);
        assert!(!report.ready);
        assert_eq!(report.missing, strings(&["cpu"]));
        assert_eq!(
            report.cause.as_deref(),
            Some(
                format!(
                    "this host's systemd user manager (user@{uid}.service) delegates only memory, \
                     pids to the scopes it creates, and a launch needs memory, pids, cpu"
                )
                .as_str()
            )
        );
        assert_eq!(report.fix.as_deref(), Some(FIX_USER_MANAGER));
    }

    #[test]
    fn a_user_manager_delegating_every_controller_is_ready_and_quiet() {
        let root = FakeRoot::new();
        let uid = uid();
        let manager = format!("/user.slice/user-{uid}.slice/user@{uid}.service");
        let own = format!("{manager}/app.slice/tmux-spawn-1.scope");
        root.file(&manager, "cgroup.controllers", "cpu io memory pids\n")
            .file(&own, "cgroup.controllers", "cpu io memory pids\n");
        let facts = answered(
            root.facts(Some(&own), uid, root.bus()),
            &[(own.as_str(), unit_answer(&own, false))],
        );
        let report = diagnose(&facts, true);
        assert_eq!(report.setup, HostSetup::UserManager);
        assert_eq!(report.unit, Some(format!("user@{uid}.service")));
        assert_eq!(report.scope_source, ScopeSource::UserManager);
        assert!(report.ready);
        assert!(report.missing.is_empty());
        assert_eq!(
            (report.cause.as_deref(), report.fix.as_deref()),
            (None, None)
        );
        let lines = render_launch_host(&report);
        assert_eq!(
            lines[0],
            format!(
                "host setup: systemd user manager (user@{uid}.service) \u{2014} a launch asks the \
                 systemd user manager for a scope; it delegates memory, pids, cpu, io"
            )
        );
        assert!(
            lines[1].starts_with("delegated parent: not adopted \u{2014} "),
            "{lines:?}"
        );
        assert_eq!(
            lines[2],
            format!(
                "delegated scope: not adopted \u{2014} the systemd user manager does not confirm \
                 mur's cgroup: unit tmux-spawn-1.scope does not have Delegate=yes; \
                 {HINT_DELEGATED_SCOPE}"
            )
        );
        assert_eq!(lines[3], USER_SCOPE_NOT_CONFIGURED_LINE);
        assert_eq!(lines[4], BURSTS_SLOWER_LINE);
        assert_eq!(
            lines[5],
            format!("    {}", burst_command_text(&root.mount_text(), ENABLE_ALL))
        );
        assert_eq!(
            lines[6],
            "open files: 1024 (hard unlimited) \u{2014} below 65536, too few to launch many \
             capsules at once"
        );
        assert_eq!(lines.len(), 7, "{lines:?}");
        assert_eq!(report.burst_route, Some(BurstRoute::UserManager));
        assert_eq!(burst_warning(&report), None);
    }

    #[test]
    fn a_user_manager_without_io_prints_a_burst_command_enabling_no_io() {
        let root = FakeRoot::new();
        let uid = uid();
        let manager = format!("/user.slice/user-{uid}.slice/user@{uid}.service");
        let own = format!("{manager}/app.slice/tmux-spawn-1.scope");
        root.file(&manager, "cgroup.controllers", "cpu memory pids\n")
            .file(&own, "cgroup.controllers", "cpu memory pids\n");
        let facts = answered(
            root.facts(Some(&own), uid, root.bus()),
            &[(own.as_str(), unit_answer(&own, false))],
        );
        let report = diagnose(&facts, false);
        assert_eq!(report.scope_source, ScopeSource::UserManager);
        assert!(report.ready);
        assert_eq!(report.burst_route, Some(BurstRoute::UserManager));
        let command = burst_command_text(&root.mount_text(), "+memory +pids +cpu");
        assert_eq!(report.burst_command.as_deref(), Some(command.as_str()));
        assert!(
            command.contains("echo \"+memory +pids +cpu\" >") && !command.contains("+io"),
            "{command}"
        );
        let lines = render_launch_host(&report);
        let bursts = lines
            .iter()
            .position(|line| line == BURSTS_SLOWER_LINE)
            .expect("bursts line");
        assert_eq!(lines[bursts + 1], format!("    {command}"));
    }

    /// The `bursts:` line of a launch that adopts a delegated parent.
    const BURSTS_SUITED_LINE: &str =
        "bursts: suited \u{2014} every launch started here builds under the delegated parent, with \
         no request to the systemd user manager";

    /// The `bursts:` line of mur alone in a delegated user scope, before its command line.
    const BURSTS_NOT_SUITED_LINE: &str =
        "bursts: not suited \u{2014} this mur runs alone in a delegated user scope, one scope per \
         launch, and a burst of such scopes fails in systemd-run itself; for bursts, start the \
         launcher once in one delegated user scope:";

    /// The `bursts:` line of a launch that asks the systemd user manager, before its command line.
    const BURSTS_SLOWER_LINE: &str =
        "bursts: slower \u{2014} every launch asks the systemd user manager for a scope of its own; \
         for bursts, start the launcher once in one delegated user scope, so every launch adopts \
         it as its delegated parent:";

    /// The `+…` list of a `bursts:` command line on a host whose user manager delegates every
    /// named controller.
    const ENABLE_ALL: &str = "+memory +pids +cpu +io";

    /// The `bursts:` command line for the cgroup2 hierarchy at `mount` enabling `enable`, spelled
    /// out.
    fn burst_command_text(mount: &str, enable: &str) -> String {
        format!(
            "systemd-run --user --scope -p Delegate=yes sh -c 'U={mount}$(cut -d: -f3 \
             /proc/self/cgroup); mkdir -p \"$U/launcher\" && echo $$ > \"$U/launcher/cgroup.procs\" \
             && echo \"{enable}\" > \"$U/cgroup.subtree_control\" && exec \"$@\"' sh \
             <launcher command>"
        )
    }

    /// The visible root as the delegated parent, `/launcher` the process's cgroup.
    fn delegated_root(root: &FakeRoot, enabled: &str, listed: &str) {
        root.file("/", "cgroup.type", "domain\n")
            .file("/", "cgroup.subtree_control", enabled)
            .file("/launcher", "cgroup.controllers", listed);
    }

    #[test]
    fn a_correct_delegated_parent_is_adopted_and_quiet() {
        let root = FakeRoot::new();
        delegated_root(&root, "memory pids cpu io\n", "memory pids cpu io\n");
        let report = diagnose(&root.facts(Some("/launcher"), uid(), root.no_bus()), true);
        assert_eq!(report.setup, HostSetup::Other);
        assert_eq!(report.cgroup.as_deref(), Some("/launcher"));
        assert_eq!(report.scope_source, ScopeSource::DelegatedParent);
        assert!(report.ready);
        let parent = report.delegated_parent.as_ref().expect("parent");
        assert!(parent.adopts);
        assert_eq!(parent.reason, None);
        assert_eq!(parent.owner, Some(uid()));
        // The visible root shows without a trailing slash.
        assert_eq!(parent.path.as_deref(), Some(root.mount_text().as_str()));
        assert_eq!(
            parent.subtree_control,
            strings(&["memory", "pids", "cpu", "io"])
        );
        assert_eq!(
            (report.cause.as_deref(), report.fix.as_deref()),
            (None, None)
        );
        assert!(report.missing.is_empty());
        let lines = render_launch_host(&report);
        assert_eq!(
            lines,
            vec![
                format!(
                    "host setup: cgroup /launcher \u{2014} a launch adopts the delegated parent {}",
                    root.mount_text()
                ),
                format!(
                    "delegated parent: would be adopted \u{2014} {}",
                    root.mount_text()
                ),
                BURSTS_SUITED_LINE.to_string(),
                "open files: 1024 (hard unlimited) \u{2014} below 65536, too few to launch many \
                 capsules at once"
                    .to_string(),
            ]
        );
        assert_eq!(report.burst_route, Some(BurstRoute::DelegatedParent));
        assert_eq!(report.burst_command, None);
        assert_eq!(burst_warning(&report), None);
    }

    /// An adopted delegated parent's report with `count` stale cgroups `murmur-1-p` onwards.
    fn with_stale_cgroups(root: &FakeRoot, count: u32) -> LaunchHostReport {
        delegated_root(root, "memory pids cpu io\n", "memory pids cpu io\n");
        let mut report = diagnose(&root.facts(Some("/launcher"), uid(), root.no_bus()), true);
        let parent = report.delegated_parent.as_mut().expect("parent");
        parent.stale_cgroups = (1..=count)
            .map(|pid| format!("{}/murmur-{pid}-p", root.mount_text()))
            .collect();
        report
    }

    #[test]
    fn stale_cgroups_render_a_line_after_the_delegated_parent_only_when_present() {
        let root = FakeRoot::new();
        let quiet = render_launch_host(&with_stale_cgroups(&root, 0));
        assert_eq!(quiet.len(), 4, "{quiet:?}");
        assert!(quiet.iter().all(|line| !line.starts_with("stale cgroups:")));

        let two = render_launch_host(&with_stale_cgroups(&root, 2));
        assert_eq!(two.len(), 5, "{two:?}");
        assert!(two[1].starts_with("delegated parent: would be adopted"));
        assert_eq!(
            two[2],
            format!(
                "stale cgroups: 2 under {} left by launches that are gone (murmur-1-p, \
                 murmur-2-p) \u{2014} mur cgroup sweep removes them",
                root.mount_text()
            )
        );

        let seven = render_launch_host(&with_stale_cgroups(&root, 7));
        assert_eq!(
            seven[2],
            format!(
                "stale cgroups: 7 under {} left by launches that are gone (murmur-1-p, \
                 murmur-2-p, murmur-3-p, murmur-4-p, murmur-5-p and 2 more) \u{2014} mur cgroup \
                 sweep removes them",
                root.mount_text()
            )
        );
        assert_eq!(seven[3], BURSTS_SUITED_LINE, "{seven:?}");
        assert!(seven[4].starts_with("open files:"), "{seven:?}");
    }

    #[test]
    fn the_delegated_parent_report_ends_with_its_stale_cgroups() {
        let root = FakeRoot::new();
        let report = with_stale_cgroups(&root, 1);
        let parent = report.delegated_parent.as_ref().expect("parent");
        let text = serde_json::to_string(parent).expect("json");
        assert!(
            text.ends_with(&format!(
                ",\"stale_cgroups\":[\"{}/murmur-1-p\"]}}",
                root.mount_text()
            )),
            "{text}"
        );
        let none = serde_json::to_string(
            with_stale_cgroups(&FakeRoot::new(), 0)
                .delegated_parent
                .as_ref()
                .expect("parent"),
        )
        .expect("json");
        assert!(none.ends_with(",\"stale_cgroups\":[]}"), "{none}");
    }

    #[test]
    fn a_parent_not_owned_by_this_uid_names_the_system_unit_and_its_fix() {
        let root = FakeRoot::new();
        root.file("/system.slice", "cgroup.type", "domain\n")
            .file(
                "/system.slice",
                "cgroup.subtree_control",
                "memory pids cpu io\n",
            )
            .file(
                "/system.slice/fake.service",
                "cgroup.controllers",
                "memory pids cpu io\n",
            );
        let uid = uid();
        let euid = uid + 1;
        let report = diagnose(
            &root.facts(Some("/system.slice/fake.service"), euid, root.no_bus()),
            false,
        );
        assert_eq!(report.setup, HostSetup::SystemUnit);
        assert_eq!(report.unit.as_deref(), Some("fake.service"));
        assert_eq!(report.scope_source, ScopeSource::None);
        assert!(!report.ready);
        assert!(report.missing.is_empty());
        assert_eq!(report.user_manager, None);
        let parent = report.delegated_parent.as_ref().expect("parent");
        assert_eq!(
            parent.reason.as_deref(),
            Some("parent not owned by this uid")
        );
        let (mount, runtime) = (root.mount_text(), root.runtime_text());
        assert_eq!(
            report.cause,
            Some(format!(
                "mur runs in the system unit fake.service, whose cgroup \
                 ({mount}/system.slice/fake.service) is owned by uid {uid}, not uid {euid}, so the \
                 unit does not delegate it; no delegated parent was adopted (parent not owned by \
                 this uid), and no session bus reaches a systemd user manager \
                 (DBUS_SESSION_BUS_ADDRESS is unset and {runtime}/bus does not exist)"
            ))
        );
        assert_eq!(report.fix, Some(fix_named_unit_for("fake.service")));
    }

    /// `fix_system_unit`'s text, verbatim, for the cgroup2 hierarchy at `mount`.
    fn fix_system_unit_text(mount: &str) -> String {
        format!(
            "run the launcher in a system unit with Delegate=yes as this user, moved into a leaf \
             with the controllers enabled for its children (see \
             https://docs.murmur.nexus/reference/resource-limits/#delegated-parent):\n    sudo \
             systemd-run --uid=$(id -u) --gid=$(id -g) -p Delegate=yes -p LimitNOFILE=65536 \
             --wait --collect --pipe --setenv=HOME=$HOME --setenv=PATH=$PATH sh -c \
             'U={mount}$$(cut -d: -f3 /proc/self/cgroup); mkdir -p \"$$U/launcher\" && echo $$$$ \
             > \"$$U/launcher/cgroup.procs\" && echo \"+memory +pids +cpu +io\" > \
             \"$$U/cgroup.subtree_control\" && exec \"$$@\"' sh <launcher command>"
        )
    }

    /// `fix_named_unit`'s text, verbatim, for `unit`.
    fn fix_named_unit_for(unit: &str) -> String {
        format!(
            "give {unit} Delegate=yes, then restart it (see \
             https://docs.murmur.nexus/reference/resource-limits/#delegated-parent):\n    sudo \
             mkdir -p /etc/systemd/system/{unit}.d\n    printf \
             \"[Service]\\nDelegate=yes\\nLimitNOFILE=65536\\n\" | sudo tee \
             /etc/systemd/system/{unit}.d/delegate.conf\n    sudo systemctl daemon-reload && \
             sudo systemctl restart {unit}"
        )
    }

    /// `/system.slice/<unit>` as mur's cgroup under `/system.slice`, a domain that enables every
    /// controller, the unit's cgroup listing them. Every directory is the test user's, so a
    /// process run as `uid() + 1` sees the tree a root-owned system unit has.
    fn system_unit(root: &FakeRoot, unit: &str) -> String {
        let own = format!("/system.slice/{unit}");
        root.file("/system.slice", "cgroup.type", "domain\n")
            .file(
                "/system.slice",
                "cgroup.subtree_control",
                "memory pids cpu io\n",
            )
            .file(&own, "cgroup.controllers", "memory pids cpu io\n");
        own
    }

    /// The systemd user manager of `euid`, its `cgroup.controllers` `delegates`.
    fn user_manager_of(root: &FakeRoot, euid: u32, delegates: &str) {
        root.file(
            &format!("/user.slice/user-{euid}.slice/user@{euid}.service"),
            "cgroup.controllers",
            delegates,
        );
    }

    /// The phrase no cause may use: it described every ready host as delegated. Split so that a
    /// search of the tree for it finds no use.
    const RETIRED_READY_PHRASE: &str = concat!("look", " delegated");

    /// The reason the refusals in these tests carry.
    const REASON: &str = "cgroup controllers [cpu] are not delegated to /x";

    /// `E-RUN-012`'s message for a refusal with [`REASON`], `cause` and `fix`.
    fn refusal_message(cause: &str, fix: &str) -> String {
        crate::errors::RuntimeError::CgroupDelegationUnavailable {
            reason: REASON.to_string(),
            cause: cause.to_string(),
            fix: fix.to_string(),
        }
        .to_string()
    }

    /// The full refusal text for a transient system unit without `Delegate=` (its session bus
    /// address naming a socket that does not exist, the user manager delegating everything), a
    /// transient unit whose parent enables nothing, a login session whose user manager delegates
    /// too little, and a login session with no bus in both own-cgroup variants.
    #[test]
    fn the_four_host_cases_give_their_full_refusal_text() {
        let uid = uid();
        let root_owned = uid + 1;

        let system = FakeRoot::new();
        let system_own = system_unit(&system, "run-u83.service");
        user_manager_of(&system, root_owned, "cpu io memory pids\n");
        let (system_mount, system_runtime) = (system.mount_text(), system.runtime_text());

        let transient = FakeRoot::new();
        let transient_parent = "/system.slice/run-u83.service";
        transient
            .file(transient_parent, "cgroup.type", "domain\n")
            .file(transient_parent, "cgroup.subtree_control", "")
            .file(
                &format!("{transient_parent}/launcher"),
                "cgroup.controllers",
                "",
            );
        let mut transient_facts = transient.facts(
            Some(&format!("{transient_parent}/launcher")),
            uid,
            transient.no_bus(),
        );
        transient_facts.parent.grandparent_owner = Some(root_owned);
        let transient_parent_path = format!("{}{transient_parent}", transient.mount_text());

        let session = FakeRoot::new();
        let session_own = login_session(&session, Some("memory pids\n"));

        let no_bus = FakeRoot::new();
        let no_bus_own = login_session(&no_bus, Some("cpu io memory pids\n"));
        let (no_bus_mount, no_bus_runtime) = (no_bus.mount_text(), no_bus.runtime_text());

        let cases = [
            (
                "system unit without Delegate",
                system.facts(Some(&system_own), root_owned, system.missing_socket()),
                format!(
                    "mur runs in the system unit run-u83.service, whose cgroup \
                     ({system_mount}/system.slice/run-u83.service) is owned by uid {uid}, not uid \
                     {root_owned}, so the unit does not delegate it; no delegated parent was \
                     adopted (parent not owned by this uid), and no session bus reaches a \
                     systemd user manager (DBUS_SESSION_BUS_ADDRESS is \
                     unix:path={system_runtime}/nonexistent, and {system_runtime}/nonexistent \
                     does not exist)"
                ),
                fix_system_unit_text(&system_mount),
            ),
            (
                "transient unit whose parent enables nothing",
                transient_facts,
                format!(
                    "the cgroup above mur's ({transient_parent_path}) is delegated to uid {uid} \
                     but does not enable memory, pids, cpu for its children"
                ),
                fix_parent_for(&transient_parent_path),
            ),
            (
                "login session, user manager delegating memory and pids",
                session.facts(Some(&session_own), uid, session.bus()),
                format!(
                    "this host's systemd user manager (user@{uid}.service) delegates only memory, \
                     pids to the scopes it creates, and a launch needs memory, pids, cpu"
                ),
                FIX_USER_MANAGER.to_string(),
            ),
            (
                "login session with no bus, own cgroup this uid's",
                no_bus.facts(Some(&no_bus_own), uid, no_bus.no_bus()),
                format!(
                    "mur runs in login session (session-3.scope) but no session bus reaches the \
                     systemd user manager (DBUS_SESSION_BUS_ADDRESS is unset and \
                     {no_bus_runtime}/bus does not exist), and its own cgroup \
                     ({no_bus_mount}{no_bus_own}) is owned by uid {uid} but does not list memory, \
                     pids, cpu"
                ),
                FIX_NO_BUS.to_string(),
            ),
            (
                "login session with no bus, own cgroup another uid's",
                no_bus.facts(Some(&no_bus_own), root_owned, no_bus.no_bus()),
                format!(
                    "mur runs in login session (session-3.scope) but no session bus reaches the \
                     systemd user manager (DBUS_SESSION_BUS_ADDRESS is unset and \
                     {no_bus_runtime}/bus does not exist), and its own cgroup \
                     ({no_bus_mount}{no_bus_own}) is owned by uid {uid}, not uid {root_owned}"
                ),
                FIX_NO_BUS.to_string(),
            ),
        ];
        for (name, facts, cause, fix) in &cases {
            let (found_cause, found_fix) =
                refusal_cause_and_fix(facts, false, &UserManagerRequest::NotMade);
            assert_eq!(&found_cause, cause, "{name}");
            assert_eq!(&found_fix, fix, "{name}");
            let message = refusal_message(&found_cause, &found_fix);
            assert_eq!(
                message,
                format!(
                    "this capsule can spawn subprocesses but no cgroup v2 scope could be created \
                     to bound them ({REASON}); this host: {cause}; on Linux the runtime refuses \
                     to launch rather than run a subprocess tree with no aggregate \
                     memory/pids/cpu ceiling \u{2014} see the cgroup delegation requirement \
                     at https://docs.murmur.nexus/reference/resource-limits/#platform-behavior"
                ),
                "{name}"
            );
            for text in [&message, &found_fix] {
                assert!(!text.contains(RETIRED_READY_PHRASE), "{name}: {text}");
                assert!(!text.contains("systemd user unit"), "{name}: {text}");
                assert!(!text.contains("systemd user delegation"), "{name}: {text}");
            }
        }
    }

    /// A named system unit gets a drop-in giving it `Delegate=yes`, and `mur doctor` prints
    /// the drop-in's commands under its `fix:` line.
    #[test]
    fn a_named_system_unit_without_delegate_gets_a_drop_in_fix() {
        let root = FakeRoot::new();
        let own = system_unit(&root, "launcher.service");
        let uid = uid();
        let euid = uid + 1;
        let facts = root.facts(Some(&own), euid, root.no_bus());
        let report = diagnose(&facts, false);
        assert_eq!(report.setup, HostSetup::SystemUnit);
        assert_eq!(report.unit.as_deref(), Some("launcher.service"));
        assert!(!report.ready);
        let fix = "give launcher.service Delegate=yes, then restart it (see \
                   https://docs.murmur.nexus/reference/resource-limits/#delegated-parent):\n    \
                   sudo mkdir -p /etc/systemd/system/launcher.service.d\n    printf \
                   \"[Service]\\nDelegate=yes\\nLimitNOFILE=65536\\n\" | sudo tee \
                   /etc/systemd/system/launcher.service.d/delegate.conf\n    sudo systemctl \
                   daemon-reload && sudo systemctl restart launcher.service";
        assert_eq!(report.fix.as_deref(), Some(fix));
        let (mount, runtime) = (root.mount_text(), root.runtime_text());
        let cause = format!(
            "mur runs in the system unit launcher.service, whose cgroup \
             ({mount}/system.slice/launcher.service) is owned by uid {uid}, not uid {euid}, so the \
             unit does not delegate it; no delegated parent was adopted (parent not owned by this \
             uid), and no session bus reaches a systemd user manager (DBUS_SESSION_BUS_ADDRESS is \
             unset and {runtime}/bus does not exist)"
        );
        assert_eq!(report.cause.as_deref(), Some(cause.as_str()));
        assert_eq!(
            refusal_cause_and_fix(&facts, false, &UserManagerRequest::NotMade),
            (cause.clone(), fix.to_string())
        );
        let lines = render_launch_host(&report);
        assert_eq!(
            lines[lines.len() - 5..],
            [
                format!("cause: {cause}"),
                "fix: give launcher.service Delegate=yes, then restart it (see \
                 https://docs.murmur.nexus/reference/resource-limits/#delegated-parent):"
                    .to_string(),
                "    sudo mkdir -p /etc/systemd/system/launcher.service.d".to_string(),
                "    printf \"[Service]\\nDelegate=yes\\nLimitNOFILE=65536\\n\" | sudo tee \
                 /etc/systemd/system/launcher.service.d/delegate.conf"
                    .to_string(),
                "    sudo systemctl daemon-reload && sudo systemctl restart launcher.service"
                    .to_string(),
            ]
        );
    }

    /// The `sh -c` body of the system-unit fix reaches `sh`, after `systemd-run` in service mode
    /// turns each `$$` into `$`, as the body the `--scope` burst command hands `sh` unchanged. An
    /// odd run of `$` would leave a `$NAME` for systemd to substitute from the unit's environment.
    #[test]
    fn the_system_unit_fix_survives_systemd_runs_dollar_rewriting() {
        fn sh_body(line: &str) -> &str {
            let start = line.find("sh -c '").expect("an sh -c line") + "sh -c '".len();
            let len = line[start..].find('\'').expect("a closing quote");
            &line[start..start + len]
        }
        let fix = fix_system_unit("/sys/fs/cgroup");
        let printed = sh_body(&fix);
        let mut rewritten = String::new();
        let mut rest = printed;
        while let Some(at) = rest.find('$') {
            rewritten.push_str(&rest[..at]);
            let run = rest[at..].len() - rest[at..].trim_start_matches('$').len();
            assert!(
                run.is_multiple_of(2),
                "a run of {run} `$` at byte {} of {printed:?}",
                printed.len() - rest.len() + at
            );
            rewritten.push_str(&"$".repeat(run / 2));
            rest = &rest[at + run..];
        }
        rewritten.push_str(rest);
        let burst = burst_command_for("/sys/fs/cgroup", NAMED_CONTROLLERS);
        assert_eq!(rewritten, sh_body(&burst));
    }

    /// A system unit's cause names what its own cgroup lacks and ends with the user-manager route:
    /// without a session bus, that none reaches a user manager; with one, that a launch in a system
    /// unit never asks it. A unit whose own cgroup is delegated is built under, with no cause.
    #[test]
    fn a_system_unit_cause_names_its_cgroup_and_the_user_manager_route() {
        let uid = uid();
        let root_owned = uid + 1;

        let too_few = FakeRoot::new();
        let too_few_own = system_unit(&too_few, "run-u7.service");
        too_few.file(&too_few_own, "cgroup.controllers", "memory\n");
        let report = diagnose(
            &too_few.facts(Some(&too_few_own), uid, too_few.no_bus()),
            false,
        );
        assert_eq!(report.missing, strings(&["pids", "cpu"]));
        assert_eq!(
            report.cause,
            Some(format!(
                "mur runs in the system unit run-u7.service, whose cgroup \
                 ({}/system.slice/run-u7.service) is owned by uid {uid} but does not list pids, \
                 cpu, so the unit delegates too few controllers; no delegated parent was adopted \
                 (parent is not a delegation boundary: its parent is also owned by this uid), and \
                 no session bus reaches a systemd user manager (DBUS_SESSION_BUS_ADDRESS is unset \
                 and {}/bus does not exist)",
                too_few.mount_text(),
                too_few.runtime_text()
            ))
        );
        assert_eq!(
            report.fix,
            Some(fix_system_unit_text(&too_few.mount_text()))
        );

        let lacking = FakeRoot::new();
        let lacking_own = system_unit(&lacking, "run-u7.service");
        user_manager_of(&lacking, root_owned, "memory pids\n");
        let report = diagnose(
            &lacking.facts(Some(&lacking_own), root_owned, lacking.bus()),
            false,
        );
        assert_eq!(report.scope_source, ScopeSource::None);
        let never_asks = |root: &FakeRoot| {
            Some(format!(
                "mur runs in the system unit run-u7.service, whose cgroup \
                 ({}/system.slice/run-u7.service) is owned by uid {uid}, not uid {root_owned}, so \
                 the unit does not delegate it; no delegated parent was adopted (parent not owned \
                 by this uid), and a launch in a system unit never asks a systemd user manager \
                 for a scope",
                root.mount_text()
            ))
        };
        assert_eq!(report.cause, never_asks(&lacking));

        let absent = FakeRoot::new();
        let absent_own = system_unit(&absent, "run-u7.service");
        let report = diagnose(
            &absent.facts(Some(&absent_own), root_owned, absent.bus()),
            false,
        );
        assert_eq!(report.cause, never_asks(&absent));

        let delegated = FakeRoot::new();
        let delegated_own = system_unit(&delegated, "run-u7.service");
        user_manager_of(&delegated, uid, "memory pids\n");
        let report = diagnose(
            &delegated.facts(Some(&delegated_own), uid, delegated.bus()),
            false,
        );
        assert_eq!(report.scope_source, ScopeSource::OwnCgroup);
        assert!(report.ready);
        assert_eq!(report.cause, None);
    }

    /// `mur` alone in a system unit (as `mur deploy run` starts it) is asked about once, of the
    /// system manager, and the unit it confirms is adopted and reported; a login session's or a
    /// user manager's `mur` asks the system manager nothing and reads no system bus.
    #[test]
    fn the_system_manager_is_asked_only_about_a_system_unit() {
        let uid = uid();
        let root = FakeRoot::new();
        let own = system_unit(&root, "mur-dep_x.service");
        root.file(&own, "cgroup.procs", "42\n");
        let mut facts = root.facts(Some(&own), uid, root.no_bus());
        let mut asked = Vec::new();
        ask_system_about_own_cgroup_with(
            &mut facts,
            || true,
            |asks, system_bus| {
                assert!(system_bus);
                asked.extend(asks.iter().map(|ask| format!("{ask:?}")));
                vec![UnitAnswer::Unit(unit_delegation::UnitFacts {
                    name: "mur-dep_x.service".to_string(),
                    control_group: Some(own.clone()),
                    delegate: Some(true),
                    delegate_controllers: Some(strings(&["cpu", "io", "memory", "pids"])),
                })]
            },
        );
        assert_eq!(asked, [format!("Cgroup({own:?})")]);
        let report = diagnose_with(&facts, false, 42, &[]);
        assert_eq!(report.scope_source, ScopeSource::DelegatedScope);
        assert!(report.ready);
        let scope = report
            .delegated_scope
            .as_ref()
            .expect("a delegated scope report");
        assert!(scope
            .systemd_answer
            .as_ref()
            .is_some_and(|answer| answer.confirms));
        let lines = render_launch_host(&report);
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("delegated scope: would be adopted")
                    && line.contains("systemd system manager confirms mur-dep_x.service")),
            "{lines:#?}"
        );

        // Not confirmed: the launch builds under its own cgroup and never takes the user
        // manager's route, though a session bus reaches one.
        let declined = FakeRoot::new();
        let own = system_unit(&declined, "mur-dep_x.service");
        declined.file(&own, "cgroup.procs", "42\n");
        user_manager_of(&declined, uid, "cpu io memory pids\n");
        let mut facts = declined.facts(Some(&own), uid, declined.bus());
        ask_system_about_own_cgroup_with(&mut facts, || true, |_, _| vec![UnitAnswer::NoUnit]);
        let report = diagnose_with(&facts, false, 42, &[]);
        assert_eq!(report.scope_source, ScopeSource::OwnCgroup);

        for elsewhere in [
            format!("/user.slice/user-{uid}.slice/session-3.scope"),
            format!("/user.slice/user-{uid}.slice/user@{uid}.service/app.slice/mur-dep_x.service"),
            "/system.slice/murmur-7-0.scope".to_string(),
        ] {
            let root = FakeRoot::new();
            root.file(&elsewhere, "cgroup.controllers", "memory pids cpu io\n");
            let mut facts = root.facts(Some(&elsewhere), uid, root.bus());
            ask_system_about_own_cgroup_with(
                &mut facts,
                || panic!("read the system bus for {elsewhere}"),
                |_, _| panic!("asked the system manager about {elsewhere}"),
            );
            assert_eq!(facts.parent.own_system_unit, None);
        }
    }

    /// A session bus whose socket file exists but refused the launch's connection is read
    /// again as no bus, so the refusal blames the unit, not the user manager it never reached.
    /// `mur` sits in a leaf of the unit, which is no system unit itself, so it may ask the user
    /// manager.
    #[test]
    fn a_refusal_after_the_bus_failed_reads_the_host_as_having_no_bus() {
        let root = FakeRoot::new();
        let unit = system_unit(&root, "run-u83.service");
        root.file(&unit, "cgroup.type", "domain\n");
        let own = format!("{unit}/launcher");
        root.file(&own, "cgroup.controllers", "memory pids cpu io\n");
        let uid = uid();
        let euid = uid + 1;
        user_manager_of(&root, euid, "cpu io memory pids\n");
        let facts = root.facts(Some(&own), euid, root.bus());
        let report = diagnose(&facts, false);
        assert_eq!(report.scope_source, ScopeSource::UserManager);
        assert!(report.ready);
        let mount = root.mount_text();
        assert_eq!(
            refusal_cause_and_fix(
                &facts,
                false,
                &UserManagerRequest::NoBus("Connection refused (os error 111)".to_string())
            ),
            (
                format!(
                    "mur runs in the system unit run-u83.service, whose cgroup \
                     ({mount}/system.slice/run-u83.service/launcher) is owned by uid {uid}, not uid \
                     {euid}, so the unit does not delegate it; no delegated parent was adopted \
                     (parent not owned by this uid), and no session bus reaches a systemd user \
                     manager (a launch's connection to it failed: Connection refused (os error \
                     111))"
                ),
                fix_system_unit_text(&mount)
            )
        );
        for request in [UserManagerRequest::Made, UserManagerRequest::NotMade] {
            assert_eq!(
                refusal_cause_and_fix(&facts, false, &request),
                (
                    format!(
                        "a session bus reaches the systemd user manager (user@{euid}.service), \
                         which delegates memory, pids, cpu, so the step named above is what \
                         failed"
                    ),
                    fix_system_unit_text(&mount)
                ),
                "{request:?}"
            );
        }

        // A failed connection changes nothing when the report did not choose the user manager.
        let adopted = FakeRoot::new();
        delegated_root(&adopted, "memory pids cpu io\n", "memory pids cpu io\n");
        let facts = adopted.facts(Some("/launcher"), uid, adopted.bus());
        assert_eq!(
            refusal_cause_and_fix(
                &facts,
                false,
                &UserManagerRequest::NoBus("Connection refused (os error 111)".to_string())
            ),
            refusal_cause_and_fix(&facts, false, &UserManagerRequest::NotMade)
        );
    }

    /// The session bus lookup, every row of its detail table. Nothing is connected to and
    /// nothing is written.
    #[test]
    fn the_session_bus_lookup_checks_unix_paths_without_connecting() {
        let dir = tempfile::tempdir().expect("tempdir");
        let d = dir.path().display().to_string();
        std::fs::write(dir.path().join("socket"), "").expect("write");
        std::fs::write(dir.path().join("with space"), "").expect("write");
        std::fs::create_dir(dir.path().join("run")).expect("mkdir");
        std::fs::write(dir.path().join("run").join("bus"), "").expect("write");
        std::fs::create_dir(dir.path().join("empty-run")).expect("mkdir");
        let before = snapshot(dir.path());
        let run = dir.path().join("run");
        let empty_run = dir.path().join("empty-run");
        // The address, the runtime dir, the euid, and the lookup's answer.
        type Case<'a> = (Option<String>, Option<&'a Path>, u32, bool, String);
        let cases: Vec<Case> = vec![
            (
                Some(format!("unix:path={d}/nonexistent")),
                None,
                0,
                false,
                format!(
                    "DBUS_SESSION_BUS_ADDRESS is unix:path={d}/nonexistent, and {d}/nonexistent \
                     does not exist"
                ),
            ),
            (
                Some(format!("unix:path={d}/a;unix:path={d}/b")),
                None,
                0,
                false,
                format!(
                    "DBUS_SESSION_BUS_ADDRESS is unix:path={d}/a;unix:path={d}/b, and {d}/a, \
                     {d}/b do not exist"
                ),
            ),
            (
                Some(format!("unix:path={d}/socket")),
                None,
                0,
                true,
                format!("DBUS_SESSION_BUS_ADDRESS is unix:path={d}/socket"),
            ),
            (
                Some(format!("unix:path={d}/with%20space,guid=0123")),
                None,
                0,
                true,
                format!("DBUS_SESSION_BUS_ADDRESS is unix:path={d}/with%20space,guid=0123"),
            ),
            (
                Some(format!("unix:path={d}/nonexistent;unix:path={d}/socket")),
                None,
                0,
                true,
                format!(
                    "DBUS_SESSION_BUS_ADDRESS is unix:path={d}/nonexistent;unix:path={d}/socket"
                ),
            ),
            (
                Some("unix:abstract=/tmp/dbus-gone".to_string()),
                None,
                0,
                true,
                "DBUS_SESSION_BUS_ADDRESS is unix:abstract=/tmp/dbus-gone".to_string(),
            ),
            (
                Some("tcp:host=127.0.0.1,port=1".to_string()),
                None,
                0,
                true,
                "DBUS_SESSION_BUS_ADDRESS is tcp:host=127.0.0.1,port=1".to_string(),
            ),
            (
                Some(format!(
                    "unix:path={d}/nonexistent;tcp:host=127.0.0.1,port=1"
                )),
                None,
                0,
                true,
                format!(
                    "DBUS_SESSION_BUS_ADDRESS is unix:path={d}/nonexistent;tcp:host=127.0.0.1,\
                     port=1"
                ),
            ),
            (
                Some("nonsense".to_string()),
                None,
                0,
                false,
                "DBUS_SESSION_BUS_ADDRESS is nonsense, which names no transport a launch can \
                 connect to"
                    .to_string(),
            ),
            (
                Some(";:path=x;".to_string()),
                None,
                0,
                false,
                "DBUS_SESSION_BUS_ADDRESS is ;:path=x;, which names no transport a launch can \
                 connect to"
                    .to_string(),
            ),
            (
                Some(String::new()),
                Some(run.as_path()),
                0,
                false,
                "DBUS_SESSION_BUS_ADDRESS is set but empty".to_string(),
            ),
            (
                None,
                Some(empty_run.as_path()),
                0,
                false,
                format!("DBUS_SESSION_BUS_ADDRESS is unset and {d}/empty-run/bus does not exist"),
            ),
            (
                None,
                Some(run.as_path()),
                0,
                true,
                format!("{d}/run/bus exists"),
            ),
            // A set but empty `XDG_RUNTIME_DIR` is used as given: `bus`, relative to the working
            // directory.
            (
                None,
                Some(Path::new("")),
                0,
                false,
                "DBUS_SESSION_BUS_ADDRESS is unset and bus does not exist".to_string(),
            ),
            (
                None,
                None,
                4_000_000_000,
                false,
                "DBUS_SESSION_BUS_ADDRESS is unset and /run/user/4000000000/bus does not exist"
                    .to_string(),
            ),
        ];
        for (address, runtime_dir, euid, reachable, detail) in cases {
            let found = session_bus_at(
                address.as_deref().map(OsStr::new),
                runtime_dir.map(Path::as_os_str),
                euid,
            );
            assert_eq!(
                found,
                SessionBus { reachable, detail },
                "{address:?} {runtime_dir:?}"
            );
        }
        assert_eq!(snapshot(dir.path()), before);
    }

    /// Every fixture the matrix below diagnoses, with a name.
    fn every_fixture() -> Vec<(&'static str, FakeRoot, HostFacts)> {
        let uid = uid();
        let mut fixtures = Vec::new();
        let mut add = |name: &'static str, build: &dyn Fn(&FakeRoot) -> HostFacts| {
            let root = FakeRoot::new();
            let facts = build(&root);
            fixtures.push((name, root, facts));
        };
        add("user manager delegating nothing", &|root| {
            let own = login_session(root, Some(""));
            root.facts(Some(&own), uid, root.bus())
        });
        add("user manager delegating memory and pids", &|root| {
            let own = login_session(root, Some("memory pids"));
            root.facts(Some(&own), uid, root.bus())
        });
        add("ready user manager", &|root| {
            let manager = format!("/user.slice/user-{uid}.slice/user@{uid}.service");
            let own = format!("{manager}/app.slice/tmux-spawn-1.scope");
            root.file(&manager, "cgroup.controllers", "cpu io memory pids\n")
                .file(&own, "cgroup.controllers", "cpu io memory pids\n");
            root.facts(Some(&own), uid, root.bus())
        });
        add("user manager tree with no bus", &|root| {
            let manager = format!("/user.slice/user-{uid}.slice/user@{uid}.service");
            let own = format!("{manager}/app.slice/tmux-spawn-1.scope");
            root.file(&manager, "cgroup.controllers", "cpu io memory pids\n")
                .file(&own, "cgroup.controllers", "");
            root.facts(Some(&own), uid, root.no_bus())
        });
        add("ready delegated parent", &|root| {
            delegated_root(root, "memory pids cpu io\n", "memory pids cpu io\n");
            root.facts(Some("/launcher"), uid, root.no_bus())
        });
        add("parent enabling too little", &|root| {
            delegated_root(root, "memory pids\n", "memory pids\n");
            root.facts(Some("/launcher"), uid, root.no_bus())
        });
        add("own cgroup listing too little", &|root| {
            delegated_root(root, "memory pids cpu io\n", "memory pids\n");
            root.facts(Some("/launcher"), uid, root.no_bus())
        });
        add("named system unit", &|root| {
            let own = system_unit(root, "fake.service");
            root.facts(Some(&own), uid + 1, root.no_bus())
        });
        add("transient system unit, missing socket", &|root| {
            let own = system_unit(root, "run-u83.service");
            user_manager_of(root, uid + 1, "cpu io memory pids\n");
            root.facts(Some(&own), uid + 1, root.missing_socket())
        });
        add("transient system unit, stale socket", &|root| {
            let own = system_unit(root, "run-u83.service");
            user_manager_of(root, uid + 1, "cpu io memory pids\n");
            root.facts(Some(&own), uid + 1, root.bus())
        });
        add("login session with no bus", &|root| {
            let own = login_session(root, Some("cpu io memory pids"));
            root.facts(Some(&own), uid, root.no_bus())
        });
        add("login session with no user manager", &|root| {
            let own = login_session(root, None);
            root.facts(Some(&own), uid, root.bus())
        });
        add("no cgroup v2", &|root| root.facts(None, uid, root.bus()));
        add("ready own cgroup", &|root| {
            root.file("/srv/mur", "cgroup.controllers", "cpu memory pids\n");
            root.facts(Some("/srv/mur"), uid, root.no_bus())
        });
        add("other cgroup", &|root| {
            root.file("/srv", "cgroup.type", "domain\n").file(
                "/srv/mur",
                "cgroup.controllers",
                "memory\n",
            );
            root.facts(Some("/srv/mur"), uid, root.no_bus())
        });
        fixtures
    }

    /// Over every fixture and io limit, a report that is not ready, or ready on its own cgroup,
    /// has no burst route, no `bursts:` line and no `W-RUN-018`; a ready report's route follows
    /// its scope source, and its `bursts:` line, with the command line under it, comes right
    /// before `open files:`. Only the per-launch scope warns.
    #[test]
    fn the_bursts_line_follows_the_route_and_sits_before_open_files() {
        for (name, root, facts) in &every_fixture() {
            for declares_io_limit in [false, true] {
                let report = diagnose(facts, declares_io_limit);
                let at = format!("{name}, io {declares_io_limit}");
                let lines = render_launch_host(&report);
                let expected = match (report.scope_source, report.ready) {
                    (ScopeSource::DelegatedParent, true) => Some(BurstRoute::DelegatedParent),
                    (ScopeSource::DelegatedScope, true) => Some(BurstRoute::PerLaunchScope),
                    (ScopeSource::UserManager, true) => Some(BurstRoute::UserManager),
                    _ => None,
                };
                assert_eq!(report.burst_route, expected, "{at}");
                assert_eq!(
                    burst_warning(&report).is_some(),
                    expected == Some(BurstRoute::PerLaunchScope),
                    "{at}"
                );
                let open_files = lines
                    .iter()
                    .position(|line| line.starts_with("open files:"))
                    .expect("open files line");
                let bursts = lines.iter().position(|line| line.starts_with("bursts:"));
                let command = format!("    {}", burst_command_text(&root.mount_text(), ENABLE_ALL));
                match expected {
                    None => {
                        assert_eq!(bursts, None, "{at}: {lines:?}");
                        assert_eq!(report.burst_command, None, "{at}");
                    }
                    Some(BurstRoute::DelegatedParent) => {
                        assert_eq!(bursts, Some(open_files - 1), "{at}: {lines:?}");
                        assert_eq!(lines[open_files - 1], BURSTS_SUITED_LINE, "{at}");
                        assert_eq!(report.burst_command, None, "{at}");
                    }
                    Some(route) => {
                        assert_eq!(bursts, Some(open_files - 2), "{at}: {lines:?}");
                        let line = if route == BurstRoute::UserManager {
                            BURSTS_SLOWER_LINE
                        } else {
                            BURSTS_NOT_SUITED_LINE
                        };
                        assert_eq!(lines[open_files - 2], line, "{at}");
                        assert_eq!(lines[open_files - 1], command, "{at}");
                    }
                }
                if !report.ready {
                    assert_eq!(report.burst_route, None, "{at}");
                }
            }
        }
    }

    /// Over every fixture, io limit and user-manager request, no refusal says a cgroup looks
    /// or is delegated unless the facts show it, and the systemd user unit fix is named only for
    /// a process in a user manager's tree. The three ready causes and the setup-neutral fix,
    /// verbatim.
    #[test]
    fn refusals_never_call_a_cgroup_delegated_that_was_not_found_delegated() {
        let uid = uid();
        let requests = [
            UserManagerRequest::NotMade,
            UserManagerRequest::NoBus("Connection refused (os error 111)".to_string()),
            UserManagerRequest::Made,
        ];
        let fixtures = every_fixture();
        for (name, _root, facts) in &fixtures {
            let euid = facts.parent.euid;
            for declares_io_limit in [false, true] {
                let report = diagnose(facts, declares_io_limit);
                for request in &requests {
                    let (cause, fix) = refusal_cause_and_fix(facts, declares_io_limit, request);
                    let at = format!("{name}, io {declares_io_limit}, {request:?}");
                    for text in [&cause, &fix] {
                        assert!(!text.contains(RETIRED_READY_PHRASE), "{at}: {text}");
                        assert!(!text.contains("not delegated to uid"), "{at}: {text}");
                    }
                    if fix.contains("the systemd user unit `mur` runs under") {
                        assert_eq!(report.setup, HostSetup::UserManager, "{at}: {fix}");
                    }
                    if cause.contains(&format!("is delegated to uid {euid}")) {
                        assert_eq!(facts.parent.parent_owner, Some(euid), "{at}: {cause}");
                    }
                    if cause.contains(&format!("is owned by uid {euid} and lists")) {
                        assert_eq!(facts.parent.own_owner, Some(euid), "{at}: {cause}");
                        assert!(
                            missing_controllers(
                                &facts.parent.own_controllers,
                                REQUIRED_CONTROLLERS
                            )
                            .is_empty(),
                            "{at}: {cause}"
                        );
                    }
                    if cause.contains("which delegates memory, pids, cpu") {
                        let (_, controllers) = facts.user_manager.as_ref().expect(&at);
                        assert!(
                            missing_controllers(controllers, REQUIRED_CONTROLLERS).is_empty(),
                            "{at}: {cause}"
                        );
                    }
                }
            }
        }

        let ready = |wanted: &str| {
            let (_, root, facts) = fixtures
                .iter()
                .find(|(name, _, _)| *name == wanted)
                .expect(wanted);
            (
                root.mount_text(),
                refusal_cause_and_fix(facts, false, &UserManagerRequest::NotMade),
            )
        };
        let (mount, refusal) = ready("ready delegated parent");
        assert_eq!(
            refusal,
            (
                format!(
                    "the cgroup above mur's ({mount}) is delegated to uid {uid} and enables \
                     memory, pids, cpu for its children, so the step named above is what failed"
                ),
                FIX_ANY.to_string()
            )
        );
        let (_, refusal) = ready("ready user manager");
        assert_eq!(
            refusal,
            (
                format!(
                    "a session bus reaches the systemd user manager (user@{uid}.service), which \
                     delegates memory, pids, cpu, so the step named above is what failed"
                ),
                FIX_GENERIC.to_string()
            )
        );
        let (mount, refusal) = ready("ready own cgroup");
        assert_eq!(
            refusal,
            (
                format!(
                    "mur's own cgroup ({mount}/srv/mur) is owned by uid {uid} and lists memory, \
                     pids, cpu, so the step named above is what failed"
                ),
                FIX_ANY.to_string()
            )
        );
        assert_eq!(
            FIX_ANY,
            "`mur` needs a cgroup delegated to its uid with memory, pids, cpu and io: \
             `Delegate=yes` on the systemd unit it runs in, or a session bus to a systemd user \
             manager that delegates them \u{2014} see \
             https://docs.murmur.nexus/reference/resource-limits/#platform-behavior"
        );
        assert_eq!(
            FIX_GENERIC,
            "the systemd user unit `mur` runs under needs `Delegate=yes` for memory, pids, cpu \
             and io \u{2014} see https://docs.murmur.nexus/reference/resource-limits/#platform-behavior"
        );
    }

    /// The open-file decision table: the `open files:` line, whether `W-RUN-016` fires,
    /// and which fix it names.
    #[test]
    fn open_file_limits_below_the_floor_warn_and_name_their_fix() {
        assert_eq!(OPEN_FILES_FLOOR, 65_536);
        let link = "https://docs.murmur.nexus/reference/diagnostics/#w-run-016";
        let roomy = format!(
            "raise it where the launcher starts: LimitNOFILE=65536 in its systemd unit, or ulimit \
             -n 65536 in its shell \u{2014} see {link}"
        );
        let capped = |hard: &str| {
            format!(
                "raise it where the launcher starts: LimitNOFILE=65536 in its systemd unit; ulimit \
                 -n 65536 needs a hard limit of at least 65536, and this one is {hard} \u{2014} \
                 see {link}"
            )
        };
        let message = |soft: &str, hard: &str| {
            format!(
                "the open-file limit here is {soft} (hard {hard}), below 65536: a launcher started \
                 with it runs out of file descriptors with a few hundred capsules in flight"
            )
        };
        let low = " \u{2014} below 65536, too few to launch many capsules at once";
        let read = |soft: Option<u64>, hard: Option<u64>| OpenFiles {
            soft,
            hard,
            read: true,
        };
        let cases = [
            (
                read(Some(1024), Some(1_048_576)),
                format!("open files: 1024 (hard 1048576){low}"),
                Some((message("1024", "1048576"), roomy.clone())),
            ),
            (
                read(Some(1024), None),
                format!("open files: 1024 (hard unlimited){low}"),
                Some((message("1024", "unlimited"), roomy.clone())),
            ),
            (
                read(Some(1024), Some(4096)),
                format!("open files: 1024 (hard 4096){low}"),
                Some((message("1024", "4096"), capped("4096"))),
            ),
            (
                read(Some(65_535), Some(65_535)),
                format!("open files: 65535 (hard 65535){low}"),
                Some((message("65535", "65535"), capped("65535"))),
            ),
            (
                read(Some(65_535), Some(65_536)),
                format!("open files: 65535 (hard 65536){low}"),
                Some((message("65535", "65536"), roomy.clone())),
            ),
            (
                read(Some(65_536), Some(65_536)),
                "open files: 65536 (hard 65536)".to_string(),
                None,
            ),
            (
                read(Some(1_048_576), Some(1_048_576)),
                "open files: 1048576 (hard 1048576)".to_string(),
                None,
            ),
            (
                read(None, None),
                "open files: unlimited (hard unlimited)".to_string(),
                None,
            ),
            (
                OpenFiles::default(),
                "open files: unknown".to_string(),
                None,
            ),
        ];
        for (open_files, line, warning) in cases {
            assert_eq!(render_open_files(&open_files), line, "{open_files:?}");
            assert_eq!(open_files.is_low(), warning.is_some(), "{open_files:?}");
            assert_eq!(
                open_files_warning(&open_files),
                warning.map(|(message, fix)| OpenFilesWarning { message, fix }),
                "{open_files:?}"
            );
        }
        assert_eq!(
            open_files_warning(&LaunchHostReport::not_linux().open_files),
            None
        );

        // The line in `mur doctor`'s block comes from the report's own limit.
        let root = FakeRoot::new();
        delegated_root(&root, "memory pids cpu io\n", "memory pids cpu io\n");
        let report = diagnose(
            &root.facts_with(
                Some("/launcher"),
                uid(),
                root.no_bus(),
                read(Some(1024), Some(1_048_576)),
            ),
            false,
        );
        assert_eq!(
            render_launch_host(&report)[3],
            format!("open files: 1024 (hard 1048576){low}")
        );
    }

    fn fix_parent_for(path: &str) -> String {
        format!(
            "enable the controllers for the children of {path}, with no process left directly in \
             it (see https://docs.murmur.nexus/reference/resource-limits/#delegated-parent):\n    \
             echo \"+memory +pids +cpu +io\" > {path}/cgroup.subtree_control"
        )
    }

    #[test]
    fn a_parent_that_does_not_enable_the_controllers_names_them_and_its_fix() {
        let root = FakeRoot::new();
        delegated_root(&root, "memory pids\n", "memory pids\n");
        let uid = uid();
        let report = diagnose(&root.facts(Some("/launcher"), uid, root.no_bus()), false);
        assert_eq!(report.scope_source, ScopeSource::None);
        assert!(!report.ready);
        assert_eq!(report.missing, strings(&["cpu"]));
        let mount = root.mount_text();
        assert_eq!(
            report.cause.as_deref(),
            Some(
                format!(
                    "the cgroup above mur's ({mount}) is delegated to uid {uid} but does not \
                     enable cpu for its children"
                )
                .as_str()
            )
        );
        assert_eq!(report.fix, Some(fix_parent_for(&mount)));
        assert_eq!(
            report
                .delegated_parent
                .as_ref()
                .and_then(|parent| parent.reason.as_deref()),
            Some("parent does not enable cpu")
        );
    }

    #[test]
    fn a_parent_that_enables_nothing_names_every_controller() {
        let root = FakeRoot::new();
        delegated_root(&root, "", "");
        let uid = uid();
        let report = diagnose(&root.facts(Some("/launcher"), uid, root.no_bus()), false);
        assert_eq!(report.missing, strings(&["memory", "pids", "cpu"]));
        let mount = root.mount_text();
        assert_eq!(
            report.cause,
            Some(format!(
                "the cgroup above mur's ({mount}) is delegated to uid {uid} but does not enable \
                 memory, pids, cpu for its children"
            ))
        );
        assert_eq!(report.fix, Some(fix_parent_for(&mount)));
    }

    /// `io` blocks the parent only when the capsule declares an io limit, and never the own
    /// cgroup: with the parent lacking `io` and the own cgroup listing memory, pids and cpu, the
    /// launch builds under the own cgroup.
    #[test]
    fn a_declared_io_limit_makes_io_blocking_for_the_parent_only() {
        let root = FakeRoot::new();
        delegated_root(&root, "memory pids cpu\n", "memory pids cpu\n");
        let uid = uid();
        let undeclared = diagnose(&root.facts(Some("/launcher"), uid, root.no_bus()), false);
        assert_eq!(undeclared.scope_source, ScopeSource::DelegatedParent);
        let declared = diagnose(&root.facts(Some("/launcher"), uid, root.no_bus()), true);
        assert_eq!(declared.scope_source, ScopeSource::OwnCgroup);
        assert!(declared.ready);
        assert_eq!(declared.cause, None);
        assert_eq!(
            declared
                .delegated_parent
                .as_ref()
                .and_then(|parent| parent.reason.as_deref()),
            Some("parent does not enable io")
        );
        assert_eq!(
            render_launch_host(&declared)[0],
            format!(
                "host setup: cgroup /launcher \u{2014} a launch builds under mur's own cgroup, \
                 delegated to uid {uid}"
            )
        );
    }

    /// With the own cgroup unreadable, nothing else is ready, and the parent's missing `io` is the
    /// cause.
    #[test]
    fn a_parent_without_io_under_a_declared_io_limit_names_io() {
        let root = FakeRoot::new();
        root.file("/", "cgroup.type", "domain\n").file(
            "/",
            "cgroup.subtree_control",
            "memory pids cpu\n",
        );
        let uid = uid();
        let report = diagnose(&root.facts(Some("/launcher"), uid, root.no_bus()), true);
        assert!(!report.ready);
        assert_eq!(report.missing, strings(&["io"]));
        let mount = root.mount_text();
        assert_eq!(
            report.cause,
            Some(format!(
                "the cgroup above mur's ({mount}) is delegated to uid {uid} but does not enable io \
                 for its children"
            ))
        );
        assert_eq!(report.fix, Some(fix_parent_for(&mount)));
    }

    #[test]
    fn an_own_cgroup_that_does_not_list_the_controllers_names_them() {
        let root = FakeRoot::new();
        delegated_root(&root, "memory pids cpu io\n", "memory pids\n");
        let uid = uid();
        let report = diagnose(&root.facts(Some("/launcher"), uid, root.no_bus()), false);
        assert!(!report.ready);
        assert_eq!(report.missing, strings(&["cpu"]));
        let mount = root.mount_text();
        assert_eq!(
            report.cause,
            Some(format!(
                "the cgroup above mur's ({mount}) is delegated to uid {uid} but mur's own cgroup \
                 does not list cpu"
            ))
        );
        assert_eq!(report.fix, Some(fix_parent_for(&mount)));
    }

    #[test]
    fn a_login_session_without_a_session_bus_names_the_missing_bus() {
        let root = FakeRoot::new();
        let own = login_session(&root, Some("cpu io memory pids"));
        let uid = uid();
        let report = diagnose(&root.facts(Some(&own), uid, root.no_bus()), false);
        assert_eq!(report.setup, HostSetup::LoginSession);
        assert_eq!(report.scope_source, ScopeSource::None);
        assert!(!report.ready);
        assert!(!report.session_bus);
        assert_eq!(report.missing, strings(&["memory", "pids", "cpu"]));
        let (mount, runtime) = (root.mount_text(), root.runtime_text());
        assert_eq!(
            report.cause,
            Some(format!(
                "mur runs in login session (session-3.scope) but no session bus reaches the \
                 systemd user manager (DBUS_SESSION_BUS_ADDRESS is unset and {runtime}/bus does \
                 not exist), and its own cgroup ({mount}{own}) is owned by uid {uid} but does not \
                 list memory, pids, cpu"
            ))
        );
        assert_eq!(
            report.fix.as_deref(),
            Some(
                "start mur from a login that reaches the systemd user manager's session bus (an \
                 ssh or desktop login sets DBUS_SESSION_BUS_ADDRESS or $XDG_RUNTIME_DIR/bus; su \
                 and sudo do not), or run the launcher in a system unit with Delegate=yes \u{2014} \
                 see https://docs.murmur.nexus/reference/resource-limits/#delegated-parent"
            )
        );
    }

    #[test]
    fn a_session_bus_without_a_user_manager_names_linger() {
        let root = FakeRoot::new();
        let own = login_session(&root, None);
        let uid = uid();
        let report = diagnose(&root.facts(Some(&own), uid, root.bus()), false);
        assert_eq!(report.scope_source, ScopeSource::None);
        assert_eq!(report.user_manager, None);
        assert!(!report.ready);
        let mount = root.mount_text();
        assert_eq!(
            report.cause,
            Some(format!(
                "no systemd user manager runs for uid {uid} (no \
                 {mount}/user.slice/user-{uid}.slice/user@{uid}.service), so no launch can ask it \
                 for a scope"
            ))
        );
        assert_eq!(
            report.fix.as_deref(),
            Some(
                "start a systemd user manager for this user, then log in again (see \
                 https://docs.murmur.nexus/reference/resource-limits/#platform-behavior):\n    \
                 sudo loginctl enable-linger $(whoami)"
            )
        );
    }

    #[test]
    fn no_cgroup_v2_names_the_boot_option() {
        let root = FakeRoot::new();
        let report = diagnose(&root.facts(None, uid(), root.bus()), false);
        assert_eq!(report.setup, HostSetup::NoCgroupV2);
        assert_eq!(report.cgroup, None);
        assert_eq!(report.scope_source, ScopeSource::None);
        assert!(!report.ready);
        assert_eq!(
            report.cause.as_deref(),
            Some("this host has no cgroup v2 unified hierarchy")
        );
        assert_eq!(
            report.fix.as_deref(),
            Some(
                "boot the host with the cgroup v2 unified hierarchy \
                 (systemd.unified_cgroup_hierarchy=1 on the kernel command line) \u{2014} see \
                 https://docs.murmur.nexus/reference/resource-limits/#platform-behavior"
            )
        );
        assert_eq!(
            render_launch_host(&report)[0],
            "host setup: no cgroup v2 unified hierarchy \u{2014} no delegated cgroup is reachable"
        );
    }

    #[test]
    fn an_own_cgroup_owned_and_listing_the_controllers_is_ready_without_a_bus() {
        let root = FakeRoot::new();
        root.file("/srv/mur", "cgroup.controllers", "cpu memory pids\n");
        let report = diagnose(&root.facts(Some("/srv/mur"), uid(), root.no_bus()), false);
        assert_eq!(report.setup, HostSetup::Other);
        assert_eq!(report.scope_source, ScopeSource::OwnCgroup);
        assert!(report.ready);
        assert_eq!((report.cause, report.fix), (None, None));
    }

    #[test]
    fn any_other_cgroup_names_its_owner_and_gets_the_setup_neutral_fix() {
        let root = FakeRoot::new();
        root.file("/srv", "cgroup.type", "domain\n").file(
            "/srv/mur",
            "cgroup.controllers",
            "memory\n",
        );
        let uid = uid();
        let report = diagnose(&root.facts(Some("/srv/mur"), uid, root.no_bus()), false);
        assert_eq!(report.scope_source, ScopeSource::None);
        assert_eq!(report.missing, strings(&["pids", "cpu"]));
        let (mount, runtime) = (root.mount_text(), root.runtime_text());
        assert_eq!(
            report.cause,
            Some(format!(
                "mur's cgroup ({mount}/srv/mur) is owned by uid {uid} but does not list pids, cpu; \
                 no delegated parent was adopted (parent is not a delegation boundary: its parent \
                 is also owned by this uid), and no session bus reaches a systemd user manager \
                 (DBUS_SESSION_BUS_ADDRESS is unset and {runtime}/bus does not exist)"
            ))
        );
        assert_eq!(report.fix.as_deref(), Some(FIX_ANY));

        let other_uid = diagnose(&root.facts(Some("/srv/mur"), uid + 1, root.no_bus()), false);
        assert!(other_uid.missing.is_empty());
        assert!(
            other_uid
                .cause
                .as_deref()
                .is_some_and(|cause| cause.starts_with(&format!(
                    "mur's cgroup ({mount}/srv/mur) is owned by uid {uid}, not uid {}; ",
                    uid + 1
                ))),
            "{:?}",
            other_uid.cause
        );
        let unreadable = diagnose(&root.facts(Some("/srv/gone"), uid, root.no_bus()), false);
        assert!(
            unreadable
                .cause
                .as_deref()
                .is_some_and(|cause| cause.starts_with(&format!(
                    "mur's cgroup ({mount}/srv/gone) is not owned by uid {uid}; "
                ))),
            "{:?}",
            unreadable.cause
        );
    }

    #[test]
    fn the_path_classification_table() {
        let cases: &[(Option<&str>, HostSetup, Option<&str>)] = &[
            (None, HostSetup::NoCgroupV2, None),
            (
                Some("/user.slice/user-1000.slice/user@1000.service/app.slice/tmux.scope"),
                HostSetup::UserManager,
                Some("user@1000.service"),
            ),
            (
                Some(
                    "/user.slice/user-1000.slice/user@1000.service/app.slice/murmur-1-0.scope/\
                     murmur-supervisor",
                ),
                HostSetup::UserManager,
                Some("user@1000.service"),
            ),
            (
                Some("/user.slice/user-1000.slice/session-3.scope"),
                HostSetup::LoginSession,
                Some("session-3.scope"),
            ),
            (
                Some("/user.slice/user-1000.slice/session-c2.scope/murmur-supervisor"),
                HostSetup::LoginSession,
                Some("session-c2.scope"),
            ),
            (
                Some("/system.slice/runner.service"),
                HostSetup::SystemUnit,
                Some("runner.service"),
            ),
            (
                Some("/system.slice/runner.service/murmur-4242-p/murmur-supervisor"),
                HostSetup::SystemUnit,
                Some("runner.service"),
            ),
            (Some("/system.slice"), HostSetup::Other, None),
            (
                Some("/user.slice/user-x.slice/session-3.scope"),
                HostSetup::Other,
                None,
            ),
            (Some("/launcher"), HostSetup::Other, None),
            (Some("/"), HostSetup::Other, None),
        ];
        for (path, setup, unit) in cases {
            assert_eq!(
                classify(*path),
                (*setup, unit.map(str::to_string)),
                "{path:?}"
            );
        }
    }

    #[test]
    fn the_user_manager_is_found_through_the_own_path_or_the_euid() {
        assert_eq!(
            user_manager_path(
                "/user.slice/user-1000.slice/user@1000.service/app.slice/x.scope",
                7
            ),
            "/user.slice/user-1000.slice/user@1000.service"
        );
        assert_eq!(
            user_manager_path("/system.slice/runner.service", 1001),
            "/user.slice/user-1001.slice/user@1001.service"
        );
    }

    #[test]
    fn unlimited_and_unreadable_open_files_render_apart() {
        let unlimited = OpenFiles {
            soft: None,
            hard: None,
            read: true,
        };
        assert_eq!(
            render_open_files(&unlimited),
            "open files: unlimited (hard unlimited)"
        );
        assert_eq!(
            render_open_files(&OpenFiles::default()),
            "open files: unknown"
        );
        let json = serde_json::to_value(unlimited).expect("json");
        assert_eq!(json, serde_json::json!({ "soft": null, "hard": null }));
    }

    #[test]
    fn the_report_serializes_with_its_keys_in_order() {
        let root = FakeRoot::new();
        let own = login_session(&root, Some("memory pids"));
        let report = diagnose(&root.facts(Some(&own), uid(), root.bus()), false);
        let text = serde_json::to_string(&report).expect("json");
        let keys = [
            "setup",
            "cgroup",
            "unit",
            "euid",
            "scope_source",
            "ready",
            "burst_route",
            "delegated_parent",
            "delegated_scope",
            "user_scope",
            "own_controllers",
            "session_bus",
            "user_manager",
            "missing",
            "cause",
            "fix",
            "open_files",
        ];
        let positions: Vec<usize> = keys
            .iter()
            .map(|key| text.find(&format!("\"{key}\":")).expect(key))
            .collect();
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{text}");
        let value = serde_json::to_value(&report).expect("json");
        assert_eq!(value["setup"], "login-session");
        assert_eq!(value["session_bus"], true);
        assert_eq!(value["scope_source"], "user-manager");
        assert_eq!(value["ready"], false);
        assert_eq!(value["burst_route"], serde_json::Value::Null);
        assert!(value.get("burst_command").is_none(), "{text}");
        assert_eq!(value["missing"], serde_json::json!(["cpu"]));
        assert_eq!(
            value["open_files"],
            serde_json::json!({ "soft": 1024, "hard": null })
        );
    }

    /// Every entry under `root` with its modification time.
    fn snapshot(root: &Path) -> BTreeMap<PathBuf, SystemTime> {
        let mut entries = BTreeMap::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(path) = pending.pop() {
            let metadata = std::fs::symlink_metadata(&path).expect("metadata");
            entries.insert(path.clone(), metadata.modified().expect("mtime"));
            if metadata.is_dir() {
                for entry in std::fs::read_dir(&path).expect("read_dir").flatten() {
                    pending.push(entry.path());
                }
            }
        }
        entries
    }

    #[test]
    fn reading_and_diagnosing_change_nothing_in_the_tree() {
        let root = FakeRoot::new();
        let own = login_session(&root, Some("memory"));
        delegated_root(&root, "memory pids\n", "memory pids\n");
        let (bus, no_bus) = (root.bus(), root.no_bus());
        let before = (snapshot(&root.mount()), snapshot(root.runtime.path()));
        let requests = [
            UserManagerRequest::NotMade,
            UserManagerRequest::NoBus("Connection refused (os error 111)".to_string()),
            UserManagerRequest::Made,
        ];
        for (path, session_bus) in [
            (own.as_str(), &bus),
            ("/launcher", &no_bus),
            ("/gone/x", &bus),
        ] {
            for declares_io_limit in [false, true] {
                let facts = root.facts(Some(path), uid(), session_bus.clone());
                let report = diagnose(&facts, declares_io_limit);
                let _ = render_launch_host(&report);
                let _ = open_files_warning(&report.open_files);
                for request in &requests {
                    let _ = refusal_cause_and_fix(&facts, declares_io_limit, request);
                }
            }
        }
        let _ = root.missing_socket();
        assert_eq!(
            (snapshot(&root.mount()), snapshot(root.runtime.path())),
            before
        );
    }

    #[test]
    fn refusal_on_a_host_that_is_not_ready_carries_its_cause_and_fix() {
        let root = FakeRoot::new();
        delegated_root(&root, "", "");
        let facts = root.facts(Some("/launcher"), uid(), root.no_bus());
        let report = diagnose(&facts, false);
        for request in [UserManagerRequest::NotMade, UserManagerRequest::Made] {
            assert_eq!(
                refusal_cause_and_fix(&facts, false, &request),
                (
                    report.cause.clone().expect("cause"),
                    report.fix.clone().expect("fix")
                )
            );
        }
    }

    #[test]
    fn refusal_on_a_ready_host_names_the_route_that_looked_usable() {
        let root = FakeRoot::new();
        delegated_root(&root, "memory pids cpu io\n", "memory pids cpu io\n");
        let uid = uid();
        let facts = root.facts(Some("/launcher"), uid, root.no_bus());
        assert!(diagnose(&facts, false).ready);
        assert_eq!(
            refusal_cause_and_fix(&facts, false, &UserManagerRequest::NotMade),
            (
                format!(
                    "the cgroup above mur's ({}) is delegated to uid {uid} and enables memory, \
                     pids, cpu for its children, so the step named above is what failed",
                    root.mount_text()
                ),
                FIX_ANY.to_string()
            )
        );
    }

    /// `E-RUN-012`'s message for the four acceptance cases and a parent that enables too little:
    /// the operation's reason, then `this host:` and the cause the report found.
    #[test]
    fn refusal_messages_name_this_hosts_cause() {
        let uid = uid();
        let no_delegation = FakeRoot::new();
        let no_delegation_own = login_session(&no_delegation, Some(""));
        let without_cpu = FakeRoot::new();
        let without_cpu_own = login_session(&without_cpu, Some("memory pids"));
        let adopted = FakeRoot::new();
        delegated_root(&adopted, "memory pids cpu io", "memory pids cpu io");
        let not_owned = FakeRoot::new();
        not_owned
            .file("/system.slice", "cgroup.type", "domain\n")
            .file("/system.slice/fake.service", "cgroup.controllers", "");
        let enables_too_little = FakeRoot::new();
        delegated_root(&enables_too_little, "memory pids", "memory pids");
        let cases = [
            (
                no_delegation.facts(Some(&no_delegation_own), uid, no_delegation.bus()),
                format!(
                    "this host's systemd user manager (user@{uid}.service) delegates no \
                     controllers to the scopes it creates, and a launch needs memory, pids, cpu"
                ),
                FIX_USER_MANAGER.to_string(),
            ),
            (
                without_cpu.facts(Some(&without_cpu_own), uid, without_cpu.bus()),
                format!(
                    "this host's systemd user manager (user@{uid}.service) delegates only memory, \
                     pids to the scopes it creates, and a launch needs memory, pids, cpu"
                ),
                FIX_USER_MANAGER.to_string(),
            ),
            (
                adopted.facts(Some("/launcher"), uid, adopted.no_bus()),
                format!(
                    "the cgroup above mur's ({}) is delegated to uid {uid} and enables memory, \
                     pids, cpu for its children, so the step named above is what failed",
                    adopted.mount_text()
                ),
                FIX_ANY.to_string(),
            ),
            (
                not_owned.facts(
                    Some("/system.slice/fake.service"),
                    uid + 1,
                    not_owned.no_bus(),
                ),
                format!(
                    "mur runs in the system unit fake.service, whose cgroup \
                     ({}/system.slice/fake.service) is owned by uid {uid}, not uid {}, so the unit \
                     does not delegate it; no delegated parent was adopted (parent not owned by \
                     this uid), and no session bus reaches a systemd user manager \
                     (DBUS_SESSION_BUS_ADDRESS is unset and {}/bus does not exist)",
                    not_owned.mount_text(),
                    uid + 1,
                    not_owned.runtime_text()
                ),
                fix_named_unit_for("fake.service"),
            ),
            (
                enables_too_little.facts(Some("/launcher"), uid, enables_too_little.no_bus()),
                format!(
                    "the cgroup above mur's ({}) is delegated to uid {uid} but does not enable cpu \
                     for its children",
                    enables_too_little.mount_text()
                ),
                fix_parent_for(&enables_too_little.mount_text()),
            ),
        ];
        for (facts, cause, fix) in cases {
            let (found_cause, found_fix) =
                refusal_cause_and_fix(&facts, false, &UserManagerRequest::NotMade);
            assert_eq!((&found_cause, &found_fix), (&cause, &fix));
            let message = refusal_message(&found_cause, &found_fix);
            assert!(
                message.contains(&format!(
                    "({REASON}); this host: {cause}; on Linux the runtime refuses"
                )),
                "{message}"
            );
        }
    }

    /// The answer of a unit at `relative` with `Delegate` as given and every controller delegated.
    fn unit_answer(relative: &str, delegate: bool) -> UnitAnswer {
        UnitAnswer::Unit(unit_delegation::UnitFacts {
            name: relative.rsplit('/').next().expect("name").to_string(),
            control_group: Some(relative.to_string()),
            delegate: Some(delegate),
            delegate_controllers: Some(strings(&["cpu", "cpuset", "io", "memory", "pids"])),
        })
    }

    /// `facts` with the user manager's answers filled from `answers`, keyed by relative path; a
    /// cgroup missing from it answers [`UnitAnswer::NoUnit`].
    fn answered(mut facts: HostFacts, answers: &[(&str, UnitAnswer)]) -> HostFacts {
        ask_about_candidates(&mut facts, |asks, _, session_bus| {
            asks.iter()
                .map(|ask| {
                    if !session_bus {
                        return UnitAnswer::NoBus;
                    }
                    let key = match ask {
                        Ask::Cgroup(cgroup) | Ask::Unit(cgroup) => *cgroup,
                    };
                    answers
                        .iter()
                        .find(|(path, _)| *path == key)
                        .map_or(UnitAnswer::NoUnit, |(_, answer)| answer.clone())
                })
                .collect()
        });
        facts
    }

    /// A user manager delegating `delegates`, `app.slice` enabling every controller, and
    /// `run-u42.scope` in it listing them with `procs` in its `cgroup.procs`: the manager's,
    /// `app.slice`'s and the scope's relative paths.
    fn user_scope(root: &FakeRoot, delegates: &str, procs: &[u32]) -> (String, String, String) {
        let uid = uid();
        let manager = format!("/user.slice/user-{uid}.slice/user@{uid}.service");
        let app = format!("{manager}/app.slice");
        let scope = format!("{app}/run-u42.scope");
        let procs: String = procs.iter().map(|pid| format!("{pid}\n")).collect();
        root.file(&manager, "cgroup.controllers", delegates)
            .file(&manager, "cgroup.type", "domain\n")
            .file(&app, "cgroup.type", "domain\n")
            .file(&app, "cgroup.subtree_control", "cpu io memory pids\n")
            .file(&app, "cgroup.controllers", "cpu io memory pids\n")
            .file(&scope, "cgroup.type", "domain\n")
            .file(&scope, "cgroup.controllers", "cpu io memory pids\n")
            .file(&scope, "cgroup.procs", &procs);
        (manager, app, scope)
    }

    /// [`user_scope`] with a launcher leaf below the scope holding this process, the scope
    /// enabling every controller for it: the scope's and the leaf's relative paths.
    fn launcher_in_user_scope(root: &FakeRoot) -> (String, String) {
        let (_, _, scope) = user_scope(root, "cpu io memory pids\n", &[]);
        let launcher = format!("{scope}/launcher");
        root.file(&scope, "cgroup.subtree_control", "cpu io memory pids\n")
            .file(&launcher, "cgroup.controllers", "cpu io memory pids\n")
            .file(
                &launcher,
                "cgroup.procs",
                &format!("{}\n", std::process::id()),
            );
        (scope, launcher)
    }

    const OPEN_FILES_LINE: &str =
        "open files: 1024 (hard unlimited) \u{2014} below 65536, too few to launch many capsules \
         at once";

    #[test]
    fn the_report_reads_cgroup_procs_only_when_the_parent_is_declined() {
        let root = FakeRoot::new();
        delegated_root(&root, "memory pids cpu io\n", "memory pids cpu io\n");
        root.file("/launcher", "cgroup.procs", "1\n2\n");
        let adopted = root.facts(Some("/launcher"), uid(), root.no_bus());
        let report = diagnose(&adopted, true);
        assert_eq!(report.scope_source, ScopeSource::DelegatedParent);
        assert!(!adopted.parent.own_procs.is_read());

        // An adopted parent whose own cgroup would pass S1 to S4 and S6: only asking the
        // own-scope decision on a declined parent keeps its `cgroup.procs` unread.
        let root = FakeRoot::new();
        let (_, _, scope) = user_scope(&root, "cpu io memory pids\n", &[]);
        let leaf = format!("{scope}/leaf.scope");
        root.file(&scope, "cgroup.subtree_control", "cpu io memory pids\n")
            .file(&leaf, "cgroup.controllers", "cpu io memory pids\n")
            .file(&leaf, "cgroup.procs", &format!("{}\n", std::process::id()));
        let both = answered(
            root.facts(Some(&leaf), uid(), root.bus()),
            &[
                (scope.as_str(), unit_answer(&scope, true)),
                (leaf.as_str(), unit_answer(&leaf, true)),
            ],
        );
        let probe = both.parent.clone();
        assert!(parent::decide_own_scope(&probe, true, std::process::id(), &[]).is_ok());
        let report = diagnose(&both, true);
        assert_eq!(report.scope_source, ScopeSource::DelegatedParent);
        assert!(!both.parent.own_procs.is_read());

        let root = FakeRoot::new();
        let (_, app, scope) = user_scope(&root, "cpu io memory pids\n", &[std::process::id()]);
        let declined = answered(
            root.facts(Some(&scope), uid(), root.bus()),
            &[
                (app.as_str(), unit_answer(&app, false)),
                (scope.as_str(), unit_answer(&scope, true)),
            ],
        );
        assert!(!declined.parent.own_procs.is_read());
        let report = diagnose(&declined, true);
        assert_eq!(report.scope_source, ScopeSource::DelegatedScope);
        assert!(declined.parent.own_procs.is_read());
    }

    #[test]
    fn mur_alone_in_a_delegated_user_scope_adopts_it() {
        let root = FakeRoot::new();
        let uid = uid();
        let (_, app, scope) = user_scope(&root, "cpu io memory pids\n", &[std::process::id()]);
        let facts = answered(
            root.facts(Some(&scope), uid, root.bus()),
            &[
                (app.as_str(), unit_answer(&app, false)),
                (scope.as_str(), unit_answer(&scope, true)),
            ],
        );
        let report = diagnose(&facts, true);
        let absolute = format!("{}{scope}", root.mount_text());
        assert_eq!(report.scope_source, ScopeSource::DelegatedScope);
        assert!(report.ready);
        assert_eq!((&report.cause, &report.fix), (&None, &None));
        assert_eq!(
            render_launch_host(&diagnose(&facts, true)),
            vec![
                format!(
                    "host setup: systemd user manager (user@{uid}.service) \u{2014} a launch \
                     adopts mur's own delegated scope {absolute}"
                ),
                "delegated parent: not adopted \u{2014} parent is not a delegation boundary: its \
                 parent is also owned by this uid, and the systemd user manager does not confirm \
                 it: unit app.slice does not have Delegate=yes"
                    .to_string(),
                format!(
                    "delegated scope: would be adopted \u{2014} {absolute} (the systemd user \
                     manager confirms run-u42.scope has Delegate=yes)"
                ),
                BURSTS_NOT_SUITED_LINE.to_string(),
                format!("    {}", burst_command_text(&root.mount_text(), ENABLE_ALL)),
                OPEN_FILES_LINE.to_string(),
            ]
        );
        assert_eq!(report.burst_route, Some(BurstRoute::PerLaunchScope));
        let warning = burst_warning(&report).expect("W-RUN-018");
        assert_eq!(
            warning.message,
            "mur doctor runs alone in a delegated user scope: one systemd-run --user --scope per \
             launch serves one launch, and a burst of them fails in systemd-run itself"
        );
        assert_eq!(
            warning.fix,
            format!(
                "start the launcher once in one delegated user scope, so every launch adopts it as \
                 its delegated parent: {} \u{2014} see \
                 https://docs.murmur.nexus/reference/diagnostics/#w-run-018",
                burst_command_text(&root.mount_text(), ENABLE_ALL)
            )
        );
        let json = serde_json::to_value(diagnose(&facts, true)).expect("json");
        assert_eq!(json["scope_source"], "delegated-scope");
        assert_eq!(json["burst_route"], "per-launch-scope");
        assert!(json.get("burst_command").is_none(), "{json}");
        assert_eq!(
            json["delegated_scope"],
            serde_json::json!({
                "path": absolute,
                "owner": uid,
                "adopts": true,
                "reason": null,
                "hint": null,
                "systemd_answer": {
                    "unit": "run-u42.scope",
                    "delegate": true,
                    "delegate_controllers": ["cpu", "cpuset", "io", "memory", "pids"],
                    "confirms": true,
                    "failed": null,
                },
            })
        );
        assert_eq!(
            json["delegated_parent"]["systemd_answer"],
            serde_json::json!({
                "unit": "app.slice",
                "delegate": false,
                "delegate_controllers": ["cpu", "cpuset", "io", "memory", "pids"],
                "confirms": false,
                "failed": "unit app.slice does not have Delegate=yes",
            })
        );
        // A refusal after the adoption names the route that looked usable.
        let (cause, _) = refusal_cause_and_fix(&facts, true, &UserManagerRequest::NotMade);
        assert_eq!(
            cause,
            format!(
                "mur's own cgroup ({absolute}) is a delegated scope the systemd user manager \
                 confirms, owned by uid {uid} and listing memory, pids, cpu, so the step named \
                 above is what failed"
            )
        );
    }

    #[test]
    fn a_launcher_in_a_delegated_user_scope_adopts_it_as_parent() {
        let root = FakeRoot::new();
        let uid = uid();
        let (scope, launcher) = launcher_in_user_scope(&root);
        let facts = answered(
            root.facts(Some(&launcher), uid, root.bus()),
            &[(scope.as_str(), unit_answer(&scope, true))],
        );
        let report = diagnose(&facts, false);
        let absolute = format!("{}{scope}", root.mount_text());
        assert_eq!(report.scope_source, ScopeSource::DelegatedParent);
        assert_eq!(report.delegated_scope, None);
        assert_eq!(
            render_launch_host(&report),
            vec![
                format!(
                    "host setup: systemd user manager (user@{uid}.service) \u{2014} a launch \
                     adopts the delegated parent {absolute}"
                ),
                format!(
                    "delegated parent: would be adopted \u{2014} {absolute} (the systemd user \
                     manager confirms run-u42.scope has Delegate=yes)"
                ),
                BURSTS_SUITED_LINE.to_string(),
                OPEN_FILES_LINE.to_string(),
            ]
        );
        assert_eq!(report.burst_route, Some(BurstRoute::DelegatedParent));
        assert_eq!(report.burst_command, None);
        assert_eq!(burst_warning(&report), None);
        let json = serde_json::to_value(&report).expect("json");
        assert_eq!(json["burst_route"], "delegated-parent");
        assert_eq!(json["delegated_scope"], serde_json::Value::Null);
        assert_eq!(json["delegated_parent"]["systemd_answer"]["confirms"], true);
        assert_eq!(
            json["delegated_parent"]["systemd_answer"]["failed"],
            serde_json::Value::Null
        );
    }

    #[test]
    fn a_delegate_no_scope_names_the_answer_and_the_hint() {
        let root = FakeRoot::new();
        let uid = uid();
        let (_, app, scope) = user_scope(&root, "cpu io memory pids\n", &[std::process::id()]);
        let facts = answered(
            root.facts(Some(&scope), uid, root.bus()),
            &[
                (app.as_str(), unit_answer(&app, false)),
                (scope.as_str(), unit_answer(&scope, false)),
            ],
        );
        let report = diagnose(&facts, false);
        assert_eq!(report.scope_source, ScopeSource::UserManager);
        let lines = render_launch_host(&report);
        assert_eq!(
            lines[2],
            "delegated scope: not adopted \u{2014} the systemd user manager does not confirm \
             mur's cgroup: unit run-u42.scope does not have Delegate=yes; start mur with \
             systemd-run --user --scope -p Delegate=yes <mur command> to have its scope \
             adopted"
        );
        let scope_report = report.delegated_scope.as_ref().expect("scope");
        assert_eq!(scope_report.hint.as_deref(), Some(HINT_DELEGATED_SCOPE));
        assert_eq!(
            scope_hint(&facts, false, std::process::id(), &[]),
            Some(HINT_DELEGATED_SCOPE)
        );

        // The wrapper in a Delegate=no scope.
        let wrapper = FakeRoot::new();
        let (scope, launcher) = launcher_in_user_scope(&wrapper);
        let facts = answered(
            wrapper.facts(Some(&launcher), uid, wrapper.bus()),
            &[(scope.as_str(), unit_answer(&scope, false))],
        );
        let report = diagnose(&facts, false);
        assert_eq!(
            report
                .delegated_parent
                .as_ref()
                .and_then(|p| p.reason.as_deref()),
            Some(
                "parent is not a delegation boundary: its parent is also owned by this uid, and \
                 the systemd user manager does not confirm it: unit run-u42.scope does not have \
                 Delegate=yes"
            )
        );
        assert_eq!(report.scope_source, ScopeSource::UserManager);
    }

    /// Every branch of the hint rule: nothing adopted, the own scope declined at S1, Q4 or Q5, a
    /// session bus, and a user manager delegating what the capsule needs.
    #[test]
    fn the_hint_applies_exactly_where_a_delegated_user_scope_would_be_adopted() {
        let uid = uid();
        let pid = std::process::id();
        let hint = |facts: &HostFacts, io: bool| {
            let report = diagnose(facts, io);
            let from_report = report
                .delegated_scope
                .as_ref()
                .and_then(|scope| scope.hint.clone());
            assert_eq!(
                from_report.as_deref(),
                scope_hint(facts, io, pid, &[]),
                "the refusal and the report agree"
            );
            (from_report.is_some(), render_launch_host(&report))
        };

        // S1: a login session, with and without a bus, with a manager delegating too little.
        let login = FakeRoot::new();
        let session = login_session(&login, Some("cpu io memory pids"));
        let (with_bus, lines) = hint(
            &answered(login.facts(Some(&session), uid, login.bus()), &[]),
            true,
        );
        assert!(with_bus);
        assert!(
            lines.iter().any(|line| line
                == &format!(
                    "delegated scope: not adopted \u{2014} mur's cgroup is not in this user's \
                     systemd user manager; {HINT_DELEGATED_SCOPE}"
                )),
            "{lines:?}"
        );
        let (without_bus, lines) = hint(
            &answered(login.facts(Some(&session), uid, login.no_bus()), &[]),
            true,
        );
        assert!(!without_bus);
        assert!(
            !lines
                .iter()
                .any(|line| line.starts_with("delegated scope:")),
            "{lines:?}"
        );
        let thin = FakeRoot::new();
        let thin_session = login_session(&thin, Some("memory pids io"));
        assert!(
            !hint(
                &answered(thin.facts(Some(&thin_session), uid, thin.bus()), &[]),
                false
            )
            .0
        );

        // io counts only when declared.
        let no_io = FakeRoot::new();
        let (_, app, scope) = user_scope(&no_io, "cpu memory pids\n", &[pid]);
        let facts = answered(
            no_io.facts(Some(&scope), uid, no_io.bus()),
            &[
                (app.as_str(), unit_answer(&app, false)),
                (scope.as_str(), unit_answer(&scope, false)),
            ],
        );
        assert!(hint(&facts, false).0);
        assert!(!hint(&facts, true).0);

        // Q4 gives it; S5, Q6, Q3 and Q2 do not.
        let root = FakeRoot::new();
        let (_, app, scope) = user_scope(&root, "cpu io memory pids\n", &[pid]);
        let with_answer = |answer: UnitAnswer| {
            answered(
                root.facts(Some(&scope), uid, root.bus()),
                &[
                    (app.as_str(), unit_answer(&app, false)),
                    (scope.as_str(), answer),
                ],
            )
        };
        assert!(hint(&with_answer(UnitAnswer::NoUnit), false).0);
        let UnitAnswer::Unit(thin_unit) = unit_answer(&scope, true) else {
            unreachable!()
        };
        for answer in [
            UnitAnswer::Unit(unit_delegation::UnitFacts {
                delegate_controllers: Some(strings(&["memory"])),
                ..thin_unit
            }),
            UnitAnswer::NotThisUsersManager(Some(0)),
            UnitAnswer::NoAnswer("the systemd user manager did not answer within 2 s".into()),
        ] {
            let (applies, lines) = hint(&with_answer(answer.clone()), false);
            assert!(!applies, "{answer:?}");
            assert!(
                lines
                    .iter()
                    .any(|line| line.starts_with("delegated scope: not adopted")),
                "printed below the user manager: {lines:?}"
            );
        }
        let shared = FakeRoot::new();
        let (_, app, scope) = user_scope(&shared, "cpu io memory pids\n", &[pid, 1]);
        let facts = answered(
            shared.facts(Some(&scope), uid, shared.bus()),
            &[
                (app.as_str(), unit_answer(&app, false)),
                (scope.as_str(), unit_answer(&scope, true)),
            ],
        );
        let (applies, lines) = hint(&facts, false);
        assert!(!applies);
        assert!(
            lines.contains(
                &"delegated scope: not adopted \u{2014} mur's cgroup holds processes other than \
                  this launch, so it cannot hand controllers to cgroups below it"
                    .to_string()
            ),
            "{lines:?}"
        );

        // An adopted parent leaves no delegated scope to report.
        let adopted = FakeRoot::new();
        delegated_root(&adopted, "memory pids cpu io\n", "memory pids cpu io\n");
        let report = diagnose(&adopted.facts(Some("/launcher"), uid, adopted.bus()), false);
        assert_eq!(report.delegated_scope, None);
        assert_eq!(
            scope_hint(
                &adopted.facts(Some("/launcher"), uid, adopted.bus()),
                false,
                pid,
                &[]
            ),
            None
        );
    }

    #[test]
    fn the_user_manager_is_asked_once_and_only_about_candidates() {
        let uid = uid();
        let calls = std::cell::RefCell::new(Vec::<Vec<String>>::new());
        let ask = |facts: &mut HostFacts| {
            ask_about_candidates(facts, |asks, euid, _| {
                assert_eq!(euid, uid);
                calls.borrow_mut().push(
                    asks.iter()
                        .map(|ask| match ask {
                            Ask::Cgroup(cgroup) => (*cgroup).to_string(),
                            Ask::Unit(name) => format!("unit {name}"),
                        })
                        .collect(),
                );
                vec![UnitAnswer::NoUnit; asks.len()]
            });
        };

        // A system unit and a cgroup namespace's root: never.
        let system = FakeRoot::new();
        let own = system_unit(&system, "launch.service");
        let mut facts = system.facts(Some(&format!("{own}/launcher")), uid, system.bus());
        ask(&mut facts);
        let namespaced = FakeRoot::new();
        delegated_root(&namespaced, "memory pids cpu io\n", "memory pids cpu io\n");
        let mut facts = namespaced.facts(Some("/launcher"), uid, namespaced.bus());
        ask(&mut facts);
        assert!(calls.borrow().is_empty(), "{:?}", calls.borrow());
        assert_eq!(
            (facts.parent.parent_unit, facts.parent.own_unit),
            (None, None)
        );

        // A launcher in a user scope: the parent and the leaf, in one call, in that order.
        let root = FakeRoot::new();
        let (scope, launcher) = launcher_in_user_scope(&root);
        let mut facts = root.facts(Some(&launcher), uid, root.bus());
        ask(&mut facts);
        assert_eq!(
            calls.borrow().as_slice(),
            &[vec![scope.clone(), launcher.clone()]]
        );
        assert_eq!(facts.parent.parent_unit, Some(UnitAnswer::NoUnit));
        assert_eq!(facts.parent.own_unit, Some(UnitAnswer::NoUnit));

        // Under another euid nothing lies below that uid's user manager: nothing is asked.
        calls.borrow_mut().clear();
        let mut facts = root.facts(Some(&launcher), uid + 1, root.bus());
        ask(&mut facts);
        assert!(calls.borrow().is_empty(), "{:?}", calls.borrow());
    }

    #[test]
    fn without_cgroup_v2_there_is_no_delegated_scope() {
        let root = FakeRoot::new();
        let report = diagnose(&root.facts(None, uid(), root.bus()), false);
        assert_eq!(report.delegated_scope, None);
    }

    #[test]
    fn the_report_off_linux_is_ready_and_says_so() {
        let report = LaunchHostReport::not_linux();
        assert_eq!(report.delegated_scope, None);
        assert!(report.ready);
        assert_eq!(
            render_launch_host(&report),
            vec!["host setup: not Linux \u{2014} no cgroup scope is needed".to_string()]
        );
        assert_eq!(fix_for_setup(&report, ""), FIX_ANY);
        assert_eq!(open_files_warning(&report.open_files), None);
        assert_eq!(
            (report.burst_route, report.burst_command.as_deref()),
            (None, None)
        );
        assert_eq!(burst_warning(&report), None);
        assert_eq!(
            serde_json::to_value(&report).expect("json")["burst_route"],
            serde_json::Value::Null
        );
    }

    /// The `user scope:` line on the user-manager route with the setting off.
    const USER_SCOPE_NOT_CONFIGURED_LINE: &str =
        "user scope: not configured \u{2014} set cgroup.user_scope in ~/.murmur/config.yaml to a \
         unit installed once, and every launch is attached to it instead of asking for a scope of \
         its own \u{2014} see https://docs.murmur.nexus/reference/resource-limits/#persistent-user-scope";

    const USER_UNIT: &str = "capsules.service";

    /// [`user_scope`]'s tree with mur in `run-u42.scope` (an undelegated terminal scope here), and
    /// beside it the persistent unit `capsules.service` as its setup leaves it: `app.slice`'s and
    /// the unit's relative paths.
    fn user_scope_unit_tree(root: &FakeRoot) -> (String, String, String) {
        let (_, app, scope) = user_scope(root, "cpu io memory pids\n", &[std::process::id()]);
        let unit = format!("{app}/{USER_UNIT}");
        root.file(&unit, "cgroup.type", "domain\n")
            .file(&unit, "cgroup.subtree_control", "cpu io memory pids\n")
            .file(&unit, "cpu.weight", "100\n")
            .file(&format!("{unit}/holder"), "cgroup.procs", "")
            .file(
                &format!("{unit}/launches"),
                "cgroup.controllers",
                "cpu io memory pids\n",
            );
        (app, scope, unit)
    }

    /// The facts for mur in that terminal scope, `cgroup.user_scope` set to `setting`, the user
    /// manager answering `Delegate=no` for `app.slice` and the terminal scope, and `unit_answer`
    /// for the unit.
    fn user_scope_facts(
        root: &FakeRoot,
        setting: Option<&str>,
        unit: Option<UnitAnswer>,
    ) -> HostFacts {
        let (app, scope, _) = user_scope_unit_tree(root);
        let mut facts = root.facts(Some(&scope), uid(), root.bus());
        facts.user_scope.setting = setting.map(str::to_string);
        let mut answers = vec![
            (app.as_str(), unit_answer(&app, false)),
            (scope.as_str(), unit_answer(&scope, false)),
        ];
        if let Some(unit) = unit {
            answers.push((USER_UNIT, unit));
        }
        answered(facts, &answers)
    }

    fn service_setup(root: &FakeRoot) -> String {
        user_scope::setup_text(USER_UNIT, &root.mount_text(), NAMED_CONTROLLERS).expect("setup")
    }

    const SERVICE_REMOVAL: &str = "systemctl --user disable --now capsules.service && rm \
                                   ~/.config/systemd/user/capsules.service && systemctl --user \
                                   daemon-reload";

    /// The lines between `delegated scope:` and `bursts:`.
    fn user_scope_lines(lines: &[String]) -> Vec<String> {
        let start = lines
            .iter()
            .position(|line| line.starts_with("delegated scope:"))
            .map_or(2, |at| at + 1);
        let end = lines
            .iter()
            .position(|line| line.starts_with("bursts:") || line.starts_with("open files:"))
            .expect("bursts or open files");
        lines[start..end].to_vec()
    }

    #[test]
    fn a_configured_unit_that_passes_is_the_scope_source() {
        let root = FakeRoot::new();
        let uid = uid();
        let (_, _, unit) = user_scope_unit_tree(&root);
        let facts = user_scope_facts(&root, Some(USER_UNIT), Some(unit_answer(&unit, true)));
        let report = diagnose(&facts, true);
        let cgroup = format!("{}{unit}", root.mount_text());
        let leaf = format!("{cgroup}/launches");
        assert_eq!(report.scope_source, ScopeSource::UserScope);
        assert!(report.ready);
        assert_eq!(report.burst_route, Some(BurstRoute::UserScope));
        assert_eq!(report.burst_command, None);
        assert_eq!((&report.cause, &report.fix), (&None, &None));
        let lines = render_launch_host(&report);
        assert_eq!(
            lines[0],
            format!(
                "host setup: systemd user manager (user@{uid}.service) \u{2014} a launch is \
                 attached to the persistent user scope {USER_UNIT} ({leaf})"
            )
        );
        assert_eq!(
            user_scope_lines(&lines),
            vec![
                format!(
                    "user scope: {USER_UNIT} is used \u{2014} a launch is attached to {leaf} (the \
                     systemd user manager confirms {USER_UNIT} has Delegate=yes)"
                ),
                format!("    remove it with: {SERVICE_REMOVAL}"),
            ]
        );
        let bursts = lines
            .iter()
            .position(|line| line.starts_with("bursts:"))
            .expect("bursts");
        assert_eq!(
            lines[bursts],
            format!(
                "bursts: suited \u{2014} every launch is attached to {USER_UNIT} by one request \
                 to the systemd user manager, with no scope of its own"
            )
        );
        assert!(lines[bursts + 1].starts_with("open files:"), "{lines:?}");
        assert_eq!(unused_user_scope_warning(&report), None);
        assert_eq!(burst_warning(&report), None);
        let json = serde_json::to_value(&report).expect("json");
        assert_eq!(json["scope_source"], "user-scope");
        assert_eq!(json["burst_route"], "user-scope");
        assert_eq!(json["ready"], true);
        assert_eq!(
            json["user_scope"],
            serde_json::json!({
                "unit": USER_UNIT,
                "cgroup": cgroup,
                "leaf": leaf,
                "adopts": true,
                "reason": null,
                "systemd_answer": {
                    "unit": USER_UNIT,
                    "delegate": true,
                    "delegate_controllers": ["cpu", "cpuset", "io", "memory", "pids"],
                    "confirms": true,
                    "failed": null,
                },
                "setup": null,
                "remove": SERVICE_REMOVAL,
            })
        );
        let (cause, _) = refusal_cause_and_fix(&facts, true, &UserManagerRequest::NotMade);
        assert_eq!(
            cause,
            format!(
                "cgroup.user_scope {USER_UNIT} is a persistent user scope the systemd user manager \
                 confirms, owned by uid {uid}, enabling memory, pids, cpu for its children and \
                 with its leaf {leaf}, so the step named above is what failed"
            )
        );
    }

    #[test]
    fn an_absent_unit_is_not_used_and_prints_its_setup_and_removal() {
        let root = FakeRoot::new();
        let facts = user_scope_facts(&root, Some(USER_UNIT), Some(UnitAnswer::NoUnit));
        let report = diagnose(&facts, false);
        assert_eq!(report.scope_source, ScopeSource::UserManager);
        assert_eq!(report.burst_route, Some(BurstRoute::UserManager));
        let reason = format!("no unit {USER_UNIT} is loaded in the systemd user manager");
        let mut expected = vec![
            format!(
                "user scope: {USER_UNIT} is not used \u{2014} {reason}; a launch asks the systemd \
                 user manager for a scope of its own"
            ),
            "    install it once with:".to_string(),
        ];
        expected.extend(
            service_setup(&root)
                .lines()
                .map(|line| format!("        {line}")),
        );
        expected.push(format!("    remove it with: {SERVICE_REMOVAL}"));
        assert_eq!(user_scope_lines(&render_launch_host(&report)), expected);
        let warning = unused_user_scope_warning(&report).expect("W-RUN-020");
        assert_eq!(
            warning.message,
            format!("cgroup.user_scope names {USER_UNIT}, but a launch here is not attached to it: {reason}")
        );
        assert_eq!(
            warning.fix,
            "install it once as mur doctor prints, or remove cgroup.user_scope \u{2014} see \
             https://docs.murmur.nexus/reference/diagnostics/#w-run-020"
        );
        let json = serde_json::to_value(&report).expect("json");
        assert_eq!(
            json["user_scope"],
            serde_json::json!({
                "unit": USER_UNIT,
                "cgroup": null,
                "leaf": null,
                "adopts": false,
                "reason": reason,
                "systemd_answer": {
                    "unit": null,
                    "delegate": null,
                    "delegate_controllers": [],
                    "confirms": false,
                    "failed": reason,
                },
                "setup": service_setup(&root),
                "remove": SERVICE_REMOVAL,
            })
        );
    }

    #[test]
    fn a_delegate_no_unit_names_the_answer() {
        let root = FakeRoot::new();
        let (_, _, unit) = user_scope_unit_tree(&root);
        let facts = user_scope_facts(&root, Some(USER_UNIT), Some(unit_answer(&unit, false)));
        let report = diagnose(&facts, false);
        assert_eq!(report.scope_source, ScopeSource::UserManager);
        let scope = report.user_scope.as_ref().expect("user scope");
        let reason = format!("unit {USER_UNIT} does not have Delegate=yes");
        assert_eq!(scope.reason.as_deref(), Some(reason.as_str()));
        assert_eq!(
            scope.cgroup.as_deref(),
            Some(format!("{}{unit}", root.mount_text()).as_str())
        );
        let lines = user_scope_lines(&render_launch_host(&report));
        assert_eq!(
            lines[0],
            format!(
                "user scope: {USER_UNIT} is not used \u{2014} {reason}; a launch asks the systemd \
                 user manager for a scope of its own"
            )
        );
        assert_eq!(lines[1], "    install it once with:");
        assert!(unused_user_scope_warning(&report).is_some());
        let answer = scope.systemd_answer.as_ref().expect("answer");
        assert_eq!(answer.delegate, Some(false));
        assert!(!answer.confirms);
    }

    #[test]
    fn a_unit_another_route_makes_unneeded_says_so_and_does_not_warn() {
        // A launcher in a delegated user scope adopts it as its parent.
        let root = FakeRoot::new();
        let (scope, launcher) = launcher_in_user_scope(&root);
        let mut facts = root.facts(Some(&launcher), uid(), root.bus());
        facts.user_scope.setting = Some(USER_UNIT.to_string());
        let facts = answered(facts, &[(scope.as_str(), unit_answer(&scope, true))]);
        let report = diagnose(&facts, false);
        assert_eq!(report.scope_source, ScopeSource::DelegatedParent);
        assert_eq!(
            user_scope_lines(&render_launch_host(&report)),
            vec![format!(
                "user scope: {USER_UNIT} is not needed \u{2014} a launch adopts the delegated \
                 parent"
            )]
        );
        let unit_report = report.user_scope.as_ref().expect("user scope");
        assert!(!unit_report.adopts);
        assert_eq!(
            unit_report.reason.as_deref(),
            Some("not needed: a launch adopts the delegated parent")
        );
        assert_eq!(unit_report.remove.as_deref(), Some(SERVICE_REMOVAL));
        assert_eq!(unused_user_scope_warning(&report), None);

        // mur alone in a delegated scope adopts its own.
        let root = FakeRoot::new();
        let (_, app, scope) = user_scope(&root, "cpu io memory pids\n", &[std::process::id()]);
        let mut facts = root.facts(Some(&scope), uid(), root.bus());
        facts.user_scope.setting = Some(USER_UNIT.to_string());
        let facts = answered(
            facts,
            &[
                (app.as_str(), unit_answer(&app, false)),
                (scope.as_str(), unit_answer(&scope, true)),
            ],
        );
        let report = diagnose(&facts, false);
        assert_eq!(report.scope_source, ScopeSource::DelegatedScope);
        assert_eq!(
            user_scope_lines(&render_launch_host(&report)),
            vec![format!(
                "user scope: {USER_UNIT} is not needed \u{2014} a launch adopts mur's own \
                 delegated scope"
            )]
        );
        assert_eq!(unused_user_scope_warning(&report), None);

        // A delegated parent the owner shows is never asked about the unit.
        let root = FakeRoot::new();
        delegated_root(&root, "memory pids cpu io\n", "memory pids cpu io\n");
        let mut facts = root.facts(Some("/launcher"), uid(), root.bus());
        facts.user_scope.setting = Some(USER_UNIT.to_string());
        ask_about_candidates(&mut facts, |_, _, _| panic!("asked"));
        let report = diagnose(&facts, false);
        assert_eq!(report.scope_source, ScopeSource::DelegatedParent);
        assert_eq!(
            report
                .user_scope
                .as_ref()
                .and_then(|scope| scope.reason.as_deref()),
            Some("not needed: a launch adopts the delegated parent")
        );
        assert_eq!(unused_user_scope_warning(&report), None);
    }

    #[test]
    fn with_the_setting_off_only_the_user_manager_route_names_it() {
        let root = FakeRoot::new();
        let facts = user_scope_facts(&root, None, None);
        let report = diagnose(&facts, false);
        assert_eq!(report.scope_source, ScopeSource::UserManager);
        assert_eq!(
            user_scope_lines(&render_launch_host(&report)),
            vec![USER_SCOPE_NOT_CONFIGURED_LINE.to_string()]
        );
        assert_eq!(unused_user_scope_warning(&report), None);
        assert_eq!(
            serde_json::to_value(&report).expect("json")["user_scope"],
            serde_json::json!({
                "unit": null,
                "cgroup": null,
                "leaf": null,
                "adopts": false,
                "reason": null,
                "systemd_answer": null,
                "setup": null,
                "remove": null,
            })
        );

        // On a delegated parent: no line.
        let root = FakeRoot::new();
        delegated_root(&root, "memory pids cpu io\n", "memory pids cpu io\n");
        let report = diagnose(&root.facts(Some("/launcher"), uid(), root.bus()), false);
        assert!(
            !render_launch_host(&report)
                .iter()
                .any(|line| line.starts_with("user scope:")),
            "{report:?}"
        );
        assert_eq!(unused_user_scope_warning(&report), None);
        // Without cgroup v2 there is no check at all.
        let report = diagnose(&root.facts(None, uid(), root.bus()), false);
        assert_eq!(report.user_scope, None);
    }

    #[test]
    fn a_name_that_can_never_be_used_is_not_asked_about_and_prints_no_setup() {
        for (name, reason) in [
            (
                "murmur-x.service",
                "cgroup.user_scope murmur-x.service starts with murmur-, the prefix of the cgroups \
                 mur creates and removes itself",
            ),
            (
                "capsules.slice",
                "cgroup.user_scope capsules.slice is not a .service or .scope unit name",
            ),
            (
                "capsules",
                "cgroup.user_scope capsules is not a .service or .scope unit name",
            ),
            (
                "a/b.service",
                "cgroup.user_scope a/b.service is not a .service or .scope unit name",
            ),
        ] {
            let root = FakeRoot::new();
            let (app, scope, _) = user_scope_unit_tree(&root);
            let mut facts = root.facts(Some(&scope), uid(), root.bus());
            facts.user_scope.setting = Some(name.to_string());
            let asked = std::cell::RefCell::new(Vec::new());
            ask_about_candidates(&mut facts, |asks, _, _| {
                asked
                    .borrow_mut()
                    .extend(asks.iter().map(|ask| format!("{ask:?}")));
                vec![UnitAnswer::NoUnit; asks.len()]
            });
            assert_eq!(
                asked.borrow().as_slice(),
                &[format!("Cgroup({app:?})"), format!("Cgroup({scope:?})")],
                "{name}"
            );
            let report = diagnose(&facts, false);
            let user_scope = report.user_scope.as_ref().expect("user scope");
            assert_eq!(user_scope.reason.as_deref(), Some(reason), "{name}");
            assert_eq!((&user_scope.setup, &user_scope.remove), (&None, &None), "{name}");
            assert_eq!(
                user_scope_lines(&render_launch_host(&report)),
                vec![format!(
                    "user scope: {name} is not used \u{2014} {reason}; a launch asks the systemd \
                     user manager for a scope of its own"
                )],
                "{name}"
            );
            assert!(unused_user_scope_warning(&report).is_some(), "{name}");
        }
    }

    #[test]
    fn the_unit_is_asked_about_last_in_the_one_batch_and_its_cgroup_read() {
        let root = FakeRoot::new();
        let (app, scope, unit) = user_scope_unit_tree(&root);
        let calls = std::cell::RefCell::new(Vec::<Vec<String>>::new());
        let mut facts = root.facts(Some(&scope), uid(), root.bus());
        facts.user_scope.setting = Some(USER_UNIT.to_string());
        let answer = unit_answer(&unit, true);
        ask_about_candidates(&mut facts, |asks, _, _| {
            calls
                .borrow_mut()
                .push(asks.iter().map(|ask| format!("{ask:?}")).collect());
            let mut answers = vec![UnitAnswer::NoUnit; asks.len()];
            *answers.last_mut().expect("asked") = answer.clone();
            answers
        });
        assert_eq!(
            calls.borrow().as_slice(),
            &[vec![
                format!("Cgroup({app:?})"),
                format!("Cgroup({scope:?})"),
                format!("Unit({USER_UNIT:?})"),
            ]]
        );
        assert_eq!(facts.user_scope.answer, Some(answer));
        let read = facts.user_scope.cgroup.as_ref().expect("read");
        assert_eq!(read.path, root.path(&unit));
        assert_eq!(read.cpu_weight.as_deref(), Some("100\n"));
        assert!(read.leaf_exists);
        // A unit outside this user's manager is not read.
        let mut facts = root.facts(Some(&scope), uid(), root.bus());
        facts.user_scope.setting = Some(USER_UNIT.to_string());
        ask_about_candidates(&mut facts, |asks, _, _| {
            let mut answers = vec![UnitAnswer::NoUnit; asks.len()];
            *answers.last_mut().expect("asked") =
                unit_answer("/system.slice/capsules.service", true);
            answers
        });
        assert_eq!(facts.user_scope.cgroup, None);
    }

    #[test]
    fn setup_controllers_follow_the_user_managers() {
        let root = FakeRoot::new();
        let uid = uid();
        let manager = format!("/user.slice/user-{uid}.slice/user@{uid}.service");
        let own = format!("{manager}/app.slice/tmux-spawn-1.scope");
        root.file(&manager, "cgroup.controllers", "cpu memory pids\n")
            .file(&own, "cgroup.controllers", "cpu memory pids\n");
        let mut facts = root.facts(Some(&own), uid, root.bus());
        facts.user_scope.setting = Some("capsules.scope".to_string());
        let facts = answered(facts, &[(own.as_str(), unit_answer(&own, false))]);
        let report = diagnose(&facts, false);
        let setup = report
            .user_scope
            .as_ref()
            .and_then(|scope| scope.setup.clone())
            .expect("setup");
        assert_eq!(
            Some(setup),
            user_scope::setup_text(
                "capsules.scope",
                &root.mount_text(),
                &["memory", "pids", "cpu"]
            )
        );
        assert_eq!(
            report
                .user_scope
                .as_ref()
                .and_then(|scope| scope.remove.as_deref()),
            Some("systemctl --user stop capsules.scope")
        );
    }
}
