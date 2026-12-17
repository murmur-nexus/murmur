//! Which queued task runs next.
//!
//! A capsule runs one task at a time, or under `lifecycle.max_running` one task per context up to
//! that many. Tasks that arrive while no slot is free wait, and the order they wait in is decided
//! here: by lane first, by arrival second. A lane is read off the
//! task's own [`TaskOrigin`], so nothing declares a lane and nothing can be filed in one its
//! origin does not name.
//!
//! A capsule with a single source of tasks sees every task land in the same lane and come back
//! out in arrival order. Lanes decide something only where two sources are in flight at once.

use std::collections::{HashSet, VecDeque};

use crate::{a2a::IncomingTask, origin::TaskOrigin};

/// Ordering classes the queue chooses between. Declared lowest to highest, so `Ord` is precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TaskLane {
    /// Work with nobody waiting on it: a timer, a webhook, a finished background shell command, the
    /// runtime's own housekeeping.
    Bg,
    /// A message from another capsule, which has a task of its own blocked on the answer.
    Peer,
    /// A person is waiting.
    User,
}

impl TaskLane {
    /// The lane an origin names.
    ///
    /// Exhaustive by construction: a seventh [`TaskOrigin`] fails to compile here rather than
    /// falling into a lane nobody chose for it.
    pub fn for_origin(origin: TaskOrigin) -> Self {
        match origin {
            TaskOrigin::User => Self::User,
            TaskOrigin::Peer => Self::Peer,
            // Nothing is blocked on any of these. `System` is the runtime enqueuing work for
            // itself — a retry, a sweep — which is background work by the same reading.
            TaskOrigin::Schedule | TaskOrigin::Event | TaskOrigin::Completion => Self::Bg,
            TaskOrigin::System => Self::Bg,
        }
    }

    /// The lowercase spelling, as it appears on a `task_start` trace record.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Peer => "peer",
            Self::Bg => "bg",
        }
    }
}

/// The tasks a capsule has accepted but not yet started, one queue per lane.
///
/// Admission is not this type's job: a task reaches [`Self::push`] only after the registry has
/// counted it against `queue_depth`, and it stays counted until `start_task` runs.
pub(crate) struct LaneQueue {
    user: VecDeque<IncomingTask>,
    peer: VecDeque<IncomingTask>,
    bg: VecDeque<IncomingTask>,
}

impl LaneQueue {
    pub(crate) fn new() -> Self {
        Self {
            user: VecDeque::new(),
            peer: VecDeque::new(),
            bg: VecDeque::new(),
        }
    }

    /// File a task in the lane its own origin names.
    ///
    /// Takes no lane argument, so no caller can misfile a task.
    pub(crate) fn push(&mut self, task: IncomingTask) {
        let lane = TaskLane::for_origin(task.provenance.origin());
        self.lane_mut(lane).push_back(task);
    }

    /// Take the front of the highest non-empty lane, with the lane it came from.
    ///
    /// `active` is the lane of the task the capsule is running, if any. `None` is returned
    /// whenever `active` is `Some` — before any lane is looked at, whatever lane is active and
    /// whatever lanes hold tasks — and whenever every lane is empty. A refusal moves nothing: the
    /// task that would have been chosen is still at the front of its lane afterwards.
    ///
    /// That refusal is the only thing standing between this queue and preemption. A call site
    /// must pass the real active lane; passing `None` to force a selection while a task runs
    /// grants exactly the preemption the design excludes.
    pub(crate) fn next(&mut self, active: Option<TaskLane>) -> Option<(TaskLane, IncomingTask)> {
        if active.is_some() {
            return None;
        }
        for lane in [TaskLane::User, TaskLane::Peer, TaskLane::Bg] {
            if let Some(task) = self.lane_mut(lane).pop_front() {
                return Some((lane, task));
            }
        }
        None
    }

    /// Take the first task, in [`TaskLane::User`], [`TaskLane::Peer`], [`TaskLane::Bg`] order and
    /// front to back within a lane, whose context is not in `running_contexts`, with the lane it
    /// came from. `None` when `free` is 0 or no task qualifies. Skipped tasks keep their places.
    ///
    /// Every task of one context is skipped or eligible together, so the tasks of a context leave
    /// in exactly the order [`Self::next`] would give them.
    pub(crate) fn next_runnable(
        &mut self,
        running_contexts: &HashSet<String>,
        free: usize,
    ) -> Option<(TaskLane, IncomingTask)> {
        if free == 0 {
            return None;
        }
        for lane in [TaskLane::User, TaskLane::Peer, TaskLane::Bg] {
            let queue = self.lane_mut(lane);
            if let Some(index) = queue
                .iter()
                .position(|task| !running_contexts.contains(&task.context_id))
            {
                return queue.remove(index).map(|task| (lane, task));
            }
        }
        None
    }

