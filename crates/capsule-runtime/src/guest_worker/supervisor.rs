//! The supervisor side: starts each worker at most once, sends it guests and calls, and answers
//! its host calls with the objects it registered for the call in flight.

use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use http_body_util::BodyExt;
use tokio::sync::oneshot;
use wasmtime::component::Component;
use wasmtime_wasi_http::WasiHttpHooks;

use super::http::{head_of, request_from_head, to_wire};
use super::wire::{
    read_frame, write_frame, FromWorker, HostReply, HostRequest, HttpError, Reply, StreamEvent,
    ToWorker,
};
use super::{Launcher, WorkerKind, PROTOCOL_VERSION};
use crate::bindings::hook::exports::murmur::hook::lifecycle::{HookOutput, StageEvent};
use crate::bindings::host::murmur::tool::run::{ToolInput, ToolResult};
use crate::errors::RuntimeError;
use crate::hooks::{HookArg, HookCallHost, HookSpec};
use crate::inference_import::HookInferencePurpose;
use crate::limits::{CallDeadlines, ExecutionLimits};
use crate::panic_scope;
use crate::process_driver::{DriverAnswer, DriverCall};
use crate::runtime::{
    CapsuleSpec, CapsuleStoreState, NetworkPolicyHooks, ToolCallHost, ToolCallSpec,
};
use crate::session_process::RemoteProcessHost;
use crate::stream_events::StreamEventsTarget;

/// How long past a call's own bound the supervisor waits for a worker to answer before killing it
/// and treating it as lost.
pub(crate) const UNRESPONSIVE_GRACE: Duration = Duration::from_secs(5);

/// How long a worker has to say hello once started.
const HANDSHAKE_WAIT: Duration = Duration::from_secs(60);

/// Request, call and guest ids: issued from one counter, so an id from one connection is never in
/// flight on another.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// Where a worker's start stands.
#[derive(Debug, Clone)]
enum Start {
    Starting,
    /// Forked and exec'd, or running on a thread; not yet past the handshake.
    Spawned,
    Ready {
        pid: u32,
    },
    Failed(String),
}

/// What the supervisor holds for one guest call in flight: the objects its host imports reach.
struct CallEntry {
    description: String,
    /// When the call was registered: the oldest call in flight is the one a loss names.
    registered: Instant,
    http: Arc<Mutex<NetworkPolicyHooks>>,
    events: StreamEventsTarget,
    input: crate::runtime::InputWiring,
    process: tokio::sync::Mutex<RemoteProcessHost>,
    /// A hook's `inference`, `task-io` and `conversation` objects, for a hook call.
    hook: Option<Arc<HookCallHost>>,
    /// The script capsule's session state, for its root's run: its registry, artifact manager,
    /// message send and `wasi:http` policy.
    capsule: Option<Arc<Mutex<CapsuleStoreState>>>,
    /// Where the script capsule's own `wasi:http` requests are recorded, for its root's run: read
    /// without the session state's lock, which a registry call holds for as long as it runs.
    capsule_requests: Option<crate::network_request::NetworkRequestScope>,
    /// The `wasi:http` requests this call has waiting on a response head and the response bodies
    /// it is streaming, stopped when the call ends.
    http_tasks: Mutex<Vec<tokio::task::AbortHandle>>,
    /// Where the code mode instance's `murmur:bus` requests go, for its calls.
    bus: crate::bus::BusLink,
    /// Set by the first panic caught while serving this call's host calls: a later one fails its
    /// own host call but is not reported again.
    panicked: AtomicBool,
    /// Whether a panic serving this call may fail the task attempt it was made under: false for a
    /// call no attempt waits on, an `execution_mode: async` hook's.
    latches: bool,
    /// The task attempt window the call is stamped with when it is registered (`call_window`).
    window: Option<u64>,
}

impl CallEntry {
    /// A call whose guest reaches nothing past WASI: every other host import is refused or
    /// unavailable, as it is for a store that links none.
    fn bare(description: String) -> Self {
        Self {
            description,
            registered: Instant::now(),
            http: Arc::new(Mutex::new(NetworkPolicyHooks {
                network_allow_rules: Vec::new(),
                gateway: None,
                formation: None,
                task_provenance: None,
                member_requests: None,
                network_requests: None,
                credential_refusals: None,
                gateway_call: None,
            })),
            events: StreamEventsTarget {
                sse: None,
                task: None,
                chunks_emitted: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                streamed_text: None,
                tool_calls: None,
            },
            input: crate::runtime::InputWiring::unavailable(),
            process: tokio::sync::Mutex::new(RemoteProcessHost::new(
                crate::session_process::ProcessAccess::Unavailable(
                    crate::session_process::unavailable::NOT_AGENT_TOOL_CALL,
                ),
            )),
            hook: None,
            capsule: None,
            capsule_requests: None,
            http_tasks: Mutex::new(Vec::new()),
            bus: crate::bus::BusLink::none(),
            panicked: AtomicBool::new(false),
            latches: true,
            window: None,
        }
    }

    fn track_http(&self, task: tokio::task::AbortHandle) {
        self.http_tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(task);
    }

    /// Ends the call's `wasi:http` traffic: every request it sent that is not yet accounted for
    /// is recorded in the session's latch now, before the call's own line, and then its request
    /// and body tasks are stopped.
    fn end_http(&self) {
        self.http
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .interrupt_in_flight();
        if let Some(scope) = &self.capsule_requests {
            scope.interrupt_in_flight();
        }
        let tasks = std::mem::take(
            &mut *self
                .http_tasks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for task in tasks {
            task.abort();
        }
    }
}

impl Drop for CallEntry {
    fn drop(&mut self) {
        for task in self
            .http_tasks
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain(..)
        {
            task.abort();
        }
    }
}

/// A panic caught while the supervisor served a host call: the guest call it broke and the
/// panic's payload text, each with every registered credential masked.
#[derive(Debug, Clone)]
pub(crate) struct CaughtPanic {
    pub(crate) call: String,
    pub(crate) message: String,
}

impl CaughtPanic {
    fn new(call: &str, payload: &str) -> Self {
        Self {
            call: crate::secret_mask::mask_text(call).into_owned(),
            message: crate::secret_mask::mask_text(payload).into_owned(),
        }
    }

    /// The error the task the panic broke fails with.
    pub(crate) fn into_error(self) -> RuntimeError {
        RuntimeError::HostCallPanicked {
            call: self.call,
            message: self.message,
        }
    }
}

/// Which task attempt a host-call panic fails. Each task attempt opens a window of its own and
/// closes it when it ends; several can be open at once, one per task running. A guest call is
/// stamped with the window of the attempt it is made for ([`current_window`]), and a panic serving
/// it is latched in that window only. A call made for no attempt (`on-task-start`, `on-task-end`,
/// a session hook), one whose attempt has ended, and an async hook's call fail only themselves.
#[derive(Debug, Default)]
pub(crate) struct PanicLatch {
    /// The id of the most recently opened window; ids start at 1.
    last: u64,
    /// The open windows by id, each with the first panic latched in it and not yet taken.
    open: HashMap<u64, Option<CaughtPanic>>,
}

impl PanicLatch {
    /// Opens a new window and returns its id. No other window changes.
    fn open_window(&mut self) -> u64 {
        self.last += 1;
        self.open.insert(self.last, None);
        self.last
    }

    /// Closes window `id`: the panic latched in it, if any.
    fn close_window(&mut self, id: u64) -> Option<CaughtPanic> {
        self.open.remove(&id).flatten()
    }

    /// The panic latched in window `id`, taken; the window stays open.
    fn take(&mut self, id: u64) -> Option<CaughtPanic> {
        self.open.get_mut(&id).and_then(Option::take)
    }

    /// The panic latched in window `id`, left there.
    fn peek(&self, id: u64) -> Option<&CaughtPanic> {
        self.open.get(&id).and_then(Option::as_ref)
    }

