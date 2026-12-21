//! `std::sync::mpsc` rebuilt on this crate's waits. `std`'s channel cannot be used as it is: its
//! senders take an internal `std` mutex to wake a receiver, which waits in `memory.atomic.wait32`
//! when contended, and that traps on the main thread; and its timed receive reads
//! `std::time::Instant`, which panics on this target. The error types are `std`'s.
//!
//! One queue under a [`Mutex`], two counters in shared memory to wait on: `pushed` (a receiver
//! waits for it) and `taken` (a full sync sender waits for it). A worker sleeps on a counter; the
//! main thread spins and leaves a warning, as everywhere in this crate.

use std::collections::VecDeque;
use std::fmt;
use std::panic::Location;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::Arc;

pub use std::sync::mpsc::{RecvError, RecvTimeoutError, SendError, TryRecvError, TrySendError};

use super::Mutex;
use crate::futex;
use crate::time::{Duration, Instant};

struct Shared<T> {
    queue: Mutex<VecDeque<T>>,
    /// `None`: unbounded. `Some(0)`: a rendezvous channel, whose send waits for its value to be taken.
    bound: Option<usize>,
    pushed: AtomicI32,
    taken: AtomicI32,
    senders: AtomicUsize,
    receiver: AtomicBool,
    /// Values ever taken, for a rendezvous sender to see its own taken.
    taken_total: AtomicUsize,
    pushed_total: AtomicUsize,
}

impl<T> Shared<T> {
    fn new(bound: Option<usize>) -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(VecDeque::new()),
            bound,
            pushed: AtomicI32::new(0),
            taken: AtomicI32::new(0),
            senders: AtomicUsize::new(1),
            receiver: AtomicBool::new(true),
            taken_total: AtomicUsize::new(0),
            pushed_total: AtomicUsize::new(0),
        })
    }

    fn queue(&self, caller: &'static Location<'static>) -> super::MutexGuard<'_, VecDeque<T>> {
        self.queue.lock_at(caller).unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn bump(counter: &AtomicI32) {
        counter.fetch_add(1, Ordering::Release);
        futex::wake(counter, u32::MAX);
    }

    /// Pushes `value`; returns its position in the stream of values ever pushed.
    fn push(&self, mut queue: super::MutexGuard<'_, VecDeque<T>>, value: T) -> usize {
        queue.push_back(value);
        let ticket = self.pushed_total.fetch_add(1, Ordering::AcqRel);
        drop(queue);
        Self::bump(&self.pushed);
        ticket
    }

    fn try_take(&self, caller: &'static Location<'static>) -> Result<T, TryRecvError> {
        let mut queue = self.queue(caller);
        match queue.pop_front() {
            Some(value) => {
                self.taken_total.fetch_add(1, Ordering::AcqRel);
                drop(queue);
                Self::bump(&self.taken);
                Ok(value)
            }
            None if self.senders.load(Ordering::Acquire) == 0 => Err(TryRecvError::Disconnected),
            None => Err(TryRecvError::Empty),
        }
    }

    fn send(&self, value: T, blocking: bool, caller: &'static Location<'static>) -> Result<(), TrySendError<T>> {
        loop {
            if !self.receiver.load(Ordering::Acquire) {
                return Err(TrySendError::Disconnected(value));
            }
            let seen = self.taken.load(Ordering::Acquire);
            let queue = self.queue(caller);
            let room = match self.bound {
                None => true,
                Some(0) => queue.is_empty(),
                Some(bound) => queue.len() < bound,
            };
            if room {
                let ticket = self.push(queue, value);
                if self.bound == Some(0) && blocking {
                    // A rendezvous: wait until this value is taken, or the receiver is gone.
                    while self.taken_total.load(Ordering::Acquire) <= ticket
                        && self.receiver.load(Ordering::Acquire)
                    {
                        let seen = self.taken.load(Ordering::Acquire);
                        if self.taken_total.load(Ordering::Acquire) > ticket {
                            break;
                        }
                        futex::wait_at(&self.taken, seen, Some(Duration::from_millis(50)), caller);
                    }
                }
                return Ok(());
            }
            drop(queue);
            if !blocking {
                return Err(TrySendError::Full(value));
            }
            futex::wait_at(&self.taken, seen, Some(Duration::from_millis(50)), caller);
        }
    }

    fn recv(&self, deadline: Option<Instant>, caller: &'static Location<'static>) -> Result<T, RecvTimeoutError> {
        loop {
            let seen = self.pushed.load(Ordering::Acquire);
            match self.try_take(caller) {
                Ok(value) => return Ok(value),
                Err(TryRecvError::Disconnected) => return Err(RecvTimeoutError::Disconnected),
                Err(TryRecvError::Empty) => {}
            }
            let timeout = match deadline {
                None => None,
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(RecvTimeoutError::Timeout);
                    }
                    Some(deadline - now)
                }
            };
            futex::wait_at(&self.pushed, seen, timeout, caller);
        }
    }
}

pub fn channel<T>() -> (Sender<T>, Receiver<T>) {
    let shared = Shared::new(None);
    (Sender { shared: Arc::clone(&shared) }, Receiver { shared })
}

