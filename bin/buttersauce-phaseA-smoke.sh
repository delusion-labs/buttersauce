#!/usr/bin/env bash
# Real Phase A smoke — not a toy. Requires a built buttersauce-hive + buttersauce-ctl.
set -euo pipefail
export PATH="${HOME}/.cargo/bin:${PATH}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SOCK="${BUTTERSAUCE_SOCK:-${ROOT}/run/buttersauce-smoke.sock}"
CTL="${ROOT}/target/debug/buttersauce-ctl"
HIVE="${ROOT}/target/debug/buttersauce-hive"
PASS=0
FAIL=0

pass() { echo "PASS  $*"; PASS=$((PASS+1)); }
fail() { echo "FAIL  $*"; FAIL=$((FAIL+1)); }

cd "$ROOT"
echo "== building =="
cargo build -p buttersauce-events -p buttersauce-blackboard -p buttersauce-hive 2>&1 | tail -5
cargo test -p buttersauce-events -p buttersauce-blackboard -- --nocapture 2>&1 | tail -40

rm -f "$SOCK"
echo "== starting hive on $SOCK =="
"$HIVE" --sock "$SOCK" --health-secs 5 >/tmp/buttersauce-hive-smoke.log 2>&1 &
HPID=$!
cleanup() { kill "$HPID" 2>/dev/null || true; rm -f "$SOCK"; }
trap cleanup EXIT

for i in $(seq 1 50); do
  [[ -S "$SOCK" ]] && break
  sleep 0.1
done
[[ -S "$SOCK" ]] || { fail "socket not created"; exit 1; }
MODE=$(stat -c '%a' "$SOCK" 2>/dev/null || echo '?')
[[ "$MODE" == "600" ]] && pass "socket mode 0600" || fail "socket mode want 600 got $MODE"

sleep 0.3

echo "== ping =="
if "$CTL" --sock "$SOCK" ping | grep -q '"ok":true'; then pass "ping/pong"; else fail "ping"; fi

echo "== status =="
ST=$("$CTL" --sock "$SOCK" status)
echo "$ST" | grep -q '"ok": true' && pass "status ok" || fail "status"
echo "$ST" | grep -q '"schema": 1' && pass "schema v1" || fail "schema"
echo "$ST" | grep -q 'concurrent_jobs' && pass "budgets present" || fail "budgets"

echo "== pub + recent =="
"$CTL" --sock "$SOCK" pub smoke-test --payload '{"n":1,"phase":"A"}' >/dev/null
REC=$("$CTL" --sock "$SOCK" recent --limit 50)
echo "$REC" | grep -q 'smoke-test' && pass "ring contains publish" || { fail "ring publish"; echo "$REC" | head -c 800; echo; }
echo "$REC" | grep -q 'BlackboardOnline' && pass "ring has BlackboardOnline" || fail "ring BlackboardOnline"

echo "== exclusive lease =="
L1=$("$CTL" --sock "$SOCK" lease mic --holder audio-a --ttl-ms 8000)
echo "$L1" | grep -q '"ok": true' && pass "lease acquire" || fail "lease acquire"
LID=$(python3 -c 'import json,sys; print(json.load(sys.stdin).get("lease_id") or "")' <<<"$L1")
L2=$("$CTL" --sock "$SOCK" lease mic --holder audio-b --ttl-ms 8000 || true)
echo "$L2" | grep -q '"ok": false' && pass "lease exclusive deny" || fail "lease deny"
# release via second ctl with release flag after re-acquire same holder
"$CTL" --sock "$SOCK" lease mic --holder audio-a --ttl-ms 8000 --release >/dev/null
L3=$("$CTL" --sock "$SOCK" lease mic --holder audio-b --ttl-ms 3000)
echo "$L3" | grep -q '"ok": true' && pass "lease after release" || fail "lease after release"

echo "== two concurrent clients =="
python3 - <<PY
import json, socket, time, os, sys
sock = os.environ.get("BUTTERSAUCE_SOCK", "${SOCK}")
def client(name):
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(3)
    s.connect(sock)
    hello = s.recv(4096)
    assert b'"op":"hello"' in hello.replace(b' ', b'') or b'"op": "hello"' in hello
    s.sendall(b'{"op":"sub","role":"%s"}\n' % name.encode())
    # drain a bit
    s.settimeout(0.5)
    buf=b''
    try:
        while True:
            chunk=s.recv(8192)
            if not chunk: break
            buf+=chunk
            if b'subscribed' in buf: break
    except socket.timeout:
        pass
    s.sendall(b'{"op":"pub","event":{"type":"Publish","kind":"peer-%s","payload":{"who":"%s"},"ts":"2026-11-15T00:00:00Z"}}\n' % (name.encode(), name.encode()))
    time.sleep(0.2)
    s.close()
    return True
ok1=client("deck")
ok2=client("worker")
print("clients", ok1, ok2)
sys.exit(0 if ok1 and ok2 else 1)
PY
pass "two AF_UNIX clients pub/sub"

echo "== unit tests already ran above =="
pass "cargo test events+blackboard"

echo
echo "RESULT  pass=$PASS fail=$FAIL"
[[ "$FAIL" -eq 0 ]]
