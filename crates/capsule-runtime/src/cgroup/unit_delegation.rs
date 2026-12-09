//! Asking the systemd user manager whether a cgroup is one of its units with `Delegate=yes`.
//!
//! Ownership cannot tell a delegated cgroup below `user@<uid>.service` from any other cgroup
//! there: the user owns all of them. systemd 249 records no delegate marker a process without
//! `CAP_SYS_ADMIN` can read (`trusted.delegate` needs that capability, and `user.delegate` is
//! writable by the owner, so it proves nothing ownership does not). The user manager itself knows,
//! and answers over the session bus without privilege.
//!
//! [`ask_user_manager`] puts these questions, read-only, over one connection for every candidate
//! cgroup, bounded as a whole by [`DELEGATION_QUERY_DEADLINE`]:
//!
//! | # | Question | Call |
//! |---|---|---|
//! | Q1 | Is there a session bus? | the lookup `zbus::Connection::session()` makes |
//! | Q2 | Does it answer? | the connection and every call below, within the deadline |
//! | Q3 | Is `org.freedesktop.systemd1` this uid's user manager? | `org.freedesktop.DBus.GetConnectionUnixUser` |
//! | Q4 | Does one of its units own this exact cgroup? | `Manager.GetUnit(<last component>)`, then the unit's `ControlGroup` |
//! | Q5 | Does that unit have `Delegate=yes`? | its `Delegate` |
//! | Q6 | Does it delegate every controller the capsule needs? | its `DelegateControllers` |
//!
//! The same batch may also ask about a unit by name ([`Ask::Unit`], `cgroup.user_scope`'s
//! persistent user scope): `GetUnit(<name>)` and the same three properties, with no cgroup to
//! match.
//!
//! [`ask_system_manager`] puts Q4 to Q6 to the systemd **system** manager over the system bus,
//! about a `mur` whose own cgroup is a system unit ([`system_unit_candidate`]), such as the
//! transient service `mur deploy run` starts it in. There Q1 is whether a system bus socket exists
//! and Q3 is whether `org.freedesktop.systemd1` on the system bus belongs to uid 0.
//!
//! [`confirms`] and [`confirms_unit`] judge an answer without a bus. Any error, timeout, missing
//! property or property of an unexpected type fails its question: nothing here confirms by
//! default. No unit is created, started, stopped or changed.

use std::time::Duration;

/// The bound on the whole query: connecting to the session bus and every call on it.
pub(super) const DELEGATION_QUERY_DEADLINE: Duration = Duration::from_secs(2);

/// The well-known name, object and interface of the systemd manager.
const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";

/// Which systemd manager a question is put to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Manager {
    /// This uid's user manager, on the session bus; `org.freedesktop.systemd1` there belongs to
    /// the euid.
    User,
    /// The system manager, on the system bus; `org.freedesktop.systemd1` there belongs to uid 0.
    System,
}

impl Manager {
    /// `user manager` or `system manager`, as the texts name it.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::User => "user manager",
            Self::System => "system manager",
        }
    }

    /// `session bus` or `system bus`.
    fn bus(self) -> &'static str {
        match self {
            Self::User => "session bus",
            Self::System => "system bus",
        }
    }

    /// The uid `org.freedesktop.systemd1` must belong to on this manager's bus, for a process of
    /// `euid`.
    fn owner(self, euid: u32) -> u32 {
        match self {
            Self::User => euid,
            Self::System => 0,
        }
    }
}

/// One thing to ask the user manager about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ask<'a> {
    /// The unit owning this cgroup, a path relative to the hierarchy's root as
    /// `/proc/self/cgroup` gives it: `GetUnit` on its last component.
    Cgroup(&'a str),
    /// The unit of this name.
    Unit(&'a str),
}

impl Ask<'_> {
    /// The unit name `GetUnit` is asked for.
    fn unit_name(&self) -> &str {
        match self {
            Self::Cgroup(cgroup) => last_component(cgroup),
            Self::Unit(name) => name,
        }
    }
}

/// What the user manager answered about one candidate cgroup or unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum UnitAnswer {
    /// Q1: the session bus lookup found no bus, so nothing was asked.
    NoBus,
    /// Q2: the bus did not answer in time, or a connection or call failed; the whole failure text.
    NoAnswer(String),
    /// Q3: `org.freedesktop.systemd1` on that bus belongs to this uid, not the euid.
    NotThisUsersManager(Option<u32>),
    /// Q4: no loaded unit has the cgroup's name, or the name has no unit type this asks about.
    NoUnit,
    /// The unit of that name and what it answered.
    Unit(UnitFacts),
}

