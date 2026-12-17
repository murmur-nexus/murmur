//! The process's panic policy: a panic while the supervisor serves one of a guest's host calls
//! fails that call, and every other panic ends the process by `SIGABRT`.
//!
//! The release profile unwinds, so a host-call scope can catch its panic. Everywhere else
//! [`install_process_policy`]'s hook aborts once the panic is reported, before any unwinding: no
//! destructor runs and nothing past the panicking line executes, as under `panic = "abort"`.
//!
//! Inside a scope the hook prints nothing. The payload text goes back to the scope's caller,
//! which masks it and reports it with the call it broke: the standard hook's line is unmasked
//! and would carry a credential a panic message quoted onto standard error.
//!
//! Work a scope starts on another task or thread through [`spawn`], [`spawn_on`],
//! [`spawn_blocking`] or [`thread`] runs in a scope of its own, and its panic is the starting
//! scope's: raised again where the work is joined, and recorded in the starting scope's sink for
//! work nobody joins. Work started with the plain tokio or std call is outside every scope.

use std::cell::RefCell;
use std::future::Future;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::task::{Context, Poll};

/// The payload text of a panic whose payload is neither `&str` nor `String`.
pub(crate) const NON_TEXT_PAYLOAD: &str = "a panic payload that is not text";

/// Where a host-call scope collects the panic of work it started on another task or thread: the
/// first panic text, until the scope ends. A panic recorded after that goes to standard error.
struct Sink {
    state: Mutex<SinkState>,
}

#[derive(Default)]
struct SinkState {
    text: Option<String>,
    ended: bool,
}

impl Sink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(SinkState::default()),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SinkState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Keeps `text` for the scope when it is the scope's first, or reports it on standard error
    /// when the scope has ended: no call is left for it to fail.
    fn record(&self, text: &str) {
        let mut state = self.lock();
        if state.ended {
            drop(state);
            report_after_the_call(text);
        } else if state.text.is_none() {
            state.text = Some(text.to_string());
        }
    }

    /// Ends the scope: the panic recorded in it, if any. Every later record is reported on
    /// standard error.
    fn end(&self) -> Option<String> {
        let mut state = self.lock();
        state.ended = true;
        state.text.take()
    }
}

fn report_after_the_call(text: &str) {
    let masked = crate::secret_mask::mask_text(text);
    crate::runtime_err!(
        "a panic in work a host call started, after the call ended: {masked}; no task fails"
    );
}

thread_local! {
    /// The sink of the innermost host-call scope the current thread is inside, if any.
    static CURRENT: RefCell<Option<Arc<Sink>>> = const { RefCell::new(None) };
}

/// Set once [`install_process_policy`] has installed its hook.
static POLICY_INSTALLED: AtomicBool = AtomicBool::new(false);

/// Installs, once per process, the hook that aborts after reporting a panic raised outside a
/// host-call scope and stays silent for one raised inside. Call it first thing in `main` of any
/// binary that serves guest host calls, before a thread starts: a hook set earlier is kept and
/// runs for every panic outside a scope.
pub fn install_process_policy() {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if in_scope() {
                return;
            }
            previous(info);
            std::process::abort();
        }));
        POLICY_INSTALLED.store(true, Ordering::SeqCst);
    });
}

/// Whether a panic raised on this thread at this point ends the process: always in a
/// `panic = "abort"` build, and outside a host-call scope once [`install_process_policy`] ran.
/// A panic hook that must act before the process goes (a formation launcher's member kill) asks
/// this, since it runs before the abort.
pub(crate) fn panic_aborts() -> bool {
    cfg!(panic = "abort") || (POLICY_INSTALLED.load(Ordering::SeqCst) && !in_scope())
}

fn in_scope() -> bool {
    current_sink().is_some()
}

fn current_sink() -> Option<Arc<Sink>> {
    // Read while the thread's locals are being torn down: no scope is open then.
    CURRENT
        .try_with(|current| current.try_borrow().ok().and_then(|sink| sink.clone()))
        .ok()
        .flatten()
}

/// Makes `sink` the current thread's scope until dropped, then restores the one it replaced.
struct Enter {
    previous: Option<Arc<Sink>>,
}

impl Enter {
    fn new(sink: &Arc<Sink>) -> Self {
        let previous = CURRENT.with(|current| current.replace(Some(Arc::clone(sink))));
        Enter { previous }
    }
}

impl Drop for Enter {
    fn drop(&mut self) {
        let previous = self.previous.take();
        let _ = CURRENT.try_with(|current| current.replace(previous));
    }
}

