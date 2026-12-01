//! How many async worker threads a launch's supervisor runtime starts.
//!
//! A run whose supervisor does no concurrent work — one task, no door traffic beside it, no
//! children, no background commands — gets [`ONE_SHOT_WORKERS`]; every other run gets one per
//! visible CPU. [`SUPERVISOR_WORKERS_ENV`] overrides either, up or down. The supervisor's
//! blocking-thread pool, thread names and every other runtime setting are left at the builder's
//! defaults.
//!
//! The rule is split the way [`crate::delegation_plane`]'s deadline override is: a pure resolver
//! ([`resolve_worker_threads`]) and classifier ([`SupervisorWork`]) that tests drive with
//! arguments, and one thin wrapper ([`supervisor_worker_threads`]) that reads the process
//! environment once per launch.

use murmur_artifact::{
    runtime_warning_link, AfterTask, LifecycleConfig, TaskAcceptance, W_RUN_019,
};

use crate::errors::RuntimeError;
use crate::types::StagedSession;

/// Environment variable setting the supervisor's async worker-thread count for one launch, over
/// both defaults: a positive whole number, surrounding whitespace ignored. Unset or empty leaves
/// the default; any other value is reported as `W-RUN-019` and the default is used.
///
/// A delegated child is handed the launcher's value ([`handed_on`]); a formation member inherits
/// its launcher's environment whole.
pub const SUPERVISOR_WORKERS_ENV: &str = "MURMUR_SUPERVISOR_WORKERS";

/// The worker count a one-shot run starts with, capped at the CPU count.
///
/// Two rather than one: the agent loop holds the thread `block_on` runs on while a guest computes,
/// and the door and the termination routine are spawned onto the worker pool, so one worker would
/// leave a single thread to answer both while a tool dispatch blocks in place.
pub(crate) const ONE_SHOT_WORKERS: usize = 2;

/// Which default a run takes when [`SUPERVISOR_WORKERS_ENV`] does not set the count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SupervisorGroup {
    /// The supervisor serves one task with nothing running beside it:
    /// `min(ONE_SHOT_WORKERS, cpus)`.
    OneShot,
    /// The supervisor does concurrent work: one worker per CPU.
    PerCpu,
}

/// [`resolve_worker_threads`]'s answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkerThreads {
    /// The count the supervisor runtime is built with. Always at least one.
    pub(crate) count: usize,
    /// The override as it was set, when it was set, non-empty and not a positive whole number:
    /// the value `W-RUN-019` names. `count` is then the group's default.
    pub(crate) unusable: Option<String>,
}

/// The worker count for a run in `group` on a host with `cpus` CPUs, given the raw value of
/// [`SUPERVISOR_WORKERS_ENV`] (`None` when unset).
///
/// A positive whole number is honoured as given, above `cpus` included. `cpus` of `0` is read as
/// `1`, so the answer is never zero.
pub(crate) fn resolve_worker_threads(
    group: SupervisorGroup,
    value: Option<&str>,
    cpus: usize,
) -> WorkerThreads {
    let cpus = cpus.max(1);
    let default = match group {
        SupervisorGroup::OneShot => ONE_SHOT_WORKERS.min(cpus),
        SupervisorGroup::PerCpu => cpus,
    };
    match value {
        None | Some("") => WorkerThreads {
            count: default,
            unusable: None,
        },
        Some(raw) => match raw.trim().parse::<usize>() {
            Ok(count) if count > 0 => WorkerThreads {
                count,
                unusable: None,
            },
            _ => WorkerThreads {
                count: default,
                unusable: Some(raw.to_string()),
            },
        },
    }
}

/// What a staged run makes its supervisor do concurrently, read from the [`StagedSession`]: the
/// inputs [`SupervisorWork::group`] decides on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SupervisorWork {
    /// `inference.transport` for an agent capsule; `None` for a script capsule.
    pub(crate) transport: Option<String>,
    /// The resolved lifecycle: the manifest's, with the `mur run` lifecycle overrides applied.
    pub(crate) lifecycle: LifecycleConfig,
    /// The run is a formation member or launched into a formation.
    pub(crate) in_formation: bool,
    /// `capabilities.spawn.allow` names at least one capsule.
    pub(crate) can_delegate: bool,
    /// The capsule declares `inference.code_mode`.
    pub(crate) code_mode: bool,
}

impl SupervisorWork {
    pub(crate) fn from_staged(staged: &StagedSession) -> Self {
        Self {
            transport: staged
                .inference
                .as_ref()
                .map(|inference| inference.transport.clone()),
            lifecycle: staged.lifecycle.clone(),
            in_formation: staged.formation_id.is_some() || staged.formation_member.is_some(),
            can_delegate: !staged.capability_policy.spawn_allow.is_empty(),
            code_mode: staged.code_mode.is_some(),
        }
    }

