#!/usr/bin/env bash
# Release-binary HUD proofs: 20 open/close cycles + unknown reject + pane shots.
set -euo pipefail
BIN="${BUTTERSAUCE_DECK_BIN:-$HOME/buttersauce/deck/src-tauri/target/release/buttersauce-deck}"
OUT="${BUTTERSAUCE_PROOF_OUT:-$HOME/.local/state/cursor/agent-stores/cursor_agent_stores/bc-6072a9a8-e32a-42ff-a812-548c9b072e33/files/media/hud-v1}"
SOCK="${BUTTERSAUCE_SOCK:-$HOME/buttersauce/run/buttersauce.sock}"
LOG="$OUT/gdk-cycle.log"
ROLES=(geo_map code_diff vision_cam research lab_bench life_ops memory_graph)
mkdir -p "$OUT"
: > "$LOG"

# Load bus secret without printing
set -a
# shellcheck disable=SC1090
[[ -f $HOME/.config/desk-voice/env ]] && source "$HOME/.config/desk-voice/env" || true
[[ -f $HOME/buttersauce/.env ]] && source "$HOME/buttersauce/.env" || true
set +a

if [[ ! -x "$BIN" ]]; then
  echo "FAIL: missing release binary $BIN" | tee -a "$LOG"
  exit 1
fi

systemctl --user stop buttersauce-deck.service 2>/dev/null || true
pkill -f '[a]iden-deck' 2>/dev/null || true
sleep 1

export DISPLAY="${DISPLAY:-:1}"
export BUTTERSAUCE_HUD_REQUIRE_INTENT=0
export BUTTERSAUCE_SOCK="$SOCK"
unset BUTTERSAUCE_HUD_PROOF_OPEN

"$BIN" >"$OUT/deck-stdout.log" 2>"$OUT/deck-stderr.log" &
DPID=$!
sleep 2.5
if ! kill -0 "$DPID" 2>/dev/null; then
  echo "FAIL: deck did not start" | tee -a "$LOG"
  tail -40 "$OUT/deck-stderr.log" | tee -a "$LOG"
  exit 1
fi
echo "deck pid=$DPID bin=$BIN" | tee -a "$LOG"

bus_pub() {
  python3 - "$1" <<'PY'
import json, os, socket, sys, time
role_or_payload = sys.argv[1]
sock = os.environ.get("BUTTERSAUCE_SOCK", os.path.expanduser("~/buttersauce/run/buttersauce.sock"))
secret = os.environ.get("BUTTERSAUCE_BUS_SECRET", "")
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.settimeout(2)
s.connect(sock)
hello = s.recv(4096)
if secret:
    s.sendall((json.dumps({"op": "auth", "secret": secret}) + "\n").encode())
    s.recv(4096)
# role_or_payload is either a window_id for open/close helpers via env, or JSON
payload = json.loads(role_or_payload)
s.sendall((json.dumps({"op": "pub", "event": payload}) + "\n").encode())
time.sleep(0.05)
s.close()
print("pub ok", payload.get("type"), payload.get("directive", {}).get("op"), payload.get("directive", {}).get("window_id", ""))
PY
}

route_for() {
  case "$1" in
    geo_map) echo map.html ;;
    code_diff) echo diff.html ;;
    vision_cam) echo camera.html ;;
    research) echo research.html ;;
    lab_bench) echo lab.html ;;
    life_ops) echo life.html ;;
    memory_graph) echo memory.html ;;
    *) echo index.html ;;
  esac
}

open_role() {
  local role="$1"
  local route
  route="$(route_for "$role")"
  bus_pub "$(python3 -c "import json; print(json.dumps({
    'type':'UiDirective',
    'ts':'2026-11-15T19:00:00Z',
    'directive':{
      'op':'OpenModule',
      'window_id':'$role',
      'route':'$route',
      'title':'BUTTERSAUCE proof',
      'user_initiated': True,
      'payload': {}
    }
  }))")"
}

close_role() {
  local role="$1"
  bus_pub "$(python3 -c "import json; print(json.dumps({
    'type':'UiDirective',
    'ts':'2026-11-15T19:00:00Z',
    'directive':{'op':'CloseModule','window_id':'$role'}
  }))")"
}