    /// Latches `caught` in window `stamp` when that window is open and holds no panic yet.
    /// Returns whether the panic fails an attempt: whether `stamp` names an open window.
    fn latch(&mut self, stamp: Option<u64>, caught: CaughtPanic) -> bool {
        let Some(slot) = stamp.and_then(|id| self.open.get_mut(&id)) else {
            return false;
        };
        slot.get_or_insert(caught);
        true
    }
}

/// A task attempt's open window in the session's [`PanicLatch`]. Closed by [`Self::close`], or
/// on drop when the attempt ends any other way.
#[derive(Debug)]
pub(crate) struct AttemptWindow {
    id: u64,
    latch: Arc<Mutex<PanicLatch>>,
    closed: bool,
}

impl AttemptWindow {
    /// The window's id, which the attempt's guest calls are stamped with inside
    /// [`run_in_window`].
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// Closes the window: the error the attempt fails with, when a host call made for it panicked
    /// and no check took the panic already.
    pub(crate) fn close(mut self) -> Option<RuntimeError> {
        self.closed = true;
        lock_latch(&self.latch)
            .close_window(self.id)
            .map(CaughtPanic::into_error)
    }
}

impl Drop for AttemptWindow {
    fn drop(&mut self) {
        if !self.closed {
            lock_latch(&self.latch).close_window(self.id);
        }
    }
}

fn lock_latch(latch: &Mutex<PanicLatch>) -> std::sync::MutexGuard<'_, PanicLatch> {
    latch
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

tokio::task_local! {
    /// The window of the task attempt the code running now works for. Several attempts run as
    /// futures side by side on one task, so it is scoped per future, not set per thread.
    static CALL_WINDOW: Option<u64>;
}

/// Runs `future` for the attempt whose window is `window`: every guest call it registers is
/// stamped with that window. `None` runs it for no attempt.
pub(crate) fn run_in_window<F: std::future::Future>(
    window: Option<u64>,
    future: F,
) -> impl std::future::Future<Output = F::Output> {
    CALL_WINDOW.scope(window, future)
}

/// The window of the attempt the code running now works for: none outside [`run_in_window`].
/// Work moved onto another tokio task carries it there by reading it here before the spawn and
/// running the spawned future inside it.
pub(crate) fn current_window() -> Option<u64> {
    CALL_WINDOW.try_with(|window| *window).ok().flatten()
}

/// The window a guest call registered now is stamped with: none for a call that never latches,
/// else the window of the attempt the caller works for. A guest call made to answer another's
/// host call (a hook's `run-inference` driver call) takes the window of the call it answers.
fn call_window(latches: bool) -> Option<u64> {
    if latches {
        current_window()
    } else {
        None
    }
}

/// What the guest is told when serving its host call panicked.
enum PanicAnswer {
    /// The host call has no reply yet: it is refused with the panic's text.
    Host(u64),
    /// A response body is streaming on this host id: it ends with the panic's text as its error.
    Body(u64),
    /// The guest waits on nothing: an event, a call's start, a connection's I/O.
    Nothing,
}

/// One worker's connection, seen from the supervisor.
pub(crate) struct WorkerConn {
    kind: WorkerKind,
    start: Mutex<Start>,
    started: Condvar,
    /// Woken with [`Self::started`], for a waiter on an async runtime.
    started_async: tokio::sync::Notify,
    writer: Mutex<Option<UnixStream>>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Reply, String>>>>,
    calls: Mutex<HashMap<u64, Arc<CallEntry>>>,
    /// The guest being handed over to the worker, named as the loss message names a call.
    loading: Mutex<Option<String>>,
    /// Set once the connection is lost: every later request fails with it.
    lost: Mutex<Option<String>>,
    /// Set when the supervisor killed the worker for not answering, to the call it stopped
    /// answering in: the loss then says so, instead of reporting the supervisor's own `SIGKILL`
    /// as if something else had sent it.
    unresponsive: Mutex<Option<String>>,
    /// The session-wide loss latch this connection reports into.
    session_lost: Arc<Mutex<Option<String>>>,
    /// The session's host-call panic latch, which says which task attempt a panic fails.
    session_panic: Arc<Mutex<PanicLatch>>,
    /// The guest-worker cgroup the worker runs in, read for [`limit_suffix`] when it is lost or
    /// refused. Weak, so the cgroup is removed when the session's `GuestWorkers` drops, after its
    /// workers are reaped, whatever this connection's thread still holds.
    worker_cgroup: std::sync::Weak<crate::cgroup::CgroupScope>,
    host_runtime: tokio::runtime::Handle,
    /// A frame tap for tests: every supervisor-to-worker frame, encoded.
    #[cfg(test)]
    tap: Option<Arc<Mutex<Vec<Vec<u8>>>>>,
}

impl WorkerConn {
    fn send(&self, message: &ToWorker) -> Result<(), String> {
        #[cfg(test)]
        if let Some(tap) = &self.tap {
            if let Ok(frame) = super::wire::encode(message) {
                tap.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(frame);
            }
        }
        let mut writer = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match writer.as_mut() {
            Some(writer) => write_frame(writer, message),
            None => Err("the guest worker is not connected".to_string()),
        }
    }

    /// The worker's pid once started, waiting for the start to finish. A thread worker has the
    /// supervisor's own pid.
    fn wait_started(&self, wait: Duration) -> Result<u32, String> {
        let deadline = Instant::now() + wait;
        let mut start = self
            .start
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            match &*start {
                Start::Ready { pid } => return Ok(*pid),
                Start::Failed(reason) => return Err(reason.clone()),
                Start::Starting | Start::Spawned => {}
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(format!("it did not say hello within {}s", wait.as_secs()));
            }
            start = self
                .started
                .wait_timeout(start, deadline - now)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }

    fn notify_started(&self) {
        self.started.notify_all();
        self.started_async.notify_waiters();
    }

    fn start_outcome(&self) -> Option<Result<u32, String>> {
        match &*self
            .start
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            Start::Ready { pid } => Some(Ok(*pid)),
            Start::Failed(reason) => Some(Err(reason.clone())),
            Start::Starting | Start::Spawned => None,
        }
    }

    async fn wait_started_async(self: &Arc<Self>) -> Result<u32, String> {
        if tokio::runtime::Handle::try_current().is_err() {
            return self.wait_started(HANDSHAKE_WAIT);
        }
        let waited = tokio::time::timeout(HANDSHAKE_WAIT, async {
            loop {
                let notified = self.started_async.notified();
                tokio::pin!(notified);
                // Registered before the state is read, so a start that lands in between wakes it.
                notified.as_mut().enable();
                if let Some(outcome) = self.start_outcome() {
                    return outcome;
                }
                notified.await;
            }
        })
        .await;
        waited.unwrap_or_else(|_| {
            Err(format!(
                "it did not say hello within {}s",
                HANDSHAKE_WAIT.as_secs()
            ))
        })
    }

