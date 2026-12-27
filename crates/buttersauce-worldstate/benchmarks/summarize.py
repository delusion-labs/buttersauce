#!/usr/bin/env python3
"""Summarize randomized Criterion logs without third-party Python packages."""

import argparse
import hashlib
import json
import random
import re
import statistics
from pathlib import Path

IMPLEMENTATIONS = (
    "buttersauce_atomic_words",
    "arc_swap",
    "std_rwlock",
    "amanieu_seqlock_0_2",
)
READER_COUNTS = (1, 8, 64)
TIME_PATTERN = re.compile(
    r"time:\s+\[\s*([0-9.]+)\s*(ns|µs|us|ms|s)\s+"
    r"([0-9.]+)\s*(ns|µs|us|ms|s)\s+"
    r"([0-9.]+)\s*(ns|µs|us|ms|s)\s*\]"
)
UNIT_TO_NS = {
    "ns": 1.0,
    "µs": 1_000.0,
    "us": 1_000.0,
    "ms": 1_000_000.0,
    "s": 1_000_000_000.0,
}


def quantile(values, probability):
    ordered = sorted(values)
    if not ordered:
        raise ValueError("cannot calculate a quantile without values")
    position = (len(ordered) - 1) * probability
    lower = int(position)
    upper = min(lower + 1, len(ordered) - 1)
    fraction = position - lower
    return ordered[lower] + (ordered[upper] - ordered[lower]) * fraction


