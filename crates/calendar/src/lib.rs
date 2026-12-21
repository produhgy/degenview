//! The economic calendar (CPI, rate decisions, payrolls) without its screens: what a release is,
//! which charts mark it, how the provider answers, when to ask it again, which bar a release sits
//! on and what the calendar panel lists. The app draws it and carries the requests
//! (`docs/economic-events.md`).

// The browser build takes std from `degenview-web-std` (crates/web-std): threads, clocks and waits that work in a page.
#[cfg(target_arch = "wasm32")]
extern crate degenview_web_std as std;

pub mod biquote;
pub mod concern;
pub mod placement;
pub mod refresh;
mod release;
pub mod week;

pub use release::{Country, EconomicEvent, Importance, Sector, Unit};

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    /// The pages could not be had; why, in the caller's words.
    #[error("{0}")]
    Fetch(String),
    #[error("the economic calendar answered something else")]
    Unreadable,
}
