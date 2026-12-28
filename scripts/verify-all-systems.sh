#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
ENV_FILE="$HOME/.config/buttersauce/buttersauce.env"
SECRET=""
if [[ -f "$ENV_FILE" ]]; then
  SECRET=$(grep -E '^BUTTERSAUCE_BUS_SECRET=' "$ENV_FILE" | head -n1 | cut -d= -f2- | tr -d '"' | tr -d "'")
fi
AUTH=(-H "Authorization: Bearer $SECRET" -H "Content-Type: application/json")
BASE="${BUTTERSAUCE_HIVE_HTTP:-http://127.0.0.1:7855}"
export BUTTERSAUCE_SOCK="${BUTTERSAUCE_SOCK:-$ROOT/run/buttersauce.sock}"
export BUTTERSAUCE_HIVE_HTTP="$BASE"

echo "=== 1. ORCHESTRATOR & MODEL FLEET MATRIX ==="
MATRIX=$(curl -fsS -m 60 "${AUTH[@]}" "$BASE/api/hive/orchestrator/matrix")
echo "$MATRIX" | python3 -m json.tool
echo "$MATRIX" | python3 -c "import json,sys; d=json.load(sys.stdin); assert d['ok'] and len(d['models'])>=4 and all(t['status']=='active_wired' for t in d['supervisor_tasks'])"

echo "=== 2. TRUE VEC0 SEMANTIC MEMORY PROOF ==="
STORE=$(curl -fsS -m 15 "${AUTH[@]}" -X POST "$BASE/api/hive/pane/action" \
  -d '{"action":"memory_store","args":{"kind":"fact","title":"RTX 3060 GPU Spec","body":"The workstation graphics card has twelve gigabytes of GDDR6 video memory for local neural inference."}}')
echo "store=$STORE"
MEM_HIT=$(curl -fsS -m 15 "${AUTH[@]}" -G "$BASE/api/hive/memory/search" \
  --data-urlencode "q=VRAM capacity on desktop hardware accelerator" --data-urlencode "limit=5")
echo "$MEM_HIT" | python3 -m json.tool
echo "$MEM_HIT" | python3 -c "import json,sys; d=json.load(sys.stdin); hits=d['hits']; assert any('vec0' in str(h.get('via','')) and h.get('distance') is not None for h in hits), f'no vec0 hit: {hits}'"

echo "=== 3. LIVE GEOMAP & /api/control PROOF ==="
GPS=$(curl -fsS -m 15 "${AUTH[@]}" "$BASE/api/hive/gps/status")
echo "$GPS" | python3 -c "import json,sys; d=json.load(sys.stdin); print(json.dumps(d, indent=2))"
LIB=$(curl -fsS -m 15 "${AUTH[@]}" -X POST "$BASE/api/control" -d '{"action":"library","args":{"limit":10}}')
echo "$LIB" | python3 -c "import json,sys; d=json.load(sys.stdin); print('library ok=', d['ok'], 'entries=', len(d.get('entries',[]))); assert d['ok']"

echo "=== 4. LIVE CODEDIFF DIAGNOSTICS PROOF ==="
DIFF=$(curl -fsS -m 60 "${AUTH[@]}" -X POST "$BASE/api/hive/pane/action" \
  -d "{\"action\":\"cargo_check\",\"args\":{\"repo\":\"$ROOT\"}}")
echo "$DIFF" | python3 -c "import json,sys; d=json.load(sys.stdin); print(json.dumps({'ok':d.get('ok'),'branch':d.get('branch'),'files_count':len(d.get('files',[])),'cargo_check':d.get('cargo_check')}, indent=2)); assert d['ok'] and d['branch'] and d['cargo_check']['ok']"

echo "=== 5. LIVE VISIONCAM MULTIMODAL PROOF ==="
VIS=$(curl -fsS -m 25 "${AUTH[@]}" -X POST "$BASE/api/hive/pane/action" \
  -d '{"action":"vision_analyze","args":{"source":"screen","prompt":"Describe concisely what is visible on the desktop right now."}}')
echo "$VIS" | python3 -m json.tool
echo "$VIS" | python3 -c "import json,sys; d=json.load(sys.stdin); assert d['ok'] and len(d.get('analysis',''))>10"

echo "=== 6. LIVE RESEARCH MULTI-SOURCE PROOF ==="
RES=$(curl -fsS -m 45 "${AUTH[@]}" -X POST "$BASE/api/mobile/ask" \
  -d '{"text":"research the Italian Codice Rosso law 69/2019","source":"dock","desk_speak":false}')
echo "$RES" | python3 -c "import json,sys; d=json.load(sys.stdin); print(json.dumps({'ok':d.get('ok'),'route':d.get('route'),'elapsed_ms':d.get('elapsed_ms'),'speech_preview':d.get('speech','')[:240]}, indent=2)); assert d['ok']"

