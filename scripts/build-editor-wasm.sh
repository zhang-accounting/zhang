#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if ! command -v wasm-pack >/dev/null 2>&1; then
  cat >&2 <<'EOF'
error: wasm-pack is required to build bindings/editor-wasm for the frontend.
Install it with:
  rustup target add wasm32-unknown-unknown
  cargo install --locked wasm-pack --version 0.13.1
EOF
  exit 1
fi

cd "${ROOT_DIR}/bindings/editor-wasm"
CARGO_PROFILE_RELEASE_OPT_LEVEL=z \
  CARGO_PROFILE_RELEASE_LTO=true \
  CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 \
  CARGO_PROFILE_RELEASE_PANIC=abort \
  CARGO_PROFILE_RELEASE_STRIP=true \
  wasm-pack build --release --target web