pub fn sync_channel<T>(bound: usize) -> (SyncSender<T>, Receiver<T>) {
    let shared = Shared::new(Some(bound));
    (SyncSender { shared: Arc::clone(&shared) }, Receiver { shared })
}

pub struct Sender<T> {
    shared: Arc<Shared<T>>,
}

pub struct SyncSender<T> {
    shared: Arc<Shared<T>>,
}

pub struct Receiver<T> {
    shared: Arc<Shared<T>>,
}

// The values cross threads through the queue; the handles are as `Send` as `std`'s.
unsafe impl<T: Send> Send for Sender<T> {}
unsafe impl<T: Send> Sync for Sender<T> {}
unsafe impl<T: Send> Send for SyncSender<T> {}
unsafe impl<T: Send> Sync for SyncSender<T> {}
unsafe impl<T: Send> Send for Receiver<T> {}

impl<T> Sender<T> {
    #[track_caller]
    pub fn send(&self, value: T) -> Result<(), SendError<T>> {
        self.shared.send(value, true, Location::caller()).map_err(|error| match error {
            TrySendError::Full(value) | TrySendError::Disconnected(value) => SendError(value),
        })
    }
}

impl<T> SyncSender<T> {
    #[track_caller]
    pub fn send(&self, value: T) -> Result<(), SendError<T>> {
        self.shared.send(value, true, Location::caller()).map_err(|error| match error {
            TrySendError::Full(value) | TrySendError::Disconnected(value) => SendError(value),
        })
    }

    #[track_caller]
    pub fn try_send(&self, value: T) -> Result<(), TrySendError<T>> {
        self.shared.send(value, false, Location::caller())
    }
}

impl<T> Receiver<T> {
    #[track_caller]
    pub fn recv(&self) -> Result<T, RecvError> {
        self.shared.recv(None, Location::caller()).map_err(|_| RecvError)
    }

    #[track_caller]
    pub fn try_recv(&self) -> Result<T, TryRecvError> {
        self.shared.try_take(Location::caller())
    }

    #[track_caller]
    pub fn recv_timeout(&self, timeout: Duration) -> Result<T, RecvTimeoutError> {
        let deadline = Instant::now().checked_add(timeout);
        self.shared.recv(deadline, Location::caller())
    }

    pub fn iter(&self) -> Iter<'_, T> {
        Iter { receiver: self }
    }

    pub fn try_iter(&self) -> TryIter<'_, T> {
        TryIter { receiver: self }
    }
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        self.shared.senders.fetch_add(1, Ordering::AcqRel);
        Self { shared: Arc::clone(&self.shared) }
    }
}

impl<T> Clone for SyncSender<T> {
    fn clone(&self) -> Self {
        self.shared.senders.fetch_add(1, Ordering::AcqRel);
        Self { shared: Arc::clone(&self.shared) }
    }
}

fn sender_gone<T>(shared: &Shared<T>) {
    if shared.senders.fetch_sub(1, Ordering::AcqRel) == 1 {
        Shared::<T>::bump(&shared.pushed);
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        sender_gone(&self.shared);
    }
}

impl<T> Drop for SyncSender<T> {
    fn drop(&mut self) {
        sender_gone(&self.shared);
    }
}

impl<T> Drop for Receiver<T> {
    fn drop(&mut self) {
        self.shared.receiver.store(false, Ordering::Release);
        Shared::<T>::bump(&self.shared.taken);
    }
}

pub struct Iter<'a, T: 'a> {
    receiver: &'a Receiver<T>,
}

pub struct TryIter<'a, T: 'a> {
    receiver: &'a Receiver<T>,
}

pub struct IntoIter<T> {
    receiver: Receiver<T>,
}

impl<T> Iterator for Iter<'_, T> {
    type Item = T;
    #[track_caller]
    fn next(&mut self) -> Option<T> {
        self.receiver.recv().ok()
    }
}

impl<T> Iterator for TryIter<'_, T> {
    type Item = T;
    fn next(&mut self) -> Option<T> {
        self.receiver.try_recv().ok()
    }
}

impl<T> Iterator for IntoIter<T> {
    type Item = T;
    fn next(&mut self) -> Option<T> {
        self.receiver.recv().ok()
    }
}

impl<'a, T> IntoIterator for &'a Receiver<T> {
    type Item = T;
    type IntoIter = Iter<'a, T>;
    fn into_iter(self) -> Iter<'a, T> {
        self.iter()
    }
}

impl<T> IntoIterator for Receiver<T> {
    type Item = T;
    type IntoIter = IntoIter<T>;
    fn into_iter(self) -> IntoIter<T> {
        IntoIter { receiver: self }
    }
}

impl<T> fmt::Debug for Sender<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sender").finish_non_exhaustive()
    }
}

impl<T> fmt::Debug for SyncSender<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncSender").finish_non_exhaustive()
    }
}

impl<T> fmt::Debug for Receiver<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Receiver").finish_non_exhaustive()
    }
}
