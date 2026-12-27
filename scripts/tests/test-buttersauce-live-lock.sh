#!/usr/bin/env bash
# Proves buttersauce-live refuses a held lock and never removes a foreign owner token.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
LOCK="$TMP/lock"
LOG="$TMP/buttersauce-live.log"
mkdir "$LOCK"
cat >"$LOCK/owner" <<EOF
pid=1
session=foreign-session
time_utc=2026-01-01T00:00:00Z
command=hold
EOF

set +e
OUT=$(BUTTERSAUCE_LIVE_LOCK="$LOCK" BUTTERSAUCE_LIVE_LOG="$LOG" "$ROOT/bin/buttersauce-live" -- true 2>&1)
CODE=$?
set -e
if [[ "$CODE" -eq 0 ]]; then
  echo "TEST FAIL: buttersauce-live acquired a foreign lock"
  exit 1
fi
if [[ ! -f "$LOCK/owner" ]]; then
  echo "TEST FAIL: buttersauce-live removed a foreign owner token"
  exit 1
fi
if ! printf '%s' "$OUT" | rg -q 'do not remove|report to operator|lock held|stale'; then
  echo "TEST FAIL: expected refuse message, got: $OUT"
  exit 1
fi

# Happy path: empty lock space
rm -rf "$LOCK"
BUTTERSAUCE_LIVE_LOCK="$LOCK" BUTTERSAUCE_LIVE_LOG="$LOG" "$ROOT/bin/buttersauce-live" -- true
if [[ -d "$LOCK" ]]; then
  echo "TEST FAIL: lock dir left behind after successful run"
  exit 1
fi
if ! rg -q '^start ' "$LOG" || ! rg -q '^end ' "$LOG"; then
  echo "TEST FAIL: append log missing start/end"
  exit 1
fi
echo "TEST PASS: buttersauce-live lock refuse + own release"
exit 0