    fn pid(&self) -> Option<u32> {
        match &*self
            .start
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            Start::Ready { pid } => Some(*pid),
            _ => None,
        }
    }

    async fn request(&self, req: u64, message: ToWorker) -> Result<Reply, String> {
        let (tx, rx) = oneshot::channel();
        {
            if let Some(lost) = self
                .lost
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
            {
                return Err(lost);
            }
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(req, tx);
        }
        if let Err(error) = self.send(&message) {
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&req);
            return Err(self.lost_or(error));
        }
        rx.await
            .unwrap_or_else(|_| Err(self.lost_or("the guest worker went away".to_string())))
    }

    /// [`limit_suffix`] for this worker's guest-worker cgroup, or `""` when it has none or the
    /// cgroup is gone.
    fn limit_suffix(&self) -> String {
        self.worker_cgroup
            .upgrade()
            .and_then(|scope| scope.reached_limit())
            .map_or_else(String::new, |(field, value)| limit_suffix(field, &value))
    }

    fn lost_or(&self, fallback: String) -> String {
        self.lost
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or(fallback)
    }

    /// Kills the worker process, when it is one. The reader then sees end of file and fails every
    /// pending request.
    #[allow(unsafe_code)]
    fn kill(&self) {
        if let Some(pid) = self.pid().filter(|pid| *pid != std::process::id()) {
            // SAFETY: plain syscall with integer arguments on a child this connection started.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGKILL);
            }
        }
        if let Some(writer) = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            let _ = writer.shutdown(std::net::Shutdown::Both);
        }
    }

    /// The call a loss names: the oldest in flight, or the guest being handed over.
    fn call_description(&self) -> Option<String> {
        let call = self
            .calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .min_by_key(|entry| entry.registered)
            .map(|entry| entry.description.clone());
        call.or_else(|| {
            self.loading
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        })
    }

    /// Marks the connection lost with `message`, fails every pending request with it and reports it
    /// into the session latch.
    fn mark_lost(&self, message: String) {
        *self
            .lost
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(message.clone());
        {
            let mut session = self
                .session_lost
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if session.is_none() {
                *session = Some(message.clone());
            }
        }
        let pending: Vec<_> = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .collect();
        for (_, waiter) in pending {
            let _ = waiter.send(Err(message.clone()));
        }
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    fn reply_host(&self, host: u64, reply: HostReply) {
        let _ = self.send(&ToWorker::HostReply { host, reply });
    }

    /// Handles one frame from the worker. Runs on the connection's reader thread, so events are
    /// applied in arrival order, before any reply that arrived after them.
    fn dispatch(self: &Arc<Self>, message: FromWorker) {
        match message {
            FromWorker::Hello { .. } | FromWorker::Refused { .. } => {}
            FromWorker::Reply { req, reply } => {
                let waiter = self
                    .pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&req);
                if let Some(waiter) = waiter {
                    let _ = waiter.send(Ok(reply));
                }
            }
            FromWorker::Event { call, event } => {
                let applied = panic_scope::catch(|| {
                    if let Some(entry) = self.call(call) {
                        apply_event(&entry.events, event);
                    }
                });
                if let Err(payload) = applied {
                    let entry = self.call(call);
                    self.host_call_panicked(entry.as_deref(), call, &payload, PanicAnswer::Nothing);
                }
            }
            FromWorker::RunStarted { call, deadline } => {
                let begun = panic_scope::catch(|| self.begin_call(call, deadline));
                if let Err(payload) = begun {
                    let entry = self.call(call);
                    self.host_call_panicked(entry.as_deref(), call, &payload, PanicAnswer::Nothing);
                }
            }
            FromWorker::HostCall {
                host,
                call,
                request,
            } => {
                let dispatched =
                    panic_scope::catch(|| self.dispatch_host_call(host, call, request));
                if let Err(payload) = dispatched {
                    let entry = self.call(call);
                    self.host_call_panicked(
                        entry.as_deref(),
                        call,
                        &payload,
                        PanicAnswer::Host(host),
                    );
                }
            }
        }
    }

    /// Starts the session-process clock of `call`'s run, on the reader thread when its process
    /// host is free and on the host-call runtime when a host call holds it.
    fn begin_call(self: &Arc<Self>, call: u64, deadline: Duration) {
        let Some(entry) = self.call(call) else {
            return;
        };
        let started = match entry.process.try_lock() {
            Ok(mut process) => {
                process.begin_call(deadline);
                true
            }
            Err(_) => false,
        };
        if !started {
            let conn = Arc::clone(self);
            self.host_runtime.spawn(async move {
                let begun = panic_scope::scoped(async {
                    entry.process.lock().await.begin_call(deadline);
                })
                .await;
                if let Err(payload) = begun {
                    conn.host_call_panicked(Some(&entry), call, &payload, PanicAnswer::Nothing);
                }
            });
        }
    }

    /// Serves host call `host` of `call` on the host-call runtime, or refuses it when `call` is
    /// not in flight.
    fn dispatch_host_call(self: &Arc<Self>, host: u64, call: u64, request: HostRequest) {
        let Some(entry) = self.call(call) else {
            self.reply_host(
                host,
                HostReply::Refused(format!(
                    "call {call} is not in flight on this guest worker's connection"
                )),
            );
            return;
        };
        let http = matches!(request, HostRequest::Http(_)).then(|| Arc::clone(&entry));
        let conn = Arc::clone(self);
        let task = self.host_runtime.spawn(async move {
            let replied = AtomicBool::new(false);
            let served = panic_scope::scoped(run_in_window(
                entry.window,
                Arc::clone(&conn).answer(host, call, Arc::clone(&entry), request, &replied),
            ))
            .await;
            if let Err(payload) = served {
                let answer = if replied.load(Ordering::SeqCst) {
                    PanicAnswer::Nothing
                } else {
                    PanicAnswer::Host(host)
                };
                conn.host_call_panicked(Some(&entry), call, &payload, answer);
            }
        });
        if let Some(entry) = http {
            entry.track_http(task.abort_handle());
        }
    }

    /// Fails the host call whose serving panicked with `payload`: tells the guest as `answer`
    /// says and, for the first panic in `entry`'s call, latches it for the attempt whose window the
    /// call carries and reports it on standard error. The worker is neither killed nor marked lost.
    fn host_call_panicked(
        &self,
        entry: Option<&CallEntry>,
        call: u64,
        payload: &str,
        answer: PanicAnswer,
    ) {
        let description =
            entry.map_or_else(|| format!("call {call}"), |entry| entry.description.clone());
        let window = entry.and_then(|entry| entry.window);
        self.fail_panicked_call(entry, window, &description, payload, answer);
    }

    /// [`Self::host_call_panicked`] for a task an `Http` host call spawned, which may outlive
    /// its call: `description` and `window` stand for the call once its entry is gone.
    fn spawned_task_panicked(&self, task: &SpawnedFor, payload: &str, answer: PanicAnswer) {
        self.fail_panicked_call(
            task.entry.upgrade().as_deref(),
            task.window,
            &task.description,
            payload,
            answer,
        );
    }

    fn fail_panicked_call(
        &self,
        entry: Option<&CallEntry>,
        window: Option<u64>,
        description: &str,
        payload: &str,
        answer: PanicAnswer,
    ) {
        let caught = CaughtPanic::new(description, payload);
        let reason = caught.clone().into_error().to_string();
        // Latched before the guest hears of the failure: the task's check runs once the guest
        // call returns, which the reply can bring about.
        let first = !entry.is_some_and(|entry| entry.panicked.swap(true, Ordering::SeqCst));
        let fails_task = first
            && self
                .session_panic
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .latch(window, caught);
        match answer {
            PanicAnswer::Host(host) => self.reply_host(host, HostReply::Refused(reason.clone())),
            PanicAnswer::Body(stream) => {
                let _ = self.send(&ToWorker::BodyEnd {
                    stream,
                    error: Some(HttpError::InternalError(Some(reason.clone()))),
                });
            }
            PanicAnswer::Nothing => {}
        }
        if fails_task {
            crate::runtime_err!("{reason}; the task fails, and the panic does not end the session");
        } else if first {
            crate::runtime_err!("{reason}; the call is refused and no task fails");
        }
    }

    fn call(&self, call: u64) -> Option<Arc<CallEntry>> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&call)
            .cloned()
    }

    /// Serves one host call of `call` and replies to it, setting `replied` once the reply is
    /// sent. Runs inside a host-call scope, as does every task it spawns for an `Http` response.
    async fn answer(
        self: Arc<Self>,
        host: u64,
        call: u64,
        entry: Arc<CallEntry>,
        request: HostRequest,
        replied: &AtomicBool,
    ) {
        #[cfg(debug_assertions)]
        debug_host_call_panic(&request, &entry.description);
        let reply_host = |reply: HostReply| {
            self.reply_host(host, reply);
            replied.store(true, Ordering::SeqCst);
        };
        match request {
            HostRequest::Bus(call) => {
                let reply = entry.bus.answer(call).await;
                reply_host(HostReply::Bus(reply));
            }
            HostRequest::RequestInput { prompt } => {
                let answer = entry
                    .input
                    .request(prompt)
                    .await
                    .map_err(|error| error.to_string());
                reply_host(HostReply::Input(answer));
            }
            HostRequest::Process(call) => {
                let reply = entry.process.lock().await.answer(call).await;
                reply_host(HostReply::Process(reply));
            }
            HostRequest::Inference { purpose, request } => {
                let answer = match entry.hook.as_deref() {
                    Some(HookCallHost {
                        inference: Ok(ctx),
                        origin,
                        ..
                    }) => ctx.run(origin, purpose, request).await,
                    Some(HookCallHost {
                        inference: Err(reason),
                        ..
                    }) => Err(reason.message().to_string()),
                    None => Err(crate::inference_import::InferenceUnavailable::NotConfigured
                        .message()
                        .to_string()),
                };
                reply_host(HostReply::Inference(answer));
            }
            HostRequest::TaskIo(call) => {
                let state = entry.hook.as_ref().and_then(|hook| hook.task_io.as_deref());
                let reply = crate::task_io_import::answer_task_io(state, call);
                reply_host(HostReply::TaskIo(reply));
            }
            HostRequest::Conversation { cursor, limit } => {
                let page = match entry
                    .hook
                    .as_ref()
                    .and_then(|hook| hook.conversation.as_deref())
                {
                    Some(state) => state.read_messages(cursor, limit),
                    None => Err("not-granted".to_string()),
                };
                reply_host(HostReply::Conversation(page));
            }
            HostRequest::Capsule(capsule_call) => {
                let reply = match &entry.capsule {
                    Some(state) => {
                        let mut state = state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        crate::runtime::answer_capsule_call(&mut state, *capsule_call)
                    }
                    None => crate::runtime::CapsuleReply::Unanswered(
                        "this call is not a script capsule's run".to_string(),
                    ),
                };
                reply_host(HostReply::Capsule(Box::new(reply)));
                // A worker lost while the root waited on this call ends the root's run: the
                // registry call it made may have been the one the loss failed.
                let lost = self
                    .session_lost
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                if let Some(lost) = lost {
                    let waiter = self
                        .pending
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&call);
                    if let Some(waiter) = waiter {
                        let _ = waiter.send(Err(lost));
                    }
                    let _ = self.send(&ToWorker::Cancel { req: call });
                }
            }
            HostRequest::Http(head) => {
                let sent = match request_from_head(head) {
                    Err(error) => Err(error),
                    Ok((request, options)) => {
                        let future = match &entry.capsule {
                            Some(state) => state
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .http_hooks
                                .send_request(request, options, Box::new(std::future::pending())),
                            None => entry
                                .http
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .send_request(request, options, Box::new(std::future::pending())),
                        };
                        Box::into_pin(future).await
                    }
                };
                match sent {
                    Err(error) => reply_host(HostReply::Http(Err(to_wire(&error)))),
                    Ok((response, io)) => {
                        let conn = Arc::clone(&self);
                        let io_task = SpawnedFor::new(&entry);
                        tokio::spawn(async move {
                            if let Err(payload) = panic_scope::scoped(Box::into_pin(io)).await {
                                conn.spawned_task_panicked(
                                    &io_task,
                                    &payload,
                                    PanicAnswer::Nothing,
                                );
                            }
                        });
                        reply_host(HostReply::Http(Ok(head_of(&response))));
                        let conn = Arc::clone(&self);
                        let body_task = SpawnedFor::new(&entry);
                        let pump = async move {
                            let mut body = response.into_body();
                            loop {
                                match body.frame().await {
                                    None => {
                                        let _ = conn.send(&ToWorker::BodyEnd {
                                            stream: host,
                                            error: None,
                                        });
                                        break;
                                    }
                                    Some(Err(error)) => {
                                        let _ = conn.send(&ToWorker::BodyEnd {
                                            stream: host,
                                            error: Some(to_wire(&error)),
                                        });
                                        break;
                                    }
                                    Some(Ok(frame)) => {
                                        if let Ok(data) = frame.into_data() {
                                            if conn
                                                .send(&ToWorker::BodyChunk {
                                                    stream: host,
                                                    bytes: data.to_vec(),
                                                })
                                                .is_err()
                                            {
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        };
                        let conn = Arc::clone(&self);
                        let body = tokio::spawn(async move {
                            if let Err(payload) = panic_scope::scoped(pump).await {
                                conn.spawned_task_panicked(
                                    &body_task,
                                    &payload,
                                    PanicAnswer::Body(host),
                                );
                            }
                        });
                        entry.track_http(body.abort_handle());
                    }
                }
            }
        }
    }
}

/// The call a task an `Http` host call spawned serves, which the task may outlive.
struct SpawnedFor {
    entry: Weak<CallEntry>,
    description: String,
    window: Option<u64>,
}

impl SpawnedFor {
    fn new(entry: &Arc<CallEntry>) -> Self {
        Self {
            entry: Arc::downgrade(entry),
            description: entry.description.clone(),
            window: entry.window,
        }
    }
}

fn apply_event(target: &StreamEventsTarget, event: StreamEvent) {
    use crate::stream_events;
    match event {
        StreamEvent::Chunk(chunk) => stream_events::emit_chunk(target, &chunk),
        StreamEvent::ThinkingChunk(chunk) => stream_events::emit_thinking_chunk(target, &chunk),
        StreamEvent::ToolCallStarted { id, name } => {
            stream_events::tool_call_started(target, &id, &name)
        }
        StreamEvent::ToolCallInputBytes { id, bytes } => {
            stream_events::tool_call_input_bytes(target, &id, bytes, Instant::now())
        }
    }
}

/// `MURMUR_DEBUG_HOST_CALL_PANIC=<kind>[@<call>]:<payload>`, read once. Each trigger fires once
/// per process, with `<payload>` as the panic payload:
///
/// * `http`, `input`, `process`, `inference`, `task-io`, `conversation`, `capsule`, `bus`: the
///   first host call of that kind whose call description contains `<call>` panics at the start of
///   its answer;
/// * `oauth-refresh`: the first OAuth token refresh panics at the start of the task it runs in,
///   which a host call starts; `@<call>` does not apply;
/// * `unscoped`: the first host call starts a thread of its own, outside any host-call scope,
///   that panics.
///
/// Absent from release builds.
#[cfg(debug_assertions)]
struct DebugTrigger {
    kind: String,
    call: Option<String>,
    payload: String,
    fired: AtomicBool,
}

#[cfg(debug_assertions)]
fn debug_trigger() -> Option<&'static DebugTrigger> {
    static TRIGGER: std::sync::OnceLock<Option<DebugTrigger>> = std::sync::OnceLock::new();
    TRIGGER
        .get_or_init(|| {
            let value = std::env::var("MURMUR_DEBUG_HOST_CALL_PANIC").ok()?;
            let (selector, payload) = value.split_once(':')?;
            let (kind, call) = match selector.split_once('@') {
                Some((kind, call)) => (kind, Some(call.to_string())),
                None => (selector, None),
            };
            Some(DebugTrigger {
                kind: kind.to_string(),
                call,
                payload: payload.to_string(),
                fired: AtomicBool::new(false),
            })
        })
        .as_ref()
}

/// Fires the `MURMUR_DEBUG_HOST_CALL_PANIC` trigger for `request`, served for `description`.
#[cfg(debug_assertions)]
fn debug_host_call_panic(request: &HostRequest, description: &str) {
    let Some(trigger) = debug_trigger() else {
        return;
    };
    if trigger.kind == "unscoped" {
        if !trigger.fired.swap(true, Ordering::SeqCst) {
            let payload = trigger.payload.clone();
            let _ = std::thread::Builder::new()
                .name("debug-unscoped-panic".to_string())
                .spawn(move || std::panic::panic_any(payload));
        }
        return;
    }
    let kind = match request {
        HostRequest::Http(_) => "http",
        HostRequest::RequestInput { .. } => "input",
        HostRequest::Process(_) => "process",
        HostRequest::Inference { .. } => "inference",
        HostRequest::TaskIo(_) => "task-io",
        HostRequest::Conversation { .. } => "conversation",
        HostRequest::Capsule(_) => "capsule",
        HostRequest::Bus(_) => "bus",
    };
    if kind != trigger.kind
        || trigger
            .call
            .as_deref()
            .is_some_and(|call| !description.contains(call))
        || trigger.fired.swap(true, Ordering::SeqCst)
    {
        return;
    }
    std::panic::panic_any(trigger.payload.clone());
}

/// Fires the `MURMUR_DEBUG_HOST_CALL_PANIC` trigger of kind `oauth-refresh`.
#[cfg(debug_assertions)]
pub(crate) fn debug_oauth_refresh_panic() {
    let Some(trigger) = debug_trigger() else {
        return;
    };
    if trigger.kind == "oauth-refresh" && !trigger.fired.swap(true, Ordering::SeqCst) {
        std::panic::panic_any(trigger.payload.clone());
    }
}

/// How a worker process ended, as the lost-worker message words it.
fn describe_exit(status: Option<std::process::ExitStatus>) -> String {
    use std::os::unix::process::ExitStatusExt;
    match status {
        None => "closed its connection".to_string(),
        Some(status) => match (status.code(), status.signal()) {
            (Some(code), _) => format!("exited with status {code}"),
            (None, Some(signal)) => {
                format!("was killed by signal {signal} ({})", signal_name(signal))
            }
            _ => "ended".to_string(),
        },
    }
}

fn signal_name(signal: i32) -> &'static str {
    match signal {
        libc::SIGKILL => "SIGKILL",
        libc::SIGTERM => "SIGTERM",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGINT => "SIGINT",
        libc::SIGHUP => "SIGHUP",
        libc::SIGILL => "SIGILL",
        libc::SIGFPE => "SIGFPE",
        libc::SIGPIPE => "SIGPIPE",
        _ => "signal",
    }
}

/// The `E-RUN-065` text for a lost worker. `limit` is [`limit_suffix`]'s, or `""`.
pub(crate) fn lost_message(
    kind: WorkerKind,
    pid: Option<u32>,
    call: Option<&str>,
    exit: &str,
    limit: &str,
) -> String {
    let pid = pid.map_or_else(|| "unknown".to_string(), |pid| pid.to_string());
    let call = call.unwrap_or("no call");
    format!(
        "the {kind} guest worker (pid {pid}) was lost while running {call}: it {exit}{limit}; the \
         task failed and the session ended",
        kind = kind.as_str()
    )
}

/// What a lost or refused worker's message adds once its guest-worker cgroup's kernel counters
/// show `field` (`cgroup_memory_bytes` or `cgroup_pids_max`, from
/// [`crate::cgroup::CgroupScope::reached_limit`]) was reached, `value` being the limit the cgroup
/// holds. Only workers live in that cgroup, so the counter is evidence about them.
pub(crate) fn limit_suffix(field: &str, value: &str) -> String {
    let unit = if field == "cgroup_memory_bytes" {
        " bytes"
    } else {
        ""
    };
    format!("; the guest-worker cgroup reached capabilities.resources.{field} ({value}{unit})")
}

/// Each worker's guests by tool name: the id a guest has there once its hand-over finished.
type LoadedGuests = HashMap<(WorkerKind, String), Arc<tokio::sync::OnceCell<u64>>>;

/// The guest workers of one session: at most one per kind, each started on first need.
pub struct GuestWorkers {
    launcher: Launcher,
    /// What each kind's worker process is confined by, set by staging before the kind starts.
    /// A kind with none starts unconfined (a library embedder, an unconfined session's tests).
    sandboxes: Mutex<HashMap<WorkerKind, Arc<super::launch::WorkerSandbox>>>,
    conns: Mutex<HashMap<WorkerKind, Arc<WorkerConn>>>,
    /// The guests each worker holds, by tool name, with their guest ids.
    loaded: Mutex<LoadedGuests>,
    lost: Arc<Mutex<Option<String>>>,
    /// The host-call panic latch: the attempt whose guest call's host call panicked fails with
    /// the panic latched in its window; the panic itself does not end the session.
    panicked: Arc<Mutex<PanicLatch>>,
    host_runtime: Mutex<Option<tokio::runtime::Runtime>>,
    host_handle: tokio::runtime::Handle,
    children: Mutex<Vec<std::process::Child>>,
    #[cfg(test)]
    tap: Option<Arc<Mutex<Vec<Vec<u8>>>>>,
}

impl std::fmt::Debug for GuestWorkers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GuestWorkers")
            .field("kinds", &self.started_kinds())
            .finish()
    }
}

