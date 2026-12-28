#!/usr/bin/env bash
# One-command isolated visitor & developer bootstrap for Buttersauce.
# Builds core binaries (+ desktop workbench if a display is available), runs `doctor`
# and `burn-test`, starts an isolated local-only `buttersauce-hive` in a temporary
# workspace (never touches ~/.config or live DBs), launches `buttersauce-deck` pointed
# at that isolated hive, and cleans up both processes on exit / Ctrl+C.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

if [[ ! -x "$REPO_ROOT/target/release/buttersauce-hive" ]] || [[ ! -x "$REPO_ROOT/target/release/buttersauce-ctl" ]]; then
  echo "[dev-up] Building release core binaries (buttersauce-hive + buttersauce-ctl)..."
  cargo build --release -p buttersauce-hive --bin buttersauce-hive --bin buttersauce-ctl
fi

echo "[dev-up] 1/4 Running environment doctor..."
"$REPO_ROOT/target/release/buttersauce-ctl" doctor || true

echo ""
echo "[dev-up] 2/4 Running headless containment Burn Test (LOCAL_ONLY=1)..."
BUTTERSAUCE_LOCAL_ONLY=1 "$REPO_ROOT/target/release/buttersauce-ctl" burn-test

TMP_ROOT="$(mktemp -d /tmp/buttersauce-dev-XXXXXX)"
HIVE_PID=""
DECK_PID=""
cleanup() {
  if [[ -n "$DECK_PID" ]]; then
    kill "$DECK_PID" 2>/dev/null || true
    wait "$DECK_PID" 2>/dev/null || true
  fi
  if [[ -n "$HIVE_PID" ]]; then
    kill "$HIVE_PID" 2>/dev/null || true
    wait "$HIVE_PID" 2>/dev/null || true
  fi
  rm -rf "$TMP_ROOT"
}
trap cleanup EXIT INT TERM

mkdir -p "$TMP_ROOT/data" "$TMP_ROOT/run" "$TMP_ROOT/worktrees" "$TMP_ROOT/home"
printf '{"mcpServers":{}}\n' > "$TMP_ROOT/mcp.json"
cp "$REPO_ROOT/packaging/buttersauce.toml" "$TMP_ROOT/buttersauce.toml"
if [[ -f "$REPO_ROOT/packaging/models.toml" ]]; then
  cp "$REPO_ROOT/packaging/models.toml" "$TMP_ROOT/models.toml"
else
  cp "$REPO_ROOT/models.toml" "$TMP_ROOT/models.toml"
fi

PORT="${BUTTERSAUCE_DEV_PORT:-17855}"
SECRET="dev-$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')"

echo ""
echo "[dev-up] 3/4 Starting isolated local-only buttersauce-hive on 127.0.0.1:${PORT}..."
HOME="$TMP_ROOT/home" \
BUTTERSAUCE_ROOT="$TMP_ROOT" \
BUTTERSAUCE_REPO="$REPO_ROOT" \
BUTTERSAUCE_DATA_DIR="$TMP_ROOT/data" \
BUTTERSAUCE_SEMANTIC_DB="$TMP_ROOT/data/buttersauce_semantic.db" \
BUTTERSAUCE_SOCK="$TMP_ROOT/run/buttersauce.sock" \
BUTTERSAUCE_SSE_BIND="127.0.0.1:${PORT}" \
BUTTERSAUCE_BUS_SECRET="$SECRET" \
BUTTERSAUCE_MCP_CONFIG="$TMP_ROOT/mcp.json" \
BUTTERSAUCE_MODELS_TOML="$TMP_ROOT/models.toml" \
BUTTERSAUCE_CONFIG="$TMP_ROOT/buttersauce.toml" \
BUTTERSAUCE_WORKTREE_ROOT="$TMP_ROOT/worktrees" \
BUTTERSAUCE_LOCAL_ONLY=1 \
BUTTERSAUCE_PROFILE=core \
"$REPO_ROOT/target/release/buttersauce-hive" \
  --sock "$TMP_ROOT/run/buttersauce.sock" \
  >"$TMP_ROOT/hive.log" 2>&1 &
HIVE_PID=$!

for _ in $(seq 1 40); do
  if curl -fsS "http://127.0.0.1:${PORT}/health" >/dev/null 2>&1; then
    break
  fi
  sleep 0.25
done

echo "[dev-up] Health:"
curl -fsS "http://127.0.0.1:${PORT}/health"
echo ""

echo "[dev-up] Local-only fail-closed check (expect HTTP 403 on cloud discovery):"
CODE="$(curl -sS -o /dev/null -w '%{http_code}' -H "Authorization: Bearer $SECRET" -X POST \
  -H 'Content-Type: application/json' -d '{"provider":"openai","base_url":"https://api.openai.com"}' \
  "http://127.0.0.1:${PORT}/api/hive/settings/models/discover" || true)"
echo "  cloud discover HTTP status = ${CODE}"

if [[ "${BUTTERSAUCE_DEV_SMOKE:-0}" == "1" ]]; then
  echo "[dev-up] Smoke check complete (BUTTERSAUCE_DEV_SMOKE=1)."
  exit 0
fi

# 4/4 Launch desktop workbench if a graphical display is present (unless BUTTERSAUCE_DEV_NO_UI=1)
if [[ "${BUTTERSAUCE_DEV_NO_UI:-0}" != "1" ]] && [[ -n "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ]]; then
  DECK_BIN="$REPO_ROOT/deck/src-tauri/target/release/buttersauce-deck"
  if [[ ! -x "$DECK_BIN" ]]; then
    echo ""
    echo "[dev-up] 4/4 Building desktop workbench (buttersauce-deck)..."
    (cd "$REPO_ROOT/deck" && npm ci && npm run build)
    cargo build --release --manifest-path "$REPO_ROOT/deck/src-tauri/Cargo.toml"
  fi
  echo ""
  echo "[dev-up] 4/4 Launching Buttersauce Workbench (click 'Run Burn Test' on the start screen)..."
  echo "[dev-up] Hive: http://127.0.0.1:${PORT}  |  Logs: $TMP_ROOT/hive.log"
  echo "[dev-up] Close the window or press Ctrl+C to stop and clean up $TMP_ROOT."
  HOME="$TMP_ROOT/home" \
  XDG_CONFIG_HOME="$TMP_ROOT/home/.config" \
  WEBKIT_DISABLE_DMABUF_RENDERER="${WEBKIT_DISABLE_DMABUF_RENDERER:-1}" \
  BUTTERSAUCE_ROOT="$TMP_ROOT" \
  BUTTERSAUCE_REPO="$REPO_ROOT" \
  BUTTERSAUCE_HIVE_HTTP="http://127.0.0.1:${PORT}" \
  BUTTERSAUCE_SOCK="$TMP_ROOT/run/buttersauce.sock" \
  BUTTERSAUCE_BUS_SECRET="$SECRET" \
  BUTTERSAUCE_LOCAL_ONLY=1 \
  BUTTERSAUCE_PROFILE=core \
  "$DECK_BIN" >"$TMP_ROOT/deck.log" 2>&1 &
  DECK_PID=$!
  wait "$DECK_PID"
  exit 0
fi

echo ""
echo "[dev-up] Isolated hive is running at http://127.0.0.1:${PORT} (headless mode — no DISPLAY/WAYLAND_DISPLAY)."
echo "[dev-up] Bearer token: $SECRET"
echo "[dev-up] Logs: $TMP_ROOT/hive.log"
echo "[dev-up] Press Ctrl+C to stop and clean up $TMP_ROOT."
wait "$HIVE_PID"
