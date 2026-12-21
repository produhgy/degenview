#!/usr/bin/env bash
# Builds the proof page into www/pkg. `./build.sh` (debug) or `./build.sh --release`.
set -euo pipefail
cd "$(dirname "$0")"
TOOLCHAIN=nightly-2026-12-21
PROFILE=debug; FLAGS=()
if [[ "${1:-}" == "--release" ]]; then PROFILE=release; FLAGS=(--release); fi
# Threads: shared memory needs atomics + bulk-memory; std must be rebuilt with them.
# The linker flags make the memory shared and imported, and export what wasm-bindgen's thread
# start-up needs (TLS); rustc does not add them by itself on wasm32-unknown-unknown.
export RUSTFLAGS='-C target-feature=+atomics,+bulk-memory,+mutable-globals --cfg getrandom_backend="wasm_js" -C link-arg=--shared-memory -C link-arg=--import-memory -C link-arg=--max-memory=1073741824 -C link-arg=--export=__wasm_init_tls -C link-arg=--export=__tls_size -C link-arg=--export=__tls_align -C link-arg=--export=__tls_base'
# C code linked into the module (none in the proof; SQLite in the app) must match.
export CFLAGS_wasm32_unknown_unknown='-matomics -mbulk-memory'
cargo +$TOOLCHAIN build -j "${JOBS:-2}" -p proof --target wasm32-unknown-unknown \
  -Z build-std=std,panic_abort "${FLAGS[@]}"
WASM=target/wasm32-unknown-unknown/$PROFILE/proof.wasm
rm -rf www/pkg
# --split-linked-modules: the worker script (link_to!) is written as a file under snippets/ instead
# of a blob, so relative URLs resolve against the site inside workers.
tools/bin/wasm-bindgen --target web --split-linked-modules --out-dir www/pkg "$WASM"
ls -l "$WASM" www/pkg/*.wasm