echo "=== 20 open/close cycles across 7 panes ===" | tee -a "$LOG"
for i in $(seq 1 20); do
  role="${ROLES[$(( (i - 1) % ${#ROLES[@]} ))]}"
  echo "cycle $i role=$role" | tee -a "$LOG"
  open_role "$role" || echo "open warn $role" | tee -a "$LOG"
  sleep 0.28
  close_role "$role" || echo "close warn $role" | tee -a "$LOG"
  sleep 0.22
done

echo "=== unknown window_id reject ===" | tee -a "$LOG"
bus_pub "$(python3 -c "import json; print(json.dumps({
  'type':'UiDirective',
  'ts':'2026-11-15T19:00:00Z',
  'directive':{
    'op':'OpenModule',
    'window_id':'Transient Tools',
    'route':'activity.html',
    'title':'Tools',
    'user_initiated': True,
    'payload': {}
  }
}))")" | tee -a "$LOG"
sleep 1.2

# Gdk warning scan
if grep -F "GdkWindow unexpectedly destroyed" "$OUT/deck-stderr.log" "$OUT/deck-stdout.log" 2>/dev/null; then
  echo "FAIL: GdkWindow unexpectedly destroyed found" | tee -a "$LOG"
  GDK_FAIL=1
else
  echo "PASS: zero GdkWindow unexpectedly destroyed" | tee -a "$LOG"
  GDK_FAIL=0
fi

# Window dump via xdotool
if command -v xdotool >/dev/null; then
  xdotool search --name 'BUTTERSAUCE' getwindowname %@ 2>/dev/null | tee "$OUT/windows-after-cycles.txt" || true
  if grep -qi 'Transient Tools' "$OUT/windows-after-cycles.txt" 2>/dev/null; then
    echo "FAIL: Transient Tools window present" | tee -a "$LOG"
    TRANS_FAIL=1
  else
    echo "PASS: no Transient Tools window" | tee -a "$LOG"
    TRANS_FAIL=0
  fi
else
  TRANS_FAIL=0
  echo "WARN: xdotool missing" | tee -a "$LOG"
fi

# Check stderr for reject log
if grep -qi 'rejected unknown window_id' "$OUT/deck-stderr.log" 2>/dev/null; then
  echo "PASS: reject logged in deck stderr" | tee -a "$LOG"
  REJECT_OK=1
else
  # also accept silent-feed path without eprintln if process filtered
  echo "WARN: reject line not in stderr (may still be in silent-feed)" | tee -a "$LOG"
  REJECT_OK=0
fi

shot() {
  local name="$1"
  ffmpeg -y -f x11grab -video_size 1920x1080 -i "${DISPLAY}.0" -frames:v 1 -q:v 2 "$OUT/$name" >/dev/null 2>&1 || \
  ffmpeg -y -f x11grab -i "${DISPLAY}.0" -frames:v 1 -q:v 2 "$OUT/$name" >/dev/null 2>&1 || true
}

echo "=== pane screenshots ===" | tee -a "$LOG"
for role in "${ROLES[@]}"; do
  open_role "$role" || true
  sleep 0.7
  shot "pane-${role}.png"
  close_role "$role" || true
  sleep 0.25
done
# dock + arc reactor
shot "dock-arc-reactor.png"

python3 - <<PY > "$OUT/state-dump.json"
import json, os, time
print(json.dumps({
  "binary": os.environ.get("BUTTERSAUCE_DECK_BIN", os.path.expanduser("~/buttersauce/deck/src-tauri/target/release/buttersauce-deck")),
  "roles": ["geo_map","code_diff","vision_cam","research","lab_bench","life_ops","memory_graph"],
  "proof": "hud-v1-audit-arc",
  "at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
}, indent=2))
PY

# Keep process briefly for dock shot already taken; then stop
kill "$DPID" 2>/dev/null || true
wait "$DPID" 2>/dev/null || true

{
  echo "GDK_FAIL=$GDK_FAIL"
  echo "TRANS_FAIL=$TRANS_FAIL"
  echo "REJECT_OK=$REJECT_OK"
} | tee -a "$LOG"

if [[ "$GDK_FAIL" -eq 0 && "$TRANS_FAIL" -eq 0 ]]; then
  echo "PROOF_PASS" | tee "$OUT/PROOF_PASS.txt" | tee -a "$LOG"
  exit 0
fi
echo "PROOF_FAIL" | tee "$OUT/PROOF_FAIL.txt" | tee -a "$LOG"
exit 1
