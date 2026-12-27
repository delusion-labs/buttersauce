# BUTTERSAUCE Worktree Consolidation & Unmerged Commit Triage (`docs/DECISIONS.md`)

Date: `2026-12-21`
Active single worktree: `<buttersauce-root>` (`cursor/anti-theater-guardrails-9896`, Slice 2 commit `2cd0145`)
Full backup archive: `<buttersauce-root>-archive-2026-12-21/` (`all-refs.bundle`, `branches.txt`, `worktrees-before.txt`, and per-worktree data/diffs)
Branch retention policy: **All Git branch refs are preserved** (`git branch -D` is prohibited). Only extra worktree checkouts are collapsed.

---

## 1. Unmerged `agent-voice` Commits (`524c45f..agent-voice`, 9 commits)

All 9 commits were inspected via `git show --stat -p` and diffed file-by-file against `HEAD` (`2cd0145`).

| Commit | Files | Behavior Change | Tests | Verdict | Evidence |
| --- | --- | --- | --- | --- | --- |
| `c70ad4a` | `docs/SPEC.md`, `eval/spec.json` | Adds BUTTERSAUCE SPEC v1, Laws of Implementation, and machine-checked `eval/spec.json` (+243). | None (docs/JSON) | `SUPERSEDED` | Both files exist on `HEAD`; `docs/SPEC.md` was updated through `0da3e00` (locked north star + Law 9 run ladder) and `eval/spec.json` was updated by `6683259`. |
| `6683259` | `docs/SPEC.md`, `eval/record_session.sh`, `eval/spec.json` | SPEC v1.1 (Law 7 sleep scope, Track 2 targets, VRAM/cost/ASR targets) + `record_session.sh` (+129/-7). | None (docs/shell) | `SUPERSEDED` | `git diff 6683259 HEAD -- eval/record_session.sh` = `0` lines; `git diff 6683259 HEAD -- eval/spec.json` = `0` lines; `docs/SPEC.md` superseded by `0da3e00`. |
| `935678e` | `eval/manual_indexer.py` | Track 1 page+section SQLite FTS5 manual indexer with citations and grounded abstention (+364). | CLI self-check only | `SUPERSEDED` | `git diff 935678e HEAD -- eval/manual_indexer.py` = `0` lines (already byte-identical on `HEAD`). |
| `97982ec` | `crates/buttersauce-audio/src/main.rs`, `crates/buttersauce-events/src/lib.rs`, `crates/buttersauce-hive/src/mobile/calibration.rs`, `crates/buttersauce-hive/src/mobile/mod.rs` | Built-in `/calibration` UI, `AudioCommand::SetCalibrationMute`, live mic/TTS mute, 16 kHz WAV capture (+563/-11). | `mobile::calibration::tests` | `SUPERSEDED` | Already merged into `HEAD` and superseded by `d087570` and later `HEAD` commits (`SetCalibrationMute` and `/calibration` routes are live on `HEAD`). |
| `d087570` | `crates/buttersauce-audio/src/main.rs`, `crates/buttersauce-hive/src/mobile/calibration.rs`, `eval/test_train_guard.py`, `eval/train_parakeet_lora.py`, `eval/train_prompts.jsonl` | Mic selector + applied constraints, distance/TV conditions, 30s mute heartbeat failsafe, 400 disjoint train prompts, held-out guard (+979/-111). | `tests::calibration_mute_auto_unmutes_after_30s_ttl`, `mobile::calibration::tests::*`, `eval/test_train_guard.py` | `SUPERSEDED` | `calibration.rs`, `test_train_guard.py`, `train_parakeet_lora.py`, `train_prompts.jsonl` have `0` diff lines vs `HEAD`; `buttersauce-audio/src/main.rs` on `HEAD` already includes the 30s mute TTL test plus newer edits. |
| `cdc7e83` | `eval/train_parakeet_lora.py` | Adds ParakeetForTDT + PEFT LoRA training loop with Ollama unload and smoke-test mode (+209/-6). | `--smoke-test` mode | `DEFER` | Offline Python training script only; no Rust runtime changes. Deferred while voice fine-tuning remains parked on operator recordings. |
| `b4b26d8` | `crates/buttersauce-hive/src/directedness.rs`, `crates/buttersauce-hive/src/manual_grounding.rs`, `crates/buttersauce-hive/src/lib.rs`, `crates/buttersauce-audio/src/tts.rs`, `crates/buttersauce-audio/src/bin/buttersauce_voice_eval.rs`, `eval/{bench_parakeet_deploy.py,train_parakeet_lora.py}` | Adds backward-compatible `assess_directedness_with_gaze(..., Option<f32>)`, standalone SQLite FTS5 `manual_grounding` module, `clean_full_tts_text`/`first_tts_chunk` helpers in `tts.rs`, plus LoRA/eval harness updates (+649/-10). | `directedness::tests::camera_gaze_boosts_facing_turn_and_drops_turned_away_chatter`; `manual_grounding::tests` (grounded hit + abstention) | `DEFER` (Slice 9 reviewed) | **Deferred in Slice 9 (`C-07`):** neither `assess_directedness_with_gaze` nor `clean_full_tts_text`/`first_tts_chunk` has any production caller on `HEAD` (importing uncalled public functions would add dead API surface before release), and `manual_grounding.rs` belongs to parked Track 1. Re-evaluate only when camera gaze or Track 1 is wired end-to-end. |
| `87f3c03` | `crates/buttersauce-audio/src/tts.rs`, `crates/buttersauce-audio/src/bin/buttersauce_voice_eval.rs`, `eval/{bench_parakeet_deploy.py,manuals_manifest.json,track1_grounding_eval.py,train_parakeet_lora.py}` | Adds `PersistentPiper` worker pool (`PIPER_POOL`, `--json-input` via `buttersauce_sandbox::spawn_async`) with 1-retry respawn and `BUTTERSAUCE_PIPER_COLD=1` toggle (+112 in `tts.rs`), plus voice/Track 1 eval harnesses (+819/-41). | Offline eval harness only (no new unit test in `tts.rs`) | `DEFER` (Slice 9 reviewed) | **Deferred in Slice 9 (`C-07`):** spawns a long-lived `piper --json-input` child in a global `OnceLock<Mutex<HashMap>>` with no read timeout on `stdout.read_line`, no explicit kill+reap on drop/eviction, silent `drop(tokio::fs::copy/remove_file)`, and `0` unit tests. Instead, Slice 9 hardened one-shot `synth_piper_wav_with_hint` with bounded cancellable wait + kill/reap (`wait_piper_bounded`) and explicit cache-copy error propagation. |
| `1da77ca` | `crates/buttersauce-audio/src/{acoustic.rs,asr.rs,capture.rs,device_manager.rs,vad.rs,bin/buttersauce_voice_eval.rs}`, `crates/buttersauce-hive/src/engine/desk_tools.rs`, `eval/{bench_parakeet_deploy.py,manual_indexer.py,record_session.sh,test_train_guard.py}` | Applies `chunks_exact` -> `as_chunks` clippy fixes in `buttersauce-audio` and `sort_by_key(Reverse)` in `desk_tools.rs`; adds `--manifest`, quiet-mic VAD fallback, and per-condition breakdown in `buttersauce_voice_eval.rs` + `record_session.sh` (+279/-160). | Existing `buttersauce-audio` unit tests | `SUPERSEDED` | All production Rust clippy fixes are already on `HEAD` (`566d4dc` for `buttersauce-audio` and `desk_tools.rs:194` `sort_by_key(|a| std::cmp::Reverse(a.0))`). Remaining eval-only edits (`buttersauce_voice_eval.rs`, `record_session.sh`, `bench_parakeet_deploy.py`) are deferred on branch `agent-voice`. |

