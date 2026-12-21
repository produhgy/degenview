# pine-wasm

Runs DegenView's Pine engine (`crates/pine`) in WebAssembly and natively, with the same synthetic
bars and the same JSON report, so the two builds can be compared bit for bit (`output_digest` is a
hash of the whole output's `Debug` text). Not part of the workspace or the app.

    cargo build --release                                   # pine-native <script.pine> [bars]
    cargo build --release --target wasm32-unknown-unknown --lib
    wasm-bindgen --target nodejs --out-dir pkg-node target/wasm32-unknown-unknown/release/pine_wasm.wasm
    wasm-bindgen --target web    --out-dir web/pkg  target/wasm32-unknown-unknown/release/pine_wasm.wasm
    node compare.mjs pkg-node/pine_wasm.js target/release/pine-native <dir of .pine files> 5000

`web/index.html` is a page with an editor, a plot and `?batch=1` (runs `web/scripts.json`).

In the browser, std's `Instant::now` panics. Until the shared web std facade lands, build from the
local `web/pine-clock-standin` branch, which reads the clock through `web-time`.