/// The properties of the unit [`UnitAnswer::Unit`] names. A property that could not be read, or
/// was of another type, is `None`, which fails its question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UnitFacts {
    /// The unit's name: the cgroup's last path component, or the name asked for.
    pub name: String,
    /// Its `ControlGroup`, relative to the root of the cgroup hierarchy.
    pub control_group: Option<String>,
    /// Its `Delegate`.
    pub delegate: Option<bool>,
    /// Its `DelegateControllers`: what it is configured to delegate.
    pub delegate_controllers: Option<Vec<String>>,
}

/// Which question an answer failed, as the hint and the reports tell them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Question {
    /// Q1: no session bus.
    NoBus,
    /// Q2: no answer.
    NoAnswer,
    /// Q3: the name on the bus is not this uid's user manager.
    NotThisUsersManager,
    /// Q4: no unit owns the cgroup.
    NoUnit,
    /// Q5: the unit does not have `Delegate=yes`.
    NotDelegated,
    /// Q6: the unit does not delegate every needed controller.
    Controllers,
}

/// Whether `relative` (a `/proc/self/cgroup` path) lies strictly below `user@<euid>.service`:
/// that component is in it and is not its last.
pub(super) fn below_user_manager(relative: &str, euid: u32) -> bool {
    let manager = format!("user@{euid}.service");
    let mut components = relative.split('/').filter(|part| !part.is_empty());
    components.any(|component| component == manager) && components.next().is_some()
}

/// The D-Bus interface carrying `ControlGroup`, `Delegate` and `DelegateControllers` for a unit of
/// this name's type; `None` for the types that have no cgroup of their own to delegate.
pub(super) fn unit_interface(name: &str) -> Option<&'static str> {
    if name.ends_with(".scope") {
        Some("org.freedesktop.systemd1.Scope")
    } else if name.ends_with(".service") {
        Some("org.freedesktop.systemd1.Service")
    } else if name.ends_with(".slice") {
        Some("org.freedesktop.systemd1.Slice")
    } else {
        None
    }
}

/// Whether `relative` (a `/proc/self/cgroup` path) is a cgroup the systemd system manager may be
/// asked about as `mur`'s own unit: it lies outside `/user.slice/`, and its last component is a
/// `.service` or `.scope` whose name does not start with `murmur-` (S2: those are cgroups another
/// launch created). A login session's scope and anything below a user manager are under
/// `/user.slice/`, so they are never candidates.
pub(super) fn system_unit_candidate(relative: &str) -> bool {
    system_unit_shaped(relative) && !last_component(relative).starts_with("murmur-")
}

/// [`system_unit_candidate`] without its `murmur-` exclusion: outside `/user.slice/`, ending in a
/// `.service` or `.scope`.
pub(super) fn system_unit_shaped(relative: &str) -> bool {
    let trimmed = relative.trim_end_matches('/');
    let name = last_component(trimmed);
    !trimmed.is_empty()
        && trimmed != "/user.slice"
        && !trimmed.starts_with("/user.slice/")
        && (name.ends_with(".service") || name.ends_with(".scope"))
}

/// The last component of `relative`, the name of the unit that would own it.
pub(super) fn last_component(relative: &str) -> &str {
    relative
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default()
}

/// The Q2 failure text for an error the connection or a call to `manager` returned.
fn could_not_ask(manager: Manager, error: impl std::fmt::Display) -> String {
    format!("could not ask the systemd {}: {error}", manager.name())
}

