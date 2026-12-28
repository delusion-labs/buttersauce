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
# systemd hive binds run/buttersauce.sock. Do not inherit a stale aiden.sock path.
export BUTTERSAUCE_SOCK="$ROOT/run/buttersauce.sock"
export BUTTERSAUCE_HIVE_HTTP="$BASE"

echo "=== 1. ORCHESTRATOR & MODEL FLEET MATRIX ==="
MATRIX=$(curl -fsS -m 60 "${AUTH[@]}" "$BASE/api/hive/orchestrator/matrix")
echo "$MATRIX" | python3 -m json.tool
echo "$MATRIX" | python3 -c "
import json,sys
d=json.load(sys.stdin)
assert d['ok'] and len(d['models'])>=4 and all(t['status']=='active_wired' for t in d['supervisor_tasks'])
by_provider={m.get('provider'): m for m in d['models']}
for provider in ('nvidia-nemotron-ultra','nvidia-nemotron-fast'):
    row=by_provider.get(provider)
    assert row is not None, f'missing {provider}'
    assert row.get('ok') is True, f'{provider} probe failed: {row}'
dead=[m for m in d['models'] if m.get('ok') is not True]
if dead:
    print('fleet_probe_failures', dead)
"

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
GEO_Q=$(python3 - <<'PY'
import random
pois = ["bakery", "library", "dentist", "florist", "laundry", "bookstore", "museum", "hardware store", "veterinary clinic", "tailor"]
print(f"find the nearest {random.choice(pois)}")
PY
)
echo "geo_query=$GEO_Q"
GEO=$(GEO_Q="$GEO_Q" python3 -c "import json,os; print(json.dumps({'action':'geo_find','args':{'query':os.environ['GEO_Q']}}))")
GEO=$(curl -fsS -m 25 "${AUTH[@]}" -X POST "$BASE/api/hive/pane/action" -d "$GEO")
echo "$GEO" | GPS_JSON="$GPS" python3 -c "
import json,sys,os
gps=json.loads(os.environ['GPS_JSON'])
d=json.load(sys.stdin)
print(json.dumps({'ok':d.get('ok'),'error':d.get('error'),'stops':[{'name':s.get('name'),'distance_km':s.get('distance_km')} for s in d.get('stops',[])][:5]}, indent=2))
fresh = gps.get('kind')=='live' or gps.get('has_live') is True
if not fresh:
    assert d.get('ok') is False, d
    err=str(d.get('error','')).lower()
    assert 'fresh gps' in err or 'gps' in err, d
else:
    stops=d.get('stops') or []
    assert d.get('ok') and stops, d
    street_prefixes=('via ','viale ','corso ','piazza ','piazzale ','largo ','vicolo ','contrada ')
    for s in stops:
        name=(s.get('name') or '').strip()
        assert name, s
        low=name.lower()
        assert not low.startswith(street_prefixes), f'street label returned as shop: {name}'
"
# Named-POI quality uses last stored coordinates as a map origin only.
# Nearby product lookup above still refuses a stale GPS fix.
MAP_BODY=$(GEO_Q="$GEO_Q" python3 -c "import json,os; print(json.dumps({'action':'geo_find','args':{'query':os.environ['GEO_Q'],'origin_mode':'map'}}))")
MAP_GEO=$(curl -fsS -m 25 "${AUTH[@]}" -X POST "$BASE/api/hive/pane/action" -d "$MAP_BODY")
echo "$MAP_GEO" | python3 -c "
import json,sys
d=json.load(sys.stdin)
stops=d.get('stops') or []
print('map_origin_geo', json.dumps({'ok':d.get('ok'),'origin_kind':d.get('origin_kind'),'source':d.get('source'),'stops':[{'name':s.get('name'),'distance_km':s.get('distance_km')} for s in stops][:5]}, indent=2))
assert d.get('origin_kind')=='last_known_map', d
assert d.get('ok') and stops, d
street_prefixes=('via ','viale ','corso ','piazza ','piazzale ','largo ','vicolo ','contrada ')
for s in stops:
    name=(s.get('name') or '').strip()
    dist=s.get('distance_km')
    assert name, s
    low=name.lower()
    assert not low.startswith(street_prefixes), f'street label returned as shop: {name}'
    assert dist is not None and float(dist) <= 35.0, s