impl GuestWorkers {
    pub(crate) fn new(launcher: Launcher) -> Arc<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("guest-host-calls")
            .enable_all()
            .build()
            .expect("the guest workers' host-call runtime builds");
        let handle = runtime.handle().clone();
        Arc::new(Self {
            launcher,
            sandboxes: Mutex::new(HashMap::new()),
            conns: Mutex::new(HashMap::new()),
            loaded: Mutex::new(HashMap::new()),
            lost: Arc::new(Mutex::new(None)),
            panicked: Arc::new(Mutex::new(PanicLatch::default())),
            host_runtime: Mutex::new(Some(runtime)),
            host_handle: handle,
            children: Mutex::new(Vec::new()),
            #[cfg(test)]
            tap: None,
        })
    }

    #[cfg(test)]
    pub(crate) fn new_tapped(launcher: Launcher, tap: Arc<Mutex<Vec<Vec<u8>>>>) -> Arc<Self> {
        let workers = Self::new(launcher);
        let mut workers = Arc::try_unwrap(workers).expect("fresh");
        workers.tap = Some(tap);
        Arc::new(workers)
    }

    /// The kinds started so far.
    pub fn started_kinds(&self) -> Vec<WorkerKind> {
        let mut kinds: Vec<_> = self
            .conns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .copied()
            .collect();
        kinds.sort();
        kinds
    }

    /// The session's loss latch: the `E-RUN-065` message of the first worker lost, if any.
    pub fn lost(&self) -> Option<String> {
        self.lost
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn panic_latch(&self) -> std::sync::MutexGuard<'_, PanicLatch> {
        lock_latch(&self.panicked)
    }

    /// Opens a task attempt's window: a panic serving a guest call stamped with it (one made
    /// inside [`run_in_window`] with its id) fails the attempt when the window closes.
    pub(crate) fn open_window(&self) -> AttemptWindow {
        AttemptWindow {
            id: self.panic_latch().open_window(),
            latch: Arc::clone(&self.panicked),
            closed: false,
        }
    }

    /// Takes the panic latched in the current attempt's window ([`current_window`]): the error
    /// that attempt fails with. The window stays open. None outside a window.
    pub(crate) fn take_host_call_panic(&self) -> Option<RuntimeError> {
        let window = current_window()?;
        self.panic_latch().take(window).map(CaughtPanic::into_error)
    }

    /// The panic latched in the current attempt's window, left in the latch.
    fn host_call_panic(&self) -> Option<CaughtPanic> {
        let window = current_window()?;
        self.panic_latch().peek(window).cloned()
    }

    /// Confines every later start of `kind`'s worker process to `sandbox`. Called by staging for
    /// every kind before the first start, so a worker started later in the session (the tools
    /// worker at a pulled tool's first call) is confined the same way.
    pub(crate) fn confine(&self, kind: WorkerKind, sandbox: super::launch::WorkerSandbox) {
        self.sandboxes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(kind, Arc::new(sandbox));
    }

    /// The guest-worker cgroup `kind`'s sandbox joins, held weakly.
    fn worker_cgroup(&self, kind: WorkerKind) -> std::sync::Weak<crate::cgroup::CgroupScope> {
        self.sandboxes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&kind)
            .and_then(|sandbox| {
                sandbox
                    .enforcement
                    .cgroup_scope
                    .as_ref()
                    .map(Arc::downgrade)
            })
            .unwrap_or_default()
    }

    /// Starts the worker of `kind` unless it is already started. Does not wait for it.
    pub(crate) fn start(self: &Arc<Self>, kind: WorkerKind) -> Arc<WorkerConn> {
        let mut conns = self
            .conns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(conn) = conns.get(&kind) {
            return Arc::clone(conn);
        }
        let conn = Arc::new(WorkerConn {
            kind,
            start: Mutex::new(Start::Starting),
            started: Condvar::new(),
            started_async: tokio::sync::Notify::new(),
            writer: Mutex::new(None),
            pending: Mutex::new(HashMap::new()),
            calls: Mutex::new(HashMap::new()),
            loading: Mutex::new(None),
            lost: Mutex::new(None),
            unresponsive: Mutex::new(None),
            session_lost: Arc::clone(&self.lost),
            session_panic: Arc::clone(&self.panicked),
            worker_cgroup: self.worker_cgroup(kind),
            host_runtime: self.host_handle.clone(),
            #[cfg(test)]
            tap: self.tap.clone(),
        });
        conns.insert(kind, Arc::clone(&conn));
        drop(conns);
        self.launch(&conn);
        conn
    }

    #[allow(unsafe_code)]
    fn launch(self: &Arc<Self>, conn: &Arc<WorkerConn>) {
        let launcher = self.launcher.clone();
        let sandbox = self
            .sandboxes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&conn.kind)
            .cloned();
        let conn_thread = Arc::clone(conn);
        let workers = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name(format!("guest-worker-{}-conn", conn.kind.as_str()))
            .spawn(move || {
                let kind = conn_thread.kind;
                // The worker is spawned from this thread, which lives as long as the connection, so
                // its parent-death signal is tied to the connection's life.
                let started = super::launch::start_worker(&launcher, kind, sandbox.as_deref());
                // A worker forked into the session's PID namespace knows itself by a
                // namespace-local pid; the process `spawn` returned is its relay, whose death
                // takes the worker with it, so the relay is the pid this supervisor signals.
                let behind_relay = sandbox
                    .as_deref()
                    .is_some_and(super::launch::WorkerSandbox::enters_pid_namespace);
                // The sandbox holds the guest-worker cgroup: released here, so the cgroup goes
                // with the session's `GuestWorkers` rather than with this thread.
                drop(sandbox);
                let (stream, child) = match started {
                    Ok(started) => started,
                    Err(reason) => {
                        *conn_thread
                            .start
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Start::Failed(reason);
                        conn_thread.notify_started();
                        return;
                    }
                };
                let child_pid = child.as_ref().map(std::process::Child::id);
                *conn_thread
                    .start
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Start::Spawned;
                conn_thread.notify_started();
                if let (Some(child), Some(workers)) = (child, workers.upgrade()) {
                    workers
                        .children
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(child);
                }
                let known_pid = if behind_relay {
                    KnownPid::Relay(child_pid)
                } else {
                    KnownPid::Child(child_pid)
                };
                let handshake = handshake(kind, &stream, known_pid);
                let mut reader = stream;
                match handshake {
                    Err(reason) => {
                        if let Some(pid) = child_pid {
                            // SAFETY: plain syscall on the child this thread started.
                            unsafe {
                                libc::kill(pid as libc::pid_t, libc::SIGKILL);
                            }
                        }
                        *conn_thread
                            .start
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Start::Failed(reason);
                        conn_thread.notify_started();
                        return;
                    }
                    Ok((pid, writer)) => {
                        *conn_thread
                            .writer
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(writer);
                        *conn_thread
                            .start
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Start::Ready { pid };
                        conn_thread.notify_started();
                    }
                }
                while let Ok(message) = read_frame::<FromWorker>(&mut reader) {
                    conn_thread.dispatch(message);
                }
                let status = child_pid.and_then(|pid| reap(pid, workers.upgrade()));
                let unresponsive = conn_thread
                    .unresponsive
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                let (call, exit) = match unresponsive {
                    Some(call) => (Some(call), "stopped answering and was killed".to_string()),
                    None => (conn_thread.call_description(), describe_exit(status)),
                };
                let message = lost_message(
                    kind,
                    conn_thread.pid(),
                    call.as_deref(),
                    &exit,
                    &conn_thread.limit_suffix(),
                );
                conn_thread.mark_lost(message);
            });
        if let Err(error) = spawned {
            *conn
                .start
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Start::Failed(format!("its connection thread did not start: {error}"));
            conn.notify_started();
        }
    }

    /// Waits for every started worker to finish its handshake, or the `E-RUN-066` refusal of
    /// the first that did not.
    pub(crate) fn ready(&self) -> Result<(), RuntimeError> {
        let mut conns: Vec<_> = self
            .conns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        conns.sort_by_key(|conn| conn.kind);
        for conn in conns {
            conn.wait_started(HANDSHAKE_WAIT)
                .map_err(|reason| start_error(conn.kind, &reason, &conn.limit_suffix()))?;
        }
        Ok(())
    }

    /// Runs tool `name`'s `component` in the worker of `kind`: loads it there on first use,
    /// registers `host` as what the call's host imports reach, and records every wall-clock bound
    /// that fired in it into `call_deadlines` before returning.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run_tool(
        self: &Arc<Self>,
        kind: WorkerKind,
        component: &Component,
        spec: ToolCallSpec,
        host: ToolCallHost,
        input: ToolInput,
        call_deadlines: &CallDeadlines,
    ) -> Result<ToolResult, String> {
        let name = spec.name.clone();
        let mut entry = CallEntry::bare(format!("{} '{name}'", spec.role.wire_name()));
        entry.http = Arc::new(Mutex::new(host.http_hooks));
        entry.events = host.events;
        entry.input = host.input;
        entry.process = tokio::sync::Mutex::new(RemoteProcessHost::new(host.process));
        // Instantiation and `run` are each bounded by the worker; past both bounds and the grace,
        // the worker is no longer answering.
        let bound = spec.limits.wall_bound() * 2 + UNRESPONSIVE_GRACE;
        let reply = self
            .call(
                kind,
                &name,
                component,
                entry,
                bound,
                call_deadlines,
                |req, guest| ToWorker::RunTool {
                    req,
                    guest,
                    spec: Box::new(spec),
                    input,
                },
            )
            .await?;
        match reply {
            Reply::Tool { result, .. } => result,
            other => Err(format!("the guest worker answered {other:?}")),
        }
    }

    /// Sends one guest call to the worker of `kind`: starts the worker and hands it `component`
    /// as guest `name` on first use, registers `entry` as what the call's host calls reach while
    /// it is in flight, and waits up to `bound` for the answer before killing the worker as
    /// unresponsive. Every wall-clock bound that fired in the call is recorded in
    /// `call_deadlines` before the reply is returned.
    #[allow(clippy::too_many_arguments)]
    async fn call(
        self: &Arc<Self>,
        kind: WorkerKind,
        name: &str,
        component: &Component,
        entry: CallEntry,
        bound: Duration,
        call_deadlines: &CallDeadlines,
        message: impl FnOnce(u64, u64) -> ToWorker,
    ) -> Result<Reply, String> {
        let conn = self.start(kind);
        if let Err(reason) = conn.wait_started_async().await {
            return Err(start_error(kind, &reason, &conn.limit_suffix()).to_string());
        }
        let guest = self.ensure_loaded(&conn, name, component).await?;
        self.send_call(&conn, entry, bound, call_deadlines, |req| {
            message(req, guest)
        })
        .await
    }

    /// [`Self::call`] for a guest the worker already holds an instance of.
    async fn send_call(
        &self,
        conn: &Arc<WorkerConn>,
        entry: CallEntry,
        bound: Duration,
        call_deadlines: &CallDeadlines,
        message: impl FnOnce(u64) -> ToWorker,
    ) -> Result<Reply, String> {
        let req = next_id();
        let mut entry = entry;
        entry.window = call_window(entry.latches);
        let entry = Arc::new(entry);
        conn.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(req, Arc::clone(&entry));
        let mut in_flight = InFlight {
            conn: Arc::clone(conn),
            req,
            entry: Arc::clone(&entry),
            done: false,
        };
        let replied = tokio::time::timeout(bound, conn.request(req, message(req))).await;
        in_flight.done = true;
        // However the call ended — answered, cut by a deadline, or its worker lost — the requests
        // it left in flight are recorded before the caller writes the call's own line.
        entry.end_http();
        let entry = conn
            .calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&req);
        let reply = match replied {
            Ok(reply) => reply,
            Err(_) => {
                // Recorded before the kill, so the reader that sees the worker go names this call.
                *conn
                    .unresponsive
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(
                    entry.map_or_else(|| "no call".to_string(), |entry| entry.description.clone()),
                );
                conn.kill();
                // The reader fails the request once it sees the worker gone.
                return Err(wait_lost(conn).await);
            }
        };
        let mut reply = reply?;
        for cut in reply.take_deadlines() {
            call_deadlines.record(cut);
        }
        Ok(reply)
    }

    /// The connection of the started worker of `kind`, once it is past its handshake.
    async fn started(self: &Arc<Self>, kind: WorkerKind) -> Result<Arc<WorkerConn>, String> {
        let conn = self.start(kind);
        conn.wait_started_async()
            .await
            .map_err(|reason| start_error(kind, &reason, &conn.limit_suffix()).to_string())?;
        Ok(conn)
    }

    /// `error`, a guest call's failure, as the launch reports it: the session's `E-RUN-065` once
    /// a worker was lost, the panic latched in the current attempt's window when one broke the
    /// call, a worker that could not start as `E-RUN-066`, anything else as itself. The panic
    /// stays latched for the attempt's own check to take.
    pub(crate) fn runtime_error(&self, error: String) -> RuntimeError {
        if let Some(lost) = self.lost() {
            return RuntimeError::GuestWorkerLost(lost);
        }
        if let Some(panic) = self.host_call_panic() {
            return panic.into_error();
        }
        if error.contains(" guest worker could not be started: ") {
            return RuntimeError::GuestWorkerStart(error);
        }
        RuntimeError::Runtime(error)
    }

    /// Instantiates hook `name`'s `component` in the hooks worker as a session-long instance.
    /// Returns its instance id and the lifecycle functions it exports.
    pub(crate) async fn open_hook(
        self: &Arc<Self>,
        name: &str,
        component: &Component,
        spec: HookSpec,
        host: Arc<HookCallHost>,
        call_deadlines: &CallDeadlines,
    ) -> Result<(u64, Vec<String>), String> {
        let instance = next_id();
        let mut entry = CallEntry::bare(format!("hook '{name}' instantiate"));
        entry.http = Arc::clone(&host.http);
        entry.hook = Some(host);
        let bound = spec.limits.wall_bound() + UNRESPONSIVE_GRACE;
        let reply = self
            .call(
                WorkerKind::Hooks,
                name,
                component,
                entry,
                bound,
                call_deadlines,
                |req, guest| ToWorker::HookOpen {
                    req,
                    guest,
                    instance,
                    spec: Box::new(spec),
                },
            )
            .await?;
        match reply {
            Reply::HookOpened { result, .. } => result.map(|fns| (instance, fns)),
            other => Err(format!("the guest worker answered {other:?}")),
        }
    }

    /// Calls lifecycle function `fn_name` with `arg` on hook instance `instance`. A panic serving
    /// the call fails the task attempt it was made under only when `latches`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn call_hook(
        self: &Arc<Self>,
        instance: u64,
        name: &str,
        fn_name: &str,
        arg: HookArg,
        purpose: HookInferencePurpose,
        host: &Arc<HookCallHost>,
        limits: ExecutionLimits,
        call_deadlines: &CallDeadlines,
        latches: bool,
    ) -> Result<Option<HookOutput>, String> {
        let conn = self.started(WorkerKind::Hooks).await?;
        let mut entry = CallEntry::bare(format!("hook '{name}' {fn_name}"));
        entry.latches = latches;
        entry.http = Arc::clone(&host.http);
        entry.hook = Some(Arc::clone(host));
        let bound = limits.wall_bound() + UNRESPONSIVE_GRACE;
        let reply = self
            .send_call(&conn, entry, bound, call_deadlines, |req| {
                ToWorker::HookCall {
                    req,
                    instance,
                    fn_name: fn_name.to_string(),
                    arg: Box::new(arg),
                    purpose,
                }
            })
            .await?;
        match reply {
            Reply::Hook { result, .. } => result,
            other => Err(format!("the guest worker answered {other:?}")),
        }
    }

    /// Calls `on-stage` with `event` on a throwaway instance of hook `name`'s `component`.
    pub(crate) async fn stage_hook(
        self: &Arc<Self>,
        name: &str,
        component: &Component,
        spec: HookSpec,
        host: Arc<HookCallHost>,
        call_deadlines: &CallDeadlines,
        event: StageEvent,
    ) -> Result<HookOutput, String> {
        let mut entry = CallEntry::bare(format!("hook '{name}' on-stage"));
        entry.http = Arc::clone(&host.http);
        entry.hook = Some(host);
        let bound = spec.limits.wall_bound() * 2 + UNRESPONSIVE_GRACE;
        let reply = self
            .call(
                WorkerKind::Hooks,
                name,
                component,
                entry,
                bound,
                call_deadlines,
                |req, guest| ToWorker::HookStage {
                    req,
                    guest,
                    spec: Box::new(spec),
                    event,
                },
            )
            .await?;
        match reply {
            Reply::Hook {
                result: Ok(Some(output)),
                ..
            } => Ok(output),
            Reply::Hook {
                result: Ok(None), ..
            } => Err(format!("hook {name} returned no on-stage output")),
            Reply::Hook {
                result: Err(error), ..
            } => Err(error),
            other => Err(format!("the guest worker answered {other:?}")),
        }
    }

    /// Runs one call of the code mode tool `name` on session instance `instance` in the worker
    /// of `kind`, which opens the instance from `spec` when it does not hold it. Registers `host`
    /// as what the call's host imports reach, as [`Self::run_tool`] does.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run_session_tool(
        self: &Arc<Self>,
        kind: WorkerKind,
        component: &Component,
        spec: ToolCallSpec,
        host: ToolCallHost,
        input: ToolInput,
        call_deadlines: &CallDeadlines,
        instance: u64,
    ) -> Result<crate::code_mode::SessionToolReply, String> {
        let name = spec.name.clone();
        let mut entry = CallEntry::bare(format!("{} '{name}'", spec.role.wire_name()));
        entry.http = Arc::new(Mutex::new(host.http_hooks));
        entry.events = host.events;
        entry.input = host.input;
        entry.process = tokio::sync::Mutex::new(RemoteProcessHost::new(host.process));
        entry.bus = host.bus;
        // The first call instantiates as well as runs, each phase bounded by the worker.
        let bound = spec.limits.wall_bound() * 2 + UNRESPONSIVE_GRACE;
        let reply = self
            .call(
                kind,
                &name,
                component,
                entry,
                bound,
                call_deadlines,
                |req, guest| ToWorker::SessionToolCall {
                    req,
                    guest,
                    instance,
                    spec: Box::new(spec),
                    input,
                },
            )
            .await?;
        match reply {
            Reply::SessionTool { result, ended, .. } => {
                Ok(crate::code_mode::SessionToolReply { result, ended })
            }
            other => Err(format!("the guest worker answered {other:?}")),
        }
    }

    /// Drops code mode instance `instance` in the tools worker.
    pub(crate) fn close_session_tool(&self, instance: u64) {
        self.close(WorkerKind::Tools, ToWorker::SessionToolClose { instance });
    }

    /// Drops hook instance `instance` in the hooks worker.
    pub(crate) fn close_hook(&self, instance: u64) {
        self.close(WorkerKind::Hooks, ToWorker::HookClose { instance });
    }

    fn close(&self, kind: WorkerKind, message: ToWorker) {
        let conn = self
            .conns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&kind)
            .cloned();
        if let Some(conn) = conn {
            let _ = conn.send(&message);
        }
    }

    /// Instantiates process driver `name`'s `component` in the driver worker. Returns the
    /// instance id.
    pub(crate) async fn open_driver(
        self: &Arc<Self>,
        name: &str,
        version: &str,
        component: &Component,
        call_deadlines: &CallDeadlines,
    ) -> Result<
        (
            u64,
            Result<DriverAnswer, crate::process_driver::DriverError>,
        ),
        String,
    > {
        let instance = next_id();
        let entry = CallEntry::bare(format!("process driver '{name}' instantiate"));
        let bound = driver_bound();
        let reply = self
            .call(
                WorkerKind::Driver,
                &format!("process-driver:{name}"),
                component,
                entry,
                bound,
                call_deadlines,
                |req, guest| ToWorker::DriverOpen {
                    req,
                    guest,
                    instance,
                    name: name.to_string(),
                    version: version.to_string(),
                },
            )
            .await?;
        match reply {
            Reply::Driver { result, .. } => Ok((instance, result)),
            other => Err(format!("the guest worker answered {other:?}")),
        }
    }

    /// Runs `call` on process driver instance `instance`.
    pub(crate) async fn call_driver(
        self: &Arc<Self>,
        instance: u64,
        name: &str,
        call: DriverCall,
        call_deadlines: &CallDeadlines,
    ) -> Result<Result<DriverAnswer, crate::process_driver::DriverError>, String> {
        let conn = self.started(WorkerKind::Driver).await?;
        let entry = CallEntry::bare(format!(
            "process driver '{name}' {}",
            driver_call_name(&call)
        ));
        let reply = self
            .send_call(&conn, entry, driver_bound(), call_deadlines, |req| {
                ToWorker::DriverCall {
                    req,
                    instance,
                    call: Box::new(call),
                }
            })
            .await?;
        match reply {
            Reply::Driver { result, .. } => Ok(result),
            other => Err(format!("the guest worker answered {other:?}")),
        }
    }

    /// Drops process driver instance `instance` in the driver worker.
    pub(crate) fn close_driver(&self, instance: u64) {
        self.close(WorkerKind::Driver, ToWorker::DriverClose { instance });
    }

    /// Runs the script capsule `name`'s root `component` in the driver worker, its host imports
    /// answered from `state`.
    pub(crate) async fn run_capsule(
        self: &Arc<Self>,
        name: &str,
        component: &Component,
        spec: CapsuleSpec,
        state: Arc<Mutex<CapsuleStoreState>>,
        call_deadlines: &CallDeadlines,
    ) -> Result<Result<(), crate::runtime::CapsuleRunError>, String> {
        let mut entry = CallEntry::bare(format!("capsule '{name}'"));
        entry.capsule_requests = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .http_hooks
            .network_requests
            .clone();
        entry.capsule = Some(state);
        let bound = spec.limits.wall_bound() * 2 + UNRESPONSIVE_GRACE;
        let reply = self
            .call(
                WorkerKind::Driver,
                &format!("capsule:{name}"),
                component,
                entry,
                bound,
                call_deadlines,
                |req, guest| ToWorker::RunCapsule {
                    req,
                    guest,
                    spec: Box::new(spec),
                },
            )
            .await?;
        match reply {
            Reply::Capsule { result, .. } => Ok(result),
            other => Err(format!("the guest worker answered {other:?}")),
        }
    }

    /// Registers a call in flight on the `kind` worker's connection, holding host objects that
    /// serve nothing, and returns its id.
    #[cfg(test)]
    pub(crate) fn register_test_call(&self, kind: WorkerKind) -> (u64, StreamEventsTarget) {
        let conn = self
            .conns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&kind)
            .cloned()
            .expect("the worker is started");
        let events = StreamEventsTarget {
            sse: None,
            task: None,
            chunks_emitted: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            streamed_text: None,
            tool_calls: None,
        };
        let mut entry = CallEntry::bare("tool 'probe'".to_string());
        entry.events = events.clone();
        let entry = Arc::new(entry);
        let id = next_id();
        conn.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, entry);
        (id, events)
    }

    /// Sends `message` as request `req` on the `kind` worker's connection and awaits its reply.
    #[cfg(test)]
    pub(crate) async fn request_for_test(
        &self,
        kind: WorkerKind,
        req: u64,
        message: ToWorker,
    ) -> Result<Reply, String> {
        let conn = self
            .conns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&kind)
            .cloned()
            .expect("the worker is started");
        conn.request(req, message).await
    }

    /// Guest `name`'s id in `conn`'s worker, handing it `component` first unless it holds it.
    /// Concurrent callers for one guest share one hand-over.
    pub(crate) async fn ensure_loaded(
        &self,
        conn: &Arc<WorkerConn>,
        name: &str,
        component: &Component,
    ) -> Result<u64, String> {
        let cell = Arc::clone(
            self.loaded
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry((conn.kind, name.to_string()))
                .or_default(),
        );
        cell.get_or_try_init(|| load(conn, name, component))
            .await
            .copied()
    }

    /// Starts handing guest `name` to the `kind` worker in the background, so its first call does
    /// not wait for it.
    pub(crate) fn preload(self: &Arc<Self>, kind: WorkerKind, name: &str, component: &Component) {
        let workers = Arc::clone(self);
        let name = name.to_string();
        let component = component.clone();
        self.host_handle.spawn(async move {
            let conn = workers.start(kind);
            if conn.wait_started_async().await.is_ok() {
                let _ = workers.ensure_loaded(&conn, &name, &component).await;
            }
        });
    }

    /// Forgets tool `name` in every worker, so its next call loads the component it is given then.
    pub(crate) fn forget(&self, name: &str) {
        self.loaded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(_, loaded), _| loaded != name);
    }

    /// Ends every worker: `Shutdown`, up to 1 s to exit, then `SIGKILL`, and reaps each.
    pub fn shutdown(&self) {
        let conns: Vec<_> = self
            .conns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        for conn in &conns {
            let _ = conn.send(&ToWorker::Shutdown);
        }
        let mut children: Vec<_> = self
            .children
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain(..)
            .collect();
        let deadline = Instant::now() + Duration::from_secs(1);
        while !children.is_empty() && Instant::now() < deadline {
            children.retain_mut(|child| !matches!(child.try_wait(), Ok(Some(_))));
            if !children.is_empty() {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        for mut child in children {
            let _ = child.kill();
            let _ = child.wait();
        }
        for conn in &conns {
            if let Some(writer) = conn
                .writer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
            {
                let _ = writer.shutdown(std::net::Shutdown::Both);
            }
        }
    }
}

impl Drop for GuestWorkers {
    fn drop(&mut self) {
        self.shutdown();
        if let Some(runtime) = self
            .host_runtime
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            runtime.shutdown_background();
        }
    }
}

