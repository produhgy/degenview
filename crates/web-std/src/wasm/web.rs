//! What the browser build needs beyond `std`: which thread this is, the worker pool's start-up,
//! and repaint requests that any thread can make.

use std::cell::Cell;
use std::sync::atomic::{AtomicI32, Ordering};

use wasm_bindgen::prelude::*;

thread_local! {
    static IS_WORKER: Cell<bool> = const { Cell::new(false) };
}

/// True on the page's own thread (the one eframe draws on), false on every worker this crate
/// started.
pub fn is_main_thread() -> bool {
    !IS_WORKER.with(Cell::get)
}

pub(crate) fn mark_worker() {
    IS_WORKER.with(|worker| worker.set(true));
}

/// Milliseconds on the wall clock, for coarse bookkeeping.
pub(crate) fn page_ms() -> f64 {
    js_sys::Date::now()
}

/// Whether the page is cross-origin isolated: shared memory, and so threads, need it
/// (`Cross-Origin-Opener-Policy: same-origin`, `Cross-Origin-Embedder-Policy: require-corp`).
pub fn cross_origin_isolated() -> bool {
    js_sys::Reflect::get(&js_sys::global(), &"crossOriginIsolated".into())
        .ok()
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

/// Starts `workers` pool workers and resolves once they are all waiting for work. Optional:
/// `thread::spawn` starts workers on demand. Starting a few first means the first spawns run at
/// once, without waiting for a worker script to load (which needs the main thread's event loop).
///
/// Call it on the page's thread, first: it also tells parking_lot (egui's locks) to spin there
/// rather than wait, which a page's main thread may not do.
pub async fn init(workers: usize) {
    if is_main_thread() {
        parking_lot_core::mark_main_thread();
    }
    crate::pool::prewarm(workers).await;
}

/// The stack each new worker gets, in bytes (a multiple of 64 KiB; default 4 MiB). Workers
/// already running keep theirs.
pub fn set_thread_stack_size(bytes: usize) {
    crate::pool::set_stack_size(bytes);
}

/// How many workers this crate has started, and how many of them wait for work.
pub fn worker_counts() -> (usize, usize) {
    crate::pool::counts()
}

static REPAINT: AtomicI32 = AtomicI32::new(0);

/// Asks the page's thread to repaint. Safe from any thread; requests made before the page's
/// thread wakes are folded into one.
pub fn request_repaint() {
    if REPAINT.swap(1, Ordering::AcqRel) == 0 {
        crate::futex::wake(&REPAINT, u32::MAX);
    }
}

/// Calls `on_request` on the page's thread, from its event loop, after each [`request_repaint`].
/// Call once, from the page's thread. Uses `Atomics.waitAsync`, or a 16 ms timer where the
/// browser lacks it.
pub fn on_repaint_request(mut on_request: impl FnMut() + 'static) {
    assert!(is_main_thread(), "on_repaint_request belongs on the page's thread");
    wasm_bindgen_futures::spawn_local(async move {
        let memory = wasm_bindgen::memory();
        let index = REPAINT.as_ptr() as u32 / 4;
        loop {
            if REPAINT.swap(0, Ordering::AcqRel) != 0 {
                on_request();
            }
            let _ = wasm_bindgen_futures::JsFuture::from(wait_async(&memory, index, 0)).await;
        }
    });
}

#[wasm_bindgen(inline_js = r#"
export function wait_async(memory, index, value) {
    const view = new Int32Array(memory.buffer);
    if (typeof Atomics.waitAsync === "function") {
        const result = Atomics.waitAsync(view, index, value);
        return result.async ? result.value : Promise.resolve(result.value);
    }
    return new Promise((resolve) => setTimeout(() => resolve("timed-out"), 16));
}

export function sleep_ms(ms) {
    return new Promise((resolve) => setTimeout(resolve, ms));
}
"#)]
extern "C" {
    fn wait_async(memory: &JsValue, index: u32, value: i32) -> js_sys::Promise;
    pub(crate) fn sleep_ms(ms: f64) -> js_sys::Promise;
}
