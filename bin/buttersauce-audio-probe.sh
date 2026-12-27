#!/usr/bin/env bash
# Align + prove Pulse loopback capture path (parec → buttersauce_loop.monitor).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SOCK="${BUTTERSAUCE_SOCK:-$ROOT/run/buttersauce.sock}"
CTL="${BUTTERSAUCE_CTL:-$ROOT/target/release/buttersauce-ctl}"
export PATH="$ROOT/target/release:${PATH}"

echo "== loopback =="
mapfile -t LOOP_OUT < <("$ROOT/bin/buttersauce-pw-loopback.sh")
printf '%s\n' "${LOOP_OUT[@]}"
SRC=""
for line in "${LOOP_OUT[@]}"; do
  case "$line" in
    BUTTERSAUCE_AUDIO_DEVICE=*) SRC="${line#BUTTERSAUCE_AUDIO_DEVICE=}" ;;
  esac
done
SRC="${SRC:-buttersauce_loop.monitor}"
echo "resolved=$SRC"
pactl list short sources | awk -v s="$SRC" '$2==s {print "pulse_ok",$0}'

echo "== pw-cat open (PipeWire capture) =="
# parec often yields 0 bytes on null-sink monitors; pw-cat is the aligned path.
timeout 1 pw-cat --record --target "$SRC" --format s16 --rate 16000 --channels 1 --latency 30ms - \
  >/tmp/buttersauce-probe.pcm 2>/dev/null || true
python3 - <<'PY'
import array, math, pathlib
raw = pathlib.Path("/tmp/buttersauce-probe.pcm").read_bytes()
print(f"pcm_bytes={len(raw)}")
if len(raw) < 64:
    raise SystemExit("FAIL: pw-cat produced no PCM")
samples = array.array("h")
samples.frombytes(raw[: len(raw) - (len(raw) % 2)])
rms = math.sqrt(sum(s * s for s in samples) / max(len(samples), 1))
print(f"samples={len(samples)} rms={rms:.1f}")
print("PASS: device open")
PY

echo "== restart buttersauce-audio =="
cp "$ROOT/deploy/buttersauce-audio.service" "$HOME/.config/systemd/user/buttersauce-audio.service"
systemctl --user daemon-reload
systemctl --user restart buttersauce-audio.service
sleep 1.5
journalctl --user -u buttersauce-audio.service --since "30 seconds ago" --no-pager \
  | tee /tmp/buttersauce-audio-probe-journal.txt
if grep -q 'pulse capture' /tmp/buttersauce-audio-probe-journal.txt; then
  echo "PASS: buttersauce-audio using pulse/pw-cat capture"
else
  echo "FAIL: buttersauce-audio did not log pulse capture" >&2
  exit 1
fi

echo "== TTFA + barge bus proof =="
"$CTL" --sock "$SOCK" pub speak_clause --payload '{"text":"First clause arrives quickly for timing."}' >/dev/null
sleep 0.3
"$CTL" --sock "$SOCK" pub inject_barge --payload '{}' >/dev/null
sleep 1.5
"$CTL" --sock "$SOCK" recent --limit 60 > /tmp/buttersauce-probe-recent.json
python3 - <<'PY'
import json, sys
evs = json.load(open("/tmp/buttersauce-probe-recent.json"))
ttfa = barge = None
for e in evs:
    if not isinstance(e, dict) or e.get("type") != "Publish":
        continue
    kind = e.get("kind")
    payload = e.get("payload") or {}
    if kind == "ttfa_proof":
        ttfa = payload
    if kind == "barge_proof":
        barge = payload
print("ttfa_proof", ttfa)
print("barge_proof", barge)
ok_barge = bool(barge) and (
    barge.get("ok") is True
    or (isinstance(barge.get("latency_ms"), (int, float)) and barge["latency_ms"] <= 50)
)
ok_ttfa = bool(ttfa) and ttfa.get("ttfa_ms") is not None
print("PASS" if ok_barge else "FAIL", "barge")
print("PASS" if ok_ttfa else "WARN", "ttfa_event")
sys.exit(0 if ok_barge else 1)
PY
echo DONE
