#!/usr/bin/env bash
# BUTTERSAUCE truth gate — prefer red over theatrical green.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
FAIL=0
note() { printf 'VERIFY: %s\n' "$*"; }
bad()  { printf 'FAIL: %s\n' "$*"; FAIL=1; }
ok()   { printf 'OK: %s\n' "$*"; }

if ! command -v rg >/dev/null 2>&1; then
  echo "FAIL: ripgrep (rg) is required for verify-truth.sh (refusing false green)" >&2
  exit 1
fi

note "repo=$ROOT"

if rg -n 'sqlite3' crates/ deck/ --glob '!**/target/**' --glob '!**/node_modules/**' --glob '!**/Cargo.lock' 2>/dev/null | rg -v '^\s*$' >/tmp/buttersauce-sqlite3-rg.txt; then
  bad "sqlite3 string still present (deck must use Hive Mind API; hive uses rusqlite):"
  head -40 /tmp/buttersauce-sqlite3-rg.txt
else
  ok "no sqlite3 string in crates/ + deck/"
fi

if rg -n 'buttersauce_sandbox|buttersauce-sandbox' deck/src-tauri/src/ deck/src-tauri/Cargo.toml 2>/dev/null | rg -v '^\s*$' >/tmp/buttersauce-deck-sandbox.txt; then
  bad "deck still depends on buttersauce-sandbox (glass must use Hive Mind API only):"
  cat /tmp/buttersauce-deck-sandbox.txt
else
  ok "deck has no buttersauce-sandbox dependency"
fi

if rg -ni 'facchiano|demo fallback|\bmock\b' crates/ deck/src/ deck/src-tauri/src/ bin/ --glob '!**/node_modules/**' 2>/dev/null | rg -v '^\s*$' >/tmp/buttersauce-theater-rg.txt; then
  bad "theater strings still present:"
  head -40 /tmp/buttersauce-theater-rg.txt
else
  ok "no facchiano / demo fallback / mock in crates/ + deck/ + bin/"
fi

if find data -type f \( -iname '*facchiano*' -o -iname '*demo*' -o -iname '*mock*seed*' \) 2>/dev/null | rg -v '^\s*$' >/tmp/buttersauce-theater-data.txt; then
  bad "theater data files:"
  cat /tmp/buttersauce-theater-data.txt
else
  ok "no facchiano/demo/mock-seed data files"
fi

if rg -n '#\[allow\(dead_code\)\]' crates/ deck/src-tauri/src/ >/tmp/buttersauce-allow-dead.txt 2>/dev/null; then
  bad "#[allow(dead_code)] stubs remain:"
  cat /tmp/buttersauce-allow-dead.txt
else
  ok "no #[allow(dead_code)] in crates/ or deck/src-tauri/src/"
fi

# Real argv only — ignore doc/comments that say "no bash -lc".
# rg -n lines look like path:lineno:content — strip comment hits after the lineno.
if rg -n 'bash.*-lc|"-lc"|python3.*"-c"' crates/ deck/src-tauri/src/ --glob '*.rs' \
  | rg -v 'buttersauce-sandbox|forbidden|reject|:[0-9]+:[[:space:]]*//' \
  >/tmp/buttersauce-shell-c.txt 2>/dev/null; then
  if [[ -s /tmp/buttersauce-shell-c.txt ]]; then
    bad "shell/python -c/-lc still present:"
    cat /tmp/buttersauce-shell-c.txt
  else
    ok "no shell -c/-lc"
  fi
else
  ok "no shell -c/-lc"
fi

note "cargo clippy --all-targets -- -D warnings (workspace)"
if cargo clippy --workspace --all-targets -- -D warnings 2>/tmp/buttersauce-cargo-clippy.txt; then
  ok "cargo clippy (workspace) passed"
else
  bad "cargo clippy (workspace) failed"
  tail -80 /tmp/buttersauce-cargo-clippy.txt
fi

if [[ "${BUTTERSAUCE_SKIP_DECK_CLIPPY:-0}" == "1" ]]; then
  ok "cargo clippy (deck/src-tauri) skipped here (verified in dedicated deck-frontend-and-tauri job)"
else
  note "cargo clippy --all-targets -- -D warnings (deck/src-tauri)"
  if (cd deck/src-tauri && cargo clippy --all-targets -- -D warnings) 2>/tmp/buttersauce-deck-clippy.txt; then
    ok "cargo clippy (deck/src-tauri) passed"
  else
    bad "cargo clippy (deck/src-tauri) failed"
    tail -80 /tmp/buttersauce-deck-clippy.txt
  fi
fi

note "vision HTTP client construction only in frame_firewall.rs"
VISION_CLIENT=$( { rg -n 'reqwest::Client::(builder|new)|Client::builder\(\)|Client::new\(\)' \
  crates/buttersauce-hive/src/hive_api/vision.rs \
  crates/buttersauce-hive/src/vision.rs \
  crates/buttersauce-hive/src/screen_session.rs \
  crates/buttersauce-hive/src/engine/tools.rs \
  --glob '*.rs' || true; } | wc -l | tr -d ' ')
