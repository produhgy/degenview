// The browser build swaps the transports (`http`, `ws`) for the relay's and has no proxy, DNS
// over HTTPS or raw sockets: those modules are native only (docs/web-networking.md).
pub mod agent;
mod current;
pub mod dns;
#[cfg_attr(target_arch = "wasm32", path = "http_web.rs")]
pub mod http;
pub mod multipart;
pub mod proxy;
pub(in crate::service) mod rate_limit;
/// ureq's agents in the browser build, through the relay.
#[cfg(target_arch = "wasm32")]
mod relay_transport;
mod trust;
#[cfg_attr(target_arch = "wasm32", path = "ws_web.rs")]
pub(in crate::service) mod ws;
/// The native socket module, for the raw-socket items the browser transport re-exports (custom
/// streams dial through it and fail at run time: a page has no TCP).
#[cfg(target_arch = "wasm32")]
#[path = "ws.rs"]
mod ws_native;

/// For the live tests that route a socket through a proxy of their own.
#[cfg(test)]
pub(in crate::service) use current::apply_proxy as apply_proxy_for_test;
pub use current::{apply_doh, follow, init, proxy_status};