"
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
RES_Q=$(python3 - <<'PY'
import json, random, re, urllib.request
stop={'about','after','research','search','look','what','when','where','which','with','from','that','this','have','the'}
title=None
for _ in range(8):
    req=urllib.request.Request(
        'https://en.wikipedia.org/api/rest_v1/page/random/summary',
        headers={'User-Agent':'BUTTERSAUCE-research/0.2 (local-assistant)'},
    )
    with urllib.request.urlopen(req, timeout=15) as resp:
        data=json.load(resp)
    cand=(data.get('title') or '').strip()
    tokens=[t for t in re.findall(r'[a-z0-9]+', cand.lower()) if len(t)>=4 and t not in stop]
    if cand and tokens and data.get('type') != 'disambiguation':
        title=cand
        break
if not title:
    raise SystemExit('could not draw a random Wikipedia topic with content tokens')
print('research ' + title)
PY
)
echo "research_query=$RES_Q"
PANE_BODY=$(RES_Q="$RES_Q" python3 -c "import json,os; print(json.dumps({'action':'research','args':{'query':os.environ['RES_Q']}}))")
PANE=$(curl -fsS -m 45 "${AUTH[@]}" -X POST "$BASE/api/hive/pane/action" -d "$PANE_BODY")
echo "$PANE" | RES_Q="$RES_Q" python3 -c "
import json,sys,os,re
q=os.environ['RES_Q']
d=json.load(sys.stdin)
print(json.dumps({'ok':d.get('ok'),'source':d.get('source'),'links':len(d.get('links') or []),'spoken':(d.get('spoken') or '')[:240]}, indent=2))
assert d.get('ok') is True, d
links=d.get('links') or []
assert links, d
spoken=(d.get('spoken') or d.get('text') or '').lower()
stop={'about','after','research','search','look','what','when','where','which','with','from','that','this','have'}
tokens=[t for t in re.findall(r'[a-z0-9]+', q.lower()) if len(t)>=4 and t not in stop]
assert tokens, q
need=len(tokens) if len(tokens)<=4 else (len(tokens)+1)//2
hits=sum(1 for t in tokens if t in spoken)
assert hits >= need, f'spoken missed query topic {tokens}: {spoken}'
titles=' '.join(((l.get('title') or '')+' '+(l.get('url') or '')).lower() for l in links)
title_hits=sum(1 for t in tokens if t in titles)
assert title_hits >= need, f'source titles missed query topic {tokens}: {titles}'
"
ASK_BODY=$(RES_Q="$RES_Q" python3 -c "import json,os; print(json.dumps({'text':os.environ['RES_Q'],'source':'dock','desk_speak':False}))")
RES=$(curl -fsS -m 60 "${AUTH[@]}" -X POST "$BASE/api/mobile/ask" -d "$ASK_BODY")
echo "$RES" | RES_Q="$RES_Q" python3 -c "
import json,sys,os,re
q=os.environ['RES_Q']
d=json.load(sys.stdin)
print(json.dumps({'ok':d.get('ok'),'route':d.get('route'),'elapsed_ms':d.get('elapsed_ms'),'speech_preview':(d.get('speech') or '')[:240]}, indent=2))
assert d.get('ok') is True, d
route=str(d.get('route') or '')
assert 'hud_dispatch' not in route, f'research routed to HUD: {route}'
speech=(d.get('speech') or '').lower()
stop={'about','after','research','search','look','what','when','where','which','with','from','that','this','have'}
tokens=[t for t in re.findall(r'[a-z0-9]+', q.lower()) if len(t)>=4 and t not in stop]
need=len(tokens) if len(tokens)<=4 else (len(tokens)+1)//2
hits=sum(1 for t in tokens if t in speech)
assert hits >= need, f'speech missed query topic {tokens}: {speech}'
"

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
hive = os.environ.get("BUTTERSAUCE_HIVE_HTTP", "http://127.0.0.1:7855")
sock_path = os.environ.get("BUTTERSAUCE_SOCK", os.path.join(os.getcwd(), "run/buttersauce.sock"))

