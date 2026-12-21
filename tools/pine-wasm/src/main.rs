//! `pine-native <script.pine> [bars]`: the native side of the comparison; prints the same JSON the
//! browser build returns.

use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("usage: pine-native <script.pine> [bars]");
    let bar_count: usize = args.next().map_or(5_000, |n| n.parse().expect("a bar count"));
    let source = std::fs::read_to_string(&path).expect("a readable script");
    let bars = pine_wasm::synthetic_bars(bar_count, 60_000);
    let origin = Instant::now();
    let report = pine_wasm::run(&source, &bars, || origin.elapsed().as_secs_f64() * 1000.0);
    println!("{}", serde_json::to_string(&report).unwrap());
}
