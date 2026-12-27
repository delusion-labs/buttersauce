#!/usr/bin/env bash
# Reusable isolated Xvfb + xcompmgr + tauri-driver + WebKitWebDriver harness for buttersauce-deck UI audits.
# Enforces strict child reaping via `trap cleanup EXIT INT TERM` so zero orphan test processes remain.
set -euo pipefail

if [[ "${1:-}" == "--inner" ]]; then
  shift
  WD_PORT="${UI_AUDIT_WD_PORT:-4444}"
  NATIVE_PORT="${UI_AUDIT_NATIVE_PORT:-4445}"
  COMPOSITOR_PID=""
  DRIVER_PID=""

  cleanup() {
    local rc=$?
    if [[ -n "${DRIVER_PID:-}" ]]; then
      kill -TERM -- "-$DRIVER_PID" 2>/dev/null || kill -TERM "$DRIVER_PID" 2>/dev/null || true
    fi
    if [[ -n "${COMPOSITOR_PID:-}" ]] && kill -0 "$COMPOSITOR_PID" 2>/dev/null; then
      kill -TERM "$COMPOSITOR_PID" 2>/dev/null || true
    fi
    sleep 0.25
    if [[ -n "${DRIVER_PID:-}" ]]; then
      kill -KILL -- "-$DRIVER_PID" 2>/dev/null || kill -KILL "$DRIVER_PID" 2>/dev/null || true
    fi
    if [[ -n "${COMPOSITOR_PID:-}" ]] && kill -0 "$COMPOSITOR_PID" 2>/dev/null; then
      kill -KILL "$COMPOSITOR_PID" 2>/dev/null || true
    fi
    exit "$rc"
  }
  trap cleanup EXIT INT TERM

  export WEBKIT_DISABLE_DMABUF_RENDERER=1
  export WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1
  export GTK_USE_PORTAL=0
  export GIO_USE_VFS=local
  xcompmgr >/tmp/buttersauce-ui-audit/xcompmgr.log 2>&1 &
  COMPOSITOR_PID=$!
  sleep 0.4
  if ! kill -0 "$COMPOSITOR_PID" 2>/dev/null; then
    echo "ERROR: xcompmgr failed to stay running on DISPLAY=${DISPLAY:-unset}" >&2
    exit 1
  fi

  setsid tauri-driver --port "$WD_PORT" --native-port "$NATIVE_PORT" >/tmp/buttersauce-ui-audit/tauri-driver.log 2>&1 &
  DRIVER_PID=$!

  for _ in $(seq 1 50); do
    if curl -sf "http://127.0.0.1:${WD_PORT}/status" >/dev/null 2>&1; then
      break
    fi
    sleep 0.1
  done
  if ! curl -sf "http://127.0.0.1:${WD_PORT}/status" >/dev/null 2>&1; then
    echo "ERROR: tauri-driver did not become ready on :${WD_PORT}" >&2
    cat /tmp/buttersauce-ui-audit/tauri-driver.log >&2 || true
    exit 1
  fi

  "$@"
  exit $?
fi

if [[ $# -lt 1 ]]; then
  echo "Usage: $0 <command ...>" >&2
  exit 2
fi

mkdir -p /tmp/buttersauce-ui-audit
ISOLATED_XDG="$(mktemp -d /tmp/buttersauce-ui-audit-xdg-XXXXXX)"
chmod 700 "$ISOLATED_XDG"
outer_cleanup() {
  local rc=$?
  fusermount -uz "$ISOLATED_XDG/gvfs" 2>/dev/null || true
  fusermount -uz "$ISOLATED_XDG/doc" 2>/dev/null || true
  rm -rf "$ISOLATED_XDG" 2>/dev/null || true
  exit "$rc"
}
trap outer_cleanup EXIT INT TERM

XDG_RUNTIME_DIR="$ISOLATED_XDG" dbus-run-session -- xvfb-run -a -s "-screen 0 1920x1080x24 -nolisten tcp" "$0" --inner "$@"