def sha256_file(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def parse_log(path):
    text = path.read_text(encoding="utf-8")
    matches = list(TIME_PATTERN.finditer(text))
    if len(matches) != 1:
        raise ValueError(f"{path}: expected one Criterion time interval")
    match = matches[0]
    return [
        float(match.group(index)) * UNIT_TO_NS[match.group(index + 1)]
        for index in (1, 3, 5)
    ]


def read_metadata(path):
    lines = path.read_text(encoding="utf-8").splitlines()
    values = {}
    source_hashes = {}
    for line in lines:
        if "=" in line:
            key, value = line.split("=", 1)
            values[key] = value
        hash_match = re.fullmatch(r"([0-9a-f]{64})\s+(.+)", line)
        if hash_match:
            source_hashes[hash_match.group(2)] = hash_match.group(1)
    required = ("runs", "sample_size", "warm_up_seconds", "measurement_seconds")
    missing = [key for key in required if key not in values]
    if missing:
        raise ValueError(f"{path}: missing metadata keys: {', '.join(missing)}")
    return lines, values, source_hashes


def build_summary(directory):
    metadata_path = directory / "metadata.txt"
    order_path = directory / "order.tsv"
    dependencies_path = directory / "dependencies.txt"
    metadata_lines, metadata, source_hashes = read_metadata(metadata_path)
    run_count = int(metadata["runs"])
    expected = {
        (run, readers, implementation)
        for run in range(1, run_count + 1)
        for readers in READER_COUNTS
        for implementation in IMPLEMENTATIONS
    }

    order = set()
    for line_number, line in enumerate(
        order_path.read_text(encoding="utf-8").splitlines(), start=1
    ):
        tab_fields = line.split("\t")
        key_value_match = re.fullmatch(
            r"run=(\d+) readers=(\d+) implementation=(\S+)", line
        )
        if len(tab_fields) == 3:
            key = (int(tab_fields[0]), int(tab_fields[1]), tab_fields[2])
        elif key_value_match:
            key = (
                int(key_value_match.group(1)),
                int(key_value_match.group(2)),
                key_value_match.group(3),
            )
        else:
            raise ValueError(f"{order_path}:{line_number}: malformed run entry")
        if key in order:
            raise ValueError(f"{order_path}:{line_number}: duplicate run entry {key}")
        order.add(key)
    if order != expected:
        missing = len(expected - order)
        unexpected = len(order - expected)
        raise ValueError(f"run order mismatch: {missing} missing, {unexpected} unexpected")

    results = {}
    for path in directory.glob("run-*.log"):
        match = re.fullmatch(r"run-(\d+)-(\d+)-(.+)\.log", path.name)
        if not match:
            continue
        key = (int(match.group(1)), int(match.group(2)), match.group(3))
        if key not in expected:
            raise ValueError(f"{path}: log does not match the recorded run matrix")
        results[key] = parse_log(path)
    if set(results) != expected:
        missing = len(expected - set(results))
        raise ValueError(f"benchmark logs incomplete: {missing} expected logs are missing")

    comparisons = {}
    by_condition = {}
    for readers in READER_COUNTS:
        condition_summaries = {}
        for implementation in IMPLEMENTATIONS:
            rounds = [
                {
                    "run": run,
                    "criterion_ci_ns": results[(run, readers, implementation)],
                }
                for run in range(1, run_count + 1)
            ]
            points = [entry["criterion_ci_ns"][1] for entry in rounds]
            condition_summaries[implementation] = {
                "n_rounds": len(rounds),
                "median_point_ns": statistics.median(points),
                "point_iqr_ns": [
                    quantile(points, 0.25),
                    quantile(points, 0.75),
                ],
                "median_criterion_ci_ns": [
                    statistics.median(entry["criterion_ci_ns"][index] for entry in rounds)
                    for index in (0, 2)
                ],
                "rounds": rounds,
            }
        by_condition[str(readers)] = condition_summaries

        per_comparator = {}
        rng = random.Random(17012026 + readers)
        for comparator in IMPLEMENTATIONS[1:]:
            pairs = [
                (
                    results[(run, readers, IMPLEMENTATIONS[0])],
                    results[(run, readers, comparator)],
                )
                for run in range(1, run_count + 1)
            ]
            ratios = [buttersauce[1] / other[1] for buttersauce, other in pairs]
            bootstrap_medians = [
                statistics.median(
                    ratios[rng.randrange(len(ratios))] for _ in range(len(ratios))
                )
                for _ in range(50_000)
            ]
            per_comparator[comparator] = {
                "ratio_definition": "BUTTERSAUCE point estimate / comparator point estimate",
                "median_ratio": statistics.median(ratios),
                "bootstrap_95_percentile_ratio_interval": [
                    quantile(bootstrap_medians, 0.025),
                    quantile(bootstrap_medians, 0.975),
                ],
                "buttersauce_point_estimate_wins": sum(
                    buttersauce[1] < other[1] for buttersauce, other in pairs
                ),
                "buttersauce_criterion_interval_wins": sum(
                    buttersauce[2] < other[0] for buttersauce, other in pairs
                ),
                "criterion_intervals_overlap": sum(
                    not (buttersauce[2] < other[0] or buttersauce[0] > other[2])
                    for buttersauce, other in pairs
                ),
            }
        comparisons[str(readers)] = per_comparator

    cpu_model = next(
        (line.split(":", 1)[1].strip() for line in metadata_lines if line.startswith("Model name:")),
        None,
    )
    cpu_count = next(
        (int(line.split(":", 1)[1].strip()) for line in metadata_lines if line.startswith("CPU(s):")),
        None,
    )
    kernel = metadata.get("kernel")
    log_hashes = {
        path.name: sha256_file(path)
        for path in sorted(directory.glob("run-*.log"))
    }
    limitations = [
        "system load average during individual measurements was not recorded",
        "CPU frequency and thermal state during individual measurements were not recorded",
    ]
    if not any(path.endswith("reproduce.sh") for path in source_hashes):
        limitations.append(
            "the benchmark runner hash was not captured in this run's metadata"
        )
    return {
        "schema_version": 1,
        "study": {
            "run_directory": directory.name,
            "run_count": run_count,
            "criterion_sample_size": int(metadata["sample_size"]),
            "warm_up_seconds": float(metadata["warm_up_seconds"]),
            "measurement_seconds": float(metadata["measurement_seconds"]),
            "source_revision": metadata.get("commit"),
            "source_revision_note": "source file hashes identify the measured working tree; the commit alone does not.",
            "kernel": kernel,
            "cpu_model": cpu_model,
            "cpu_count": cpu_count,
            "source_sha256": source_hashes,
            "metadata_sha256": sha256_file(metadata_path),
            "dependencies_sha256": sha256_file(dependencies_path),
            "run_order_sha256": sha256_file(order_path),
            "criterion_log_sha256": log_hashes,
            "summarizer_sha256": sha256_file(Path(__file__)),
            "limitations": limitations,
        },
        "workload": {
            "snapshot_bytes": 392,
            "writers": 1,
            "reader_counts": list(READER_COUNTS),
            "implementations": list(IMPLEMENTATIONS),
            "timing_unit": "nanoseconds per writer iteration; each iteration performs one write and one read per reader",
            "round_order": "randomized independently for each reader-count group",
        },
        "analysis_method": {
            "paired_ratio": "BUTTERSAUCE per-round Criterion point estimate divided by the comparator point estimate for the same reader count and round",
            "bootstrap": {
                "resamples": 50_000,
                "interval": "95% percentile interval",
                "seed": "17012026 + reader_count",
            },
            "criterion_intervals": "per-round 95% Criterion confidence intervals; overlap counts are reported without treating non-overlap as a formal hypothesis test",
        },
        "conditions": by_condition,
        "paired_comparisons": comparisons,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_directory", type=Path)
    args = parser.parse_args()
    directory = args.run_directory.resolve()
    summary = build_summary(directory)
    output = directory / "summary.json"
    output.write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"Summarized {summary['study']['run_count']} rounds: {output}")


if __name__ == "__main__":
    main()
