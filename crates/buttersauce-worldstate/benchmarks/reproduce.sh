#!/usr/bin/env bash
set -euo pipefail

RUNS="${RUNS:-30}"
if [[ ! "$RUNS" =~ ^[1-9][0-9]*$ ]]; then
    printf 'RUNS must be a positive integer\n' >&2
    exit 2
fi
if ! command -v python3 >/dev/null 2>&1; then
    printf 'python3 is required to summarize benchmark results\n' >&2
    exit 2
fi

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [[ -f "$script_dir/../../../Cargo.toml" && -d "$script_dir/../../../crates/buttersauce-worldstate" ]]; then
    repo_root="$(cd "$script_dir/../../.." && pwd)"
    crate_dir="crates/buttersauce-worldstate"
    cargo_package=(-p buttersauce-worldstate)
elif [[ -f "$script_dir/../Cargo.toml" ]]; then
    repo_root="$(cd "$script_dir/.." && pwd)"
    crate_dir="."
    cargo_package=()
else
    printf 'Could not locate the workspace or standalone crate root\n' >&2
    exit 2
fi

cd "$repo_root"

implementations=(
    buttersauce_atomic_words
    arc_swap
    std_rwlock
    amanieu_seqlock_0_2
)
reader_counts=(1 8 64)
timestamp="$(date +%Y%m%dT%H%M%S%z)"
output_dir="target/worldstate-repro/${timestamp}-$$"
mkdir -p "$output_dir"

cargo bench "${cargo_package[@]}" --bench comparison --no-run

{
    if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
        printf 'commit='
        git rev-parse HEAD
    else
        printf 'commit=unavailable (not a Git checkout)\n'
    fi
    printf 'kernel='
    uname -a
    printf 'rustc='
    rustc -vV
    printf 'cargo='
    cargo --version
    printf 'runs=%s\n' "$RUNS"
    printf 'sample_size=30\nwarm_up_seconds=0.2\nmeasurement_seconds=0.5\n'
    printf 'rustflags=%s\n' "${RUSTFLAGS:-unset}"
    printf 'cargo_encoded_rustflags=%s\n' "${CARGO_ENCODED_RUSTFLAGS:-unset}"
    if command -v lscpu >/dev/null 2>&1; then
        lscpu
    fi
    if [[ -f .cargo/config.toml ]]; then
        sha256sum .cargo/config.toml
    fi
    sha256sum Cargo.toml Cargo.lock "$crate_dir/Cargo.toml" \
        "$crate_dir/src/lib.rs" "$crate_dir/src/seqlock.rs" \
        "$crate_dir/src/snapshot.rs" "$crate_dir/benches/comparison.rs" \
        "$script_dir/reproduce.sh" "$script_dir/summarize.py"
} > "$output_dir/metadata.txt"

cargo tree "${cargo_package[@]}" --edges normal,dev > "$output_dir/dependencies.txt"

for ((run = 1; run <= RUNS; run++)); do
    for readers in "${reader_counts[@]}"; do
        mapfile -t order < <(printf '%s\n' "${implementations[@]}" | shuf)
        for implementation in "${order[@]}"; do
            filter="mixed_contention_one_writer/${implementation}/${readers}_readers"
            printf '%s\t%s\t%s\n' \
                "$run" "$readers" "$implementation" >> "$output_dir/order.tsv"
            printf 'Running run=%s readers=%s implementation=%s\n' \
                "$run" "$readers" "$implementation"
            cargo bench "${cargo_package[@]}" --bench comparison -- \
                "$filter" \
                --sample-size 30 \
                --warm-up-time 0.2 \
                --measurement-time 0.5 \
                --save-baseline "repro-${timestamp}-${run}" \
                > "$output_dir/run-${run}-${readers}-${implementation}.log" 2>&1
        done
    done
done

python3 "$script_dir/summarize.py" "$output_dir"
printf 'Benchmark logs and metadata: %s\n' "$output_dir"