echo "=== 7. LIVE LABBENCH & LIFEOPS PROOF ==="
LAB=$(curl -fsS -m 15 "${AUTH[@]}" -X POST "$BASE/api/hive/pane/action" -d '{"action":"lab_scan","args":{}}')
echo "LAB:" && echo "$LAB" | python3 -c "import json,sys; d=json.load(sys.stdin); print(json.dumps({'ok':d['ok'],'serial_ports':d['serial_ports'],'usb_count':len(d['usb_devices']),'usb_sample':d['usb_devices'][:3]}, indent=2)); assert d['ok'] and len(d['usb_devices'])>0"
LIFE_ADD=$(curl -fsS -m 10 "${AUTH[@]}" -X POST "$BASE/api/hive/pane/action" -d '{"action":"life_add","args":{"kind":"task","title":"gauntlet_check_item"}}')
LIFE_ID=$(echo "$LIFE_ADD" | python3 -c "import json,sys; print(json.load(sys.stdin)['id'])")
LIFE_LIST=$(curl -fsS -m 10 "${AUTH[@]}" -X POST "$BASE/api/hive/pane/action" -d '{"action":"life_list","args":{}}')
LIFE_DEL=$(curl -fsS -m 10 "${AUTH[@]}" -X POST "$BASE/api/hive/pane/action" -d "{\"action\":\"life_delete\",\"args\":{\"id\":$LIFE_ID}}")
echo "LIFE_ADD=$LIFE_ADD"
echo "LIFE_DEL=$LIFE_DEL"
echo "$LIFE_LIST" | python3 -c "import json,sys; d=json.load(sys.stdin); assert d['ok'] and any(i['id']==$LIFE_ID for i in d['items'])"

echo "=== 8. ZERO-REGRESSIONS GATE ==="
./scripts/verify-truth.sh

echo "=== 9. FINALTRANSCRIPT MIC BUS PROOF (buttersauce.sock) ==="
python3 - <<'PY'
import json, os, socket, threading, time, urllib.request, uuid

env = os.path.expanduser("~/.config/buttersauce/buttersauce.env")
secret = ""
for l in open(env):
    if l.strip().startswith("BUTTERSAUCE_BUS_SECRET="):
        secret = l.strip().split("=", 1)[1].strip().strip('"')
hdr = {"Authorization": f"Bearer {secret}"}

events = []
stop = threading.Event()
t0 = time.time()
def reader():
    req = urllib.request.Request(f"{os.environ.get('BUTTERSAUCE_HIVE_HTTP', 'http://127.0.0.1:7855')}/sse", headers=hdr)
    with urllib.request.urlopen(req, timeout=55) as r:
        for raw in r:
            if stop.is_set(): break
            s = raw.decode("utf-8", "replace").strip()
            if s.startswith("data:") and ('"CognitiveTrace"' in s or '"FloorChanged"' in s or '"Ui"' in s):
                events.append((int((time.time() - t0) * 1000), s[5:].strip()))
t = threading.Thread(target=reader, daemon=True)
t.start()
time.sleep(0.4)

tid = str(uuid.uuid4())
sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
sock.connect(os.environ.get("BUTTERSAUCE_SOCK", os.path.join(os.getcwd(), "run/buttersauce.sock")))
_ = sock.recv(4096)
sock.sendall((json.dumps({"op": "auth", "secret": secret}) + "\n").encode())
_ = sock.recv(4096)
sock.sendall((json.dumps({"op": "pub", "event": {"type": "CognitiveTrace", "ts": "2026-11-16T08:40:00Z", "turn_id": tid, "trace": {"kind": "heard", "source": "mic", "text": "Hey Edan, find the nearest print shop.", "asr_ms": 140}}}) + "\n").encode())
sock.sendall((json.dumps({"op": "pub", "event": {"type": "FinalTranscript", "ts": "2026-11-16T08:40:00Z", "turn_id": tid, "text": "Hey Edan, find the nearest print shop.", "confidence": 0.95}}) + "\n").encode())
sock.close()

deadline = time.time() + 45.0
while time.time() < deadline:
    if any(tid in e and '"speak"' in e for _, e in events):
        time.sleep(0.5)
        break
    time.sleep(0.2)
stop.set()

mine = [(dt, e) for dt, e in events if tid in e or '"FloorChanged"' in e]
for dt, e in mine:
    print(f"+{dt:5d}ms {e[:280]}")
assert any(tid in e and '"thinking"' in e for _, e in events), "missing floor thinking"
assert any(tid in e and '"thought"' in e for _, e in events), "missing Thought"
assert any(tid in e and 'geo_radar' in e for _, e in events), "missing geo_radar tool_call"
assert any(tid in e and '"speak"' in e for _, e in events), "missing Speak"
PY
echo "verify-all-systems: ALL 9 GATES PASSED"

