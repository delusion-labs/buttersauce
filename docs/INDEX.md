# BUTTERSAUCE Documentation Index (`docs/INDEX.md`)

Table of contents for all active documentation, benchmarks, evaluation reports, and crate docs in this repository.

## 1. Canonical Active Docs

| Document | Purpose |
| --- | --- |
| [`README.md`](../README.md) | **Front door** — product overview, Core v0.1 vs Experimental scope, screenshots, quickstart & build/test commands. |
| [`docs/ARCHITECTURE_MAP.md`](./ARCHITECTURE_MAP.md) | **5-minute orientation** — process/trust map, where to change code, and the PR verification floor. |
| [`docs/BENCHMARKS_V01.md`](./BENCHMARKS_V01.md) | **Measured v0.1.0-alpha benchmarks** — `2026-12-28` binary/package sizes and isolated RSS, SeqLock/containment proofs, tier-split `100/100` latency, and the 12 GB RTX 3060 8 GB-class recipe (no 8 GB laptop measurement). |
| [`docs/EVAL_V1_MODULES.md`](./EVAL_V1_MODULES.md) | **Automated 10×10 module eval report** — `2026-12-28` scorecard (`100/100 PASS`), dated JSONL, and the earlier `96/100` / discarded `87/100` runs. |
| [`docs/INSTALL_PROOF.md`](./INSTALL_PROOF.md) | **Fresh `ubuntu:24.04` install receipt** — checksums, `dpkg` install, `doctor`, and `burn-test` against the current slim `.deb`. |
| [`docs/UI_RUBRIC.md`](./UI_RUBRIC.md) | **UI & native WebKitGTK QA standard** — contrast, layout, honesty rules, and `scripts/ui-audit-rig.sh` protocol. |
| [`docs/GOOD_FIRST_ISSUES.md`](./GOOD_FIRST_ISSUES.md) | **Contributor starter tasks** — scoped issues across Rust crates, Tauri/React UI, and evaluation harnesses. |
| [`CONTRIBUTING.md`](../CONTRIBUTING.md) & [`SECURITY.md`](../SECURITY.md) | **Contribution guidelines & vulnerability reporting** (GitHub Private Vulnerability Reporting). |

## 2. Standalone Crate Documentation

| Path | Contents |
| --- | --- |
| [`crates/buttersauce-worldstate/README.md`](../crates/buttersauce-worldstate/README.md) | Standalone zero-`unsafe` `SeqLock<Snapshot>` crate API, Loom proofs, and 30-round Criterion comparator study. |
| [`crates/reliability-eval/README.md`](../crates/reliability-eval/README.md) | Standalone offline manifest & evidence verifier crate API. |

## 3. Private Workstation Archive Note

Historical pre-hardening scratch plans, raw JSON eval dumps (`eval/round*.md`), and internal operator notes (`docs/archive/`, `AGENTS.md`, `.github/copilot-instructions.md`, `docs/DECISIONS.md`, `docs/RELEASE_LEDGER.md`, `docs/TRIAL_HISTORY.md`) are kept in the private development repository and intentionally excluded from the clean-room public export.
