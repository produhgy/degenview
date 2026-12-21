//! The warning a wait on the main thread leaves: at most one console line a second, naming the
//! latest caller, how many waits there were since the last line and the longest of them. Seconds
//! in which no wait reached a millisecond leave no line.

use std::panic::Location;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::time::Instant;

static WAITS: AtomicU32 = AtomicU32::new(0);
static LONGEST_MICROS: AtomicU64 = AtomicU64::new(0);
static LAST_WARNED_MS: AtomicU64 = AtomicU64::new(0);

/// Records a wait on the main thread that began at `started`.
pub(crate) fn waited(caller: &'static Location<'static>, started: Instant) {
    let micros = started.elapsed().as_micros() as u64;
    WAITS.fetch_add(1, Ordering::Relaxed);
    LONGEST_MICROS.fetch_max(micros, Ordering::Relaxed);
    let now_ms = crate::web::page_ms() as u64;
    let last = LAST_WARNED_MS.load(Ordering::Relaxed);
    if now_ms.saturating_sub(last) < 1_000
        || LAST_WARNED_MS
            .compare_exchange(last, now_ms, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    let count = WAITS.swap(0, Ordering::Relaxed);
    let longest = LONGEST_MICROS.swap(0, Ordering::Relaxed);
    if longest < 1_000 {
        // Only brief contention (under a millisecond) since the last line: not worth one.
        return;
    }
    web_sys::console::warn_1(
        &format!(
            "degenview-web-std: the main thread waited {count}× (longest {:.2} ms), latest at {caller}. \
             The browser cannot block this thread; move the wait off the frame.",
            longest as f64 / 1000.0
        )
        .into(),
    );
}
