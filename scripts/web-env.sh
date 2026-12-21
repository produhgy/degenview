# Environment for the browser build (wasm32-unknown-unknown with threads). Source it:
#   . scripts/web-env.sh && cargo check $WEB_CARGO -p degenview --lib
# The flags are proven in tools/web-std-proof (crossOriginIsolated, workers, WebGPU/WebGL2).
export RUSTUP_TOOLCHAIN="$(sed -n 's/^channel = "\(.*\)"/\1/p' "$(dirname "${BASH_SOURCE[0]}")/../rust-toolchain-web.toml")"
export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS='-C target-feature=+atomics,+bulk-memory,+mutable-globals --cfg getrandom_backend="wasm_js" -C link-arg=--shared-memory -C link-arg=--import-memory -C link-arg=--max-memory=1073741824 -C link-arg=--export=__wasm_init_tls -C link-arg=--export=__tls_size -C link-arg=--export=__tls_align -C link-arg=--export=__tls_base'
export CFLAGS_wasm32_unknown_unknown='-matomics -mbulk-memory'
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target-web}"
WEB_CARGO="--target wasm32-unknown-unknown -Z build-std=std,panic_abort"
export WEB_CARGO