---

## 2. Unmerged `experiment/retryrealistic-guard` Commits (`524c45f..experiment/retryrealistic-guard`, 3 commits + working diff)

All 3 commits and the uncommitted working diff in `<buttersauce-root>-retryrealistic` were inspected via `git show` and `git diff` and archived in `<buttersauce-root>-archive-2026-12-21/buttersauce-retryrealistic/`.

| Commit / Diff | Files | Behavior Change | Tests | Verdict | Evidence |
| --- | --- | --- | --- | --- | --- |
| `45d878c` | `docs/{CLAIMS.md,DAY1_REPORT.md,PROVENANCE.md}`, `experiment/claim-evidence/{buttersauce-hive-verifier,buttersauce-turn-log,reliability-eval-lib}-readonly.rs`, `experiment/split/task_split.json` | Freezes RetryRealistic task split (SHA-256 `4167f829...`), records claims/provenance, and stores read-only verbatim copies of 3 existing workspace Rust files (+1803). | None | `DEFER` | Zero new production Rust code; all 3 read-only snapshots are verbatim copies of files already in `HEAD` (`verifier.rs`, `turn_log.rs`, `reliability-eval/src/lib.rs`). |
| `5ffa54f` | `docs/DAY2_REPORT.md`, `experiment/smoke-smoke-summary.json` | Records Day 2 CPU feasibility smoke (1/3 passed, 3/3 valid tool format, 267.4s) (+61). | None | `DEFER` | Experiment report + JSON artifact only; zero production code. |
| `5188616` | `docs/{CLAIMS.md,DAY3_REPORT.md,PROVENANCE.md}`, `experiment/claim-evidence/buttersauce-router-guards-readonly.rs`, `experiment/{quota_probe.py,run_smoke.py}` | Adds Python smoke runner and NIM quota probe, updates provenance notes, and adds read-only excerpt of `crates/buttersauce-hive/src/engine/router.rs` (+443/-18). | None | `DEFER` | Experiment harness only; zero new production guard code. **Reusable architectural finding preserved:** `docs/PROVENANCE.md` documents that `check_claim_support` (`crates/buttersauce-hive/src/hive/verifier.rs:172`) is only called inside `verifier.rs:314` and is NOT wired into `engine/turn.rs` (which calls `router.rs` predicates `contains_ungrounded_concrete_claims`, `requires_fs_or_sandbox_tool`, and `claim_matches_tool_evidence`). Tracked in `docs/RELEASE_LEDGER.md`. |
| Uncommitted diff in `buttersauce-retryrealistic` (archived) | `docs/DAY3_REPORT.md`, `experiment/run_smoke.py`, untracked `experiment/smoke_nim_{lightning,super-vl}/`, nested `RetryRealistic/` (`M agent/providers.py`, `?? smoke_traces/`) | Adds trace-resume logic and `--model super-vl` support to `run_smoke.py`, records Day 3 Lightning 7/10 smoke results in `DAY3_REPORT.md`, and adds NIM provider entry in nested `RetryRealistic/agent/providers.py` (+137/-28 outer, +42/-3 nested). | None | `DEFER` | 100% experiment harness and trace artifacts; zero production Rust guard/verifier logic. Full diff and artifacts preserved at `<buttersauce-root>-archive-2026-12-21/buttersauce-retryrealistic/`. |