/// Hands `component` to `conn`'s worker as a new guest named `name`.
async fn load(conn: &Arc<WorkerConn>, name: &str, component: &Component) -> Result<u64, String> {
    let form = component
        .serialize()
        .map_err(|error| format!("failed to hand '{name}' to the guest worker: {error}"))?;
    let guest = next_id();
    let req = next_id();
    *conn
        .loading
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(format!("the load of '{name}'"));
    let reply = conn
        .request(
            req,
            ToWorker::Load {
                req,
                guest,
                name: name.to_string(),
                form,
            },
        )
        .await;
    *conn
        .loading
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    match reply? {
        Reply::Loaded(Ok(())) => Ok(guest),
        Reply::Loaded(Err(error)) => Err(error),
        other => Err(format!("the guest worker answered {other:?}")),
    }
}

/// How long the supervisor waits for one process driver call: the worker bounds it by the hook
/// call limits, and past that and the grace it is no longer answering.
fn driver_bound() -> Duration {
    ExecutionLimits::default().for_hook_calls(None).wall_bound() + UNRESPONSIVE_GRACE
}

fn driver_call_name(call: &DriverCall) -> &'static str {
    match call {
        DriverCall::Describe => "describe",
        DriverCall::Launch(_) => "launch",
        DriverCall::Parse(_) => "parse",
        DriverCall::ClassifyExit(_) => "classify-exit",
        DriverCall::ReadLogin(_) => "read-login",
    }
}

