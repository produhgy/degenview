//! `std::sync` whose waits work on the browser's main thread. `Mutex`, `RwLock`, `Condvar`,
//! `Barrier` and `mpsc` are replaced; their error and result types are `std`'s
//! (`PoisonError`, `TryLockError`, `LockResult`, `mpsc::RecvError`, ...), except
//! `WaitTimeoutResult` and `BarrierWaitResult`, which `std` gives no way to build.
//! Atomics, `Arc`, `Weak`, `Once`, `OnceLock` and `LazyLock` are `std`'s.

pub use std::sync::*;

mod barrier;
mod condvar;
pub mod mpsc;
mod mutex;
mod rwlock;

pub use barrier::{Barrier, BarrierWaitResult};
pub use condvar::{Condvar, WaitTimeoutResult};
pub use mutex::{Mutex, MutexGuard};
pub use rwlock::RwLock;
