//! `std` for DegenView's browser build.
//!
//! A crate root opts in with one line:
//!
//! ```ignore
//! #[cfg(target_arch = "wasm32")]
//! extern crate degenview_web_std as std;
//! ```
//!
//! Every `std::` and `::std::` path in that crate then resolves here. This crate re-exports all of
//! `std` and replaces only what `wasm32-unknown-unknown` lacks or cannot do on a browser's main
//! thread:
//!
//! - [`thread`]: `spawn` and `Builder` on Web Workers that share the module's memory, `sleep`,
//!   `available_parallelism`, and [`thread::spawn_async`] for a thread that lives on its JS event
//!   loop (sockets, IndexedDB).
//! - [`time`]: `Instant` and `SystemTime` from the page's clock (`performance.now()` against
//!   `timeOrigin`, so instants agree across workers; `Date.now()`), the types egui uses on wasm.
//! - [`sync`]: `Mutex`, `RwLock`, `Condvar`, `Barrier` and `mpsc` that never trap on the main
//!   thread. A browser forbids blocking there (`memory.atomic.wait` traps), so a wait on the main
//!   thread spins instead and logs a rate-limited console warning naming the caller. Each warning
//!   is a frame that waited: move that wait off the frame.
//!
//! Everything else (`collections`, `fmt`, `io`, atomics, `Arc`, `OnceLock`, `thread_local!`, the
//! prelude and macros) is the real `std`. On every other target this crate is `pub use std::*;`.

// The wasm build is always a nightly one (it rebuilds std with atomics), so it may use the
// wasm wait/notify intrinsics.
#![cfg_attr(target_arch = "wasm32", feature(stdarch_wasm_atomic_wait))]

#[cfg(not(target_arch = "wasm32"))]
pub use std::*;

#[cfg(target_arch = "wasm32")]
pub use std::*;

#[cfg(target_arch = "wasm32")]
#[path = "wasm/sync/mod.rs"]
pub mod sync;
#[cfg(target_arch = "wasm32")]
#[path = "wasm/thread.rs"]
pub mod thread;
#[cfg(target_arch = "wasm32")]
#[path = "wasm/time.rs"]
pub mod time;
#[cfg(target_arch = "wasm32")]
#[path = "wasm/web.rs"]
pub mod web;

#[cfg(target_arch = "wasm32")]
#[path = "wasm/futex.rs"]
mod futex;
#[cfg(target_arch = "wasm32")]
#[path = "wasm/pool.rs"]
mod pool;
#[cfg(target_arch = "wasm32")]
#[path = "wasm/spin.rs"]
mod spin;

/// The real `std` time types, which the facade's `time` replaces. Third-party crates and `std::fs`
/// still hand these out (a file's modified time, a crate's `Instant` parameter), so a caller that
/// receives one converts it (`real_time::to_page_time`).
#[cfg(target_arch = "wasm32")]
pub mod real_time {
    pub use std::time::{Instant, SystemTime, UNIX_EPOCH};

    /// The same moment as the page's `SystemTime`. `std::fs` never succeeds in a page, so this is
    /// reached only through crates that build their own times.
    pub fn to_page_time(time: SystemTime) -> crate::time::SystemTime {
        match time.duration_since(UNIX_EPOCH) {
            Ok(since) => crate::time::UNIX_EPOCH + since,
            Err(before) => crate::time::UNIX_EPOCH - before.duration(),
        }
    }
}

/// `std::env` with what panics on wasm32-unknown-unknown made harmless: `temp_dir` names a folder
/// (no file in a page opens anyway; std's own panics with "no filesystem on this platform").
#[cfg(target_arch = "wasm32")]
pub mod env {
    pub use std::env::*;

    pub fn temp_dir() -> std::path::PathBuf {
        std::path::PathBuf::from("/tmp")
    }
}

/// `std::process` with an `id` (std's panics: "no pids on this platform"). A page is one process.
#[cfg(target_arch = "wasm32")]
pub mod process {
    pub use std::process::*;

    pub fn id() -> u32 {
        1
    }
}
