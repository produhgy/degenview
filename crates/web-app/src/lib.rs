//! The browser build's module. It holds no code of its own: linking the app brings in its
//! `#[wasm_bindgen]` entry point, `start` (src/web), which the page calls.

// The browser build takes std from `degenview-web-std` (crates/web-std).
#[cfg(target_arch = "wasm32")]
extern crate degenview_web_std as std;

pub use degenview as app;
