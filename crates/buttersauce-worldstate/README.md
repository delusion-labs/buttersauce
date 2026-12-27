# buttersauce-worldstate

Experimental Rust crate for publishing coherent, copyable snapshots through
atomic 64-bit words. It is intended for workloads that need readers to avoid a
read lock and need multi-field consistency; it is not a general-purpose cache
or a wire format.

## Quickstart

```rust
use buttersauce_worldstate::{SeqLock, Snapshot, SNAPSHOT_WORDS};

let state = SeqLock::<Snapshot, SNAPSHOT_WORDS>::new(Snapshot::empty());
let mut next = state.read();
next.seq = next.seq.saturating_add(1);
state.write(next);
let observed = state.read();
assert_eq!(observed.seq, 1);
```

From the BUTTERSAUCE workspace, run the library tests and comparator:

```sh
cargo test -p buttersauce-worldstate
cargo bench -p buttersauce-worldstate --bench comparison
```

For 30 randomized rounds of the mixed reader/writer comparison, run
`crates/buttersauce-worldstate/benchmarks/reproduce.sh`. The script requires Bash,
Python 3, GNU `shuf`, and Cargo. It records logs, run order, machine metadata,
dependency/source hashes, and a machine-readable summary under `target/`.
Set `RUNS=1` for a short script smoke test; that is not enough for a release
claim.

After extracting this directory as a standalone repository, use `cargo test`,
`cargo run --example read_snapshot`, and `cargo bench --bench comparison`.

The comparison includes `arc-swap`, `std::sync::RwLock`, and
`Amanieu/seqlock` 0.2.0. The repeated runner currently measures one writer
with 1, 8, or 64 concurrent readers; it does not cover every read/write ratio
or target machine.

## Evidence status

- **MEASURED:** a 30-round mixed-workload study ran 30 Criterion samples per
  condition on an Intel i5-11400F (6 cores / 12 threads), Rust 1.100.1, and
  Linux x86_64. Each outer round randomized comparator order separately for
  each reader count. The complete run-level estimates, confidence intervals,
  host/dependency/source hashes, and analysis are in the
  [round JSON](./benchmarks/results/worldstate-mixed-2026-12-17.json). Its
  [evidence manifest](./benchmarks/results/manifest.json) was verified by
  `reliability-eval`; pinned manifest SHA-256:
  `315365849e10c9e55fe9901061ab1ebcdbaed72f9d3db175d3ae64087ef1467b`.
- **MEASURED:** ratio intervals are 50,000-resample 95% percentile bootstrap
  intervals over paired per-round Criterion point estimates; the exact method,
  seed, and all per-round estimates are recorded in the JSON report.
- **MEASURED:** the paired median latency ratios (BUTTERSAUCE / comparator; lower is
  faster) and 95% percentile-bootstrap intervals were:

  | Readers | `arc-swap` | `std::sync::RwLock` | `Amanieu/seqlock` |
  | ---: | ---: | ---: | ---: |
  | 1 | 0.811 [0.750, 0.858] | 0.852 [0.790, 0.883] | 2.142 [2.008, 2.192] |
  | 8 | 0.903 [0.760, 0.950] | 0.265 [0.248, 0.277] | 2.006 [1.880, 2.130] |
  | 64 | 0.332 [0.322, 0.350] | 0.098 [0.084, 0.106] | 1.565 [1.508, 1.620] |

- **MEASURED:** in this workload BUTTERSAUCE beat `RwLock` and `arc-swap` on
  aggregate latency, with the clearest margins at 64 readers. It did **not**
  beat Amanieu's seqlock at any reader count; at 64 readers its median paired
  latency ratio was 1.565. The result does not support a universal performance
  superiority claim.
- **MEASURED:** the BUTTERSAUCE implementation uses atomic words and contains no
  `unsafe` block in this crate; a standalone Loom model with concurrent writers
  and a reader passes under `cargo test -p buttersauce-worldstate --features loom`.
  This bounded model is not a formal proof of memory safety.
- **MEASURED, limitation:** the completed run did not capture the benchmark
  runner's source hash, system load, or CPU frequency/thermal state. The saved
  report contains the implementation and dependency hashes, all 360 Criterion
  logs' hashes, and the randomized order, but this round is exploratory—not a
  release-grade proof. The updated runner records its own hash for future runs.
- **GUESS:** BUTTERSAUCE's strongest differentiator may be the safe atomic-word
  approach rather than raw throughput. Whether that tradeoff is preferable
  depends on the workload and safety requirements.

The current `Snapshot` is 392 bytes and its layout is native memory, not a
stable serialization format. `SeqLock::new` requires the type size to exactly
match `WORDS * 8` and its alignment to be at most 8 bytes. Those constraints,
platform behavior, and the benchmark protocol need further review before a
stable public release.