# Gate 8 can briefly recycle hive; wait until HTTP and the unix socket answer again.
ready_deadline = time.time() + 30.0
while time.time() < ready_deadline:
    try:
        with urllib.request.urlopen(hive + "/health", timeout=2) as r:
            if json.load(r).get("ok") is True and os.path.exists(sock_path):
                break
    except Exception:
        pass
    time.sleep(0.3)
else:
    raise SystemExit("hive/sock not ready for mic-bus proof")

events = []
reader_error = []
stop = threading.Event()
t0 = time.time()
def reader():
    try:
        req = urllib.request.Request(hive + "/sse", headers=hdr)
        with urllib.request.urlopen(req, timeout=55) as r:
            for raw in r:
                if stop.is_set(): break
                s = raw.decode("utf-8", "replace").strip()
                if s.startswith("data:") and ('"CognitiveTrace"' in s or '"FloorChanged"' in s or '"Ui"' in s):
                    events.append((int((time.time() - t0) * 1000), s[5:].strip()))
    except Exception as exc:
        reader_error.append(str(exc))
t = threading.Thread(target=reader, daemon=True)
t.start()
time.sleep(0.4)
if reader_error:
    raise SystemExit(f"SSE reader failed: {reader_error[0]}")

tid = str(uuid.uuid4())
import random
poi = random.choice(["bakery", "library", "dentist", "florist", "laundry", "bookstore", "museum", "hardware store", "veterinary clinic", "tailor"])
utter = f"Hey Buttersauce, find the nearest {poi}."
print(f"mic_query={utter}")
sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
sock.settimeout(10)
last_err = None
for _ in range(20):
    try:
        sock.connect(sock_path)
        last_err = None
        break
    except OSError as exc:
        last_err = exc
        time.sleep(0.25)
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(10)
if last_err is not None:
    raise last_err
_ = sock.recv(4096)
sock.sendall((json.dumps({"op": "auth", "secret": secret}) + "\n").encode())
_ = sock.recv(4096)
sock.sendall((json.dumps({"op": "pub", "event": {"type": "CognitiveTrace", "ts": "2026-11-16T08:40:00Z", "turn_id": tid, "trace": {"kind": "heard", "source": "mic", "text": utter, "asr_ms": 140}}}) + "\n").encode())
sock.sendall((json.dumps({"op": "pub", "event": {"type": "FinalTranscript", "ts": "2026-11-16T08:40:00Z", "turn_id": tid, "text": utter, "confidence": 0.95}}) + "\n").encode())
sock.close()

deadline = time.time() + 45.0
while time.time() < deadline:
    if any(tid in e and '"speak"' in e for _, e in events):
        time.sleep(0.5)
        break
    time.sleep(0.2)
stop.set()
if reader_error:
    raise SystemExit(f"SSE reader failed: {reader_error[0]}")

mine = [(dt, e) for dt, e in events if tid in e or '"FloorChanged"' in e]
for dt, e in mine:
    print(f"+{dt:5d}ms {e[:280]}")
assert any(tid in e and '"thinking"' in e for _, e in events), "missing floor thinking"
assert any(tid in e and '"thought"' in e for _, e in events), "missing Thought"
assert any(tid in e and 'geo_radar' in e for _, e in events), "missing geo_radar tool_call"
assert any(tid in e and '"speak"' in e for _, e in events), "missing Speak"
speak_blob = " ".join(e for _, e in events if tid in e and '"speak"' in e).lower()
assert "print shop" not in speak_blob
gps_req = urllib.request.Request(f"{os.environ.get('BUTTERSAUCE_HIVE_HTTP', 'http://127.0.0.1:7855')}/api/hive/gps/status", headers=hdr)
with urllib.request.urlopen(gps_req, timeout=10) as r:
    gps = json.load(r)
if gps.get("kind") != "live":
    assert any(tok in speak_blob for tok in ("gps", "fix", "stale", "nearby")), speak_blob[:400]
PY
echo "verify-all-systems: ALL 9 GATES PASSED"