/// A guest call in flight; dropped before its reply, it tells the worker to drop the call and
/// ends the call's `wasi:http` traffic.
struct InFlight {
    conn: Arc<WorkerConn>,
    req: u64,
    entry: Arc<CallEntry>,
    done: bool,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        if !self.done {
            self.conn
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&self.req);
            self.conn
                .calls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&self.req);
            let _ = self.conn.send(&ToWorker::Cancel { req: self.req });
            self.entry.end_http();
        }
    }
}

async fn wait_lost(conn: &Arc<WorkerConn>) -> String {
    for _ in 0..500 {
        if let Some(lost) = conn
            .lost
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return lost;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    lost_message(
        conn.kind,
        conn.pid(),
        None,
        "stopped answering and was killed",
        &conn.limit_suffix(),
    )
}

/// Reaps worker `pid`, returning how it ended.
fn reap(pid: u32, workers: Option<Arc<GuestWorkers>>) -> Option<std::process::ExitStatus> {
    let workers = workers?;
    let mut children = workers
        .children
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let index = children.iter().position(|child| child.id() == pid)?;
    let mut child = children.remove(index);
    drop(children);
    // The connection closed; give the process a moment to finish exiting.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                return child.wait().ok();
            }
        }
    }
}

/// How the supervisor knows a just-started worker's pid.
#[derive(Debug, Clone, Copy)]
enum KnownPid {
    /// The pid `spawn` returned is the worker itself (`None` for a thread worker).
    Child(Option<u32>),
    /// The pid `spawn` returned is the relay of a worker forked into the session's PID namespace,
    /// whose hello names its namespace-local pid.
    Relay(Option<u32>),
}