---

## 3. Historical Context: Why `buttersauce-voice` Was Frozen and `buttersauce-wt-*` Were Parked

Originally added in commit `07494f4` (`Write the two-lane worker map so desk and autonomy stay in separate checkouts`, `2026-12-21 13:30:00 +0100`) and updated in `ed8ecbe` (`Capture the focused window through X11 GetImage and keep the JPEG in memory`, `2026-12-21 13:37:30 +0100`).

Exact verbatim lines from `AGENTS.md` prior to single-worktree consolidation:
> `| Voice | <buttersauce-root>-voice | agent-voice | Frozen. Save existing work. Start no new voice features until the operator unfreezes it. |`
>
> `Parked trees stay on disk: <buttersauce-root>-retryrealistic, <buttersauce-root>-wt-hud-v1, <buttersauce-root>-wt-integrate-main, <buttersauce-root>-wt-omni. Do not delete them. Do not start new work in them.`
>
> `Voice files stay frozen: crates/buttersauce-audio/, eval/record_session.sh, calibration UI, Parakeet training scripts.`

**Rationale preserved:** Multi-agent development originally split work across separate worktrees (Integration, Desk, Autonomy, Voice) to avoid concurrent edits and lock contention while pausing Voice features (`agent-voice`) and experimental branches (`buttersauce-retryrealistic`, `buttersauce-wt-*`). On `2026-12-21`, the operator explicitly authorized consolidating back onto a single active worktree (`<buttersauce-root>`) after archiving all refs and runtime data into `<buttersauce-root>-archive-2026-12-21/` and triaging every unmerged commit above. All Git branches remain intact.

---

## 4. Runtime Data & Eval Artifact Audit (Read-Only Comparison Before Collapse)

### `data/replay_set.json` SHA-256
All three checkouts are **byte-identical**:
- `<buttersauce-root>/data/replay_set.json`: `46bd50989e443ee9183fd0c7c38cfe76cf48b3817d2fe3cbe543b0ced1c252b8`
- `<buttersauce-root>-desk/data/replay_set.json`: `46bd50989e443ee9183fd0c7c38cfe76cf48b3817d2fe3cbe543b0ced1c252b8`
- `<buttersauce-root>-autonomy/data/replay_set.json`: `46bd50989e443ee9183fd0c7c38cfe76cf48b3817d2fe3cbe543b0ced1c252b8`