    /// [`SupervisorGroup::PerCpu`] when any of these holds, else [`SupervisorGroup::OneShot`]:
    ///
    /// | Condition | The concurrent work |
    /// |---|---|
    /// | `can_delegate` | the delegation plane watches children and plan steps |
    /// | agent capsule, `task_acceptance: queue` with `after_task: sleep` | the door accepts and streams tasks while one runs |
    /// | agent capsule in a formation | the door serves peer calls; `call-member` fans out |
    /// | agent capsule with `code_mode` | each code-mode tool call is its own spawned task |
    /// | agent capsule on `transport: process` | the tool bridge serves the harness's calls while it streams |
    /// | agent capsule with `lifecycle.shell_grace_secs` | demoted background commands report back beside the turns |
    ///
    /// A script capsule runs no door, no harness and no background commands, so only delegation
    /// puts it in the per-CPU group. A new kind of concurrent supervisor work adds its row here.
    pub(crate) fn group(&self) -> SupervisorGroup {
        if self.can_delegate {
            return SupervisorGroup::PerCpu;
        }
        let Some(transport) = self.transport.as_deref() else {
            return SupervisorGroup::OneShot;
        };
        let serves_many_tasks = self.lifecycle.task_acceptance == TaskAcceptance::Queue
            && self.lifecycle.after_task == AfterTask::Sleep;
        if serves_many_tasks
            || self.in_formation
            || self.code_mode
            || transport == "process"
            || self.lifecycle.shell_grace_secs.is_some()
        {
            SupervisorGroup::PerCpu
        } else {
            SupervisorGroup::OneShot
        }
    }
}

/// The CPU count the per-CPU group uses: `available_parallelism`, or `1` when it cannot be read.
pub(crate) fn visible_cpus() -> usize {
    std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1)
}

/// The supervisor worker count for this launch, with [`SUPERVISOR_WORKERS_ENV`] read from this
/// process's environment. An unusable value is reported here, as `W-RUN-019` on standard error;
/// call it once per launch.
pub(crate) fn supervisor_worker_threads(staged: &StagedSession) -> usize {
    let value =
        std::env::var_os(SUPERVISOR_WORKERS_ENV).map(|value| value.to_string_lossy().into_owned());
    let resolved = resolve_worker_threads(
        SupervisorWork::from_staged(staged).group(),
        value.as_deref(),
        visible_cpus(),
    );
    if let Some(unusable) = &resolved.unusable {
        crate::runtime_err!("{}", unusable_value_warning(unusable, resolved.count));
    }
    resolved.count
}

/// The `W-RUN-019` line for `value`, which left the run on `count` workers. The value is quoted
/// and escaped, so the warning stays one line whatever was exported.
fn unusable_value_warning(value: &str, count: usize) -> String {
    format!(
        "warning[{W_RUN_019}]: {SUPERVISOR_WORKERS_ENV} is {value:?}, which is not a positive \
         whole number; this run uses {count} async worker threads ({})",
        runtime_warning_link(W_RUN_019)
    )
}

/// The supervisor runtime both launch paths run on: multi-threaded, with `worker_threads` async
/// workers and every driver enabled. Nothing else is set.
pub(crate) fn build_supervisor_runtime(
    worker_threads: usize,
) -> Result<tokio::runtime::Runtime, RuntimeError> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_threads)
        .enable_all()
        .build()
        .map_err(|e| RuntimeError::Runtime(format!("failed to create tokio runtime: {e}")))
}

