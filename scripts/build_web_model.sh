#!/bin/sh
# Build the Hub's in-browser model evaluator and copy it into cadpad-frontend.
# Run it after kernel or document changes, then commit the file there.
set -eu
cd "$(dirname "$0")/.."
frontend=${1:-../cadpad-frontend}
destination="$frontend/app/marketplace/evaluator.wasm"
[ -d "$(dirname "$destination")" ] || { echo "No cadpad-frontend checkout at $frontend" >&2; exit 1; }

rustup target add wasm32-wasip1
# tokio gates its full feature set on wasm behind this flag. Nothing async runs there.
RUSTFLAGS="--cfg tokio_unstable" CARGO_PROFILE_RELEASE_STRIP=true CARGO_PROFILE_RELEASE_LTO=fat \
    CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 CARGO_PROFILE_RELEASE_PANIC=abort \
    cargo build --release --locked --target wasm32-wasip1 -p cadpad-web-model
cp "${CARGO_TARGET_DIR:-target}/wasm32-wasip1/release/cadpad-web-model.wasm" "$destination"
ls -l "$destination"
