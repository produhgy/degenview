//! `std::thread` on Web Workers. `spawn` and `Builder::spawn` hand the closure to a pool worker
//! that shares the module's memory (`std`'s own spawn fails on this target). `sleep` sleeps a
//! worker and spins the main thread. `spawn_async` gives a future a worker of its own, on its
//! event loop, for work that needs JS callbacks (WebSockets, IndexedDB, timers).
//!
//! `scope` runs its threads on pool workers too and waits for all of them before it returns.
//!
//! A thread's name is not shown by `thread::current().name()` (it is the worker's name in the browser's tools only
//! for `spawn_async`). A panic aborts its worker (this target has no unwinding); its handle's
//! `join` then returns `Err`.

pub use std::thread::*;

use std::any::Any;
use std::fmt;
use std::marker::PhantomData;
use std::future::Future;
use std::io;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, OnceLock};

use crate::futex;
use crate::pool;
use crate::sync::Mutex;
use crate::time::Duration;

const RUNNING: i32 = 0;
const FINISHED: i32 = 1;
const PANICKED: i32 = 2;
/// A scoped thread that panicked and whose handle was joined: its scope does not panic for it.
const PANIC_JOINED: i32 = 3;

struct Packet<T> {
    state: AtomicI32,
    result: Mutex<Option<T>>,
    thread: OnceLock<Thread>,
}

impl<T> Packet<T> {
    fn new() -> Arc<Self> {
        Arc::new(Self { state: AtomicI32::new(RUNNING), result: Mutex::new(None), thread: OnceLock::new() })
    }

    fn finish(&self, value: T) {
        *self.result.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(value);
        self.state.store(FINISHED, Ordering::Release);
        futex::wake(&self.state, u32::MAX);
    }

    fn panicked(&self) {
        self.state.store(PANICKED, Ordering::Release);
        futex::wake(&self.state, u32::MAX);
    }
}

/// An owned permission to join a thread, as `std::thread::JoinHandle`.
pub struct JoinHandle<T> {
    packet: Arc<Packet<T>>,
}

impl<T> JoinHandle<T> {
    /// Waits for the thread to end (spins on the main thread) and returns its result, or `Err`
    /// when it panicked.
    #[track_caller]
    pub fn join(self) -> Result<T> {
        loop {
            match self.packet.state.load(Ordering::Acquire) {
                RUNNING => {
                    futex::wait(&self.packet.state, RUNNING, None);
                }
                FINISHED => {
                    let value = self
                        .packet
                        .result
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take()
                        .expect("a finished thread left its result");
                    return Ok(value);
                }
                _ => {
                    let payload: Box<dyn Any + Send> = Box::new("the thread panicked");
                    return Err(payload);
                }
            }
        }
    }

    pub fn is_finished(&self) -> bool {
        self.packet.state.load(Ordering::Acquire) != RUNNING
    }

    /// The thread's handle. Waits until the worker has picked the thread up.
    #[track_caller]
    pub fn thread(&self) -> &Thread {
        loop {
            if let Some(thread) = self.packet.thread.get() {
                return thread;
            }
            futex::sleep(Duration::from_micros(100));
        }
    }
}

impl<T> fmt::Debug for JoinHandle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JoinHandle").finish_non_exhaustive()
    }
}

/// Thread factory, as `std::thread::Builder`. The name and stack size are accepted; workers share
/// one stack size (`web::set_thread_stack_size`) and names are not shown.
#[derive(Debug, Default)]
pub struct Builder {
    name: Option<String>,
    stack_size: Option<usize>,
}

impl Builder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn name(mut self, name: String) -> Self {
        self.name = Some(name);
        self
    }

    pub fn stack_size(mut self, size: usize) -> Self {
        self.stack_size = Some(size);
        self
    }

    pub fn spawn<F, T>(self, f: F) -> io::Result<JoinHandle<T>>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        let packet = Packet::new();
        let running = Arc::clone(&packet);
        let on_panic = Arc::clone(&packet);
        pool::submit(Box::new(move || {
            let _ = running.thread.set(current());
            let value = pool::while_running(Arc::new(move || on_panic.panicked()), f);
            running.finish(value);
        }));
        Ok(JoinHandle { packet })
    }
}

/// Spawns a thread, as `std::thread::spawn`.
pub fn spawn<F, T>(f: F) -> JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    Builder::new().spawn(f).expect("failed to spawn thread")
}

/// Spawns a thread that runs a future on its own worker's event loop: the place for work that
/// waits on JS callbacks (WebSockets, IndexedDB, timers) and so must never block. The worker
/// closes when the future ends. `f` runs on that worker, so the future may hold JS values.
pub fn spawn_async<F, Fut>(f: F) -> JoinHandle<Fut::Output>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future + 'static,
    Fut::Output: Send + 'static,
{
    let packet = Packet::new();
    let running = Arc::clone(&packet);
    let on_panic = Arc::clone(&packet);
    pool::submit_async(Box::new(move || {
        let _ = running.thread.set(current());
        let mark: Arc<dyn Fn() + Send + Sync> = Arc::new(move || on_panic.panicked());
        let future = pool::while_running(Arc::clone(&mark), f);
        Box::pin(async move {
            let value = PanicMarked { inner: future, on_panic: mark }.await;
            running.finish(value);
        })
    }));
    JoinHandle { packet }
}

/// Runs `inner`, with the panic mark set during each poll, and finishes the packet.
struct PanicMarked<Fut> {
    inner: Fut,
    on_panic: Arc<dyn Fn() + Send + Sync>,
}

