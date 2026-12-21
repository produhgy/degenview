// The browser build swaps the transports (`http`, `ws`) for the relay's and has no proxy, DNS
// over HTTPS or raw sockets: those modules are native only (docs/web-networking.md).
#[cfg(not(target_arch = "wasm32"))]
pub mod agent;
#[cfg(not(target_arch = "wasm32"))]
mod current;
#[cfg(not(target_arch = "wasm32"))]
pub mod dns;
#[cfg_attr(target_arch = "wasm32", path = "http_web.rs")]
pub mod http;
#[cfg(not(target_arch = "wasm32"))]
pub mod multipart;
#[cfg(not(target_arch = "wasm32"))]
pub mod proxy;
pub(in crate::service) mod rate_limit;
#[cfg(not(target_arch = "wasm32"))]
mod trust;
#[cfg_attr(target_arch = "wasm32", path = "ws_web.rs")]
pub(in crate::service) mod ws;

/// For the live tests that route a socket through a proxy of their own.
#[cfg(test)]
pub(in crate::service) use current::apply_proxy as apply_proxy_for_test;
#[cfg(not(target_arch = "wasm32"))]
pub use current::{apply_doh, follow, init, proxy_status};
