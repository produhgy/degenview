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
