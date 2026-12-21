//! Waiting on a word of shared memory: `memory.atomic.wait32` on a worker, a spin on the main
//! thread (where the browser traps on a wait). Every blocking primitive here is built on these
//! two functions, so the main-thread rule lives in one place.

use core::arch::wasm32::{memory_atomic_notify, memory_atomic_wait32};
use std::panic::Location;
use std::sync::atomic::{AtomicI32, Ordering};

use crate::spin;
use crate::time::{Duration, Instant};

/// Waits while `word` holds `expected`, at most `timeout` (forever with `None`). Returns false
/// when the time ran out. Spurious returns are allowed; callers check their condition again.
#[track_caller]
pub(crate) fn wait(word: &AtomicI32, expected: i32, timeout: Option<Duration>) -> bool {
    wait_at(word, expected, timeout, Location::caller())
}

pub(crate) fn wait_at(
    word: &AtomicI32,
    expected: i32,
    timeout: Option<Duration>,
    caller: &'static Location<'static>,
) -> bool {
    if crate::web::is_main_thread() {
        let deadline = timeout.map(|t| Instant::now() + t);
        let started = Instant::now();
        loop {
            if word.load(Ordering::Acquire) != expected {
                spin::waited(caller, started);
                return true;
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                spin::waited(caller, started);
                return false;
            }
            core::hint::spin_loop();
        }
    }
    let nanos = match timeout {
        None => -1,
        Some(t) => i64::try_from(t.as_nanos()).unwrap_or(i64::MAX),
    };
    // SAFETY: `AtomicI32` has the layout of `i32` and the memory is the module's shared memory.
    let woke = unsafe { memory_atomic_wait32(word.as_ptr(), expected, nanos) };
    woke != 2
}

/// Wakes up to `count` waiters on `word`.
pub(crate) fn wake(word: &AtomicI32, count: u32) {
    // SAFETY: as in `wait`.
    unsafe {
        memory_atomic_notify(word.as_ptr(), count);
    }
}

/// Sleeps the calling thread (spins on the main thread).
#[track_caller]
pub(crate) fn sleep(dur: Duration) {
    let caller = Location::caller();
    let deadline = Instant::now() + dur;
    let never = AtomicI32::new(0);
    loop {
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        wait_at(&never, 0, Some(deadline - now), caller);
    }
}
