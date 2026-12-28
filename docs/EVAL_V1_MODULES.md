# BUTTERSAUCE Automated 10×10 Module Evaluation Report (`eval-modules-v1`)

**Date:** `2026-12-28`  
**Branch / Base:** `cursor/anti-theater-guardrails-9896`  
**Harness:** [`scripts/eval-modules-v1.mjs`](../scripts/eval-modules-v1.mjs) (`--batch core|field|ops|all`, `--resume`, `--only <module>`, `--no-ollama`)  
**Raw Logs:** [`docs/EVAL_V1_2026-12-28.jsonl`](./EVAL_V1_2026-12-28.jsonl) (also `/tmp/buttersauce-module-eval/results.jsonl` during the run)  
**Runtime Footprint:** Isolated `--release` `buttersauce-hive` RSS **`64.5 MB`** (range `48.62–71.94 MB`), RTX 3060 GPU **`7879 / 12288 MB`** VRAM at **`60°C`**.

---

## Overall Scorecard (`100 / 100 PASS`, `0 FAIL`, `0 TIMEOUT`, `0 SKIPPED`)

| Module | Pass | Fail | Timeout | Execution Tiers | p50 (ms) | p95 (ms) |
| --- | ---: | ---: | ---: | --- | ---: | ---: |
| **Assistant & Autonomy** | 10 | 0 | 0 | `LIVE_OLLAMA`, `UNIT_OR_API_BOUNDARY`, `LOOPBACK_MOCK_UPSTREAM` | 750 | 16078 |
| **Activity** | 10 | 0 | 0 | `UNIT_OR_API_BOUNDARY`, `LIVE_OLLAMA`, `LIVE_GIT_FS` | 4 | 3303 |
| **Memory** | 10 | 0 | 0 | `LIVE_GIT_FS`, `UNIT_OR_API_BOUNDARY`, `LIVE_OLLAMA` | 40 | 3329 |
| **CodeDiff** | 10 | 0 | 0 | `LIVE_GIT_FS`, `UNIT_OR_API_BOUNDARY`, `LIVE_OLLAMA` | 23 | 1315 |
| **Research** | 10 | 0 | 0 | `UNIT_OR_API_BOUNDARY`, `LIVE_OLLAMA`, `LIVE_GIT_FS` | 25 | 1221 |
| **SkyHub** | 10 | 0 | 0 | `UNIT_OR_API_BOUNDARY`, `LIVE_OLLAMA` | 1030 | 4002 |
| **GeoMap** | 10 | 0 | 0 | `UNIT_OR_API_BOUNDARY`, `LOOPBACK_MOCK_UPSTREAM`, `LIVE_GIT_FS`, `LIVE_OLLAMA` | 6 | 1040 |
| **VisionCam** | 10 | 0 | 0 | `UNIT_OR_API_BOUNDARY`, `LOOPBACK_MOCK_UPSTREAM`, `LIVE_OLLAMA` | 1001 | 2761 |
| **LifeOps** | 10 | 0 | 0 | `LIVE_GIT_FS`, `UNIT_OR_API_BOUNDARY`, `LIVE_OLLAMA` | 1 | 3668 |
| **LabBench** | 10 | 0 | 0 | `LIVE_GIT_FS`, `UNIT_OR_API_BOUNDARY`, `LIVE_OLLAMA` | 2 | 1250 |
| **Total** | **100** | **0** | **0** | All 4 tiers | — | — |

`GEO-07` (`1 ms`) and `LAB-06` (`1 ms`) now pass through deterministic `/api/llm/smart` guards rather than small-model arithmetic or `open_now: null` guessing. `ACT-02` now requires `elapsed_ms > 0`, at least one persisted `model_calls` row, and `models_ms + tools_ms <= wall_ms` (`3300 / 3299 / 0 / 1` on this run).

---

## Real Engineering Defects Found & Fixed During `R-02.6`

1. **Anthropic `2026-10-21` inference parameter stripping (`crates/buttersauce-hive/src/llm/pool/transport.rs`):**
   - Added `sanitize_anthropic_2026_body()` + `attach_anthropic_headers()` to strip `temperature`, `top_p`, and `top_k` (which Anthropic `2026-10-21` rejects with HTTP `400` even at defaults) and send `anthropic-version: 2026-10-21`.
   - Verified with unit test `llm::pool::tests::anthropic_2026_10_21_strips_temperature_top_p_top_k`.
2. **`ProviderPool` live hot-reload without restart (`crates/buttersauce-hive/src/llm/pool/mod.rs`, `transport.rs`, `settings_api.rs`):**
   - `POST /api/hive/settings/models` previously persisted `settings_models.json` without updating the live `ProviderPool`. Added `dynamic_overrides: RwLock<Vec<Arc<ProviderEndpoint>>>` and `ProviderPool::reload_from_settings(&cfg)` invoked directly from `models_post()`.
   - Verified with unit test `llm::pool::tests::provider_pool_hot_reloads_role_route_without_restart`.
3. **Undefined detection label crash (`deck/src/vision-math.ts`):**
   - `VIS-05` exposed `TypeError: Cannot read properties of undefined (reading 'toLowerCase')` in `detectionColor()` and `b.label.length` in `layoutVisionDetections()` when a backend detection omits `label`.
   - Fixed both sites to default safely (`(label ?? "").toLowerCase()` / `b.label ?? "Object"`) and added a regression test in `deck/src/vision-math.test.ts`.
4. **Host `secret-tool` D-Bus path confirmed (`crates/buttersauce-sandbox/src/lib.rs`):**
   - Confirmed `buttersauce_sandbox::run_async_stdin` spawns `/usr/bin/secret-tool` directly on the host inheriting `DBUS_SESSION_BUS_ADDRESS` (never trapped inside `bwrap`), piping secrets strictly over stdin (`0` `argv`/`ps` exposure).
5. **Gemini 2026 auth-key helper hint (`deck/src/settings-helpers.ts`):**
   - Added explicit guidance noting Google's September 2026 retirement of legacy Gemini API keys in favor of service-account-bound auth keys.

---

## Honest Failures, Intermediate Runs & Local Model Limits

The `2026-12-26` `R-02.6` baseline was **`96 / 100`**, with four `LIVE_OLLAMA` failures: `RES-07`, `RES-10`, `GEO-07`, `LAB-06`. Those four now pass on the `2026-12-28` harness.

An earlier `2026-12-28` run scored **`87 / 100`**. Thirteen tasks failed in `0–26 ms` with HTTP `502` / `"No healthy endpoints in tier"` after a long `ASST-01` call. Root cause: `gpu_guard` hid every local GPU endpoint while VRAM was low, and `LOCAL_ONLY=1` left `chat()` with an empty candidate list. Isolated eval hives also stopped the host `buttersauce-camera` unit. Both defects are fixed: `chat()` waits up to `20 s` for throttle to clear, and isolated hives skip host camera systemd sync. That `87 / 100` run is **not** the shipped baseline.

`ACT-02` previously passed while reading a non-existent `turn.duration_ms` field (`wall_ms: 0`, `model_calls: 0`). The harness now reads `elapsed_ms` and nested `model_calls`.

This 100-task harness is not a substitute for live `scripts/verify-all-systems.sh`, which draws a random Wikipedia topic and random nearby POI categories on each run. The harness scores stay as measured on `2026-12-28`; later live gate runs are recorded separately from this JSONL.
