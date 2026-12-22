#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."

# Build the lightweight editor Wasm package before building the frontend bundle.
rustup target add wasm32-unknown-unknown
if ! command -v wasm-pack >/dev/null 2>&1; then
  curl -sSf https://rustwasm.github.io/wasm-pack/installer/init.sh | sh
fi
(
  cd bindings/editor-wasm
  CARGO_PROFILE_RELEASE_OPT_LEVEL=z \
    CARGO_PROFILE_RELEASE_LTO=true \
    CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 \
    CARGO_PROFILE_RELEASE_PANIC=abort \
    CARGO_PROFILE_RELEASE_STRIP=true \
    wasm-pack build --release --target web
)

# The lockfile uses pnpm 9. Build the UI before Rust embeds frontend/dist.
npx --yes pnpm@9.15.9 --dir frontend install --frozen-lockfile
npx --yes pnpm@9.15.9 --dir frontend build
cargo build --release --locked -p zhang --features zhang-server/frontend --jobs 2
