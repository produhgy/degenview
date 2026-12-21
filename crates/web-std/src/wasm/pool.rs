//! Web Workers that share the module's memory, kept as a pool: a thread is a job handed to an
//! idle worker, or to a new one when none is idle. A worker whose job ends waits for the next.
//! Workers start from `worker.js` (a file of the site, so relative URLs work inside it), which
//! imports the page's wasm-bindgen glue (`import.meta.url`, sent in the first message) and
//! instantiates the same module on the same memory.

use std::cell::{OnceCell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Once};

use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use crate::futex;
use crate::sync::Mutex;

pub(crate) type Job = Box<dyn FnOnce() + Send + 'static>;
pub(crate) type AsyncJob = Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = ()>>> + Send + 'static>;

static QUEUE: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());
/// Moves on every submitted job; idle workers wait on it.
static SUBMITTED: AtomicI32 = AtomicI32::new(0);
/// Workers waiting for a job and not yet claimed by a submit.
static IDLE: AtomicUsize = AtomicUsize::new(0);
static STARTED: AtomicUsize = AtomicUsize::new(0);
static STACK_SIZE: AtomicUsize = AtomicUsize::new(4 << 20);

pub(crate) fn set_stack_size(bytes: usize) {
    assert!(bytes > 0 && bytes % 65_536 == 0, "a thread stack is a whole number of 64 KiB pages");
    STACK_SIZE.store(bytes, Ordering::Relaxed);
}

pub(crate) fn counts() -> (usize, usize) {
    (STARTED.load(Ordering::Relaxed), IDLE.load(Ordering::Relaxed))
}

/// Runs `job` on a worker: an idle one if there is one, else a new one.
pub(crate) fn submit(job: Job) {
    install_panic_hook();
    QUEUE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push_back(job);
    SUBMITTED.fetch_add(1, Ordering::Release);
    let mut idle = IDLE.load(Ordering::Acquire);
    let claimed = loop {
        if idle == 0 {
            break false;
        }
        match IDLE.compare_exchange_weak(idle, idle - 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => break true,
            Err(now) => idle = now,
        }
    };
    if claimed {
        futex::wake(&SUBMITTED, 1);
    } else {
        start_worker(Kind::Pool, 0);
    }
}

/// Runs `job`'s future on a worker of its own, which lives on its event loop until the future
/// ends and then closes.
pub(crate) fn submit_async(job: AsyncJob) {
    install_panic_hook();
    let job = Box::into_raw(Box::new(job)) as u32;
    start_worker(Kind::Async, job);
}

pub(crate) async fn prewarm(workers: usize) {
    let target = IDLE.load(Ordering::Acquire) + workers;
    for _ in 0..workers {
        start_worker(Kind::Pool, 0);
    }
    while IDLE.load(Ordering::Acquire) < target {
        let _ = wasm_bindgen_futures::JsFuture::from(crate::web::sleep_ms(2.0)).await;
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Pool,
    Async,
}

fn start_worker(kind: Kind, job: u32) {
    STARTED.fetch_add(1, Ordering::Relaxed);
    let options = web_sys::WorkerOptions::new();
    options.set_type(web_sys::WorkerType::Module);
    options.set_name(match kind {
        Kind::Pool => "degenview-thread",
        Kind::Async => "degenview-async-thread",
    });
    let worker = SCRIPT_URL
        .with(|url| web_sys::Worker::new_with_options(url.get_or_init(script_url), &options))
        .expect("the browser refused a worker");
    let on_error = Closure::<dyn FnMut(web_sys::ErrorEvent)>::new(|event: web_sys::ErrorEvent| {
        web_sys::console::error_1(
            &format!("degenview-web-std: a worker stopped: {}", event.message()).into(),
        );
    });
    worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    on_error.forget();

    let message = js_sys::Object::new();
    let set = |key: &str, value: &JsValue| {
        js_sys::Reflect::set(&message, &key.into(), value).expect("a plain object takes keys");
    };
    set("glue", &JsValue::from(GLUE_URL.with(String::clone)));
    set("module", &wasm_bindgen::module());
    set("memory", &wasm_bindgen::memory());
    set("stack", &JsValue::from(STACK_SIZE.load(Ordering::Relaxed) as u32));
    set("kind", &JsValue::from(match kind {
        Kind::Pool => "pool",
        Kind::Async => "async",
    }));
    set("job", &JsValue::from(job));
    worker.post_message(&message).expect("a worker takes a message");
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(thread_local_v2, js_namespace = ["import", "meta"], js_name = url)]
    static GLUE_URL: String;
}

thread_local! {
    static SCRIPT_URL: OnceCell<String> = const { OnceCell::new() };
}

fn script_url() -> String {
    wasm_bindgen::link_to!(module = "/src/wasm/worker.js")
}

/// A pool worker's life: take jobs, run them, wait when there are none. Never returns.
#[doc(hidden)]
#[wasm_bindgen]
pub fn __degenview_web_std_pool_entry() {
    crate::web::mark_worker();
    loop {
        let seen = SUBMITTED.load(Ordering::Acquire);
        let job = QUEUE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pop_front();
        match job {
            Some(job) => job(),
            None => {
                IDLE.fetch_add(1, Ordering::AcqRel);
                futex::wait(&SUBMITTED, seen, None);
            }
        }
    }
}

#[doc(hidden)]
#[wasm_bindgen]
pub fn __degenview_web_std_async_entry(job: u32) -> js_sys::Promise {
    crate::web::mark_worker();
    // SAFETY: `submit_async` leaked exactly this box and hands its address to one worker.
    let job = unsafe { Box::from_raw(job as *mut AsyncJob) };
    let future = job();
    wasm_bindgen_futures::future_to_promise(async move {
        future.await;
        Ok(JsValue::UNDEFINED)
    })
}

thread_local! {
    /// What to do if this thread panics: mark the running thread's handle, so `join` returns
    /// `Err` instead of waiting for a worker that has stopped (panics abort on this target).
    static ON_PANIC: RefCell<Option<Arc<dyn Fn() + Send + Sync>>> = const { RefCell::new(None) };
}

pub(crate) fn while_running<R>(on_panic: Arc<dyn Fn() + Send + Sync>, run: impl FnOnce() -> R) -> R {
    ON_PANIC.with(|slot| *slot.borrow_mut() = Some(on_panic));
    let result = run();
    ON_PANIC.with(|slot| *slot.borrow_mut() = None);
    result
}

fn install_panic_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if let Ok(slot) = ON_PANIC.try_with(|slot| slot.borrow().clone()) {
                if let Some(mark) = slot {
                    mark();
                }
            }
            web_sys::console::error_1(&format!("panicked: {info}").into());
            previous(info);
        }));
    });
}
