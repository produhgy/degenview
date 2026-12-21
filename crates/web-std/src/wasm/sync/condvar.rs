use std::fmt;
use std::panic::Location;
use std::sync::LockResult;
use std::sync::atomic::{AtomicI32, Ordering};

use super::MutexGuard;
use crate::futex;
use crate::time::{Duration, Instant};

/// A condition variable over a counter in shared memory: a waiter reads the counter, lets its
/// mutex go and waits for the counter to move; `notify_*` moves it and wakes. A worker sleeps in
/// `memory.atomic.wait32`; the main thread spins. Spurious wake-ups happen, as `std` allows.
#[derive(Default)]
pub struct Condvar {
    sequence: AtomicI32,
}

/// Whether a timed wait ended because its time ran out.
#[derive(Debug, PartialEq, Eq, Copy, Clone)]
pub struct WaitTimeoutResult(bool);

impl WaitTimeoutResult {
    pub fn timed_out(&self) -> bool {
        self.0
    }
}

impl Condvar {
    pub const fn new() -> Self {
        Self { sequence: AtomicI32::new(0) }
    }

    #[track_caller]
    pub fn wait<'a, T: ?Sized>(&self, guard: MutexGuard<'a, T>) -> LockResult<MutexGuard<'a, T>> {
        let caller = Location::caller();
        self.wait_for(guard, None, caller).map(|(guard, _)| guard).map_err(map_poison)
    }

    #[track_caller]
    pub fn wait_while<'a, T: ?Sized, F: FnMut(&mut T) -> bool>(
        &self,
        mut guard: MutexGuard<'a, T>,
        mut condition: F,
    ) -> LockResult<MutexGuard<'a, T>> {
        let caller = Location::caller();
        while condition(&mut *guard) {
            guard = match self.wait_for(guard, None, caller) {
                Ok((guard, _)) => guard,
                Err(poisoned) => return Err(map_poison(poisoned)),
            };
        }
        Ok(guard)
    }

    #[track_caller]
    pub fn wait_timeout<'a, T: ?Sized>(
        &self,
        guard: MutexGuard<'a, T>,
        dur: Duration,
    ) -> LockResult<(MutexGuard<'a, T>, WaitTimeoutResult)> {
        let caller = Location::caller();
        self.wait_for(guard, Some(dur), caller)
            .map(|(guard, woke)| (guard, WaitTimeoutResult(!woke)))
            .map_err(|poisoned| {
                let (guard, woke) = poisoned.into_inner();
                std::sync::PoisonError::new((guard, WaitTimeoutResult(!woke)))
            })
    }

    #[track_caller]
    pub fn wait_timeout_while<'a, T: ?Sized, F: FnMut(&mut T) -> bool>(
        &self,
        mut guard: MutexGuard<'a, T>,
        dur: Duration,
        mut condition: F,
    ) -> LockResult<(MutexGuard<'a, T>, WaitTimeoutResult)> {
        let caller = Location::caller();
        let deadline = Instant::now() + dur;
        loop {
            if !condition(&mut *guard) {
                return Ok((guard, WaitTimeoutResult(false)));
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok((guard, WaitTimeoutResult(true)));
            }
            guard = match self.wait_for(guard, Some(deadline - now), caller) {
                Ok((guard, _)) => guard,
                Err(poisoned) => {
                    let (guard, _) = poisoned.into_inner();
                    return Err(std::sync::PoisonError::new((guard, WaitTimeoutResult(false))));
                }
            };
        }
    }

    pub fn notify_one(&self) {
        self.sequence.fetch_add(1, Ordering::Release);
        futex::wake(&self.sequence, 1);
    }

    pub fn notify_all(&self) {
        self.sequence.fetch_add(1, Ordering::Release);
        futex::wake(&self.sequence, u32::MAX);
    }

    /// Lets the mutex go, waits for a notification (or the time), and takes the mutex again.
    /// The bool is whether it woke before the time ran out.
    fn wait_for<'a, T: ?Sized>(
        &self,
        guard: MutexGuard<'a, T>,
        timeout: Option<Duration>,
        caller: &'static Location<'static>,
    ) -> LockResult<(MutexGuard<'a, T>, bool)> {
        let seen = self.sequence.load(Ordering::Acquire);
        let mutex = guard.mutex;
        drop(guard);
        let woke = futex::wait_at(&self.sequence, seen, timeout, caller);
        match mutex.lock_at(caller) {
            Ok(guard) => Ok((guard, woke)),
            Err(poisoned) => Err(std::sync::PoisonError::new((poisoned.into_inner(), woke))),
        }
    }
}

fn map_poison<'a, T: ?Sized>(
    poisoned: std::sync::PoisonError<(MutexGuard<'a, T>, bool)>,
) -> std::sync::PoisonError<MutexGuard<'a, T>> {
    std::sync::PoisonError::new(poisoned.into_inner().0)
}

impl fmt::Debug for Condvar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Condvar").finish_non_exhaustive()
    }
}
