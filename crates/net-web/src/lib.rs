//! DegenView's network in a browser.
//!
//! Upstream already keeps the network behind ports: every venue asks through
//! `degenview_market::ports::http::Http` and `ports::socket::Socket`, and every live feed is a
//! `venue::socket::Session` that the app's `service::net::ws` runs. A browser has no sockets of its
//! own, blocks cross-origin reads (CORS), hides `Set-Cookie`, and must not hold the user's API keys
//! in its memory. This crate supplies those same ports for a WebAssembly build:
//!
//! - [`http::WebHttp`]: the `Http` port. Each request is sent as one envelope to the Cloudflare
//!   Worker relay (`web/worker`), which asks the venue, fills in the keys it holds, and answers
//!   with the status, headers (cookies included) and body.
//! - [`feed`]: the same `run`, `run_frames`, `run_linked`, `run_changing` and `Changes` as the app's
//!   `service::net::ws`, on browser WebSockets, plus [`feed::Feed`], the state machine under them,
//!   for a host that drives it from a timer instead of a thread.
//! - [`ask::WebSocketAsk`]: the `Socket` port (one question, one answer).
//! - [`credentials::RelayCredentials`]: the `Credentials` port, answering placeholders that only
//!   the relay can fill in, so no key ever reaches the page.
//!
//! The logic is plain Rust tested on any target; `web` is the browser glue (XHR, WebSocket, a
//! timer) and is compiled for `wasm32` only. Call [`init`] once, on the page's main thread, before
//! any venue asks.

// The browser build takes std from `degenview-web-std` (crates/web-std): threads, clocks and waits that work in a page.
#[cfg(target_arch = "wasm32")]
extern crate degenview_web_std as std;

pub mod ask;
pub mod credentials;
pub mod feed;
pub mod h1;
pub mod http;
mod pace;
pub mod relay;
mod sleep;
mod spin;

#[cfg(target_arch = "wasm32")]
pub mod web;

#[cfg(target_arch = "wasm32")]
pub use web::{WebClock, fetch, init};

pub use relay::RelayConfig;
