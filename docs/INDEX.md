# BUTTERSAUCE Documentation Index (`docs/INDEX.md`)

Table of contents for all active documentation, benchmarks, evaluation reports, and crate docs in this repository.

## 1. Canonical Active Docs

| Document | Purpose |
| --- | --- |
| [`README.md`](../README.md) | **Front door** — product overview, Core v0.1 vs Experimental scope, screenshots, quickstart & build/test commands. |
| [`docs/ARCHITECTURE_MAP.md`](./ARCHITECTURE_MAP.md) | **5-minute orientation** — process/trust map, where to change code, and the PR verification floor. |
| [`docs/BENCHMARKS_V01.md`](./BENCHMARKS_V01.md) | **Measured v0.1.0-alpha benchmarks** — binary/package sizes, RSS/VRAM, SeqLock/containment proofs, and tier-split `R-02.6` latency (`LIVE_OLLAMA` vs deterministic). |
| [`docs/EVAL_V1_MODULES.md`](./EVAL_V1_MODULES.md) | **Automated 10×10 module eval report** — per-module pass/fail/p50/p95 across all 10 modules (`96/100 PASS`), fixed defects, and all 4 honest local-model failures. |
| [`docs/TRIAL_HISTORY.md`](./TRIAL_HISTORY.md) | **Chronological trial & eval ledger** — pre- vs post-hardening real-world runs, invalid windows, and measured outcomes. |
| [`docs/RELEASE_LEDGER.md`](./RELEASE_LEDGER.md) | **Detailed engineering audit ledger** — itemized hardening gates, verification logs, and open backlog. |
| [`docs/DECISIONS.md`](./DECISIONS.md) | **Architecture & scope decisions** — single-worktree policy, workspace profiles, and deferred experimental subsystems. |
| [`docs/UI_RUBRIC.md`](./UI_RUBRIC.md) | **UI & native WebKitGTK QA standard** — contrast, layout, honesty rules, and `scripts/ui-audit-rig.sh` protocol. |
| [`docs/GOOD_FIRST_ISSUES.md`](./GOOD_FIRST_ISSUES.md) | **Contributor starter tasks** — scoped issues across Rust crates, Tauri/React UI, and evaluation harnesses. |
| [`CONTRIBUTING.md`](../CONTRIBUTING.md) & [`SECURITY.md`](../SECURITY.md) | **Contribution guidelines & vulnerability reporting** (GitHub Private Vulnerability Reporting). |

## 2. Standalone Crate Documentation

| Path | Contents |
| --- | --- |
| [`crates/buttersauce-worldstate/README.md`](../crates/buttersauce-worldstate/README.md) | Standalone zero-`unsafe` `SeqLock<Snapshot>` crate API, Loom proofs, and 30-round Criterion comparator study. |
| [`crates/reliability-eval/README.md`](../crates/reliability-eval/README.md) | Standalone offline manifest & evidence verifier crate API. |

## 3. Private Workstation Archive Note

Historical pre-hardening scratch plans, raw JSON eval dumps (`eval/round*.md`), and internal operator notes (`docs/archive/`, `AGENTS.md`) are kept in the private development repository and intentionally excluded from the clean-room public export.
