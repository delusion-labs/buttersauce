#!/usr/bin/env bash
# Proves wiring-proof unit checks fail closed when a required unit is missing.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
FAIL=0
bad() { printf 'FAIL: %s\n' "$*"; FAIL=1; }
ok() { printf 'OK: %s\n' "$*"; }

# shellcheck source=../lib/wiring-proof.sh
source "$ROOT/scripts/lib/wiring-proof.sh"

FAIL=0
buttersauce_wiring_units_check active active active missing
if [[ "$FAIL" -eq 0 ]]; then
  echo "TEST FAIL: camera=missing did not set FAIL"
  exit 1
fi
echo "case camera=missing -> FAIL=$FAIL (expected non-zero)"

FAIL=0
buttersauce_wiring_units_check active missing active inactive
if [[ "$FAIL" -eq 0 ]]; then
  echo "TEST FAIL: audio=missing did not set FAIL"
  exit 1
fi
echo "case audio=missing -> FAIL=$FAIL (expected non-zero)"

FAIL=0
buttersauce_wiring_units_check active active active inactive
if [[ "$FAIL" -ne 0 ]]; then
  echo "TEST FAIL: camera=inactive (session off) should not fail units check alone"
  exit 1
fi
echo "case camera=inactive -> FAIL=$FAIL (expected 0)"

echo "TEST PASS: wiring proof fails when a unit is missing"
exit 0
