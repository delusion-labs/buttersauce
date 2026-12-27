#!/usr/bin/env bash
# Live multi-model gauntlet — Rust ProviderPool, real agy, active VRAM, no mocks.
set -euo pipefail
export PATH="${HOME}/.cargo/bin:${HOME}/.wasmtime/bin:${PATH}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SOCK="${BUTTERSAUCE_SOCK:-${ROOT}/run/buttersauce.sock}"
CTL="${BUTTERSAUCE_CTL:-${ROOT}/target/release/buttersauce-ctl}"
OUT_DIR="${BUTTERSAUCE_GAUNTLET_OUT:-/tmp/buttersauce-gauntlet}"
mkdir -p "$OUT_DIR"

cd "$ROOT"
echo "== clippy (deny warnings) =="
cargo clippy -p buttersauce-hive -p buttersauce-gauntlet -p buttersauce-audio --release -- -D warnings 2>&1 | tee "$OUT_DIR/clippy.txt" | tail -40

echo "== build =="
cargo build -p buttersauce-hive -p buttersauce-gauntlet -p buttersauce-audio --release 2>&1 | tail -8

# PipeWire loopback for live audio (does not steal desk-voice mic)
"$ROOT/bin/buttersauce-pw-loopback.sh" | tee "$OUT_DIR/pw-loopback.txt" || true

# Chaos 429 on first groq hit during gauntlet (free/local still serve)
export BUTTERSAUCE_CHAOS_429="${BUTTERSAUCE_CHAOS_429:-groq}"

cp "$ROOT/deploy/buttersauce-hive.service" "$HOME/.config/systemd/user/buttersauce-hive.service"
cp "$ROOT/deploy/buttersauce-audio.service" "$HOME/.config/systemd/user/buttersauce-audio.service"
# Inject chaos into hive unit for this run
mkdir -p "$HOME/.config/systemd/user/buttersauce-hive.service.d"
cat > "$HOME/.config/systemd/user/buttersauce-hive.service.d/chaos.conf" <<EOF
[Service]
Environment=BUTTERSAUCE_CHAOS_429=${BUTTERSAUCE_CHAOS_429}
EOF
systemctl --user daemon-reload
systemctl --user restart buttersauce-hive.service
sleep 2
systemctl --user restart buttersauce-audio.service 2>/dev/null || true
sleep 1

echo "== Stage0: buttersauce-ctl race (cold budget) =="
curl -sf http://127.0.0.1:11434/api/generate -d '{"model":"llama3.2:latest","prompt":"ping","stream":false,"options":{"num_predict":2},"keep_alive":0}' >/dev/null || true
"$CTL" --sock "$SOCK" pub llm_throttle --payload '{"throttled":false}' >/dev/null || true
STAGE0_MS=$({ TIMEFORMAT='%R'; time "$CTL" --sock "$SOCK" llm "reply with exactly RACE_OK" --tier fast --spoken --timeout-secs 20; } 2>&1 | tail -1)
"$CTL" --sock "$SOCK" llm "reply with exactly RACE_OK" --tier fast --spoken --timeout-secs 20 | tee "$OUT_DIR/stage0-ctl.json"

echo "== Live stages: buttersauce-gauntlet binary =="
BUTTERSAUCE_SOCK="$SOCK" BUTTERSAUCE_CHAOS_429="$BUTTERSAUCE_CHAOS_429" \
  "$ROOT/target/release/buttersauce-gauntlet" --sock "$SOCK" | tee "$OUT_DIR/stages-live.json"

echo "== merge scorecard =="
python3 - <<PY
import json, pathlib, time
out = pathlib.Path("$OUT_DIR")
raw = (out/"stages-live.json").read_text()
dec, i, objs = json.JSONDecoder(), 0, []
while i < len(raw):
    while i < len(raw) and raw[i] in " \t\n\r":
        i += 1
    if i >= len(raw):
        break
    try:
        obj, end = dec.raw_decode(raw, i)
        objs.append(obj)
        i = end
    except json.JSONDecodeError:
        i += 1
live = next((o for o in objs if isinstance(o, dict) and "stages" in o), objs[-1] if objs else {})
ctl = {}
try:
    ctl = json.loads((out/"stage0-ctl.json").read_text().strip().splitlines()[-1])
except Exception as e:
    ctl = {"ok": False, "error": str(e)}
stage0 = {
    "stage": 0,
    "name": "ctl_cold_race",
    "pass": bool(ctl.get("ok")) and float(ctl.get("ttft_ms") or 9999) < 6000,
    "detail": ctl,
}
stages = [stage0] + list(live.get("stages") or [])
card = {
    "name": "buttersauce-gauntlet",
    "backend": "rust-provider-pool",
    "orchestrator_py": "purged",
    "bounded_cli": "purged",
    "audio_dry": "purged",
    "ts": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
    "metered_api_spend_usd": 0.0,
    "stages": stages,
    "summary": {
        "pass": sum(1 for s in stages if s.get("pass")),
        "fail": sum(1 for s in stages if not s.get("pass")),
        "stages_run": len(stages),
    },
    "pass": all(s.get("pass") for s in stages),
    "live": live.get("summary"),
}
(out/"scorecard.json").write_text(json.dumps(card, indent=2))
pathlib.Path("$ROOT/docs").mkdir(exist_ok=True)
pathlib.Path("$ROOT/docs/gauntlet-scorecard.json").write_text(json.dumps(card, indent=2))
print(json.dumps({"pass": card["pass"], "summary": card["summary"]}, indent=2))
print("SCORECARD", out/"scorecard.json")
PY
echo DONE