/// The text of a caught panic's payload: its `&str` or `String`, or [`NON_TEXT_PAYLOAD`].
fn payload_text(payload: Box<dyn std::any::Any + Send>) -> String {
    match payload.downcast::<String>() {
        Ok(text) => *text,
        Err(payload) => match payload.downcast::<&'static str>() {
            Ok(text) => (*text).to_string(),
            Err(_) => NON_TEXT_PAYLOAD.to_string(),
        },
    }
}

/// Runs `f` with `sink` as the thread's scope: its value, or the text of the panic that unwound
/// out of it. Does not end the scope.
fn catch_in<T>(sink: &Arc<Sink>, f: impl FnOnce() -> T) -> Result<T, String> {
    let _enter = Enter::new(sink);
    catch_unwind(AssertUnwindSafe(f)).map_err(payload_text)
}

/// Runs `f` inside a host-call scope: its value, or the text of the panic that unwound out of it
/// or out of work it started through this module's spawn helpers before it returned.
pub(crate) fn catch<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    let sink = Sink::new();
    let caught = catch_in(&sink, f);
    let spawned = sink.end();
    match (caught, spawned) {
        (Ok(_), Some(text)) => Err(text),
        (caught, _) => caught,
    }
}

/// `future` with every poll inside a host-call scope: resolves to its output, or to the text of
/// the panic that unwound out of a poll or out of work a poll started through this module's spawn
/// helpers. The future is not polled again after a panic. A panic in its destructor is outside
/// the scope.
pub(crate) fn scoped<F: Future>(future: F) -> Scoped<F> {
    Scoped {
        inner: Some(Box::pin(future)),
        sink: Sink::new(),
    }
}

/// The future [`scoped`] returns.
pub(crate) struct Scoped<F> {
    inner: Option<Pin<Box<F>>>,
    sink: Arc<Sink>,
}

impl<F: Future> Future for Scoped<F> {
    type Output = Result<F::Output, String>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = &mut *self;
        let Some(inner) = this.inner.as_mut() else {
            return Poll::Ready(Err(
                "a host-call scope was polled after it ended".to_string()
            ));
        };
        let polled = catch_in(&this.sink, || inner.as_mut().poll(cx));
        let ended = match polled {
            Ok(Poll::Pending) => return Poll::Pending,
            Ok(Poll::Ready(output)) => match this.sink.end() {
                Some(text) => Err(text),
                None => Ok(output),
            },
            Err(text) => {
                this.sink.end();
                Err(text)
            }
        };
        this.inner = None;
        Poll::Ready(ended)
    }
}

impl<F> Drop for Scoped<F> {
    fn drop(&mut self) {
        // A scope dropped before it finished leaves no call to fail with a panic its work
        // recorded: report it rather than lose it.
        if let Some(text) = self.sink.end() {
            report_after_the_call(&text);
        }
    }
}

/// Work started by [`spawn`], [`spawn_on`] or [`spawn_blocking`]: resolves as its
/// `JoinHandle` does, except that a panic of work started inside a host-call scope is raised
/// again in the awaiting task, which is inside that scope.
pub(crate) struct Spawned<T> {
    handle: tokio::task::JoinHandle<T>,
    scoped: bool,
}

impl<T> Spawned<T> {
    pub(crate) fn abort(&self) {
        self.handle.abort();
    }
}

impl<T> Future for Spawned<T> {
    type Output = Result<T, tokio::task::JoinError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match Pin::new(&mut self.handle).poll(cx) {
            Poll::Ready(Err(error)) if self.scoped && error.is_panic() => {
                // `resume_unwind` runs no hook: the enclosing scope catches it silently.
                resume_unwind(error.into_panic())
            }
            polled => polled,
        }
    }
}

/// The value of work a scope started, or its panic recorded in `outer` and raised again outside
/// the work's own scope, without a hook, for whoever joins it.
fn hand_over<T>(outer: &Sink, ran: Result<T, String>) -> T {
    match ran {
        Ok(value) => value,
        Err(text) => {
            outer.record(&text);
            resume_unwind(Box::new(text))
        }
    }
}

/// `tokio::spawn` on the current runtime. Started inside a host-call scope, the task runs in a
/// scope of its own and a panic in it is that scope's: see [`Spawned`].
pub(crate) fn spawn<F>(future: F) -> Spawned<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    spawn_with(future, tokio::spawn)
}

