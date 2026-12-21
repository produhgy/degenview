#!/usr/bin/env bash
# Builds the browser app into web/dist: `scripts/build-web.sh` (debug) or `--release`.
# Needs: the toolchain in rust-toolchain-web.toml (with rust-src), wasm-bindgen-cli 0.2.129
# (WASM_BINDGEN or on PATH), and for --release optionally wasm-opt (binaryen) on PATH.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/web-env.sh
PROFILE=web-dev; FLAGS=(--profile web-dev)
if [[ "${1:-}" == "--release" ]]; then PROFILE=release; FLAGS=(--release); fi
cargo build $WEB_CARGO -j "${JOBS:-4}" -p degenview-web-app "${FLAGS[@]}"
WASM="$CARGO_TARGET_DIR/wasm32-unknown-unknown/$PROFILE/degenview_web_app.wasm"
OUT=web/dist
rm -rf "$OUT" && mkdir -p "$OUT"
cp web/static/* "$OUT"/
[[ -f web/_headers ]] && cp web/_headers "$OUT"/_headers
# --split-linked-modules: worker scripts are files under snippets/, not blobs, so the relay's
# relative URLs resolve inside workers.
"${WASM_BINDGEN:-wasm-bindgen}" --target web --split-linked-modules --out-dir "$OUT/pkg" "$WASM"
if [[ "$PROFILE" == release ]] && command -v wasm-opt >/dev/null; then
  # Every feature rustc's wasm32 output uses (its defaults plus atomics) must be named here.
  wasm-opt -Oz --enable-threads --enable-bulk-memory --enable-mutable-globals \
    --enable-nontrapping-float-to-int --enable-sign-ext --enable-reference-types --enable-multivalue \
    "$OUT/pkg/degenview_web_app_bg.wasm" -o "$OUT/pkg/degenview_web_app_bg.wasm"
fi
# A content hash in the module's name, so a long cache never pairs an old page with a new binary.
HASH=$(sha256sum "$OUT/pkg/degenview_web_app_bg.wasm" | cut -c1-12)
mv "$OUT/pkg/degenview_web_app_bg.wasm" "$OUT/pkg/degenview_web_app_bg.$HASH.wasm"
sed -i "s/degenview_web_app_bg\.wasm/degenview_web_app_bg.$HASH.wasm/g" "$OUT/pkg/degenview_web_app.js"
ls -l "$OUT/pkg/"*.wasm
