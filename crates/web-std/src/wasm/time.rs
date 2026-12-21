//! `std::time` with the page's clocks. `std`'s own `Instant::now` and `SystemTime::now` panic on
//! `wasm32-unknown-unknown`; these are `web-time`'s, the same types egui and eframe use there.
//! `Instant` reads `performance.timeOrigin + performance.now()`, so instants taken on different
//! workers compare correctly. `Duration` and the rest are `std`'s.

pub use std::time::*;
pub use web_time::{Instant, SystemTime, SystemTimeError};

/// `SystemTime::UNIX_EPOCH`, as `std` also names it.
pub const UNIX_EPOCH: SystemTime = SystemTime::UNIX_EPOCH;
