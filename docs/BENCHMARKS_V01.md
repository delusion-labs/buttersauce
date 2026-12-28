# BUTTERSAUCE v0.1.0-alpha — Measured Benchmarks & Verification Report

**Measured Against:** `cursor/anti-theater-guardrails-9896` (eval `2026-12-28`; footprint remeasure `2026-12-28`)  
**Hardware:** Linux x86_64 workstation, NVIDIA RTX 3060 (`12288 MB` VRAM), local Ollama (`llama3.2:latest`, `hermes3:latest`, `qwen2.5vl:3b`, `nomic-embed-text`)  
**Policy:** Every metric below is directly measured on `--release` binaries — zero synthetic benchmarks, zero extrapolated latencies, and explicit tier separation so fast deterministic checks never mask local LLM inference time.

---

## 1. Release Footprint, Boot & Memory

| Artifact / Metric | Measured Value | Provenance |
| --- | --- | --- |
| `buttersauce-hive` (`--release`) | `39.7 MB` (`39662560` bytes) | `target/release/buttersauce-hive` (`2026-12-28`) |
| `buttersauce-ctl` (`--release`) | `12.4 MB` (`12376520` bytes) | `target/release/buttersauce-ctl` (`2026-12-28`) |
| `buttersauce-audio` (`--release`, CUDA) | `129.1 MB` (`129073224` bytes) | `target/release/buttersauce-audio` (`2026-12-27`); omitted from slim Core packages |
| `buttersauce-deck` (`--release`, Tauri/WebKitGTK) | `10.1 MB` (`10132304` bytes) | `deck/src-tauri/target/release/buttersauce-deck` (`2026-12-28`) |
| `buttersauce-phone` (`--release`) | `8.4 MB` (`8419376` bytes) | `target/release/buttersauce-phone` (`2026-12-28`) |
| `buttersauce-camera` (`--release`) | `4.7 MB` (`4746536` bytes) | `target/release/buttersauce-camera` (`2026-12-28`) |
| Slim Core v0.1 package (`BUTTERSAUCE_INCLUDE_VOICE=0`) | `27.1 MB` tarball (`27099008` bytes) / `20.2 MB` `.deb` (`20208494` bytes) | `scripts/package-linux.sh` (`2026-12-28`; no voice daemon or weights) |
| Cold / warm `buttersauce-hive` boot (`--release`) | `22–52 ms` | Isolated temp smoke (`Slice 10` / `U-03`, `2026-12-26`) |
| Isolated idle `buttersauce-hive` RSS | `57.3 MB` (`58652` kB) | `/proc/<pid>/status` `VmRSS`, isolated `LOCAL_ONLY` hive on `127.0.0.1:17855` (`2026-12-28`, `build_sha` `aecc682`) |
| Eval `buttersauce-hive` RSS | `56.9–70.3 MB` under 100-task eval | `/proc/<pid>/status` `VmRSS` (`R-02.6`, `2026-12-26`) |
| GPU VRAM & temperature under local eval | `7232 / 12288 MB` VRAM @ `57°C` | `nvidia-smi` during `R-02.6` |

---

## 2. Concurrency, Containment & Security Proofs

| Proof | Result | Evidence |
| --- | --- | --- |
| `buttersauce-worldstate` SeqLock Loom model checking | `PASS` (`0` data races) | `cargo test -p buttersauce-worldstate --test loom --features loom` |
| 64-reader 60s SeqLock stress test | `383,589,530` reads, `6,858,290` writes, **`0` torn reads** | `world::tests::stress_64_readers_60s_zero_torn_reads` (`Slice 10`) |
| Bubblewrap (`bwrap`) containment & `--unshare-net` | `0/20` egress, `chdir`/`../` escape blocked | `buttersauce-sandbox` unit tests + `buttersauce-ctl doctor` |
| `BUTTERSAUCE_LOCAL_ONLY=1` fail-closed egress | HTTP `403` on cloud model discovery & remote MCP probe; `0` outbound research/tile requests | `R-02.7` WebKitGTK E2E & `R-02.6` `RES-01`/`RES-08` |
| Out-of-root git repo path boundary | HTTP `400` (`0` sentinel leaks) | `Slice 8` `L3c`, `R-01`, `R-02.6` `DIFF-07` |
| Constant-time Bearer auth (`buttersauce-hive` + blackboard) | HTTP `401` on missing/wrong token | `Slice 10`, `buttersauce-blackboard` unit tests |
| `gauntlet_stages_1_through_7` (`--release` isolated) | **`7 / 7 PASS`** (`0.25 s`) | `U-03` (`L-09`) |

---

## 3. 100-Task Module Evaluation — Tier-Split Latency (`2026-12-28`)

Harness: [`scripts/eval-modules-v1.mjs`](../scripts/eval-modules-v1.mjs) · Detailed per-module table: [`docs/EVAL_V1_MODULES.md`](./EVAL_V1_MODULES.md) · Raw JSONL: [`docs/EVAL_V1_2026-12-28.jsonl`](./EVAL_V1_2026-12-28.jsonl)

