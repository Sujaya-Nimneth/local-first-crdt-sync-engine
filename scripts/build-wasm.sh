#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

echo "[build-wasm] Building crdt-wasm (wasm32-unknown-unknown, profile=wasm-release)..."
cargo build \
  --package crdt-wasm \
  --target wasm32-unknown-unknown \
  --profile wasm-release

WASM_IN="$ROOT_DIR/target/wasm32-unknown-unknown/wasm-release/crdt_wasm.wasm"
OUT_DIR="$ROOT_DIR/web/src/wasm-pkg"
mkdir -p "$OUT_DIR"

echo "[build-wasm] Generating wasm-bindgen JS/TS bindings into $OUT_DIR..."
wasm-bindgen \
  --target web \
  --out-dir "$OUT_DIR" \
  "$WASM_IN"

RAW_BYTES=$(wc -c < "$OUT_DIR/crdt_wasm_bg.wasm" | tr -d ' ')
GZIP_BYTES=$(gzip -c "$OUT_DIR/crdt_wasm_bg.wasm" | wc -c | tr -d ' ')
echo "[build-wasm] Done: raw=${RAW_BYTES} bytes, gzip=${GZIP_BYTES} bytes"
