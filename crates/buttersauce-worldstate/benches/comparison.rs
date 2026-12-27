use std::hint::black_box;
use std::sync::{Barrier, RwLock};
use std::time::{Duration, Instant};

use buttersauce_worldstate::{SeqLock, Snapshot, SNAPSHOT_WORDS};
use arc_swap::ArcSwap;
use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use seqlock::SeqLock as ReferenceSeqLock;

fn verify_comparators() {
    let mut value = Snapshot::empty();
    value.seq = 42;
    value.gpu_util = 42;

    let atomic_words = SeqLock::<Snapshot, SNAPSHOT_WORDS>::new(Snapshot::empty());
    atomic_words.write(value);
    assert_snapshot(atomic_words.read());

    let arc_swap = ArcSwap::from_pointee(Snapshot::empty());
    arc_swap.store(std::sync::Arc::new(value));
    assert_snapshot(**arc_swap.load());

    let rw_lock = RwLock::new(Snapshot::empty());
    *rw_lock
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = value;
    assert_snapshot(
        *rw_lock
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );

    let reference_seqlock = ReferenceSeqLock::new(Snapshot::empty());
    *reference_seqlock.lock_write() = value;
    assert_snapshot(reference_seqlock.read());
}

fn assert_snapshot(snapshot: Snapshot) {
    assert_eq!(snapshot.seq, 42);
    assert_eq!(snapshot.gpu_util, 42);
}

fn benchmark_snapshot(sequence: u64) -> Snapshot {
    let mut snapshot = Snapshot::empty();
    snapshot.seq = sequence;
    snapshot.gpu_util = sequence as u32;
    snapshot.ram_used_mb = sequence;
    snapshot
}

fn read_snapshot(c: &mut Criterion) {
    verify_comparators();
    let initial = Snapshot::empty();
    let atomic_words = SeqLock::<Snapshot, SNAPSHOT_WORDS>::new(initial);
    let arc_swap = ArcSwap::from_pointee(initial);
    let rw_lock = RwLock::new(initial);
    let reference_seqlock = ReferenceSeqLock::new(initial);

    let mut group = c.benchmark_group("snapshot_read");
    group.bench_function("buttersauce_atomic_words", |b| {
        b.iter(|| black_box(atomic_words.read()))
    });
    group.bench_function("arc_swap", |b| b.iter(|| black_box(**arc_swap.load())));
    group.bench_function("std_rwlock", |b| {
        b.iter(|| {
            let guard = rw_lock
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            black_box(*guard)
        })
    });
    group.bench_function("amanieu_seqlock_0_2", |b| {
        b.iter(|| black_box(reference_seqlock.read()))
    });
    group.finish();
}

fn write_snapshot(c: &mut Criterion) {
    verify_comparators();
    let value = Snapshot::empty();
    let atomic_words = SeqLock::<Snapshot, SNAPSHOT_WORDS>::new(value);
    let arc_swap = ArcSwap::from_pointee(value);
    let rw_lock = RwLock::new(value);
    let reference_seqlock = ReferenceSeqLock::new(value);
    let mut group = c.benchmark_group("snapshot_write");
    group.bench_function("buttersauce_atomic_words", |b| {
        b.iter(|| atomic_words.write(black_box(value)))
    });
    group.bench_function("arc_swap", |b| {
        b.iter(|| arc_swap.store(std::sync::Arc::new(black_box(value))))
    });
    group.bench_function("std_rwlock", |b| {
        b.iter(|| {
            let mut guard = rw_lock
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = black_box(value);
        })
    });
    group.bench_function("amanieu_seqlock_0_2", |b| {
        b.iter(|| {
            *reference_seqlock.lock_write() = black_box(value);
        })
    });
    group.finish();
}

fn run_mixed_contention<R, W>(reader_count: usize, iterations: u64, read: R, write: W) -> Duration
where
    R: Fn() -> Snapshot + Sync,
    W: Fn(Snapshot) + Sync,
{
    let start = Barrier::new(reader_count + 1);
    let finish = Barrier::new(reader_count + 1);
    std::thread::scope(|scope| {
        for _ in 0..reader_count {
            let start = &start;
            let finish = &finish;
            let read = &read;
            scope.spawn(move || {
                start.wait();
                for _ in 0..iterations {
                    black_box(read());
                }
                finish.wait();
            });
        }
        start.wait();
        let began = Instant::now();
        for sequence in 0..iterations {
            write(benchmark_snapshot(sequence));
        }
        finish.wait();
        began.elapsed()
    })
}

fn mixed_contention(c: &mut Criterion) {
    verify_comparators();
    let initial = Snapshot::empty();
    let atomic_words = SeqLock::<Snapshot, SNAPSHOT_WORDS>::new(initial);
    let arc_swap = ArcSwap::from_pointee(initial);
    let rw_lock = RwLock::new(initial);
    let reference_seqlock = ReferenceSeqLock::new(initial);

    let mut group = c.benchmark_group("mixed_contention_one_writer");
    for reader_count in [1, 8, 64] {
        group.throughput(Throughput::Elements((reader_count + 1) as u64));
        group.bench_function(format!("buttersauce_atomic_words/{reader_count}_readers"), |b| {
            b.iter_custom(|iterations| {
                run_mixed_contention(
                    reader_count,
                    iterations,
                    || atomic_words.read(),
                    |value| atomic_words.write(value),
                )
            })
        });
        group.bench_function(format!("arc_swap/{reader_count}_readers"), |b| {
            b.iter_custom(|iterations| {
                run_mixed_contention(
                    reader_count,
                    iterations,
                    || **arc_swap.load(),
                    |value| arc_swap.store(std::sync::Arc::new(value)),
                )
            })
        });
        group.bench_function(format!("std_rwlock/{reader_count}_readers"), |b| {
            b.iter_custom(|iterations| {
                run_mixed_contention(
                    reader_count,
                    iterations,
                    || {
                        *rw_lock
                            .read()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                    },
                    |value| {
                        *rw_lock
                            .write()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) = value
                    },
                )
            })
        });
        group.bench_function(format!("amanieu_seqlock_0_2/{reader_count}_readers"), |b| {
            b.iter_custom(|iterations| {
                run_mixed_contention(
                    reader_count,
                    iterations,
                    || reference_seqlock.read(),
                    |value| *reference_seqlock.lock_write() = value,
                )
            })
        });
    }
    group.finish();
}

criterion_group!(benches, read_snapshot, write_snapshot, mixed_contention);
criterion_main!(benches);
