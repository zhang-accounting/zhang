#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../.."

# Build the lightweight editor Wasm package before building the frontend bundle.
rustup target add wasm32-unknown-unknown
if ! command -v wasm-pack >/dev/null 2>&1; then
  cargo install --locked wasm-pack --version 0.12.1
fi
bash ./scripts/build-editor-wasm.sh

# The lockfile uses pnpm 9. Build the UI before Rust embeds frontend/dist.
npx --yes pnpm@9.15.9 --dir frontend install --frozen-lockfile
npx --yes pnpm@9.15.9 --dir frontend build
cargo build --release --locked -p zhang --features zhang-server/frontend --jobs 2
