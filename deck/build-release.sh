#!/usr/bin/env bash
# ALWAYS use this (or `npx tauri build`) for buttersauce-deck release.
# Plain `cargo build --release` skips frontend embedding → blank webviews /
# "Could not connect to localhost: Connection refused".
set -euo pipefail
cd "$(dirname "$0")"
exec npx tauri build --no-bundle "$@"