/// Exchanges `Hello` and `Init` with a just-started worker. Returns its pid and the writer half.
/// A worker process spawned directly is known by the pid it was spawned as: a hello naming any
/// other pid is refused, so the supervisor never signals a process it did not start. A worker
/// behind a relay names its namespace-local pid, which is not compared: its host pid is read as
/// the relay's one child ([`relayed_worker_pid`]), and is the relay's own when that read fails. A
/// thread worker, which has no child, is taken at its word.
fn handshake(
    kind: WorkerKind,
    stream: &UnixStream,
    known: KnownPid,
) -> Result<(u32, UnixStream), String> {
    let (child, relay) = match known {
        KnownPid::Child(child) => (child, None),
        KnownPid::Relay(relay) => (None, relay),
    };
    let mut reader = stream
        .try_clone()
        .map_err(|error| format!("its connection could not be shared: {error}"))?;
    reader
        .set_read_timeout(Some(HANDSHAKE_WAIT))
        .map_err(|error| error.to_string())?;
    let hello = read_frame::<FromWorker>(&mut reader)
        .map_err(|error| format!("it did not say hello: {error}"))?;
    let pid = match hello {
        FromWorker::Hello {
            protocol,
            version,
            pid,
        } => {
            if protocol != PROTOCOL_VERSION {
                return Err(format!(
                    "it speaks guest-worker protocol {protocol} (mur {version}), not {PROTOCOL_VERSION}"
                ));
            }
            if let Some(relay) = relay {
                relayed_worker_pid(relay).unwrap_or(relay)
            } else {
                match child {
                    Some(child) if child != pid => {
                        return Err(format!(
                            "it said hello as pid {pid}, but it was started as pid {child}"
                        ));
                    }
                    Some(child) => child,
                    None => pid,
                }
            }
        }
        FromWorker::Refused { reason } => return Err(reason),
        other => return Err(format!("its first frame was not a hello: {other:?}")),
    };
    reader
        .set_read_timeout(None)
        .map_err(|error| error.to_string())?;
    let mut writer = stream
        .try_clone()
        .map_err(|error| format!("its connection could not be shared: {error}"))?;
    write_frame(&mut writer, &ToWorker::Init { kind })?;
    Ok((pid, writer))
}

