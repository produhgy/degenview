//! Runs a Pine script over bars and reports what it drew, identically on every target: the browser
//! build (`run_script`, through wasm-bindgen) and the native `pine-native` binary print the same
//! JSON for the same script, so any difference between the two builds shows up as a diff.

use std::collections::HashMap;

use degenview_market_core::Kline;
use degenview_pine::compiler::program::SymbolInfo;
use degenview_pine::compiler::{self, LibraryResolver};
use degenview_pine::runtime::session::{RunError, Session};
use degenview_pine::runtime::support::{SecurityDataProvider, SecurityKey};
use degenview_pine::{DiagnosticSeverity, Limits};
use serde::Serialize;

#[derive(Serialize)]
pub struct Plot {
    pub title: Option<String>,
    pub values: Vec<Option<f64>>,
}

#[derive(Serialize)]
pub struct Report {
    pub status: String,
    pub diagnostics: Vec<String>,
    pub bar_count: usize,
    /// FNV-1a of the whole output's `Debug` text: every plot value, colour, label, table cell,
    /// alert and trade. Equal digests mean the two runs drew the same thing, bit for bit.
    pub output_digest: String,
    pub counts: HashMap<&'static str, usize>,
    pub plots: Vec<Plot>,
    pub elapsed_ms: f64,
}

struct NoLibraries;
impl LibraryResolver for NoLibraries {
    fn source_for_library(&self, _path: &str) -> Option<String> {
        None
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn random(seed: u64) -> impl FnMut() -> f64 {
    let mut state = seed;
    move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn walk(seed: u64, start_ms: i64, interval_ms: i64, count: usize) -> Vec<Kline> {
    let mut next = random(seed);
    let mut close = 100.0;
    (0..count)
        .map(|index| {
            let open_time = start_ms + index as i64 * interval_ms;
            let open = close;
            close = (open * (1.0 + (next() - 0.5) * 0.04)).max(1.0);
            Kline {
                open_time,
                close_time: open_time + interval_ms,
                open,
                high: open.max(close) * (1.0 + next() * 0.01),
                low: open.min(close) * (1.0 - next() * 0.01),
                close,
                volume: 100.0 + next() * 900.0,
            }
        })
        .collect()
}

/// A deterministic random walk: the same bars on every machine and target.
pub fn synthetic_bars(count: usize, interval_ms: i64) -> Vec<Kline> {
    walk(0x2545_F491_4F6C_DD1D, 1_700_000_000_000, interval_ms, count)
}

/// `request.security` answers with a random walk of its own per symbol and timeframe.
struct SyntheticSecurity {
    start_ms: i64,
    end_ms: i64,
}
impl SecurityDataProvider for SyntheticSecurity {
    fn candles(&self, key: &SecurityKey) -> Option<Vec<Kline>> {
        let interval_ms = (key.interval * 1000.0) as i64;
        if interval_ms <= 0 {
            return None;
        }
        let start = self.start_ms - 500 * interval_ms;
        let count = ((self.end_ms - start) / interval_ms + 1) as usize;
        Some(walk(fnv(key.symbol.as_bytes()), start, interval_ms, count))
    }
}

fn limits() -> Limits {
    Limits {
        deadline_seconds: 120.0,
        ..Limits::default()
    }
}

/// Compiles and runs `source` over `bars` with default inputs, on a BINANCE:BTCUSDT chart.
pub fn run(source: &str, bars: &[Kline], now_ms: impl Fn() -> f64) -> Report {
    let started = now_ms();
    let mut report = Report {
        status: "ok".to_owned(),
        diagnostics: Vec::new(),
        bar_count: bars.len(),
        output_digest: String::new(),
        counts: HashMap::new(),
        plots: Vec::new(),
        elapsed_ms: 0.0,
    };
    let program = compiler::compile(source, limits(), &NoLibraries);
    report.diagnostics = program
        .diagnostics
        .iter()
        .map(|d| format!("{:?} {} {}", d.severity, d.code, d.message))
        .collect();
    if program
        .diagnostics
        .iter()
        .any(|d| d.severity == DiagnosticSeverity::Error)
    {
        report.status = "compile-error".to_owned();
        report.elapsed_ms = now_ms() - started;
        return report;
    }
    let symbol = SymbolInfo {
        ticker: "BTCUSDT".to_owned(),
        ticker_id: "BINANCE:BTCUSDT".to_owned(),
        currency: "USD".to_owned(),
        kind: "crypto".to_owned(),
        base_currency: Some("BTC".to_owned()),
        ..SymbolInfo::default()
    };
    let security = SyntheticSecurity {
        start_ms: bars.first().map_or(0, |bar| bar.open_time),
        end_ms: bars.last().map_or(0, |bar| bar.open_time),
    };
    let mut session = Session::new(
        program,
        HashMap::new(),
        limits(),
        Some(0.01),
        symbol,
        Some(Box::new(security)),
        None,
    );
    match session.load_history(bars, None, None) {
        Ok(_) => {
            let output = session.output();
            report.output_digest = format!("{:016x}", fnv(format!("{output:?}").as_bytes()));
            for (name, count) in [
                ("plots", output.plots.len()),
                ("markers", output.markers.len()),
                ("backgrounds", output.backgrounds.len()),
                ("fills", output.fills.len()),
                ("lines", output.lines.len()),
                ("labels", output.labels.len()),
                ("boxes", output.boxes.len()),
                ("tables", output.tables.len()),
                ("alerts", output.alerts.len()),
                (
                    "trades",
                    output
                        .strategy
                        .as_ref()
                        .map_or(0, |s| s.trades.len() + s.open_trades.len()),
                ),
            ] {
                report.counts.insert(name, count);
            }
            report.plots = output
                .plots
                .iter()
                .map(|plot| Plot {
                    title: plot.title.clone(),
                    values: plot.values.clone(),
                })
                .collect();
        }
        Err(RunError::Script(diagnostic)) => {
            report.status = "runtime-error".to_owned();
            report
                .diagnostics
                .push(format!("Error {} {}", diagnostic.code, diagnostic.message));
        }
        Err(RunError::Rejection) => report.status = "rejected".to_owned(),
    }
    report.elapsed_ms = now_ms() - started;
    report
}

#[cfg(target_arch = "wasm32")]
mod web {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = Date)]
        fn now() -> f64;
    }

    /// Runs `source` over `bar_count` synthetic one-minute bars and returns the report as JSON.
    #[wasm_bindgen]
    pub fn run_script(source: &str, bar_count: usize) -> String {
        let bars = super::synthetic_bars(bar_count, 60_000);
        serde_json::to_string(&super::run(source, &bars, now)).unwrap()
    }
}