impl<Fut: Future> Future for PanicMarked<Fut> {
    type Output = Fut::Output;
    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Fut::Output> {
        // SAFETY: `inner` is never moved out of the pinned struct.
        let this = unsafe { self.get_unchecked_mut() };
        let inner = unsafe { std::pin::Pin::new_unchecked(&mut this.inner) };
        pool::while_running(Arc::clone(&this.on_panic), || inner.poll(cx))
    }
}

/// Puts the calling thread to sleep (a worker waits; the main thread spins and warns).
#[track_caller]
pub fn sleep(dur: Duration) {
    futex::sleep(dur);
}

/// The number of threads the machine runs at once (`navigator.hardwareConcurrency`).
pub fn available_parallelism() -> io::Result<NonZeroUsize> {
    let navigator = js_sys::Reflect::get(&js_sys::global(), &"navigator".into())
        .map_err(|_| io::Error::new(io::ErrorKind::Unsupported, "no navigator"))?;
    let count = js_sys::Reflect::get(&navigator, &"hardwareConcurrency".into())
        .ok()
        .and_then(|value| value.as_f64())
        .unwrap_or(1.0) as usize;
    NonZeroUsize::new(count).ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "no count"))
}

/// Something a scope waits for: a spawned thread's packet.
trait Pending: Send + Sync {
    /// Waits for the thread to end; true when it panicked.
    fn wait(&self) -> bool;
}

impl<T: Send> Pending for Packet<T> {
    fn wait(&self) -> bool {
        loop {
            match self.state.load(Ordering::Acquire) {
                RUNNING => {
                    futex::wait(&self.state, RUNNING, None);
                }
                PANICKED => return true,
                _ => return false,
            }
        }
    }
}

/// A scope to spawn threads that borrow from the caller, as `std::thread::Scope`.
pub struct Scope<'scope, 'env: 'scope> {
    /// The scope's threads, lifetime erased; `scope` waits for each before it returns.
    pending: Mutex<Vec<Arc<dyn Pending>>>,
    scope: PhantomData<&'scope mut &'scope ()>,
    env: PhantomData<&'env mut &'env ()>,
}

/// An owned permission to join a scoped thread, as `std::thread::ScopedJoinHandle`.
pub struct ScopedJoinHandle<'scope, T> {
    packet: Arc<Packet<T>>,
    scope: PhantomData<&'scope ()>,
}

impl<'scope, T> ScopedJoinHandle<'scope, T> {
    /// Waits for the thread to end and returns its result, or `Err` when it panicked.
    #[track_caller]
    pub fn join(self) -> Result<T> {
        let packet = Arc::clone(&self.packet);
        let result = JoinHandle { packet: self.packet }.join();
        if result.is_err() {
            packet.state.store(PANIC_JOINED, Ordering::Release);
        }
        result
    }

    pub fn is_finished(&self) -> bool {
        self.packet.state.load(Ordering::Acquire) != RUNNING
    }
}

impl<T> fmt::Debug for ScopedJoinHandle<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScopedJoinHandle").finish_non_exhaustive()
    }
}

impl<'scope, 'env> Scope<'scope, 'env> {
    /// Spawns a thread that may borrow anything that outlives the scope.
    pub fn spawn<F, T>(&'scope self, f: F) -> ScopedJoinHandle<'scope, T>
    where
        F: FnOnce() -> T + Send + 'scope,
        T: Send + 'scope,
    {
        let packet: Arc<Packet<T>> = Packet::new();
        let running = Arc::clone(&packet);
        let on_panic = Arc::clone(&packet);
        let job: Box<dyn FnOnce() + Send + 'scope> = Box::new(move || {
            let _ = running.thread.set(current());
            let mark: Arc<dyn Fn() + Send + Sync + 'scope> = Arc::new(move || on_panic.panicked());
            // SAFETY: the mark is dropped before the job returns, and `scope` waits for the job.
            let mark: Arc<dyn Fn() + Send + Sync> = unsafe { std::mem::transmute(mark) };
            let value = pool::while_running(mark, f);
            running.finish(value);
        });
        // SAFETY: `scope` does not return until this job has finished or panicked, so nothing it
        // borrows (all of it outlives `'scope`) is gone while it runs.
        let job: Box<dyn FnOnce() + Send + 'static> = unsafe { std::mem::transmute(job) };
        let pending: Arc<dyn Pending + 'scope> = packet.clone();
        // SAFETY: as for the job; the scope drops these after waiting.
        let pending: Arc<dyn Pending> = unsafe { std::mem::transmute(pending) };
        self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(pending);
        pool::submit(job);
        ScopedJoinHandle { packet, scope: PhantomData }
    }
}

impl fmt::Debug for Scope<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scope").finish_non_exhaustive()
    }
}

/// Creates a scope for spawning threads that borrow from the caller, as `std::thread::scope`.
/// Every thread spawned in it has ended when it returns; a thread that panicked and was not
/// joined makes it panic.
#[track_caller]
pub fn scope<'env, F, T>(f: F) -> T
where
    F: for<'scope> FnOnce(&'scope Scope<'scope, 'env>) -> T,
{
    let scope = Scope { pending: Mutex::new(Vec::new()), scope: PhantomData, env: PhantomData };
    let result = f(&scope);
    let pending = std::mem::take(&mut *scope.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    let mut panicked = false;
    for thread in pending {
        panicked |= thread.wait();
    }
    if panicked {
        panic!("a scoped thread panicked");
    }
    result
}
