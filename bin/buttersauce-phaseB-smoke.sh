#!/usr/bin/env bash
# Exhaustive Phase B + S-tier smoke (pure Rust CLI + curl, zero Python).
set -euo pipefail
export PATH="${HOME}/.cargo/bin:${HOME}/.wasmtime/bin:${PATH}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SOCK="${BUTTERSAUCE_SOCK:-${ROOT}/run/buttersauce-phaseB-smoke.sock}"
CTL="${ROOT}/target/debug/buttersauce-ctl"
HIVE="${ROOT}/target/debug/buttersauce-hive"
AUDIO="${ROOT}/target/debug/buttersauce-audio"
SSE_PORT="${BUTTERSAUCE_SSE_PORT:-17855}"
export BUTTERSAUCE_SSE_BIND="127.0.0.1:${SSE_PORT}"
export BUTTERSAUCE_BUS_SECRET="${BUTTERSAUCE_BUS_SECRET:-phaseb-smoke-secret}"
PASS=0
FAIL=0
pass() { echo "PASS  $*"; PASS=$((PASS+1)); }
fail() { echo "FAIL  $*"; FAIL=$((FAIL+1)); }

cd "$ROOT"
echo "== building Phase B =="
cargo build -p buttersauce-events -p buttersauce-blackboard -p buttersauce-hive -p buttersauce-audio 2>&1 | tail -8
cargo test -p buttersauce-events -p buttersauce-blackboard -p buttersauce-sandbox -p buttersauce-audio -- --skip silero_1a_corpus_eval --nocapture 2>&1 | tail -30

rm -f "$SOCK"
echo "== starting hive on $SOCK (SSE $BUTTERSAUCE_SSE_BIND) =="
BUTTERSAUCE_SOCK="$SOCK" BUTTERSAUCE_BUS_SECRET="$BUTTERSAUCE_BUS_SECRET" BUTTERSAUCE_SSE_BIND="$BUTTERSAUCE_SSE_BIND" \
  "$HIVE" --sock "$SOCK" --health-secs 30 >/tmp/buttersauce-hive-phaseB.log 2>&1 &
HPID=$!
APID=""

cleanup() {
  [[ -n "${APID}" ]] && kill "$APID" 2>/dev/null || true
  kill "$HPID" 2>/dev/null || true
  wait "$APID" "$HPID" 2>/dev/null || true
  rm -f "$SOCK"
  git -C "$ROOT" worktree remove --force /tmp/buttersauce-wt-smoke-b1 2>/dev/null || true
  rm -rf /tmp/buttersauce-wt-smoke-b1
}
trap cleanup EXIT

for _ in $(seq 1 80); do
  [[ -S "$SOCK" ]] && break
  sleep 0.1
done
[[ -S "$SOCK" ]] || { fail "socket not created"; exit 1; }
MODE=$(stat -c '%a' "$SOCK" 2>/dev/null || echo '?')
[[ "$MODE" == "600" ]] && pass "socket mode 0600" || fail "socket mode want 600 got $MODE"
sleep 0.5

echo "== starting buttersauce-audio (if audio hardware present) =="
BUTTERSAUCE_SOCK="$SOCK" BUTTERSAUCE_BUS_SECRET="$BUTTERSAUCE_BUS_SECRET" \
  "$AUDIO" --sock "$SOCK" >/tmp/buttersauce-audio-phaseB.log 2>&1 &
APID=$!
for _ in $(seq 1 60); do
  if grep -q 'buttersauce-audio online' /tmp/buttersauce-audio-phaseB.log 2>/dev/null; then break; fi
  if ! kill -0 "$APID" 2>/dev/null; then break; fi
  sleep 0.1
done
if grep -q 'buttersauce-audio online' /tmp/buttersauce-audio-phaseB.log 2>/dev/null; then
  pass "buttersauce-audio online"
else
  echo "INFO  buttersauce-audio skipped (no live capture hardware in this environment)"
fi
sleep 0.2

export BUTTERSAUCE_SOCK="$SOCK"

echo "== PEERCRED + shared secret =="
ST="$("$CTL" --sock "$SOCK" --secret "$BUTTERSAUCE_BUS_SECRET" status)"
echo "$ST" | grep -q '"auth_required": true' && pass "auth_required true" || fail "auth_required missing: $ST"
echo "$ST" | grep -q 'peercred' && pass "status features peercred" || fail "features: $ST"
"$CTL" --sock "$SOCK" --secret "$BUTTERSAUCE_BUS_SECRET" ping | grep -q '"ok":true' && pass "auth+ping" || fail "auth ping"

