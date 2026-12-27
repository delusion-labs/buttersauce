#!/usr/bin/env bash
# Verify vendor/vec0.so (sqlite-vec loadable extension) provenance & SHA-256 checksum.
# Upstream project: https://github.com/asg017/sqlite-vec (MIT / Apache-2.0)
# Build from source:
#   git clone --depth 1 https://github.com/asg017/sqlite-vec.git /tmp/sqlite-vec
#   make -C /tmp/sqlite-vec loadable && cp /tmp/sqlite-vec/dist/vec0.so vendor/vec0.so
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VEC_PATH="${1:-$ROOT/vendor/vec0.so}"
EXPECTED_SHA256="754b46a02b3caba9b1c75aeaeb8f8177a61f527b531151f7de5324ba4c10d444"

if [[ ! -f "$VEC_PATH" ]]; then
  printf 'MISSING: %s (BUTTERSAUCE falls back gracefully to SQLite FTS5 lexical search when absent)\n' "$VEC_PATH" >&2
  exit 1
fi

ACTUAL_SHA256="$(sha256sum "$VEC_PATH" | awk '{print $1}')"
if [[ "$ACTUAL_SHA256" != "$EXPECTED_SHA256" ]]; then
  printf 'MISMATCH: %s\n  expected: %s\n  actual:   %s\n' "$VEC_PATH" "$EXPECTED_SHA256" "$ACTUAL_SHA256" >&2
  exit 2
fi

printf 'OK: %s matches pinned sqlite-vec SHA-256 (%s)\n' "$VEC_PATH" "$ACTUAL_SHA256"

