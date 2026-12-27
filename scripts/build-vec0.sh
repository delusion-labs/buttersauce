#!/usr/bin/env bash
# Reproducible from-source builder for sqlite-vec v0.1.9 (for ARM64 / non-Ubuntu Linux).
# Installs vendor/vec0.so and prints its SHA-256 digest.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="${SQLITE_VEC_VERSION:-0.1.9}"
TARBALL_URL="https://github.com/asg017/sqlite-vec/releases/download/v${VERSION}/sqlite-vec-${VERSION}-amalgamation.tar.gz"
TMP_DIR="$(mktemp -d /tmp/buttersauce-vec0-build-XXXXXX)"
trap 'rm -rf "$TMP_DIR"' EXIT INT TERM

for bin in curl tar cc; do
  if ! command -v "$bin" >/dev/null 2>&1; then
    echo "ERROR: required tool '$bin' not found in PATH" >&2
    exit 1
  fi
done

echo "==> Fetching sqlite-vec v${VERSION} amalgamation..."
curl -fsSL "$TARBALL_URL" -o "$TMP_DIR/sqlite-vec.tar.gz"
tar -xzf "$TMP_DIR/sqlite-vec.tar.gz" -C "$TMP_DIR"

echo "==> Compiling vendor/vec0.so ($(uname -m))..."
mkdir -p "$REPO_ROOT/vendor"
cc -O3 -fPIC -shared \
  -DSQLITE_VEC_ENABLE_AVX=0 \
  "$TMP_DIR/sqlite-vec.c" \
  -lm \
  -o "$REPO_ROOT/vendor/vec0.so"

SHA="$(sha256sum "$REPO_ROOT/vendor/vec0.so" | awk '{print $1}')"
echo "OK: built $REPO_ROOT/vendor/vec0.so (sha256=$SHA)"
if [[ "$(uname -m)" == "x86_64" ]]; then
  echo "Note: for prebuilt x86_64 verification against the repo pin, run ./scripts/verify-vec0.sh"
fi

