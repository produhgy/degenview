use std::fmt;
use std::panic::Location;
use std::sync::{LockResult, RwLockReadGuard, RwLockWriteGuard, TryLockError, TryLockResult};

use crate::spin;
use crate::time::Instant;

/// `std::sync::RwLock`, but `read` and `write` on the main thread spin instead of trapping. The
/// guards are `std`'s.
#[derive(Default)]
pub struct RwLock<T: ?Sized> {
    inner: std::sync::RwLock<T>,
}

impl<T> RwLock<T> {
    pub const fn new(value: T) -> Self {
        Self { inner: std::sync::RwLock::new(value) }
    }

    pub fn into_inner(self) -> LockResult<T> {
        self.inner.into_inner()
    }
}

impl<T: ?Sized> RwLock<T> {
    #[track_caller]
    pub fn read(&self) -> LockResult<RwLockReadGuard<'_, T>> {
        let caller = Location::caller();
        acquire(caller, || self.inner.try_read(), || self.inner.read())
    }

    #[track_caller]
    pub fn write(&self) -> LockResult<RwLockWriteGuard<'_, T>> {
        let caller = Location::caller();
        acquire(caller, || self.inner.try_write(), || self.inner.write())
    }

    pub fn try_read(&self) -> TryLockResult<RwLockReadGuard<'_, T>> {
        self.inner.try_read()
    }

    pub fn try_write(&self) -> TryLockResult<RwLockWriteGuard<'_, T>> {
        self.inner.try_write()
    }

    pub fn is_poisoned(&self) -> bool {
        self.inner.is_poisoned()
    }

    pub fn clear_poison(&self) {
        self.inner.clear_poison();
    }

    pub fn get_mut(&mut self) -> LockResult<&mut T> {
        self.inner.get_mut()
    }
}

fn acquire<G>(
    caller: &'static Location<'static>,
    try_take: impl Fn() -> TryLockResult<G>,
    take: impl FnOnce() -> LockResult<G>,
) -> LockResult<G> {
    match try_take() {
        Ok(guard) => return Ok(guard),
        Err(TryLockError::Poisoned(poisoned)) => return Err(poisoned),
        Err(TryLockError::WouldBlock) => {}
    }
    if !crate::web::is_main_thread() {
        return take();
    }
    let started = Instant::now();
    loop {
        match try_take() {
            Ok(guard) => {
                spin::waited(caller, started);
                return Ok(guard);
            }
            Err(TryLockError::Poisoned(poisoned)) => {
                spin::waited(caller, started);
                return Err(poisoned);
            }
            Err(TryLockError::WouldBlock) => core::hint::spin_loop(),
        }
    }
}

impl<T> From<T> for RwLock<T> {
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

impl<T: ?Sized + fmt::Debug> fmt::Debug for RwLock<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}