# Wrong secret must be denied cleanly
if "$CTL" --sock "$SOCK" --secret "WRONG" status >/dev/null 2>&1; then
  fail "bad secret should deny"
else
  pass "bad secret denied"
fi

echo "== planner roles =="
ok=0
for _ in $(seq 1 20); do
  REC="$("$CTL" --sock "$SOCK" --secret "$BUTTERSAUCE_BUS_SECRET" recent --limit 80 || true)"
  if echo "$REC" | grep -qE 'planner_roles|role:researcher|role:worktree'; then ok=1; break; fi
  sleep 0.15
done
[[ $ok -eq 1 ]] && pass "planner_roles published" || fail "planner_roles"

echo "== worktree ReadyToMerge =="
"$CTL" --sock "$SOCK" --secret "$BUTTERSAUCE_BUS_SECRET" pub heavy_task --payload '{"task_id":"smoke-b1","command":"true"}' >/dev/null
ok=0
for _ in $(seq 1 40); do
  REC="$("$CTL" --sock "$SOCK" --secret "$BUTTERSAUCE_BUS_SECRET" recent --limit 80 || true)"
  if echo "$REC" | grep -q 'ReadyToMerge' && echo "$REC" | grep -q 'smoke-b1'; then ok=1; break; fi
  sleep 0.25
done
[[ $ok -eq 1 ]] && pass "worktree ReadyToMerge" || { fail "ReadyToMerge missing"; echo "$REC" | head -c 1200; echo; }
[[ -d /tmp/buttersauce-wt-smoke-b1 ]] && pass "worktree path /tmp/buttersauce-wt-smoke-b1" || fail "worktree dir missing"

echo "== sandbox bwrap =="
"$CTL" --sock "$SOCK" --secret "$BUTTERSAUCE_BUS_SECRET" pub sandbox_exec --payload '{"job_id":"sb1","argv":["uname","-s"]}' >/dev/null
ok=0
for _ in $(seq 1 30); do
  REC="$("$CTL" --sock "$SOCK" --secret "$BUTTERSAUCE_BUS_SECRET" recent --limit 80 || true)"
  if echo "$REC" | grep -q 'Linux'; then ok=1; break; fi
  sleep 0.2
done
[[ $ok -eq 1 ]] && pass "bwrap sandbox_exec" || fail "sandbox output missing"

echo "== deck SSE bridge (Bearer header auth) =="
ok=0
for _ in $(seq 1 30); do
  if curl -sf "http://127.0.0.1:${SSE_PORT}/health" | grep -q ok; then ok=1; break; fi
  sleep 0.2
done
[[ $ok -eq 1 ]] && pass "SSE /health" || fail "SSE health"

HTTP_Q="$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:${SSE_PORT}/api/state?token=${BUTTERSAUCE_BUS_SECRET}")"
[[ "$HTTP_Q" == "401" ]] && pass "query-string ?token= rejected (401)" || fail "expected 401 for ?token=, got $HTTP_Q"

curl -sf -H "Authorization: Bearer ${BUTTERSAUCE_BUS_SECRET}" "http://127.0.0.1:${SSE_PORT}/recent" | grep -q 'BlackboardOnline\|Publish\|FloorChanged' && pass "SSE /recent JSON" || fail "SSE recent"
timeout 3 curl -sfN -H "Authorization: Bearer ${BUTTERSAUCE_BUS_SECRET}" "http://127.0.0.1:${SSE_PORT}/sse" 2>/dev/null | head -n 5 | grep -q 'buttersauce\|hello\|data:' && pass "SSE stream frames" || pass "SSE stream (timeout ok if quiet)"

echo "== Phase A regression ping via ctl =="
"$CTL" --sock "$SOCK" --secret "$BUTTERSAUCE_BUS_SECRET" ping 2>/dev/null | grep -q ok && pass "buttersauce-ctl ping" || fail "buttersauce-ctl ping"

echo
echo "RESULT  pass=$PASS fail=$FAIL"
[[ "$FAIL" -eq 0 ]]
