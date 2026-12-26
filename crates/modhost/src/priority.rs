//! Raised thread priority around guest calls (T0-13), once per call or once per
//! run of calls (T3-01).

use std::cell::Cell;
use std::marker::PhantomData;

thread_local! {
    /// Number of live [`HookScope`] guards on this thread.
    static SCOPES: Cell<u32> = const { Cell::new(0) };
}

/// The priority the calling thread had before it was raised.
#[cfg(target_os = "linux")]
type Previous = i32;
#[cfg(not(target_os = "linux"))]
type Previous = thread_priority::ThreadPriority;

/// `thread-priority` cannot read a thread's niceness on Linux: it reports the
/// real-time priority (0), and restoring that value renices the thread to 19.
/// Read and restore the niceness itself instead.
#[cfg(target_os = "linux")]
fn raise_current() -> Option<Previous> {
    let previous = rustix::process::getpriority_process(None).ok()?;
    rustix::process::setpriority_process(None, -20).ok()?;
    Some(previous)
}

#[cfg(target_os = "linux")]
fn restore_current(previous: Previous) {
    let _ = rustix::process::setpriority_process(None, previous);
}

#[cfg(not(target_os = "linux"))]
fn raise_current() -> Option<Previous> {
    let previous = thread_priority::get_current_thread_priority().ok()?;
    thread_priority::set_current_thread_priority(thread_priority::ThreadPriority::Max).ok()?;
    Some(previous)
}

#[cfg(not(target_os = "linux"))]
fn restore_current(previous: Previous) {
    let _ = previous.set_for_current();
}

/// Raises the calling thread's priority for the duration of a guest call so
/// CPU-bound background load cannot preempt the worker past its deadline
/// (T0-13: the epoch check runs on the worker thread, so an off-CPU worker
/// cannot observe the watchdog's increment). Does nothing inside a
/// [`HookScope`], which has raised it already. Best-effort and restored on every
/// exit path; a failure keeps the caller's current priority.
pub(crate) struct CallPriority {
    previous: Option<Previous>,
}

impl CallPriority {
    pub(crate) fn raise() -> Self {
        let previous = if SCOPES.get() == 0 {
            raise_current()
        } else {
            None
        };
        Self { previous }
    }
}

impl Drop for CallPriority {
    fn drop(&mut self) {
        if let Some(previous) = self.previous {
            restore_current(previous);
        }
    }
}

/// Keeps the current thread's priority raised for a run of hooks; see
/// [`ModHost::hook_scope`](crate::ModHost::hook_scope). Neither `Send` nor
/// `Sync`: it belongs to the thread that created it. Scopes may nest; drop them
/// in reverse order of creation.
pub struct HookScope {
    _priority: CallPriority,
    _thread_bound: PhantomData<*const ()>,
}

impl HookScope {
    pub(crate) fn enter() -> Self {
        let priority = CallPriority::raise();
        SCOPES.set(SCOPES.get() + 1);
        Self {
            _priority: priority,
            _thread_bound: PhantomData,
        }
    }
}

impl Drop for HookScope {
    fn drop(&mut self) {
        // The `_priority` field is dropped after this and restores the value.
        SCOPES.set(SCOPES.get() - 1);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn niceness() -> i32 {
        rustix::process::getpriority_process(None).expect("niceness")
    }

    /// Unprivileged runners cannot raise the priority; the niceness must then
    /// stay as it was, which these assertions cover too.
    #[test]
    fn a_call_and_a_scope_restore_the_niceness() {
        let before = niceness();
        drop(CallPriority::raise());
        assert_eq!(niceness(), before);

        let scope = HookScope::enter();
        let inside = niceness();
        let nested = HookScope::enter();
        drop(CallPriority::raise());
        assert_eq!(
            niceness(),
            inside,
            "a call inside a scope keeps its priority"
        );
        drop(nested);
        assert_eq!(niceness(), inside);
        drop(scope);
        assert_eq!(niceness(), before);
    }
}
