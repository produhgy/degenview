//! What a chart is drawn from, under both the app's `model` and its Pine engine: the chart kinds
//! and the bars they construct (Heikin Ashi, Renko, Kagi, …), volume profiles, the trading-session
//! choice, and the `{{placeholder}}` text alerts render from a bar.
//!
//! The Pine engine reads these and nothing else of the app's domain, so the two never import each
//! other. Pure logic: no I/O, no drawing, no clock and no words for a person (the names are
//! `model::labels` in the app). Bars, timeframes, buckets and sources are in `degenview-market-core`.

// The browser build takes std from `degenview-web-std` (crates/web-std): threads, clocks and waits that work in a page.
#[cfg(target_arch = "wasm32")]
extern crate degenview_web_std as std;

pub mod alert_message;
pub mod kind;
pub mod session_choice;
pub mod synthetic;
pub mod volume_profile;

pub use kind::ChartKind;
