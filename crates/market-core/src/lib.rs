//! The pure types of a market: data sources, timeframes, candles and the buckets they fold into,
//! symbols, quotes, the order book, liquidations and taker flow. No I/O, no drawing, no words for a
//! person and no network, so the venues (`degenview-market`) and the app both stand on it.
//! docs/agent-guides/market-data.md.

// The browser build takes std from `degenview-web-std` (crates/web-std): threads, clocks and waits that work in a page.
#[cfg(target_arch = "wasm32")]
extern crate degenview_web_std as std;

pub mod calendar;
pub mod decimal;
pub mod depth;
pub mod exchange;
pub mod liquidation;
pub mod lock;
pub mod market;
pub mod news;
pub mod taker_flow;

pub use market::grammar::symbol::VenueSymbol;
pub use market::instrument::InstrumentId;
pub use market::kline::Kline;
pub use market::listing::Listing;
pub use market::pm_series::PmSeries;
pub use market::source::DataSource;
pub use market::timeframe::{Section, TimeUnit, Timeframe, TimeframeParseError};
