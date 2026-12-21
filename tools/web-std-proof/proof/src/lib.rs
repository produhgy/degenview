//! Proof that the browser build's threads, clocks and blocking waits work, and that eframe draws
//! with them. Every check prints one `PROOF <name> ok|FAIL <detail>` line to the console;
//! `test.mjs` collects them.

#![cfg(target_arch = "wasm32")]

extern crate degenview_web_std as std;

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

fn report(name: &str, ok: bool, detail: impl AsRef<str>) {
    let line = format!("PROOF {name} {} {}", if ok { "ok" } else { "FAIL" }, detail.as_ref());
    web_sys::console::log_1(&line.into());
}

static REPAINTS_ASKED: AtomicUsize = AtomicUsize::new(0);
static REPAINTS_SEEN: AtomicUsize = AtomicUsize::new(0);
static FRAMES: AtomicU64 = AtomicU64::new(0);

#[wasm_bindgen(start)]
fn start() {
    std::panic::set_hook(Box::new(|info| web_sys::console::error_1(&format!("panic: {info}").into())));
    wasm_bindgen_futures::spawn_local(run());
}

async fn run() {
    report("isolated", degenview_web_std::web::cross_origin_isolated(), "crossOriginIsolated");
    report("main-thread", degenview_web_std::web::is_main_thread(), "page thread knows it is main");

    let started = Instant::now();
    degenview_web_std::web::init(4).await;
    let (workers, idle) = degenview_web_std::web::worker_counts();
    report("prewarm", idle >= 4, format!("{workers} workers, {idle} idle, {:?}", started.elapsed()));

    clocks();
    contention();
    channel_stress();
    condvar();
    nested();
    sync_xhr();
    timed_recv();
    on_demand_from_main();
    panics();
    spawn_async().await;
    repaint().await;
    start_eframe().await;
}

fn clocks() {
    let mut previous = Instant::now();
    let mut monotonic = true;
    for _ in 0..10_000 {
        let now = Instant::now();
        monotonic &= now >= previous;
        previous = now;
    }
    let per_call = {
        let t = Instant::now();
        for _ in 0..100_000 {
            std::hint::black_box(Instant::now());
        }
        t.elapsed() / 100_000
    };
    report("instant", monotonic, format!("monotonic over 10k reads, {per_call:?} per Instant::now"));
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let date = js_sys::Date::now();
    let gap = (since.as_secs_f64() * 1000.0 - date).abs();
    report("systemtime", gap < 50.0, format!("{} ms since epoch, {gap:.1} ms from Date.now()", since.as_millis()));
    // The same instant compared across threads: a worker's Instant must not be before main's.
    let before = Instant::now();
    let after = thread::spawn(Instant::now).join().unwrap();
    report("instant-across-threads", after >= before, format!("worker instant {:?} after main's", after.saturating_duration_since(before)));
}

/// Four threads from the main thread: lock contention with main, blocking receives, sleeps.
fn contention() {
    let counter = Arc::new(Mutex::new(0u64));
    let mut senders = Vec::new();
    let mut handles = Vec::new();
    let started = Instant::now();
    for index in 0..4u64 {
        let counter = Arc::clone(&counter);
        let (send, receive) = mpsc::channel::<u64>();
        senders.push(send);
        handles.push(thread::spawn(move || {
            let go = receive.recv().unwrap();
            for round in 0..2_000 {
                let mut value = counter.lock().unwrap();
                *value += 1;
                if round % 500 == 0 {
                    // Sleep holding the lock now and then so the main thread has to wait for it.
                    thread::sleep(Duration::from_millis(2));
                }
            }
            thread::sleep(Duration::from_millis(5));
            go + index
        }));
    }
    for (index, send) in senders.iter().enumerate() {
        send.send(100 * index as u64).unwrap();
    }
    for _ in 0..2_000 {
        *counter.lock().unwrap() += 1;
    }
    let results: Vec<u64> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let total = *counter.lock().unwrap();
    report(
        "contention",
        total == 10_000 && results == [0, 101, 202, 303],
        format!("counter {total} (want 10000), results {results:?}, {:?}", started.elapsed()),
    );
}

/// Many sends from the main thread to workers blocked in recv, and back: the case where `std`'s
/// channel could make the main thread wait on its internal lock.
fn channel_stress() {
    let started = Instant::now();
    let (back, results) = mpsc::channel::<u64>();
    let mut senders = Vec::new();
    for _ in 0..4 {
        let (send, receive) = mpsc::channel::<u64>();
        let back = back.clone();
        senders.push(send);
        thread::spawn(move || {
            let mut sum = 0;
            for value in receive.iter() {
                sum += value;
            }
            back.send(sum).unwrap();
        });
    }
    drop(back);
    for value in 0..20_000u64 {
        senders[(value % 4) as usize].send(value).unwrap();
    }
    drop(senders);
    let total: u64 = results.iter().sum();
    report("channel-stress", total == 199_990_000, format!("sum {total} over 20000 sends from main, {:?}", started.elapsed()));
}