/// [`spawn`] on `handle`'s runtime.
pub(crate) fn spawn_on<F>(handle: &tokio::runtime::Handle, future: F) -> Spawned<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    spawn_with(future, |task| handle.spawn(task))
}

fn spawn_with<F, S>(future: F, start: S) -> Spawned<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
    S: FnOnce(
        Pin<Box<dyn Future<Output = F::Output> + Send>>,
    ) -> tokio::task::JoinHandle<F::Output>,
{
    let Some(outer) = current_sink() else {
        return Spawned {
            handle: start(Box::pin(future)),
            scoped: false,
        };
    };
    let task = async move {
        let ran = scoped(future).await;
        hand_over(&outer, ran)
    };
    Spawned {
        handle: start(Box::pin(task)),
        scoped: true,
    }
}

/// `tokio::task::spawn_blocking`. Started inside a host-call scope, the closure runs in a scope
/// of its own and a panic in it is that scope's: see [`Spawned`].
pub(crate) fn spawn_blocking<F, T>(f: F) -> Spawned<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let Some(outer) = current_sink() else {
        return Spawned {
            handle: tokio::task::spawn_blocking(f),
            scoped: false,
        };
    };
    Spawned {
        handle: tokio::task::spawn_blocking(move || hand_over(&outer, catch(f))),
        scoped: true,
    }
}

/// `std::thread::spawn`. Started inside a host-call scope, the closure runs in a scope of its
/// own: a panic in it is recorded for the starting scope, and joining the thread returns it as
/// an `Err` with the panic's text, as for any panicked thread.
pub(crate) fn thread<F, T>(f: F) -> std::thread::JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let Some(outer) = current_sink() else {
        return std::thread::spawn(f);
    };
    std::thread::spawn(move || hand_over(&outer, catch(f)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catch_returns_the_payload_text_of_every_payload_kind() {
        type Case = (Box<dyn FnOnce() + Send>, &'static str);
        let cases: Vec<Case> = vec![
            (Box::new(|| panic!("plain text")), "plain text"),
            (Box::new(|| panic!("formatted {}", 7)), "formatted 7"),
            (Box::new(|| std::panic::panic_any(7_u32)), NON_TEXT_PAYLOAD),
        ];
        for (f, want) in cases {
            assert_eq!(catch(f), Err(want.to_string()));
        }
        assert_eq!(catch(|| 3), Ok(3));
    }

    #[test]
    fn a_scope_marks_the_thread_only_while_it_runs() {
        assert!(!in_scope());
        assert_eq!(catch(in_scope), Ok(true));
        let _ = catch(|| panic!("leaves the scope"));
        assert!(!in_scope());
        let polled = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(scoped(async {
                tokio::task::yield_now().await;
                let inside = in_scope();
                if inside {
                    panic!("after a yield");
                }
                inside
            }));
        assert_eq!(polled, Err("after a yield".to_string()));
        assert!(!in_scope());
    }

    #[test]
    fn work_spawned_in_a_scope_hands_its_panic_to_the_scope() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .build()
            .expect("runtime");
        type Case = (&'static str, Pin<Box<dyn Future<Output = ()> + Send>>);
        let cases: Vec<Case> = vec![
            (
                "spawned, awaited",
                Box::pin(async {
                    let _ = spawn(async { panic!("spawned, awaited") }).await;
                }),
            ),
            (
                "blocking, awaited",
                Box::pin(async {
                    let _ = spawn_blocking(|| panic!("blocking, awaited")).await;
                }),
            ),
            (
                "spawned, aborted after its panic",
                Box::pin(async {
                    let spawned = spawn(async { panic!("spawned, aborted after its panic") });
                    while !spawned.handle.is_finished() {
                        tokio::task::yield_now().await;
                    }
                    spawned.abort();
                    let _ = spawned.await;
                }),
            ),
            (
                "thread, not awaited",
                Box::pin(async {
                    let started = thread(|| panic!("thread, not awaited"));
                    // Waited on only so the scope ends after the thread; its result is not read.
                    while !started.is_finished() {
                        tokio::task::yield_now().await;
                    }
                }),
            ),
        ];
        for (name, work) in cases {
            assert_eq!(
                runtime.block_on(scoped(work)),
                Err(name.to_string()),
                "{name}"
            );
        }
        let outside =
            runtime.block_on(async { spawn(async { panic!("outside any scope") }).await });
        assert!(
            outside
                .as_ref()
                .is_err_and(tokio::task::JoinError::is_panic),
            "a task spawned outside a scope ends as tokio ends a panicked task"
        );
    }
}