/// The host pid of the worker a relay forked into the session's PID namespace: the relay's one
/// child, read once the worker has said hello. `None` off Linux or when it cannot be read, and
/// the relay's own pid is used instead; signalling either ends the worker.
fn relayed_worker_pid(relay: u32) -> Option<u32> {
    let children = std::fs::read_to_string(format!("/proc/{relay}/task/{relay}/children")).ok()?;
    let mut pids = children.split_whitespace().map(str::parse::<u32>);
    match (pids.next(), pids.next()) {
        (Some(Ok(worker)), None) => Some(worker),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) fn handshake_for_test(
    kind: WorkerKind,
    stream: &UnixStream,
    child: Option<u32>,
) -> Result<u32, String> {
    handshake(kind, stream, KnownPid::Child(child)).map(|(pid, _)| pid)
}

/// The `E-RUN-066` refusal for a worker of `kind` that did not start, for `reason`. `limit` is
/// [`limit_suffix`]'s, or `""`.
pub(crate) fn start_error(kind: WorkerKind, reason: &str, limit: &str) -> RuntimeError {
    RuntimeError::GuestWorkerStart(format!(
        "the {} guest worker could not be started: {reason}{limit}",
        kind.as_str()
    ))
}

const _: fn() = || {
    fn is<T: Send + Sync>() {}
    is::<GuestWorkers>();
};

#[cfg(test)]
mod latch_tests {
    use super::*;

    fn caught(message: &str) -> CaughtPanic {
        CaughtPanic {
            call: "tool 'probe'".to_string(),
            message: message.to_string(),
        }
    }

    /// What the latch hands the attempt that closes window `id`.
    fn closed(latch: &mut PanicLatch, id: u64) -> Option<String> {
        latch.close_window(id).map(|panic| panic.message)
    }

    fn taken(latch: &mut PanicLatch, id: u64) -> Option<String> {
        latch.take(id).map(|panic| panic.message)
    }

    #[tokio::test]
    async fn a_call_is_stamped_with_the_window_it_runs_in() {
        let mut latch = PanicLatch::default();
        let a = latch.open_window();
        let b = latch.open_window();
        // Outside every window a call is made for no attempt, though windows are open.
        assert_eq!(call_window(true), None);
        let stamped = run_in_window(Some(a), async { call_window(true) }).await;
        assert_eq!(stamped, Some(a));
        let stamped = run_in_window(Some(b), async { call_window(true) }).await;
        assert_eq!(stamped, Some(b));
        // A call that never latches carries no window inside one either.
        let stamped = run_in_window(Some(a), async { call_window(false) }).await;
        assert_eq!(stamped, None);
        // An async hook's call carries no window: the driver call its `run-inference` makes,
        // served inside that call's window, carries none either.
        let nested = run_in_window(Some(a), run_in_window(None, async { call_window(true) })).await;
        assert_eq!(nested, None);
        assert!(!latch.latch(nested, caught("an async hook's model call")));
        assert_eq!(closed(&mut latch, a), None);
    }

    #[test]
    fn a_panic_latches_only_in_the_window_its_call_was_stamped_with() {
        type Case = (
            &'static str,
            fn(&mut PanicLatch) -> Option<String>,
            Option<&'static str>,
        );
        let cases: Vec<Case> = vec![
            (
                "stamped with an open window",
                |latch| {
                    let a = latch.open_window();
                    assert!(latch.latch(Some(a), caught("in the window")));
                    closed(latch, a)
                },
                Some("in the window"),
            ),
            (
                "another window opened after it keeps it",
                |latch| {
                    let a = latch.open_window();
                    assert!(latch.latch(Some(a), caught("for a")));
                    let b = latch.open_window();
                    assert_eq!(taken(latch, b), None);
                    assert_eq!(closed(latch, b), None);
                    closed(latch, a)
                },
                Some("for a"),
            ),
            (
                "another window open before it keeps nothing",
                |latch| {
                    let a = latch.open_window();
                    let b = latch.open_window();
                    assert!(latch.latch(Some(a), caught("for a")));
                    assert_eq!(taken(latch, b), None);
                    assert_eq!(closed(latch, b), None);
                    taken(latch, a)
                },
                Some("for a"),
            ),
            (
                "each window keeps its own",
                |latch| {
                    let a = latch.open_window();
                    let b = latch.open_window();
                    assert!(latch.latch(Some(b), caught("for b")));
                    assert!(latch.latch(Some(a), caught("for a")));
                    assert_eq!(closed(latch, b).as_deref(), Some("for b"));
                    closed(latch, a)
                },
                Some("for a"),
            ),
            (
                "stamped with a closed window",
                |latch| {
                    let earlier = latch.open_window();
                    closed(latch, earlier);
                    let a = latch.open_window();
                    assert!(!latch.latch(Some(earlier), caught("from the last attempt")));
                    assert_eq!(taken(latch, earlier), None);
                    closed(latch, a)
                },
                None,
            ),
            (
                "stamped with none",
                |latch| {
                    let a = latch.open_window();
                    assert!(!latch.latch(None, caught("an async hook's")));
                    closed(latch, a)
                },
                None,
            ),
            (
                "the first of a window wins",
                |latch| {
                    let a = latch.open_window();
                    assert!(latch.latch(Some(a), caught("first")));
                    assert!(latch.latch(Some(a), caught("second")));
                    closed(latch, a)
                },
                Some("first"),
            ),
            (
                "closing leaves nothing",
                |latch| {
                    let a = latch.open_window();
                    latch.latch(Some(a), caught("taken by the close"));
                    closed(latch, a);
                    closed(latch, a)
                },
                None,
            ),
            (
                "a take leaves the window open",
                |latch| {
                    let a = latch.open_window();
                    latch.latch(Some(a), caught("taken by a check"));
                    assert_eq!(taken(latch, a).as_deref(), Some("taken by a check"));
                    assert_eq!(latch.peek(a).map(|panic| panic.message.as_str()), None);
                    assert!(latch.latch(Some(a), caught("after the take")));
                    closed(latch, a)
                },
                Some("after the take"),
            ),
        ];
        for (name, case, want) in cases {
            let mut latch = PanicLatch::default();
            assert_eq!(case(&mut latch).as_deref(), want, "{name}");
        }
    }
}
