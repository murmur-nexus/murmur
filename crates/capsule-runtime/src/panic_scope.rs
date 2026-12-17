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

use std::cell::Cell;
use std::future::Future;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;
use std::task::{Context, Poll};

/// The payload text of a panic whose payload is neither `&str` nor `String`.
pub const NON_TEXT_PAYLOAD: &str = "a panic payload that is not text";

thread_local! {
    /// How many host-call scopes the current thread is inside.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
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
pub fn panic_aborts() -> bool {
    cfg!(panic = "abort") || (POLICY_INSTALLED.load(Ordering::SeqCst) && !in_scope())
}

fn in_scope() -> bool {
    // Read while the thread's locals are being torn down: no scope is open then.
    DEPTH.try_with(Cell::get).is_ok_and(|depth| depth > 0)
}

/// Marks the current thread as inside a host-call scope until dropped.
struct Enter;

impl Enter {
    fn new() -> Self {
        DEPTH.with(|depth| depth.set(depth.get() + 1));
        Enter
    }
}

impl Drop for Enter {
    fn drop(&mut self) {
        DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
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

/// Runs `f` inside a host-call scope: its value, or the text of the panic that unwound out of it.
pub fn catch<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    let _enter = Enter::new();
    catch_unwind(AssertUnwindSafe(f)).map_err(payload_text)
}

/// `future` with every poll inside a host-call scope: resolves to its output, or to the text of
/// the panic that unwound out of a poll. The future is not polled again after a panic. A panic
/// in its destructor, or in a task it spawns, is outside the scope.
pub fn scoped<F: Future>(future: F) -> Scoped<F> {
    Scoped {
        inner: Some(Box::pin(future)),
    }
}

/// The future [`scoped`] returns.
pub struct Scoped<F> {
    inner: Option<Pin<Box<F>>>,
}

impl<F: Future> Future for Scoped<F> {
    type Output = Result<F::Output, String>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Some(inner) = self.inner.as_mut() else {
            return Poll::Ready(Err(
                "a host-call scope was polled after it ended".to_string()
            ));
        };
        let polled = catch(|| inner.as_mut().poll(cx));
        match polled {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(output)) => {
                self.inner = None;
                Poll::Ready(Ok(output))
            }
            Err(payload) => {
                self.inner = None;
                Poll::Ready(Err(payload))
            }
        }
    }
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
}