    fn lane_mut(&mut self, lane: TaskLane) -> &mut VecDeque<IncomingTask> {
        match lane {
            TaskLane::User => &mut self.user,
            TaskLane::Peer => &mut self.peer,
            TaskLane::Bg => &mut self.bg,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::origin::TaskProvenance;

    const ALL_LANES: [TaskLane; 3] = [TaskLane::User, TaskLane::Peer, TaskLane::Bg];

    fn task(id: &str, origin: TaskOrigin) -> IncomingTask {
        IncomingTask {
            task_id: id.to_string(),
            context_id: "ctx_001".to_string(),
            message_id: format!("msg_{id}"),
            message_text: id.to_string(),
            traceparent: None,
            provenance: TaskProvenance::derive(origin, None),
            source: crate::a2a::SOURCE_A2A,
            forget_session: false,
            caller_member: None,
            member_request_id: None,
            caller: Some(crate::identity::TaskCaller::Operator),
            reference_task_ids: Vec::new(),
            part_kinds: Vec::new(),
            images: Vec::new(),
            working_note: None,
        }
    }

    /// An origin that puts a task in `lane`, for a test that cares about the lane and not about
    /// which of the origins mapping to it was used.
    fn origin_for(lane: TaskLane) -> TaskOrigin {
        match lane {
            TaskLane::User => TaskOrigin::User,
            TaskLane::Peer => TaskOrigin::Peer,
            TaskLane::Bg => TaskOrigin::Event,
        }
    }

    fn drain(queue: &mut LaneQueue) -> Vec<(TaskLane, String)> {
        let mut drained = Vec::new();
        while let Some((lane, task)) = queue.next(None) {
            drained.push((lane, task.task_id));
        }
        drained
    }

    #[test]
    fn every_origin_names_a_lane() {
        for (origin, expected) in [
            (TaskOrigin::User, TaskLane::User),
            (TaskOrigin::Peer, TaskLane::Peer),
            (TaskOrigin::Schedule, TaskLane::Bg),
            (TaskOrigin::Event, TaskLane::Bg),
            (TaskOrigin::Completion, TaskLane::Bg),
            (TaskOrigin::System, TaskLane::Bg),
        ] {
            assert_eq!(
                TaskLane::for_origin(origin),
                expected,
                "{origin:?} belongs in {expected:?}"
            );
        }
    }

    #[test]
    fn lane_order_is_precedence() {
        assert!(TaskLane::User > TaskLane::Peer);
        assert!(TaskLane::Peer > TaskLane::Bg);
        for (lane, spelling) in [
            (TaskLane::User, "user"),
            (TaskLane::Peer, "peer"),
            (TaskLane::Bg, "bg"),
        ] {
            assert_eq!(lane.as_str(), spelling);
        }
    }

    /// Arrival order and lane order disagree on every adjacent pair, so nothing here comes out
    /// right by accident of insertion.
    #[test]
    fn every_lane_drains_before_the_one_below_it() {
        let mut queue = LaneQueue::new();
        for (id, origin) in [
            ("bg-1", TaskOrigin::Schedule),
            ("user-1", TaskOrigin::User),
            ("bg-2", TaskOrigin::Event),
            ("peer-1", TaskOrigin::Peer),
            ("user-2", TaskOrigin::User),
            ("bg-3", TaskOrigin::Completion),
            ("peer-2", TaskOrigin::Peer),
        ] {
            queue.push(task(id, origin));
        }

        assert_eq!(
            drain(&mut queue),
            vec![
                (TaskLane::User, "user-1".to_string()),
                (TaskLane::User, "user-2".to_string()),
                (TaskLane::Peer, "peer-1".to_string()),
                (TaskLane::Peer, "peer-2".to_string()),
                (TaskLane::Bg, "bg-1".to_string()),
                (TaskLane::Bg, "bg-2".to_string()),
                (TaskLane::Bg, "bg-3".to_string()),
            ]
        );
        assert!(
            queue.next(None).is_none(),
            "the queue is empty once drained"
        );
    }

    /// The case the lanes exist for: a person's task arriving last still runs next.
    #[test]
    fn a_user_task_behind_six_completions_runs_first() {
        let mut queue = LaneQueue::new();
        for i in 1..=6 {
            queue.push(task(&format!("done-{i}"), TaskOrigin::Completion));
        }
        queue.push(task("asked", TaskOrigin::User));

        let drained = drain(&mut queue);
        assert_eq!(drained[0], (TaskLane::User, "asked".to_string()));
        assert_eq!(
            drained[1..],
            (1..=6)
                .map(|i| (TaskLane::Bg, format!("done-{i}")))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn tasks_of_one_origin_drain_in_push_order() {
        let mut queue = LaneQueue::new();
        for id in ["first", "second", "third"] {
            queue.push(task(id, TaskOrigin::Peer));
        }
        assert_eq!(
            drain(&mut queue),
            vec![
                (TaskLane::Peer, "first".to_string()),
                (TaskLane::Peer, "second".to_string()),
                (TaskLane::Peer, "third".to_string()),
            ]
        );
    }

    /// No lane preempts any other, including its own, and a refusal costs the queued task
    /// nothing.
    #[test]
    fn nothing_is_yielded_while_a_task_is_active() {
        for active in ALL_LANES {
            for queued in ALL_LANES {
                let mut queue = LaneQueue::new();
                queue.push(task("waiting", origin_for(queued)));
                assert!(
                    queue.next(Some(active)).is_none(),
                    "a {queued:?} task must not preempt an active {active:?} task"
                );
                assert_eq!(
                    queue.next(None).map(|(lane, task)| (lane, task.task_id)),
                    Some((queued, "waiting".to_string())),
                    "the refused {queued:?} task must still be queued afterwards"
                );
            }
        }
    }

    /// A [`next_runnable_takes_the_first_task_of_a_context_not_running`] row.
    type NextRunnableRow = (
        &'static str,
        &'static [(&'static str, TaskOrigin)],
        &'static [&'static str],
        usize,
        &'static [&'static str],
        &'static [&'static str],
    );

    /// Each row: the tasks queued as `<context>-<n>` with an origin, the running contexts, the
    /// free slot count, and the task ids `next_runnable` yields until it yields nothing, with the
    /// queue's leftovers drained by `next` afterwards.
    #[test]
    fn next_runnable_takes_the_first_task_of_a_context_not_running() {
        use TaskOrigin::{Completion as Bg, Peer, User};
        let rows: [NextRunnableRow; 6] = [
            ("no slot free", &[("a-1", User)], &[], 0, &[], &["a-1"]),
            (
                "lane order across contexts",
                &[("a-1", Bg), ("b-1", Peer), ("c-1", User)],
                &[],
                3,
                &["c-1", "b-1", "a-1"],
                &[],
            ),
            (
                "a running context is skipped, its tasks keep their places",
                &[("a-1", User), ("b-1", User), ("a-2", User), ("b-2", User)],
                &["ctx_a"],
                1,
                &["b-1", "b-2"],
                &["a-1", "a-2"],
            ),
            (
                "a skipped higher lane does not hold a lower one",
                &[("a-1", User), ("b-1", Bg)],
                &["ctx_a"],
                1,
                &["b-1"],
                &["a-1"],
            ),
            (
                "every context running yields nothing",
                &[("a-1", User), ("b-1", Peer)],
                &["ctx_a", "ctx_b"],
                2,
                &[],
                &["a-1", "b-1"],
            ),
            (
                "one context leaves in lane order",
                &[("a-1", Bg), ("a-2", User), ("a-3", Peer)],
                &[],
                1,
                &["a-2", "a-3", "a-1"],
                &[],
            ),
        ];
        for (label, queued, running, free, yielded, left) in rows {
            let mut queue = LaneQueue::new();
            for (id, origin) in queued {
                let context = id.split('-').next().unwrap_or(id);
                queue.push(IncomingTask {
                    context_id: format!("ctx_{context}"),
                    ..task(id, *origin)
                });
            }
            let running: HashSet<String> = running.iter().map(|c| c.to_string()).collect();
            let mut got = Vec::new();
            while let Some((lane, next)) = queue.next_runnable(&running, free) {
                assert_eq!(
                    lane,
                    TaskLane::for_origin(next.provenance.origin()),
                    "{label}"
                );
                got.push(next.task_id);
            }
            assert_eq!(got, yielded, "{label}");
            let mut rest = Vec::new();
            while let Some((_, next)) = queue.next(None) {
                rest.push(next.task_id);
            }
            assert_eq!(rest, left, "{label}");
        }
    }
}