/// The [`SUPERVISOR_WORKERS_ENV`] entry a delegated child's cleared environment carries, given
/// this process's value: the value verbatim when it is set and non-empty, else none.
pub(crate) fn handed_on(parent_value: Option<&str>) -> Option<(String, String)> {
    parent_value
        .filter(|value| !value.is_empty())
        .map(|value| (SUPERVISOR_WORKERS_ENV.to_string(), value.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use SupervisorGroup::{OneShot, PerCpu};

    fn resolved(group: SupervisorGroup, value: Option<&str>, cpus: usize) -> (usize, bool) {
        let threads = resolve_worker_threads(group, value, cpus);
        (threads.count, threads.unusable.is_some())
    }

    #[test]
    fn supervisor_workers_default_by_group() {
        assert_eq!(resolved(OneShot, None, 64), (2, false));
        assert_eq!(resolved(OneShot, None, 1), (1, false));
        assert_eq!(resolved(PerCpu, None, 64), (64, false));
        assert_eq!(resolved(PerCpu, None, 1), (1, false));
    }

    #[test]
    fn supervisor_workers_empty_value_is_unset() {
        assert_eq!(resolved(OneShot, Some(""), 64), (2, false));
        assert_eq!(resolved(PerCpu, Some(""), 64), (64, false));
    }

    #[test]
    fn supervisor_workers_explicit_count_applies_to_both_groups() {
        assert_eq!(resolved(OneShot, Some("8"), 64), (8, false));
        assert_eq!(resolved(PerCpu, Some("8"), 64), (8, false));
        assert_eq!(resolved(PerCpu, Some("1"), 64), (1, false));
        assert_eq!(resolved(OneShot, Some("128"), 8), (128, false));
        assert_eq!(resolved(PerCpu, Some("128"), 8), (128, false));
        assert_eq!(resolved(OneShot, Some(" 4 "), 64), (4, false));
        assert_eq!(resolved(PerCpu, Some("\t4\n"), 64), (4, false));
    }

    #[test]
    fn supervisor_workers_unusable_value_keeps_the_default_and_is_reported() {
        for value in ["0", "-1", "two", "2.5", " ", "zero"] {
            let one_shot = resolve_worker_threads(OneShot, Some(value), 64);
            assert_eq!(one_shot.count, 2, "{value:?}");
            assert_eq!(one_shot.unusable.as_deref(), Some(value), "{value:?}");
            let per_cpu = resolve_worker_threads(PerCpu, Some(value), 64);
            assert_eq!(per_cpu.count, 64, "{value:?}");
            assert_eq!(per_cpu.unusable.as_deref(), Some(value), "{value:?}");
        }
    }

    #[test]
    fn supervisor_workers_warning_names_the_variable_and_value_on_one_line() {
        let line = unusable_value_warning("zero", 2);
        assert_eq!(
            line,
            "warning[W-RUN-019]: MURMUR_SUPERVISOR_WORKERS is \"zero\", which is not a positive \
             whole number; this run uses 2 async worker threads \
             (https://docs.murmur.nexus/reference/diagnostics/#w-run-019)"
        );
        assert!(!unusable_value_warning("2\n3", 64).contains('\n'));
    }

    /// A default agent capsule: `transport: http`, the default lifecycle, nothing else.
    fn agent() -> SupervisorWork {
        SupervisorWork {
            transport: Some("http".to_string()),
            lifecycle: LifecycleConfig::default(),
            in_formation: false,
            can_delegate: false,
            code_mode: false,
        }
    }

    fn script() -> SupervisorWork {
        SupervisorWork {
            transport: None,
            ..agent()
        }
    }

    fn with_lifecycle(acceptance: TaskAcceptance, after: AfterTask) -> SupervisorWork {
        let mut work = agent();
        work.lifecycle.task_acceptance = acceptance;
        work.lifecycle.after_task = after;
        work
    }

    #[test]
    fn supervisor_workers_default_capsules_are_one_shot() {
        assert_eq!(agent().group(), OneShot);
        assert_eq!(script().group(), OneShot);
    }

    #[test]
    fn supervisor_workers_each_concurrent_condition_alone_is_per_cpu() {
        let mut cases: Vec<(&str, SupervisorWork)> = vec![(
            "queue + sleep",
            with_lifecycle(TaskAcceptance::Queue, AfterTask::Sleep),
        )];
        let mut work = agent();
        work.in_formation = true;
        cases.push(("formation", work));
        let mut work = agent();
        work.can_delegate = true;
        cases.push(("spawn_allow", work));
        let mut work = agent();
        work.code_mode = true;
        cases.push(("code_mode", work));
        let mut work = agent();
        work.transport = Some("process".to_string());
        cases.push(("transport: process", work));
        let mut work = agent();
        work.lifecycle.shell_grace_secs = Some(30);
        cases.push(("shell_grace_secs", work));
        for (name, work) in cases {
            assert_eq!(work.group(), PerCpu, "{name}");
        }
    }

    #[test]
    fn supervisor_workers_lifecycles_serving_one_task_stay_one_shot() {
        for (acceptance, after) in [
            (TaskAcceptance::Queue, AfterTask::Exit),
            (TaskAcceptance::Single, AfterTask::Sleep),
            (TaskAcceptance::Single, AfterTask::Exit),
            (TaskAcceptance::None, AfterTask::Sleep),
        ] {
            assert_eq!(
                with_lifecycle(acceptance.clone(), after.clone()).group(),
                OneShot,
                "{acceptance:?} + {after:?}"
            );
        }
    }

    #[test]
    fn supervisor_workers_script_capsule_is_per_cpu_only_when_it_can_delegate() {
        let mut work = script();
        work.can_delegate = true;
        assert_eq!(work.group(), PerCpu);

        let mut work = script();
        work.lifecycle.task_acceptance = TaskAcceptance::Queue;
        work.lifecycle.after_task = AfterTask::Sleep;
        work.lifecycle.shell_grace_secs = Some(30);
        work.in_formation = true;
        work.code_mode = true;
        assert_eq!(work.group(), OneShot);
    }

    #[test]
    fn supervisor_workers_builder_starts_the_count_it_is_given() {
        for count in [2, visible_cpus()] {
            let runtime = build_supervisor_runtime(count).expect("runtime builds");
            assert_eq!(runtime.metrics().num_workers(), count);
        }
    }
}