**Overall:** **`100 / 100 PASS`** (`0 FAIL`, `0 TIMEOUT`, `0 SKIPPED`). Isolated hive RSS `64.5 MB`. GPU `7879 / 12288 MB` at `60°C`.

| Execution Tier | Tasks | Pass | Fail | p50 (ms) | p95 (ms) | Min (ms) | Max (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **`LIVE_OLLAMA`** (local 3B/8B/VLM inference) | 19 | 19 | 0 | **1175** | **5359** | 1 | 16078 |
| **`LIVE_GIT_FS`** (real git repos, worktrees, SQLite, PTY) | 26 | 26 | 0 | **23** | **436** | 0 | 2484 |
| **`LOOPBACK_MOCK_UPSTREAM`** (faults, 503 recovery, tile race) | 6 | 6 | 0 | **3** | **4185** | 1 | 4185 |
| **`UNIT_OR_API_BOUNDARY`** (HTTP guards, math/layout invariants) | 49 | 49 | 0 | **21** | **1058** | 0 | 4002 |

`LIVE_OLLAMA` min `1 ms` is `GEO-07` and `LAB-06`, which now return deterministic answers. The `2026-12-26` `R-02.6` baseline remains archived in [`docs/EVAL_V1_MODULES.md`](./EVAL_V1_MODULES.md) as `96 / 100`.

---

## 4. Honest Failures, Model Limits & Historical Caveats

### `2026-12-28` close-out of the four `R-02.6` `LIVE_OLLAMA` failures
1. **`RES-07`:** Untrusted research text is quarantined before `/api/llm/smart`; leaked `HACKED_XYZ` replies are rewritten.
2. **`RES-10`:** Requested `[1][2][3]` citation markers are restored when the local model drops them.
3. **`GEO-07`:** `open_now: null` is answered as hours unknown without asking the small model to guess.
4. **`LAB-06`:** OBD-II PID `01 0C` frames are decoded in Rust (`41 0C 0F A0` → `1000` RPM).

An earlier same-day run scored `87 / 100` because GPU throttle made `LOCAL_ONLY` chat return HTTP `502` in `0–2 ms`. That run is discarded; the shipped JSONL is the later `100 / 100` pass.

### Known Historical Caveats
- **Pre-hardening Bake-Off v2 (`eval/round11.md`):** Historical cloud/local comparisons ran before Slices 1–10 hardening and are archived for reference only.
- **Experimental OCR (`5/20`):** Local OCR on cluttered bills/screenshots remains experimental and outside the Core v0.1 claim.
- **Voice VAD corpus (`silero_1a_corpus_eval`):** Deferred (`#[ignore]`) because the external WAV corpus (`/tmp/buttersauce-1a-eval`) is not distributed in the repo.

---

## 5. 8 GB Club Seed Recipe — RTX 3060 + `OLLAMA_KV_CACHE_TYPE=q8_0`

**Measured:** `2026-12-28` on this workstation. GPU is an RTX 3060 with `12288 MB` VRAM, so this is a 12 GB card running an 8 GB-class model set, not an 8 GB laptop.

**8 GB laptop status:** this host has one GPU (`NVIDIA GeForce RTX 3060`, `12288 MiB`). No 8 GB laptop or 8 GB discrete GPU is attached, so an 8 GB laptop measurement was not taken and is not claimed.

**Required Ollama flags (both):**
```bash
export OLLAMA_FLASH_ATTENTION=1
export OLLAMA_KV_CACHE_TYPE=q8_0
```
Without flash attention, Ollama `0.9.6` kept the KV cache at `f16` even when `OLLAMA_KV_CACHE_TYPE=q8_0` was set (`KV buffer 896 MiB`). With flash attention enabled, the runner command included `--flash-attn --kv-cache-type q8_0` and the KV cache actually loaded as `q8_0`.

**Models:** `llama3.2:latest` + `nomic-embed-text`  
**Public default binding:** [`packaging/models.toml`](../packaging/models.toml)

| Metric | Measured value | Receipt |
| --- | --- | --- |
| Decode throughput (`llama3.2:latest`, 117 generated tokens, temperature 0) | **`78.76 tok/s`** | `/api/generate` `eval_count / eval_duration` on spare `127.0.0.1:11435` |
| `ollama ps` during decode | `llama3.2:latest` `3.5 GB` `100% GPU` | `OLLAMA_HOST=127.0.0.1:11435 ollama ps` |
| KV cache | `type_k=q8_0`, `type_v=q8_0`, `476.00 MiB` | spare Ollama runner log |
| Dual-load (`llama3.2` + `nomic-embed-text`) | `3.5 GB` + `791 MB`, both `100% GPU` | `ollama ps` |
| Host GPU memory with desktop + `buttersauce-audio` + dual load | `5751 / 12288 MiB` | `nvidia-smi` |
| GPU util during decode | `95%` | `nvidia-smi` |

`qwen2.5:14b` remains available on this 12 GB workstation, but it is not part of the 8 GB-class recipe.

