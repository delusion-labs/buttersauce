#!/usr/bin/env bash
# Shared wiring-proof enforcement. Sourced by verify-truth.sh and unit tests.
# Expects: bad(), ok() helpers; variables ROOT, CMD_OUTSIDE; optional BUTTERSAUCE_SOCK.
# Returns via FAIL counter in the caller (bad sets FAIL=1).

buttersauce_wiring_proof() {
  local offline="${BUTTERSAUCE_VERIFY_OFFLINE:-0}"
  local sock="${BUTTERSAUCE_SOCK:-$ROOT/run/buttersauce.sock}"
  local theater_allow
  theater_allow=$({ rg -c '#\[allow\(dead_code\)\]' "$ROOT/crates" "$ROOT/deck/src-tauri/src" 2>/dev/null || true; } | awk -F: '{s+=$2}END{print s+0}')
  local cmd_outside="${CMD_OUTSIDE:-0}"

  echo "=== Wiring Proof ==="
  if [[ "$offline" == "1" ]]; then
    echo "1. hive:7855 skipped (offline)"
    echo "2. sock: skipped (offline)"
    echo "3. units: skipped (offline)"
    echo "4. theater: allow(dead_code)=$theater_allow Command::new_outside_sandbox=$cmd_outside"
    if [[ "$theater_allow" -ne 0 || "$cmd_outside" -ne 0 ]]; then
      bad "wiring theater counters non-zero offline"
    else
      ok "wiring theater counters clean offline"
    fi
    echo "=== End Wiring Proof ==="
    return 0
  fi

  local hive_pid hive_health
  hive_pid=$({ ss -ltnp 2>/dev/null | rg '127\.0\.0\.1:7855' || true; } | sed -n 's/.*pid=\([0-9]*\).*/\1/p' | head -1)
  hive_health=$(curl -fsS -m 1 http://127.0.0.1:7855/health 2>/dev/null || echo REFUSED)
  echo "1. hive:7855 pid=${hive_pid:-NONE} health=$hive_health"
  if [[ -z "${hive_pid:-}" ]]; then
    bad "wiring: hive not listening on 127.0.0.1:7855"
  fi
  if [[ "$hive_health" == "REFUSED" ]] || ! printf '%s' "$hive_health" | rg -q 'ok'; then
    bad "wiring: hive health=$hive_health"
  fi

  if [[ -S "$sock" ]] && ss -lx 2>/dev/null | rg -q "$sock"; then
    echo "2. sock: $sock exists=yes"
    ok "wiring sock present"
  else
    echo "2. sock: $sock exists=NO"
    bad "wiring: sock missing or not listening at $sock"
  fi

  local unit_line="3. units:" st
  for u in buttersauce-hive buttersauce-audio buttersauce-deck; do
    st=$(systemctl --user is-active "$u.service" 2>/dev/null || echo missing)
    unit_line+=" ${u#buttersauce-}=$st"
    if [[ "$st" == "missing" || "$st" != "active" ]]; then
      bad "wiring: $u=$st"
    fi
  done
  local cam
  cam=$(systemctl --user is-active buttersauce-camera.service 2>/dev/null || echo missing)
  unit_line+=" camera=$cam"
  echo "$unit_line"
  if [[ "$cam" == "missing" ]]; then
    bad "wiring: buttersauce-camera unit missing"
  fi

  echo "4. theater: allow(dead_code)=$theater_allow Command::new_outside_sandbox=$cmd_outside"
  if [[ "$theater_allow" -ne 0 || "$cmd_outside" -ne 0 ]]; then
    bad "wiring theater counters non-zero"
  fi
  echo "=== End Wiring Proof ==="
}

# Pure unit-status check used by tests (no ss/curl/systemd).
# Args: hive_st audio_st deck_st camera_st
# Prints wiring unit line and calls bad() on missing/inactive required units.
buttersauce_wiring_units_check() {
  local hive_st="$1" audio_st="$2" deck_st="$3" camera_st="$4"
  local unit_line="3. units: hive=$hive_st audio=$audio_st deck=$deck_st camera=$camera_st"
  echo "$unit_line"
  local u st
  for u in hive:"$hive_st" audio:"$audio_st" deck:"$deck_st"; do
    st="${u#*:}"
    name="${u%%:*}"
    if [[ "$st" == "missing" || "$st" != "active" ]]; then
      bad "wiring: buttersauce-$name=$st"
    fi
  done
  if [[ "$camera_st" == "missing" ]]; then
    bad "wiring: buttersauce-camera unit missing"
  fi
}
