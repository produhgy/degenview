# degenview-web-std and its browser proof

`web-std/` is the std facade of the DegenView browser build (contract: `CONTRACT.md` in the
project's `degenview-web/` folder). `proof/` is an eframe page that exercises it in headless
Chrome. Status (2026-12-21): all 19 checks pass, in debug, release and wasm-opt builds, on WebGPU
and on the WebGL2 fallback (Chrome for Testing 158.0.8127.88, headless, SwiftShader).

## Use

At the root of every crate of the web build:

```rust
#[cfg(target_arch = "wasm32")]
extern crate degenview_web_std as std;
```

and in its `Cargo.toml` (it is a pure `pub use std::*;` on native targets, so it can be an
unconditional dependency):

```toml
degenview-web-std = { path = "crates/web-std" }
```

At start-up, on the page's thread, before eframe: `degenview_web_std::web::init(4).await;`
(optional; it pre-starts workers). For repaints from workers:
`degenview_web_std::web::on_repaint_request(move || ctx.request_repaint())` once, then any thread
calls `degenview_web_std::web::request_repaint()`.

## Toolchain and flags (all required)

- `nightly-2026-12-21` (rustc 1.103.0-nightly 47a8f579a 2026-12-20), `rust-src`, target
  `wasm32-unknown-unknown`: `rust-toolchain-web.toml`. Nightly because std is rebuilt
  (`-Z build-std=std,panic_abort`) and the crate uses `feature(stdarch_wasm_atomic_wait)`.
- `RUSTFLAGS`:
  `-C target-feature=+atomics,+bulk-memory,+mutable-globals --cfg getrandom_backend="wasm_js"
  -C link-arg=--shared-memory -C link-arg=--import-memory -C link-arg=--max-memory=1073741824
  -C link-arg=--export=__wasm_init_tls -C link-arg=--export=__tls_size
  -C link-arg=--export=__tls_align -C link-arg=--export=__tls_base`.
  Without the link args, rustc links an unshared, exported memory and wasm-bindgen emits
  single-threaded glue (a worker then fails with "#<Memory> could not be cloned").
  `RUSTFLAGS` replaces `.cargo/config.toml` rustflags, so it must repeat any flag set there.
- C code linked in (SQLite): `CFLAGS_wasm32_unknown_unknown='-matomics -mbulk-memory'`.
- `wasm-bindgen 0.2.129 --target web --split-linked-modules`. The split flag writes the worker
  script (`link_to!`) as a file under `snippets/`; without it the worker is a `blob:` URL, and
  relative URLs (`fetch("/ping")`, XHR to `/relay/...`) fail inside workers ("Invalid URL").
- Serve with `Cross-Origin-Opener-Policy: same-origin` and
  `Cross-Origin-Embedder-Policy: require-corp`; `snippets/**/worker.js` must be served
  same-origin like the glue.

`build.sh [--release]`, `serve.mjs [port]` (www/ with the headers, plus `/ping`), `test.mjs [port]
[--gl]` (puppeteer-core in `tools/node`; writes `logs/browser.log` and `logs/screenshot.png`).

## Public API (wasm32; everything else is std)

- `thread`: `spawn`, `Builder { new, name, stack_size, spawn }`, `JoinHandle { join, is_finished,
  thread }`, `sleep`, `available_parallelism` (`navigator.hardwareConcurrency`), and
  `spawn_async(|| async { .. }) -> JoinHandle<T>` (a worker of its own on its event loop; closes
  when the future ends; the future may hold JS values). Rest re-exported from std.
- `time`: `Instant`, `SystemTime`, `SystemTimeError`, `UNIX_EPOCH` from `web-time` 1.1
  (`timeOrigin + performance.now()`, comparable across workers; ~120–300 ns per `Instant::now`
  in debug). `Duration` and the rest are std's.
- `sync`: `Mutex` + own `MutexGuard`, `RwLock` (guards are std's), `Condvar` + own
  `WaitTimeoutResult`, `Barrier` + own `BarrierWaitResult`, `mpsc` (own channel; `channel`,
  `sync_channel` incl. bound 0, `Sender`, `SyncSender`, `Receiver` with `recv`, `try_recv`,
  `recv_timeout`, `iter`, `try_iter`, `into_iter`; error types are std's). `const fn new` for
  `Mutex`, `RwLock`, `Condvar`, `Barrier` (statics work). Atomics, `Arc`, `Weak`, `Once`,
  `OnceLock`, `LazyLock`, `PoisonError`, `TryLockError`, `LockResult` are std's.
- `web`: `is_main_thread()`, `cross_origin_isolated()`, `init(workers).await`,
  `set_thread_stack_size(bytes)` (default 4 MiB, multiple of 64 KiB), `worker_counts()`,
  `request_repaint()` (any thread), `on_repaint_request(callback)` (page thread, once;
  `Atomics.waitAsync`, 16 ms timer fallback).

Design: a spawned thread is a job for a pool of module Web Workers sharing the memory; an idle
worker is claimed, else a new one starts (even while the main thread spins: verified). Waits use
`memory.atomic.wait32/notify` on workers; on the main thread they spin and log at most one console
warning a second naming the caller (`#[track_caller]`), only when a wait reached 1 ms.

## Sizes of the proof (eframe + wgpu + egui, no app code)

| Build | `proof_bg.wasm` | gzip -9 |
| --- | --- | --- |
| debug | 52.7 MB | — |
| release (`opt-level = "z"`, fat LTO, 1 CGU) | 12.0 MB | 2.83 MB |
| release + `wasm-opt -Oz` (binaryen 123 from npm, JS build: 7 min) | 7.06 MB | 2.32 MB |

A debug build is over Cloudflare's 25 MiB per-asset limit; deploy release builds only.

## Limits and known gaps

- `thread::scope`/`Scope` are std's and fail to spawn on this target.
- `thread::current().name()` is `None` in spawned threads (`Builder::name` is accepted, ignored).
- Panics abort the worker (no unwinding). `join` returns `Err` via a chained panic hook installed
  at the first spawn; locks the dead thread held stay held. A panic on the main thread kills the app.
- `Once`, `OnceLock`, `LazyLock` and every `std::sync` lock used inside third-party crates or std
  itself (e.g. the stdout lock) still trap if the main thread finds them contended.
- `MutexGuard` is this crate's type, and `SystemTime`/`Instant` are `web-time`'s: code that hands
  them to a third-party API expecting std's types will not compile on wasm and needs a conversion
  at that call site.
- `sync_channel(0)`'s `try_send` succeeds when the queue is empty, not only when a receiver waits.
- Verified only in headless Chrome 158 (SwiftShader). Firefox and Safari untested.