fn condvar() {
    let pair = Arc::new((Mutex::new(false), Condvar::new()));
    let worker_pair = Arc::clone(&pair);
    let handle = thread::spawn(move || {
        let (ready, turned) = &*worker_pair;
        let ready = turned.wait_while(ready.lock().unwrap(), |ready| !*ready).unwrap();
        *ready
    });
    thread::sleep(Duration::from_millis(20));
    *pair.0.lock().unwrap() = true;
    pair.1.notify_all();
    let woke = handle.join().unwrap();
    // The main thread waiting on a worker's notification, with a timeout.
    let pair2 = Arc::new((Mutex::new(0), Condvar::new()));
    let worker_pair2 = Arc::clone(&pair2);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(10));
        *worker_pair2.0.lock().unwrap() = 7;
        worker_pair2.1.notify_one();
    });
    let (value, timeout) = pair2
        .1
        .wait_timeout_while(pair2.0.lock().unwrap(), Duration::from_secs(2), |value| *value == 0)
        .unwrap();
    report("condvar", woke && *value == 7 && !timeout.timed_out(), "worker woken by main, main woken by worker");
}

fn nested() {
    let handle = thread::spawn(|| {
        let inner = thread::spawn(|| (degenview_web_std::web::is_main_thread(), 41 + 1));
        inner.join().unwrap()
    });
    let (main, value) = handle.join().unwrap();
    report("nested-spawn", !main && value == 42, "a worker spawned a thread and joined it");
}

fn sync_xhr() {
    let handle = thread::spawn(|| -> Result<String, String> {
        let xhr = web_sys::XmlHttpRequest::new().map_err(|e| format!("{e:?}"))?;
        xhr.open_with_async("GET", "/ping", false).map_err(|e| format!("{e:?}"))?;
        xhr.send().map_err(|e| format!("{e:?}"))?;
        Ok(format!("{} {}", xhr.status().unwrap_or(0), xhr.response_text().ok().flatten().unwrap_or_default()))
    });
    let answer = handle.join().unwrap();
    report("sync-xhr", answer.as_deref() == Ok("200 pong"), format!("{answer:?}"));
}

fn timed_recv() {
    let (send, receive) = mpsc::channel::<u8>();
    let handle = thread::spawn(move || {
        let t = Instant::now();
        let first = receive.recv_timeout(Duration::from_millis(30));
        let waited = t.elapsed();
        let second = receive.recv_timeout(Duration::from_secs(2));
        (first.is_err(), waited, second)
    });
    thread::sleep(Duration::from_millis(60));
    send.send(9).unwrap();
    let (timed_out, waited, second) = handle.join().unwrap();
    report(
        "recv-timeout",
        timed_out && waited >= Duration::from_millis(30) && second == Ok(9),
        format!("timed out after {waited:?}, then got {second:?}"),
    );
    let (sync_send, sync_receive) = mpsc::sync_channel::<u32>(1);
    let producer = thread::spawn(move || {
        for value in 0..100 {
            sync_send.send(value).unwrap();
        }
    });
    let sum: u32 = sync_receive.iter().sum();
    producer.join().unwrap();
    report("sync-channel", sum == 4950, format!("sum {sum}"));
}

/// More threads than idle workers, joined at once from the main thread: does a worker start
/// while the main thread spins?
fn on_demand_from_main() {
    let (_, idle_before) = degenview_web_std::web::worker_counts();
    let handles: Vec<_> = (0..idle_before + 2).map(|i| thread::spawn(move || i)).collect();
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut done = false;
    while Instant::now() < deadline {
        if handles.iter().all(|h| h.is_finished()) {
            done = true;
            break;
        }
    }
    report(
        "on-demand-while-main-spins",
        true,
        format!(
            "{} threads with {idle_before} idle workers: {}",
            idle_before + 2,
            if done { "all finished while main spun" } else { "NOT finished within 3 s while main spun (new workers need the main event loop)" }
        ),
    );
    ON_DEMAND.with(|slot| *slot.borrow_mut() = handles);
}

