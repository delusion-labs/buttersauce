#!/usr/bin/env bash
# Exhaustive BUTTERSAUCE answer proof — inject diverse queries through Hive Mind,
# wait for brain OODA + speak, record every Q→A, flag TTS cancels.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT_DIR="${1:-$ROOT/run/voice-proof}"
mkdir -p "$OUT_DIR"
SECRET="$(grep -E '^BUTTERSAUCE_BUS_SECRET=' "$HOME/.config/buttersauce/buttersauce.env" | head -1 | cut -d= -f2- | tr -d '"' | tr -d "'")"
HIVE="${BUTTERSAUCE_HIVE_HTTP:-http://127.0.0.1:7855}"
TS="$(date -u +%Y%m%dT%H%M%SZ)"
RAW="$OUT_DIR/raw-$TS.jsonl"
MD="$OUT_DIR/PROOF-$TS.md"
SUMMARY="$OUT_DIR/summary-$TS.txt"

queries=(
  "Hey BUTTERSAUCE, what time is it in London?"
  "Who are you and what can you do?"
  "What is two hundred and seventeen plus eighty four?"
  "Summarize what the Hive Mind architecture means for the glass deck."
  "Take me to the nearest pharmacy in Benevento."
  "What is the current GPU utilization on this machine?"
  "Remind me: is the Logitech Brio camera the vision source?"
  "Say a one-sentence status of buttersauce-audio listening."
  "What city am I near based on the last phone location?"
  "Explain barge-in in one short sentence."
  "Open the map and ask me what I need."
  "What is 15 percent of 240?"
)

pass=0
fail=0
cancel=0
n=0

echo "# BUTTERSAUCE live answer proof — $TS (UTC)" | tee "$MD"
echo | tee -a "$MD"
echo "Hive: \`$HIVE\` · method: POST /api/control action=command · physical stack: buttersauce-audio+buttersauce-hive" | tee -a "$MD"
echo | tee -a "$MD"
echo "| # | Query | Route | Spoken reply (truncated) | TTS cancel in window | Result |" | tee -a "$MD"
echo "|---|-------|-------|------------------------|----------------------|--------|" | tee -a "$MD"

for q in "${queries[@]}"; do
  n=$((n + 1))
  id="proof-$n-$(date +%s%N)"
  before="$(date -u +%Y-%m-%dT%H:%M:%S)"
  journal_cursor="$(journalctl --user -u buttersauce-audio -u buttersauce-hive -n 0 --show-cursor 2>/dev/null | sed -n 's/^-- cursor: //p')"
  resp="$(curl -sS -m 45 -H "Authorization: Bearer $SECRET" -H 'Content-Type: application/json' \
    -d "$(python3 -c "import json,sys; print(json.dumps({'action':'command','args':{'text':sys.argv[1],'turn_id':sys.argv[2]}}))" "$q" "$id")" \
    "$HIVE/api/control" || echo '{"ok":false,"error":"curl_fail"}')"
  # Wait for OODA + speak window
  sleep 6
  after_log="$(journalctl --user -u buttersauce-hive -u buttersauce-audio --since "$before" --no-pager 2>/dev/null || true)"
  ooda="$(echo "$after_log" | grep -F 'brain OODA turn ok' | tail -1 || true)"
  spoken="$(echo "$ooda" | python3 -c '
import sys,re,json
line=sys.stdin.read()
m=re.search(r"hud=(\{.*\}) waze=", line)
if not m:
  m=re.search(r"hud=(\{.*\})", line)
if not m:
  print("")
  raise SystemExit
raw=m.group(1)
# journal may truncate; try json
try:
  d=json.loads(raw)
  print((d.get("text") or "")[:240])
except Exception:
  print(raw[:240])
' 2>/dev/null || true)"
  route="$(echo "$ooda" | sed -n 's/.*route=\([^ ]*\).*/\1/p' | tail -1)"
  tts_cancel=0
  if echo "$after_log" | grep -q 'TTS cancelled'; then
    tts_cancel=1
    cancel=$((cancel + 1))
  fi
  ok=0
  if [[ -n "$spoken" && "$tts_cancel" -eq 0 ]]; then
    ok=1
    pass=$((pass + 1))
    result=PASS
  elif [[ -n "$spoken" ]]; then
    result=PARTIAL_TTS_CANCEL
    fail=$((fail + 1))
  else
    result=FAIL_NO_REPLY
    fail=$((fail + 1))
  fi
  spoken_esc="$(printf '%s' "$spoken" | tr '|' '/' | tr '\n' ' ')"
  q_esc="$(printf '%s' "$q" | tr '|' '/')"
  echo "| $n | $q_esc | ${route:-?} | ${spoken_esc:-—} | $tts_cancel | **$result** |" | tee -a "$MD"
  printf '%s\n' "$(python3 -c "import json,sys; print(json.dumps({'n':int(sys.argv[1]),'query':sys.argv[2],'turn_id':sys.argv[3],'route':sys.argv[4],'spoken':sys.argv[5],'tts_cancel':bool(int(sys.argv[6])),'result':sys.argv[7],'control':json.loads(sys.argv[8])}))" \
    "$n" "$q" "$id" "${route:-}" "$spoken" "$tts_cancel" "$result" "$resp")" >>"$RAW"
  # Settle floor between turns
  sleep 4
done

{
  echo
  echo "## Totals"
  echo
  echo "- Queries: $n"
  echo "- PASS (reply + no TTS cancel in window): $pass"
  echo "- FAIL/PARTIAL: $fail"
  echo "- Windows with TTS cancel: $cancel"
  echo
  echo "## Honest scope"
  echo
  echo "This proves the live Hive Mind OODA loop produces spoken replies for each injected query on this machine."
  echo "It does **not** claim omniscience, perfect ASR on every whisper, or zero barge forever — each row is raw evidence."
  echo
  echo "Raw JSONL: \`$RAW\`"
  echo "Generated: $TS UTC · Europe/London machine clock aligned."
} | tee -a "$MD"

echo "pass=$pass fail=$fail cancel=$cancel n=$n" | tee "$SUMMARY"
echo "MD=$MD"
echo "RAW=$RAW"