### `data/life/life.sqlite` Schema & Max Timestamps (Read-Only)
Main `<buttersauce-root>/data/life/life.sqlite` was **not overwritten** and remains authoritative for user assets, inventory, and telemetry:
- `buttersauce` (`270,336 B`):
  - `assets`: `6` rows, max `updated_at = 2026-12-21T16:10:56.499111645Z` (newest)
  - `telemetry`: `286` rows, max `at = 2026-12-21T16:10:56.496360073Z` (newest)
  - `inventory`: `1` row, max `updated_at = 2026-11-15T20:22:33.791797823+00:00`
  - `alerts`: `26` rows, max `created_at = 2026-12-16T00:04:01.469545562Z`
  - `documents`: `0` rows
- `buttersauce-desk` (`180,224 B`, archived to `<buttersauce-root>-archive-2026-12-21/buttersauce-desk/data/life/life.sqlite`):
  - `assets`: `2` rows (`desk PC`), max `updated_at = 2026-12-20T01:19:48.030575724Z` (older than `buttersauce`)
  - `telemetry`: `178` rows, max `at = 2026-12-20T01:19:48.024830502Z` (older than `buttersauce`)
  - `inventory`: `0` rows; `documents`: `0` rows
  - `alerts`: `2` rows (`alert-disk.nvme1`, `alert-disk.nvme0`, `Disk SMART warning`, max `created_at = 2026-12-17T16:08:36.248249549Z`) — auto-generated SMART alerts only.
- `buttersauce-autonomy` (`4,096 B`, archived to `<buttersauce-root>-archive-2026-12-21/buttersauce-autonomy/data/life/life.sqlite`):
  - `assets`: `2` rows (`desk PC`), max `updated_at = 2026-12-21T15:18:49.378764475Z` (older than `buttersauce`)
  - `telemetry`: `2` rows, max `at = 2026-12-21T15:18:49.374586478Z` (older than `buttersauce`)
  - `inventory`: `0` rows; `documents`: `0` rows
  - `alerts`: `2` rows (`alert-disk.nvme1`, `alert-disk.nvme0`, `Disk SMART warning`, max `created_at = 2026-12-21T15:18:16.018392497Z`) — auto-generated SMART alerts only.

### Unique `buttersauce-autonomy/eval/round12-runs/` Files (Archived)
All 5 unique `2026-12-21` files from `buttersauce-autonomy` (absent in `<buttersauce-root>`) are archived at `<buttersauce-root>-archive-2026-12-21/buttersauce-autonomy/eval/round12-runs/`:
- `bench_hive.log` (`55,963 B`)
- `smoke_progress.json` (`5,522 B`)
- `smoke_report.json` (`5,522 B`)
- `step3_progress.json` (`197 B`)
- `step3_report.json` (`51,103 B`)

### Symlink Verification (`models/whisper`)
- `<buttersauce-root>-desk/models/whisper` was confirmed a symlink (`-> <buttersauce-root>/models/whisper`, `readlink -f = <buttersauce-root>/models/whisper`).
- Target `<buttersauce-root>/models/whisper/ggml-large-v3-turbo-q5_0.bin` (`574,041,195 B`) was never touched or dereferenced during backup or removal.

## 2026-12-25 — Core vs. Optional Module Profiles (`BUTTERSAUCE_PROFILE=core|full`, `R-02`)

- **Decision:** Default new installs (`packaging/buttersauce.toml` and unset `BUTTERSAUCE_PROFILE`) to `profile = "core"`, exposing only the focused flagship workbench (`Assistant`, `Activity`, `Memory`, `Code Diff`, `Research`) in the sidebar and `Ctrl+K` Command Palette.
- **Personal Full Mode:** Operator local config (`buttersauce.toml`) and `BUTTERSAUCE_PROFILE=full` (or explicit `[ui] modules = [...]` opt-in list) retain all 5 optional personal/hardware modules (`Sky Hub`, `Geo Map`, `Vision`, `Life Ops`, `Lab Bench`) with zero deleted code or broken pop-out windows.
- **Enforcement:** Implemented in `deck/src-tauri/src/spatial_registry.rs` (`WindowRole::is_core` / `is_enabled_in_profile`), exposed via `workspace_profile` IPC in `deck/src-tauri/src/lib.rs`, and enforced in `deck/src/panes/WorkspaceShell.tsx`.
