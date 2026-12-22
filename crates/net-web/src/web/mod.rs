//! The browser glue: XHR for the `Http` port, browser WebSockets for the feeds, a clock, and a
//! non-blocking `fetch` for code that runs on the page's event loop. Compiled for `wasm32` only.
//!
//! # Threads
//!
//! A browser WebSocket delivers its messages on the event loop of the thread that opened it, and a
//! thread blocked in a feed's loop runs no event loop. So every socket is opened and read on one
//! *host* thread, the one [`init`] was called on (the page's), and a [`WebLink`] on any thread
//! talks to it through two queues: commands in, events out. The host empties the commands every
//! 10 ms from a timer, and at once when the link is on the host itself. That makes the blocking
//! `feed::run*` work in a Web Worker and [`spawn_feed`] work on the page with no threads at all.

pub mod fetch;
mod socket;
pub mod xhr;

pub use socket::{FeedHandle, WebDialer, WebLink, spawn_feed};
pub use xhr::Xhr;

use crate::credentials::{RelayCredentials, RelayKeys};
use crate::http::WebHttp;
use crate::relay::RelayConfig;
use degenview_market::ports::clock::Clock;
use std::sync::OnceLock;

static CONFIG: OnceLock<RelayConfig> = OnceLock::new();

/// Sets where the relay is and makes this thread the socket host. Call it once, on the page's main
/// thread, before any venue asks. A second call is ignored.
pub fn init(config: RelayConfig) {
    if CONFIG.set(config).is_ok() {
        socket::become_host();
    }
}

/// The relay settings [`init`] was given (the page's origin and no token, before it was called).
pub fn config() -> RelayConfig {
    CONFIG.get().cloned().unwrap_or_default()
}

/// The `Http` port for a `MarketContext`.
pub fn web_http() -> WebHttp<Xhr> {
    WebHttp::new(config(), Xhr)
}

/// The `Socket` port for a `MarketContext`.
pub fn web_socket() -> crate::ask::WebSocketAsk<WebDialer> {
    crate::ask::WebSocketAsk::new(WebDialer)
}

/// Asks the relay which keys it holds (`GET /relay/config`) and tells
/// [`RelayCredentials::shared`]. A relay that cannot be asked holds none, as far as the app is
/// told. Await it at start, after [`init`] and before the first venue asks.
pub async fn load_relay_keys() -> RelayKeys {
    let config = config();
    let mut headers = Vec::new();
    if let Some(token) = &config.token {
        headers.push(("x-relay-token".to_owned(), token.clone()));
    }
    let keys = fetch::request(fetch::FetchRequest {
        method: "GET".to_owned(),
        url: format!("{}/relay/config", config.base_url),
        headers,
        body: None,
    })
    .await
    .ok()
    .filter(|response| response.status == 200)
    .and_then(|response| serde_json::from_str::<RelayKeys>(&response.body).ok())
    .unwrap_or_default();
    crate::credentials::set_relay_keys(keys.clone());
    keys
}

/// The `Credentials` port for a `MarketContext`.
pub fn web_credentials() -> RelayCredentials {
    RelayCredentials::shared()
}

/// The wall clock, from `Date.now()` (std's `SystemTime` panics on wasm32-unknown-unknown).
pub struct WebClock;

impl Clock for WebClock {
    fn now_ms(&self) -> i64 {
        js_sys::Date::now() as i64
    }
}