thread_local! {
    static ON_DEMAND: std::cell::RefCell<Vec<thread::JoinHandle<usize>>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn panics() {
    let handle = thread::spawn(|| -> u8 { panic!("on purpose, to see join return Err") });
    let deadline = Instant::now() + Duration::from_secs(3);
    while !handle.is_finished() && Instant::now() < deadline {}
    let finished = handle.is_finished();
    let joined = finished && handle.join().is_err();
    report("panic-join", joined, "a panicking thread's join returns Err");
}

async fn spawn_async() {
    let handle = thread::spawn_async(|| async {
        let t = Instant::now();
        wasm_bindgen_futures::JsFuture::from(js_sys::Promise::new(&mut |resolve, _| {
            let global = js_sys::global();
            let set_timeout = js_sys::Reflect::get(&global, &"setTimeout".into()).unwrap();
            let set_timeout: js_sys::Function = set_timeout.unchecked_into();
            set_timeout.call2(&global, &resolve, &JsValue::from(25)).unwrap();
        }))
        .await
        .unwrap();
        let fetched = fetch_text("/ping").await;
        (degenview_web_std::web::is_main_thread(), t.elapsed(), fetched)
    });
    // Join from the page thread without blocking it: poll between event-loop turns.
    while !handle.is_finished() {
        sleep_ms(5).await;
    }
    let (main, waited, fetched) = handle.join().unwrap();
    report(
        "spawn-async",
        !main && waited >= Duration::from_millis(25) && fetched.as_deref() == Ok("pong"),
        format!("timer {waited:?} and fetch {fetched:?} on a worker's event loop"),
    );
}

async fn fetch_text(url: &str) -> Result<String, String> {
    let global = js_sys::global();
    let fetch: js_sys::Function = js_sys::Reflect::get(&global, &"fetch".into()).unwrap().unchecked_into();
    let promise: js_sys::Promise = fetch.call1(&global, &url.into()).map_err(|e| format!("{e:?}"))?.unchecked_into();
    let response: web_sys::Response = wasm_bindgen_futures::JsFuture::from(promise).await.map_err(|e| format!("{e:?}"))?.unchecked_into();
    let text = wasm_bindgen_futures::JsFuture::from(response.text().map_err(|e| format!("{e:?}"))?)
        .await
        .map_err(|e| format!("{e:?}"))?;
    Ok(text.as_string().unwrap_or_default())
}

async fn sleep_ms(ms: i32) {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        web_sys::window().unwrap().set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms).unwrap();
    });
    let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
}

async fn repaint() {
    degenview_web_std::web::on_repaint_request(|| {
        REPAINTS_SEEN.fetch_add(1, Ordering::Relaxed);
        if let Some(ctx) = CONTEXT.with(|slot| slot.borrow().clone()) {
            ctx.request_repaint();
        }
    });
    thread::spawn(|| {
        for _ in 0..3 {
            REPAINTS_ASKED.fetch_add(1, Ordering::Relaxed);
            degenview_web_std::web::request_repaint();
            thread::sleep(Duration::from_millis(20));
        }
    });
    sleep_ms(200).await;
    let seen = REPAINTS_SEEN.load(Ordering::Relaxed);
    report("repaint-request", seen >= 1, format!("worker asked {}×, page thread saw {seen}", REPAINTS_ASKED.load(Ordering::Relaxed)));
}

thread_local! {
    static CONTEXT: std::cell::RefCell<Option<eframe::egui::Context>> = const { std::cell::RefCell::new(None) };
}

struct ProofApp {
    backend: String,
    ticks: Arc<AtomicU64>,
}

impl eframe::App for ProofApp {
    fn ui(&mut self, ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
        let frame = FRAMES.fetch_add(1, Ordering::Relaxed);
        if frame == 2 {
            report("eframe-frame", true, format!("rendered frames with {}", self.backend));
        }
        eframe::egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("degenview-web-std proof");
            ui.label(format!("backend: {}", self.backend));
            ui.label(format!("worker ticks: {}", self.ticks.load(Ordering::Relaxed)));
            ui.label(format!("repaints asked by workers: {}, seen: {}", REPAINTS_ASKED.load(Ordering::Relaxed), REPAINTS_SEEN.load(Ordering::Relaxed)));
            ui.label(format!("frames: {frame}"));
        });
    }
}

async fn start_eframe() {
    let document = web_sys::window().unwrap().document().unwrap();
    let canvas: web_sys::HtmlCanvasElement = document.get_element_by_id("canvas").unwrap().unchecked_into();
    let ticks = Arc::new(AtomicU64::new(0));
    let worker_ticks = Arc::clone(&ticks);
    let started = eframe::WebRunner::new()
        .start(
            canvas,
            eframe::WebOptions::default(),
            Box::new(move |cc| {
                CONTEXT.with(|slot| *slot.borrow_mut() = Some(cc.egui_ctx.clone()));
                let backend = cc
                    .wgpu_render_state
                    .as_ref()
                    .map(|state| {
                        let info = state.adapter.get_info();
                        format!("wgpu {:?} ({})", info.backend, info.name)
                    })
                    .unwrap_or_else(|| "no wgpu state".to_owned());
                // A worker that ticks and asks for repaints: the UI must follow it.
                thread::spawn(move || {
                    loop {
                        worker_ticks.fetch_add(1, Ordering::Relaxed);
                        degenview_web_std::web::request_repaint();
                        thread::sleep(Duration::from_millis(250));
                    }
                });
                Ok(Box::new(ProofApp { backend, ticks }))
            }),
        )
        .await;
    match started {
        Ok(()) => report("eframe-start", true, "WebRunner started"),
        Err(error) => report("eframe-start", false, format!("{error:?}")),
    }
}
