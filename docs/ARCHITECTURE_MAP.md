# Buttersauce Architecture Map (5-Minute Read)

Everything you need to navigate the repo and ship a PR on your lunch break without reading all 9 crates.

```
┌──────────────────────────────────────────────────────────────────────────┐
│  buttersauce-deck  (deck/src + deck/src-tauri)                           │
│  Tauri 2 + WebKitGTK desktop shell · SSE consumer · Tauri v2 ACL         │
└───────────────────────────────┬──────────────────────────────────────────┘
                                │ HTTP/SSE (127.0.0.1:7855, Bearer token)
┌───────────────────────────────▼──────────────────────────────────────────┐
│  buttersauce-hive  (crates/buttersauce-hive)                             │
│  ├── engine/turn.rs         Cognitive OODA + ReAct tool loop             │
│  ├── engine/tools.rs        Intent-pruned tool packs + dispatcher        │
│  ├── engine/coder_tools.rs  glob, grep, edit_file, run_command, launch   │
│  ├── engine/desk_tools.rs   Fuzzy path resolution + desktop_open         │
│  ├── engine/agent_guard.rs  No-promise-and-quit & duplicate-call guards  │
│  ├── llm/pool/              Multi-provider pool, VRAM gate, cooldowns    │
│  ├── hive_api/              Settings, Key Vault, MCP 2026-07-28, Diff    │
│  ├── world/                 Zero-unsafe SeqLock worldstate publisher     │
│  └── bin/buttersauce-phone  LAN/HTTPS phone relay (:7856 -> hive :7855)  │
└──────┬──────────────────────────┬─────────────────────────┬──────────────┘
       │ Unix socket (0600)       │ Sole subprocess gate    │ SQLite WAL
       ▼                          ▼                         ▼
buttersauce-blackboard    buttersauce-sandbox       buttersauce-omniscience
(pub/sub, leases,         (bwrap userns/netns,      (FTS5 + optional vec0
 rolling budgets)          binary allowlist)         semantic graph & twin)
```

## Where to Look First

| If you want to change... | Open this file |
| --- | --- |
| Subprocess isolation / `bwrap` rules | `crates/buttersauce-sandbox/src/lib.rs` (sole `Command::new` site) |
| Agent loop, fast-paths, stop/cancel | `crates/buttersauce-hive/src/engine/turn.rs` |
| Tool schemas & per-intent tool pruning | `crates/buttersauce-hive/src/engine/tools.rs` |
| File search, edit, `run_command`, GUI launch | `crates/buttersauce-hive/src/engine/coder_tools.rs` |
| Model routing, timeouts, VRAM headroom | `crates/buttersauce-hive/src/llm/pool/transport.rs` & `models.toml` |
| Sandboxed git worktree Apply / Reject | `crates/buttersauce-hive/src/hive_api/pane_actions.rs` |
| Screen capture (X11 + Wayland `grim` / `xdg-desktop-portal`) | `crates/buttersauce-hive/src/screen_source.rs` |
| Grounded web/Wikipedia research | `crates/buttersauce-hive/src/engine/research.rs` |
| Nearby / map-origin geo lookup and named POIs | `crates/buttersauce-hive/src/geo.rs` & `crates/buttersauce-hive/src/location.rs` |
| MCP probe + dual-era tool calls (`2026-07-28` then legacy `initialize`) | `crates/buttersauce-hive/src/settings_api.rs` & `crates/buttersauce-hive/src/mcp/client.rs` |
| `SKILL.md` import manifest (`network: none\|loopback`) | `crates/buttersauce-hive/src/skills.rs` & `crates/buttersauce-hive/src/ide_api.rs` |
| Host `bwrap` version floor (`>= 0.12.0`) | `crates/buttersauce-hive/src/bin/buttersauce-ctl.rs` (`doctor` `bwrap_version`) |
| Voice ASR / CUDA `ECAPA-TDNN` / TTS | `crates/buttersauce-audio/src/` (`speaker.rs`, `asr.rs`, `autonomy_gate.rs`) |
| Desktop UI & Assistant stream | `deck/src/panes/AssistantView.tsx` & `deck/src/panes/WorkspaceShell.tsx` |
| Tauri IPC commands & ACL capabilities | `deck/src-tauri/src/lib.rs` & `deck/src-tauri/capabilities/default.json` |

## Non-Negotiable Invariants (Enforced by `scripts/verify-truth.sh`)

1. **Zero `Command::new` outside `crates/buttersauce-sandbox`** — every production subprocess goes through the allowlist and `bwrap` boundary. Challenge `#7` expects host `bubblewrap >= 0.12.0`.
2. **Zero `#[allow(dead_code)]`** in `crates/` or `deck/src-tauri/src/`.
3. **Fail-closed `BUTTERSAUCE_LOCAL_ONLY=1`** — cloud discovery, remote MCP probes, external map tiles, and web search return `403` when local-only is active.
4. **Canonicalized workspace boundaries** — `../` path escapes return `400` without leaking host paths.
5. **Offline floor before every commit:** `BUTTERSAUCE_VERIFY_OFFLINE=1 ./scripts/verify-truth.sh`, `cargo test --workspace`, and `(cd deck && npx tsc --noEmit && npx vitest run)`.