if [[ "$VISION_CLIENT" -gt 0 ]]; then
  bad "vision code constructs reqwest Client outside frame_firewall ($VISION_CLIENT hits)"
  rg -n 'reqwest::Client::(builder|new)|Client::builder\(\)|Client::new\(\)' \
    crates/buttersauce-hive/src/hive_api/vision.rs \
    crates/buttersauce-hive/src/vision.rs \
    crates/buttersauce-hive/src/screen_session.rs \
    crates/buttersauce-hive/src/engine/tools.rs || true
else
  ok "vision outbound HTTP uses frame_firewall client only"
fi
# Structural clippy-equivalent: vision files must not construct reqwest clients.
# A planted Client::builder in those files fails this gate (CI red).
if rg -n 'reqwest::Client::builder|reqwest::Client::new' \
  crates/buttersauce-hive/src/hive_api/vision.rs \
  crates/buttersauce-hive/src/vision.rs \
  crates/buttersauce-hive/src/screen_session.rs \
  crates/buttersauce-hive/src/engine/tools.rs >/dev/null; then
  bad "clippy-equivalent vision client gate failed"
fi

# pipefail: empty filtered rg is exit 1 — do not abort the gate.
CMD_OUTSIDE=$( { rg -n 'Command::new\(' crates/ deck/src-tauri/src/ --glob '*.rs' --glob '!**/tests/**' || true; } \
  | { rg -v 'crates/buttersauce-sandbox/' || true; } \
  | wc -l | tr -d ' ')
if [[ "$CMD_OUTSIDE" -gt 0 ]]; then
  bad "Command::new outside buttersauce-sandbox: $CMD_OUTSIDE sites"
  { rg -n 'Command::new\(' crates/ deck/src-tauri/src/ --glob '*.rs' --glob '!**/tests/**' || true; } | { rg -v 'crates/buttersauce-sandbox/' || true; } | head -60
else
  ok "no Command::new outside buttersauce-sandbox"
fi

if [[ "${BUTTERSAUCE_VERIFY_OFFLINE:-0}" != "1" ]]; then
  export BUTTERSAUCE_SOCK="$ROOT/run/buttersauce.sock"
  if ss -ltn 2>/dev/null | rg -q '127\.0\.0\.1:7855'; then
    if curl -fsS -m 2 http://127.0.0.1:7855/health >/dev/null; then
      ok "hive health 127.0.0.1:7855"
    else
      bad "port 7855 open but /health failed"
    fi
  else
    bad "hive not listening on 127.0.0.1:7855 — do not start deck"
  fi
  for u in buttersauce-hive buttersauce-audio buttersauce-deck buttersauce-phone; do
    st=$(systemctl --user is-active "$u.service" 2>/dev/null || echo missing)
    en=$(systemctl --user is-enabled "$u.service" 2>/dev/null || echo disabled)
    if [[ "$st" == "active" ]]; then ok "systemd $u active"; else bad "systemd $u=$st"; fi
    if [[ "$en" == "enabled" ]]; then ok "systemd $u enabled (boot)"; else bad "systemd $u boot=$en"; fi
  done
  churn=$(journalctl --user -u buttersauce-hive --since "15 seconds ago" --no-pager 2>/dev/null | grep -c "Connection reset by peer" || true)
  if [[ "$churn" -gt 3 ]]; then
    bad "buttersauce.sock reconnect churn detected ($churn resets in 15s)"
  else
    ok "buttersauce.sock stable (resets_15s=$churn)"
  fi
  if rg -n '\.py$' <(find "$ROOT/scripts" "$ROOT/run" -maxdepth 2 -type f -name '*.py' 2>/dev/null || true) >/tmp/buttersauce-py-files.txt 2>/dev/null; then
    if [[ -s /tmp/buttersauce-py-files.txt ]]; then
      bad "legacy Python worker/script files remain:"
      cat /tmp/buttersauce-py-files.txt
    else
      ok "zero .py files in scripts/ and run/"
    fi
  else
    ok "zero .py files in scripts/ and run/"
  fi
  CTL_BIN="$ROOT/target/release/buttersauce-ctl"
  [[ -x "$CTL_BIN" ]] || CTL_BIN="$ROOT/target/debug/buttersauce-ctl"
  if [[ -x "$CTL_BIN" ]] && "$CTL_BIN" live-proof; then
    ok "live ReAct + CognitiveTrace SSE proof passed"
  else
    bad "live ReAct + CognitiveTrace SSE proof failed"
  fi
fi

# shellcheck source=lib/wiring-proof.sh
source "$ROOT/scripts/lib/wiring-proof.sh"
echo
buttersauce_wiring_proof

if [[ "$FAIL" -ne 0 ]]; then
  echo
  echo "verify-truth: FAILED — do not claim BUTTERSAUCE works"
  exit 1
fi
echo
echo "verify-truth: PASSED (gate only — not a product claim)"
exit 0