/// Asks the systemd user manager on the session bus about each of `asks`, one answer per ask in
/// order.
///
/// `session_bus` is the session bus lookup's verdict; without a bus every answer is
/// [`UnitAnswer::NoBus`] and nothing is connected to. Otherwise one connection serves every ask,
/// on a thread of its own (`zbus::block_on` must not run inside a tokio task), and the whole query
/// is bounded by [`DELEGATION_QUERY_DEADLINE`]: past it, or when the thread cannot be started,
/// every answer is [`UnitAnswer::NoAnswer`]. Q3 is asked once, before any unit query. Read-only:
/// `GetConnectionUnixUser`, `GetUnit` and `Properties.Get` only.
pub(super) fn ask_user_manager(asks: &[Ask<'_>], euid: u32, session_bus: bool) -> Vec<UnitAnswer> {
    ask_manager_at(Manager::User, asks, euid, session_bus, None)
}

/// Asks the systemd system manager on the system bus about each of `asks`, one answer per ask in
/// order, exactly as [`ask_user_manager`] asks the user manager: one connection, the same deadline,
/// the same read-only calls. `system_bus` is whether a system bus socket was found; without one
/// every answer is [`UnitAnswer::NoBus`]. Q3 asks whether `org.freedesktop.systemd1` on the system
/// bus belongs to uid 0; any other owner is [`UnitAnswer::NotThisUsersManager`].
pub(super) fn ask_system_manager(asks: &[Ask<'_>], system_bus: bool) -> Vec<UnitAnswer> {
    ask_manager_at(Manager::System, asks, 0, system_bus, None)
}

/// [`ask_user_manager`] or [`ask_system_manager`] by `manager`, connecting to `address` instead of
/// that manager's bus when one is given.
fn ask_manager_at(
    manager: Manager,
    asks: &[Ask<'_>],
    euid: u32,
    reachable: bool,
    address: Option<String>,
) -> Vec<UnitAnswer> {
    if asks.is_empty() {
        return Vec::new();
    }
    if !reachable {
        return vec![UnitAnswer::NoBus; asks.len()];
    }
    let names: Vec<String> = asks.iter().map(|ask| ask.unit_name().to_string()).collect();
    let deadline = std::time::Instant::now() + DELEGATION_QUERY_DEADLINE;
    match super::on_bus_thread(deadline, move || query(manager, &names, euid, address)) {
        Ok(answers) => answers,
        Err(super::BusWait::Unanswered) => vec![
            UnitAnswer::NoAnswer(format!(
                "the systemd {} did not answer within {}",
                manager.name(),
                super::display_bound(DELEGATION_QUERY_DEADLINE)
            ));
            asks.len()
        ],
        Err(super::BusWait::NotSpawned(reason)) => {
            vec![UnitAnswer::NoAnswer(could_not_ask(manager, reason)); asks.len()]
        }
    }
}

/// [`ask_manager_at`]'s connection and calls, on the D-Bus thread, for the unit `names` the asks
/// resolve to.
fn query(
    manager: Manager,
    names: &[String],
    euid: u32,
    address: Option<String>,
) -> Vec<UnitAnswer> {
    zbus::block_on(async {
        let every = |answer: UnitAnswer| vec![answer; names.len()];
        let builder = match (address, manager) {
            (Some(address), _) => zbus::connection::Builder::address(address.as_str()),
            (None, Manager::User) => zbus::connection::Builder::session(),
            (None, Manager::System) => zbus::connection::Builder::system(),
        };
        let connection = match builder.build().await {
            Ok(connection) => connection,
            Err(error) => return every(UnitAnswer::NoAnswer(could_not_ask(manager, error))),
        };
        let owner = connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetConnectionUnixUser",
                &(SYSTEMD,),
            )
            .await
            .and_then(|reply| reply.body().deserialize::<u32>());
        match owner {
            Ok(owner) if owner == manager.owner(euid) => {}
            Ok(owner) => return every(UnitAnswer::NotThisUsersManager(Some(owner))),
            Err(error) => return every(UnitAnswer::NoAnswer(could_not_ask(manager, error))),
        }
        let mut answers = Vec::with_capacity(names.len());
        for name in names {
            answers.push(unit_answer(manager, &connection, name).await);
        }
        answers
    })
}

/// Q4–Q6's calls for one unit name: `GetUnit`, then the unit's properties.
async fn unit_answer(manager: Manager, connection: &zbus::Connection, name: &str) -> UnitAnswer {
    let Some(interface) = unit_interface(name) else {
        return UnitAnswer::NoUnit;
    };
    let reply = connection
        .call_method(
            Some(SYSTEMD),
            SYSTEMD_PATH,
            Some(MANAGER),
            "GetUnit",
            &(name,),
        )
        .await;
    let path = match reply.and_then(|reply| reply.body().deserialize::<zbus::OwnedObjectPath>()) {
        Ok(path) => path,
        Err(zbus::Error::MethodError(error, _, _))
            if error.as_str() == "org.freedesktop.systemd1.NoSuchUnit" =>
        {
            return UnitAnswer::NoUnit;
        }
        Err(error) => return UnitAnswer::NoAnswer(could_not_ask(manager, error)),
    };
    let control_group = property(connection, &path, interface, "ControlGroup")
        .await
        .and_then(|value| String::try_from(value).ok());
    let delegate = property(connection, &path, interface, "Delegate")
        .await
        .and_then(|value| bool::try_from(value).ok());
    let delegate_controllers = property(connection, &path, interface, "DelegateControllers")
        .await
        .and_then(|value| Vec::<String>::try_from(value).ok());
    UnitAnswer::Unit(UnitFacts {
        name: name.to_string(),
        control_group,
        delegate,
        delegate_controllers,
    })
}

/// `org.freedesktop.DBus.Properties.Get(interface, name)` on the unit at `path`; `None` on any
/// error.
async fn property(
    connection: &zbus::Connection,
    path: &zbus::OwnedObjectPath,
    interface: &str,
    name: &str,
) -> Option<zbus::OwnedVariant> {
    connection
        .call_method(
            Some(SYSTEMD),
            path.as_str(),
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(interface, name),
        )
        .await
        .ok()?
        .body()
        .deserialize::<zbus::OwnedVariant>()
        .ok()
}

/// Whether `answer` confirms that the cgroup at `relative` is a unit of this uid's user manager
/// with `Delegate=yes` delegating every one of `wanted`: the unit's name, or the text of the first
/// question it fails.
pub(super) fn confirms(
    answer: &UnitAnswer,
    relative: &str,
    euid: u32,
    wanted: &[&str],
) -> Result<String, String> {
    confirms_with_question(answer, relative, euid, wanted).map_err(|(_, text)| text)
}

/// [`confirms`], with the failed question beside its text.
///
/// | # | Fails when | Text |
/// |---|---|---|
/// | Q1 | [`UnitAnswer::NoBus`] | `no session bus to ask the systemd user manager` |
/// | Q2 | [`UnitAnswer::NoAnswer`] | the text it carries |
/// | Q3 | [`UnitAnswer::NotThisUsersManager`] | `org.freedesktop.systemd1 on the session bus is not owned by uid <euid>` |
/// | Q4 | [`UnitAnswer::NoUnit`], a unit type without an interface here, or a `ControlGroup` that is not `relative` | `no unit of the systemd user manager owns <relative>` |
/// | Q5 | `Delegate` is not `true` | `unit <name> does not have Delegate=yes` |
/// | Q6 | `DelegateControllers` lacks one of `wanted` | `unit <name> does not delegate <missing>` |
pub(super) fn confirms_with_question(
    answer: &UnitAnswer,
    relative: &str,
    euid: u32,
    wanted: &[&str],
) -> Result<String, (Question, String)> {
    confirms_by(Manager::User, answer, relative, euid, wanted)
}

/// [`confirms_with_question`] for an answer of `manager`. For [`Manager::System`] the texts name
/// the system manager and the system bus, and Q3's uid is 0:
///
/// | # | Text |
/// |---|---|
/// | Q1 | `no system bus to ask the systemd system manager` |
/// | Q3 | `org.freedesktop.systemd1 on the system bus is not owned by uid 0` |
/// | Q4 | `no unit of the systemd system manager owns <relative>` |
///
/// Q5 and Q6 read as they do for the user manager.
pub(super) fn confirms_by(
    manager: Manager,
    answer: &UnitAnswer,
    relative: &str,
    euid: u32,
    wanted: &[&str],
) -> Result<String, (Question, String)> {
    let no_unit = || {
        Err((
            Question::NoUnit,
            format!("no unit of the systemd {} owns {relative}", manager.name()),
        ))
    };
    let unit = match answer {
        UnitAnswer::NoBus => {
            return Err((
                Question::NoBus,
                format!("no {} to ask the systemd {}", manager.bus(), manager.name()),
            ))
        }
        UnitAnswer::NoAnswer(text) => return Err((Question::NoAnswer, text.clone())),
        UnitAnswer::NotThisUsersManager(_) => {
            return Err((
                Question::NotThisUsersManager,
                format!(
                    "org.freedesktop.systemd1 on the {} is not owned by uid {}",
                    manager.bus(),
                    manager.owner(euid)
                ),
            ))
        }
        UnitAnswer::NoUnit => return no_unit(),
        UnitAnswer::Unit(unit) => unit,
    };
    if unit_interface(&unit.name).is_none()
        || unit.name != last_component(relative)
        || unit.control_group.as_deref() != Some(relative)
    {
        return no_unit();
    }
    if unit.delegate != Some(true) {
        return Err((
            Question::NotDelegated,
            format!("unit {} does not have Delegate=yes", unit.name),
        ));
    }
    let delegated = unit
        .delegate_controllers
        .as_deref()
        .map(|controllers| controllers.join(" "))
        .unwrap_or_default();
    let missing = super::missing_controllers(&delegated, wanted);
    if !missing.is_empty() {
        return Err((
            Question::Controllers,
            format!("unit {} does not delegate {}", unit.name, missing.join(",")),
        ));
    }
    Ok(unit.name.clone())
}

/// Whether `answer` confirms the unit named `name` as a running unit of this uid's user manager,
/// strictly below `user@<euid>.service`, with `Delegate=yes` delegating every one of `wanted`: its
/// `ControlGroup` (relative to the hierarchy's root), or the failed question and its text.
///
/// | Fails when | Question | Text |
/// |---|---|---|
/// | [`UnitAnswer::NoBus`], [`UnitAnswer::NoAnswer`], [`UnitAnswer::NotThisUsersManager`] | Q1–Q3 | as [`confirms_with_question`] words them |
/// | [`UnitAnswer::NoUnit`], or an answer about another name | Q4 | `no unit <name> is loaded in the systemd user manager` |
/// | `ControlGroup` empty or unreadable | Q4 | `unit <name> has no cgroup: it is not running` |
/// | `ControlGroup` not strictly below `user@<euid>.service` | Q4 | `unit <name> is not in this user's systemd user manager` |
/// | `Delegate` is not `true` | Q5 | `unit <name> does not have Delegate=yes` |
/// | `DelegateControllers` lacks one of `wanted` | Q6 | `unit <name> does not delegate <missing>` |
pub(super) fn confirms_unit(
    answer: &UnitAnswer,
    name: &str,
    euid: u32,
    wanted: &[&str],
) -> Result<String, (Question, String)> {
    let no_unit = |text: String| Err((Question::NoUnit, text));
    let unit = match answer {
        UnitAnswer::Unit(unit) if unit.name == name => unit,
        UnitAnswer::NoUnit | UnitAnswer::Unit(_) => {
            return no_unit(format!(
                "no unit {name} is loaded in the systemd user manager"
            ))
        }
        bus_failure => {
            // Q1 to Q3 do not depend on the cgroup the question was about.
            return confirms_with_question(bus_failure, "", euid, wanted).map(|_| String::new());
        }
    };
    let control_group = match unit.control_group.as_deref() {
        Some(group) if !group.is_empty() => group,
        _ => return no_unit(format!("unit {name} has no cgroup: it is not running")),
    };
    if !below_user_manager(control_group, euid) {
        return no_unit(format!(
            "unit {name} is not in this user's systemd user manager"
        ));
    }
    if unit.delegate != Some(true) {
        return Err((
            Question::NotDelegated,
            format!("unit {name} does not have Delegate=yes"),
        ));
    }
    let delegated = unit
        .delegate_controllers
        .as_deref()
        .map(|controllers| controllers.join(" "))
        .unwrap_or_default();
    let missing = super::missing_controllers(&delegated, wanted);
    if !missing.is_empty() {
        return Err((
            Question::Controllers,
            format!("unit {name} does not delegate {}", missing.join(",")),
        ));
    }
    Ok(control_group.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const UID: u32 = 1000;
    const SCOPE: &str = "/user.slice/user-1000.slice/user@1000.service/app.slice/run-u42.scope";
    const WANTED: &[&str] = &["memory", "pids", "cpu"];

    fn delegated_scope() -> UnitFacts {
        UnitFacts {
            name: "run-u42.scope".to_string(),
            control_group: Some(SCOPE.to_string()),
            delegate: Some(true),
            delegate_controllers: Some(
                ["cpu", "cpuset", "io", "memory", "pids"]
                    .iter()
                    .map(|c| (*c).to_string())
                    .collect(),
            ),
        }
    }

    fn failed(answer: &UnitAnswer, wanted: &[&str]) -> (Question, String) {
        confirms_with_question(answer, SCOPE, UID, wanted).expect_err("fails")
    }

    #[test]
    fn a_delegated_scope_of_this_user_is_confirmed() {
        let answer = UnitAnswer::Unit(delegated_scope());
        assert_eq!(
            confirms(&answer, SCOPE, UID, &["memory", "pids", "cpu", "io"]),
            Ok("run-u42.scope".to_string())
        );
    }

    #[test]
    fn each_question_fails_with_its_text() {
        let cases = [
            (
                UnitAnswer::NoBus,
                Question::NoBus,
                "no session bus to ask the systemd user manager".to_string(),
            ),
            (
                UnitAnswer::NoAnswer(
                    "the systemd user manager did not answer within 2 s".to_string(),
                ),
                Question::NoAnswer,
                "the systemd user manager did not answer within 2 s".to_string(),
            ),
            (
                UnitAnswer::NoAnswer(could_not_ask(
                    Manager::User,
                    "Connection refused (os error 111)",
                )),
                Question::NoAnswer,
                "could not ask the systemd user manager: Connection refused (os error 111)"
                    .to_string(),
            ),
            (
                UnitAnswer::NotThisUsersManager(Some(0)),
                Question::NotThisUsersManager,
                "org.freedesktop.systemd1 on the session bus is not owned by uid 1000".to_string(),
            ),
            (
                UnitAnswer::NoUnit,
                Question::NoUnit,
                format!("no unit of the systemd user manager owns {SCOPE}"),
            ),
            (
                UnitAnswer::Unit(UnitFacts {
                    delegate: Some(false),
                    ..delegated_scope()
                }),
                Question::NotDelegated,
                "unit run-u42.scope does not have Delegate=yes".to_string(),
            ),
            (
                UnitAnswer::Unit(UnitFacts {
                    delegate_controllers: Some(vec!["cpu".to_string(), "memory".to_string()]),
                    ..delegated_scope()
                }),
                Question::Controllers,
                "unit run-u42.scope does not delegate pids".to_string(),
            ),
        ];
        for (answer, question, text) in cases {
            assert_eq!(failed(&answer, WANTED), (question, text), "{answer:?}");
        }
    }

    #[test]
    fn a_missing_or_mistyped_property_fails_its_question() {
        let no_group = UnitAnswer::Unit(UnitFacts {
            control_group: None,
            ..delegated_scope()
        });
        assert_eq!(failed(&no_group, WANTED).0, Question::NoUnit);
        let no_delegate = UnitAnswer::Unit(UnitFacts {
            delegate: None,
            ..delegated_scope()
        });
        assert_eq!(failed(&no_delegate, WANTED).0, Question::NotDelegated);
        let no_controllers = UnitAnswer::Unit(UnitFacts {
            delegate_controllers: None,
            ..delegated_scope()
        });
        assert_eq!(
            failed(&no_controllers, &["memory", "pids", "cpu", "io"]),
            (
                Question::Controllers,
                "unit run-u42.scope does not delegate memory,pids,cpu,io".to_string()
            )
        );
    }

    #[test]
    fn a_control_group_that_differs_fails_q4() {
        for group in [
            "/user.slice/user-1000.slice/user@1000.service/app.slice/run-u43.scope",
            "/run-u42.scope",
            "",
        ] {
            let answer = UnitAnswer::Unit(UnitFacts {
                control_group: Some(group.to_string()),
                ..delegated_scope()
            });
            assert_eq!(
                failed(&answer, WANTED),
                (
                    Question::NoUnit,
                    format!("no unit of the systemd user manager owns {SCOPE}")
                ),
                "{group}"
            );
        }
    }

    #[test]
    fn a_unit_of_another_name_or_type_fails_q4() {
        let renamed = UnitAnswer::Unit(UnitFacts {
            name: "run-u43.scope".to_string(),
            ..delegated_scope()
        });
        assert_eq!(failed(&renamed, WANTED).0, Question::NoUnit);
        let socket = "/user.slice/user-1000.slice/user@1000.service/app.slice/x.socket";
        let answer = UnitAnswer::Unit(UnitFacts {
            name: "x.socket".to_string(),
            control_group: Some(socket.to_string()),
            ..delegated_scope()
        });
        assert_eq!(
            confirms_with_question(&answer, socket, UID, WANTED)
                .expect_err("fails")
                .0,
            Question::NoUnit
        );
    }

    #[test]
    fn interfaces_follow_the_unit_type() {
        assert_eq!(
            unit_interface("run-u1.scope"),
            Some("org.freedesktop.systemd1.Scope")
        );
        assert_eq!(
            unit_interface("launch.service"),
            Some("org.freedesktop.systemd1.Service")
        );
        assert_eq!(
            unit_interface("app.slice"),
            Some("org.freedesktop.systemd1.Slice")
        );
        for name in ["x.socket", "x.timer", "x.mount", "scope", ""] {
            assert_eq!(unit_interface(name), None, "{name}");
        }
    }

    #[test]
    fn only_cgroups_strictly_below_this_users_manager_are_below_it() {
        for (relative, below) in [
            (SCOPE, true),
            (
                "/user.slice/user-1000.slice/user@1000.service/app.slice",
                true,
            ),
            ("/user.slice/user-1000.slice/user@1000.service", false),
            ("/user.slice/user-1000.slice/user@1000.service/", false),
            (
                "/user.slice/user-1001.slice/user@1001.service/app.slice",
                false,
            ),
            ("/user.slice/user-1000.slice/session-3.scope", false),
            ("/system.slice/launch.service/launcher", false),
            ("/", false),
            ("", false),
        ] {
            assert_eq!(below_user_manager(relative, UID), below, "{relative}");
        }
    }

    #[test]
    fn without_a_bus_nothing_is_asked() {
        assert_eq!(
            ask_user_manager(&[Ask::Cgroup(SCOPE), Ask::Unit("x.service")], UID, false),
            vec![UnitAnswer::NoBus, UnitAnswer::NoBus]
        );
        assert!(ask_user_manager(&[], UID, true).is_empty());
    }

    /// A Unix socket that accepts connections and never writes: the bus that does not answer.
    #[test]
    fn a_bus_that_never_answers_is_bounded_by_the_deadline() {
        let dir = tempfile::tempdir().expect("tempdir");
        let socket = dir.path().join("bus");
        let listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind");
        let held = std::thread::spawn(move || {
            let mut held = Vec::new();
            listener.set_nonblocking(true).expect("nonblocking");
            let until = std::time::Instant::now() + Duration::from_secs(6);
            while std::time::Instant::now() < until {
                if let Ok((stream, _)) = listener.accept() {
                    held.push(stream);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let address = format!("unix:path={}", socket.display());
        let started = std::time::Instant::now();
        let answers = ask_manager_at(
            Manager::User,
            &[Ask::Cgroup(SCOPE), Ask::Unit("capsules.service")],
            UID,
            true,
            Some(address),
        );
        let took = started.elapsed();
        assert_eq!(
            answers,
            vec![
                UnitAnswer::NoAnswer(
                    "the systemd user manager did not answer within 2 s".to_string()
                );
                2
            ]
        );
        assert!(took >= DELEGATION_QUERY_DEADLINE, "{took:?}");
        assert!(took < Duration::from_secs(5), "{took:?}");
        drop(held);
    }

    /// The real user manager, when there is one, confirms a `systemd-run --user --scope -p
    /// Delegate=yes` scope while its process runs.
    #[test]
    fn the_real_user_manager_confirms_a_delegated_scope() {
        const NAME: &str = "the_real_user_manager_confirms_a_delegated_scope";
        let euid = crate::murmur_home::current_euid();
        if zbus::block_on(zbus::Connection::session()).is_err() {
            crate::runtime_err!("[SKIP-HOST] {NAME}: no session bus");
            return;
        }
        let Ok(mut child) = std::process::Command::new("systemd-run")
            .args([
                "--user",
                "--scope",
                "--quiet",
                "--collect",
                "-p",
                "Delegate=yes",
                "--",
                "sleep",
                "30",
            ])
            .spawn()
        else {
            crate::runtime_err!("[SKIP-HOST] {NAME}: systemd-run is unavailable");
            return;
        };
        let pid = child.id();
        let mut relative = None;
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < until {
            let current =
                std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default();
            if let Some(path) = super::super::parse_unified_cgroup_path(&current) {
                if path.ends_with(".scope") && path.contains("/run-") {
                    relative = Some(path);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let Some(relative) = relative else {
            let _ = child.kill();
            let _ = child.wait();
            crate::runtime_err!("[SKIP-HOST] {NAME}: the scope did not come up");
            return;
        };
        let name = last_component(&relative).to_string();
        let answers = ask_user_manager(
            &[
                Ask::Cgroup(&relative),
                Ask::Unit(&name),
                Ask::Unit("mur-no-such-unit.service"),
            ],
            euid,
            true,
        );
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(answers.len(), 3);
        assert!(
            confirms(&answers[0], &relative, euid, WANTED).is_ok(),
            "{answers:?}"
        );
        assert_eq!(
            confirms_unit(&answers[1], &name, euid, WANTED),
            Ok(relative.clone()),
            "{answers:?}"
        );
        assert_eq!(answers[2], UnitAnswer::NoUnit);
    }

    /// The real system manager, when there is one, confirms this user's own user manager,
    /// `user@<uid>.service`, a system unit with `Delegate=yes`, from its cgroup; and owns no
    /// cgroup no unit has.
    #[test]
    fn the_real_system_manager_confirms_a_delegated_system_unit() {
        const NAME: &str = "the_real_system_manager_confirms_a_delegated_system_unit";
        let euid = crate::murmur_home::current_euid();
        if zbus::block_on(zbus::Connection::system()).is_err() {
            crate::runtime_err!("[SKIP-HOST] {NAME}: no system bus");
            return;
        }
        let relative = format!("/user.slice/user-{euid}.slice/user@{euid}.service");
        let mount = std::fs::read_to_string("/proc/mounts")
            .map(|contents| super::super::parse_cgroup2_mount(&contents))
            .unwrap_or_else(|_| super::super::DEFAULT_CGROUP2_MOUNT.to_string());
        if !std::path::Path::new(&mount)
            .join(relative.trim_start_matches('/'))
            .is_dir()
        {
            crate::runtime_err!("[SKIP-HOST] {NAME}: no {relative} on this host");
            return;
        }
        let unowned = "/system.slice/mur-no-such-unit.service";
        let answers = ask_system_manager(&[Ask::Cgroup(&relative), Ask::Cgroup(unowned)], true);
        assert_eq!(answers.len(), 2);
        let UnitAnswer::Unit(unit) = &answers[0] else {
            panic!("the system manager has no unit for {relative}: {answers:?}");
        };
        assert_eq!(unit.name, format!("user@{euid}.service"));
        assert_eq!(unit.control_group.as_deref(), Some(relative.as_str()));
        if unit.delegate != Some(true) {
            crate::runtime_err!("[SKIP-HOST] {NAME}: user@{euid}.service has no Delegate=yes");
            return;
        }
        let delegated: Vec<&str> = unit
            .delegate_controllers
            .iter()
            .flatten()
            .map(String::as_str)
            .collect();
        assert_eq!(
            confirms_by(Manager::System, &answers[0], &relative, euid, &delegated),
            Ok(unit.name.clone()),
            "{answers:?}"
        );
        assert_eq!(answers[1], UnitAnswer::NoUnit);
    }

    #[test]
    fn only_system_services_and_scopes_outside_user_slice_are_system_unit_candidates() {
        for (relative, candidate) in [
            ("/system.slice/mur-dep_x.service", true),
            ("/system.slice/docker-abc.scope", true),
            ("/system.slice/capsules.slice/run-u7.service", true),
            ("/system.slice/murmur-12-0.scope", false),
            ("/system.slice/mur-dep_x.service/murmur-supervisor", false),
            ("/system.slice", false),
            ("/user.slice/user-0.slice/session-3.scope", false),
            ("/user.slice/user-0.slice/user@0.service", false),
            (
                "/user.slice/user-0.slice/user@0.service/app.slice/mur-dep_x.service",
                false,
            ),
            ("/", false),
            ("", false),
        ] {
            assert_eq!(system_unit_candidate(relative), candidate, "{relative}");
        }
    }

    const UNIT: &str = "capsules.service";
    const UNIT_CGROUP: &str =
        "/user.slice/user-1000.slice/user@1000.service/app.slice/capsules.service";

    fn delegated_service() -> UnitFacts {
        UnitFacts {
            name: UNIT.to_string(),
            control_group: Some(UNIT_CGROUP.to_string()),
            ..delegated_scope()
        }
    }

    #[test]
    fn a_running_delegated_unit_of_this_user_is_confirmed_by_name() {
        assert_eq!(
            confirms_unit(
                &UnitAnswer::Unit(delegated_service()),
                UNIT,
                UID,
                &["memory", "pids", "cpu", "io"]
            ),
            Ok(UNIT_CGROUP.to_string())
        );
    }

    #[test]
    fn each_unit_question_fails_with_its_text() {
        let unit = |facts: UnitFacts| UnitAnswer::Unit(facts);
        let cases = [
            (
                UnitAnswer::NoBus,
                Question::NoBus,
                "no session bus to ask the systemd user manager",
            ),
            (
                UnitAnswer::NoAnswer(
                    "the systemd user manager did not answer within 2 s".to_string(),
                ),
                Question::NoAnswer,
                "the systemd user manager did not answer within 2 s",
            ),
            (
                UnitAnswer::NotThisUsersManager(Some(0)),
                Question::NotThisUsersManager,
                "org.freedesktop.systemd1 on the session bus is not owned by uid 1000",
            ),
            (
                UnitAnswer::NoUnit,
                Question::NoUnit,
                "no unit capsules.service is loaded in the systemd user manager",
            ),
            (
                unit(UnitFacts {
                    name: "other.service".to_string(),
                    ..delegated_service()
                }),
                Question::NoUnit,
                "no unit capsules.service is loaded in the systemd user manager",
            ),
            (
                unit(UnitFacts {
                    control_group: Some(String::new()),
                    ..delegated_service()
                }),
                Question::NoUnit,
                "unit capsules.service has no cgroup: it is not running",
            ),
            (
                unit(UnitFacts {
                    control_group: None,
                    ..delegated_service()
                }),
                Question::NoUnit,
                "unit capsules.service has no cgroup: it is not running",
            ),
            (
                unit(UnitFacts {
                    control_group: Some("/system.slice/capsules.service".to_string()),
                    ..delegated_service()
                }),
                Question::NoUnit,
                "unit capsules.service is not in this user's systemd user manager",
            ),
            (
                unit(UnitFacts {
                    control_group: Some(
                        "/user.slice/user-1001.slice/user@1001.service/capsules.service"
                            .to_string(),
                    ),
                    ..delegated_service()
                }),
                Question::NoUnit,
                "unit capsules.service is not in this user's systemd user manager",
            ),
            (
                unit(UnitFacts {
                    delegate: Some(false),
                    ..delegated_service()
                }),
                Question::NotDelegated,
                "unit capsules.service does not have Delegate=yes",
            ),
            (
                unit(UnitFacts {
                    delegate_controllers: Some(vec!["memory".to_string()]),
                    ..delegated_service()
                }),
                Question::Controllers,
                "unit capsules.service does not delegate pids,cpu",
            ),
        ];
        for (answer, question, text) in cases {
            assert_eq!(
                confirms_unit(&answer, UNIT, UID, WANTED),
                Err((question, text.to_string())),
                "{answer:?}"
            );
        }
        // io is wanted only when the capsule declares an io limit.
        let no_io = unit(UnitFacts {
            delegate_controllers: Some(strings_of(&["cpu", "memory", "pids"])),
            ..delegated_service()
        });
        assert!(confirms_unit(&no_io, UNIT, UID, WANTED).is_ok());
        assert_eq!(
            confirms_unit(&no_io, UNIT, UID, &["memory", "pids", "cpu", "io"]),
            Err((
                Question::Controllers,
                "unit capsules.service does not delegate io".to_string()
            ))
        );
    }

    fn strings_of(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    #[test]
    fn a_unit_ask_names_the_unit_and_a_cgroup_ask_its_last_component() {
        assert_eq!(Ask::Unit(UNIT).unit_name(), UNIT);
        assert_eq!(Ask::Cgroup(SCOPE).unit_name(), "run-u42.scope");
    }
}
