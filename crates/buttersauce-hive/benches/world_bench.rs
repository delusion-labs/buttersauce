use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use buttersauce_hive::world::{self, SeqLock, Snapshot, SNAPSHOT_WORDS};
use criterion::{black_box, criterion_group, criterion_main, Criterion};

fn bench_world_v2(c: &mut Criterion) {
    let ws = world::global();
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let s = ws.snapshot();
        if s.seq > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let init = ws.snapshot();
    assert!(init.seq > 0, "publisher never published");
    eprintln!(
        "size_of::<Snapshot>() = {} bytes",
        std::mem::size_of::<Snapshot>()
    );

    c.bench_function("world_v2_snapshot_read_1thread", |b| {
        b.iter(|| black_box(ws.snapshot()))
    });

    for n_readers in [8usize, 64usize] {
        let stop = Arc::new(AtomicBool::new(false));
        let mut handles = Vec::with_capacity(n_readers);
        for _ in 0..n_readers {
            let st = Arc::clone(&stop);
            handles.push(std::thread::spawn(move || {
                while !st.load(Ordering::Relaxed) {
                    black_box(world::snapshot());
                }
            }));
        }
        c.bench_function(
            &format!("world_v2_snapshot_read_{n_readers}readers_bg"),
            |b| b.iter(|| black_box(ws.snapshot())),
        );
        stop.store(true, Ordering::Release);
        for h in handles {
            let _ = h.join();
        }
    }

    c.bench_function("world_v2_decision_verdicts", |b| {
        b.iter(|| {
            let s = ws.snapshot();
            let now = world::now_mono_ns();
            black_box((
                s.can_load_model(4 * 1024 * 1024 * 1024, now),
                s.should_defer_heavy_work(now),
                s.safe_to_edit_repo(),
            ))
        })
    });

    // Private SeqLock instance so we never break single-writer invariant on global()
    c.bench_function("world_v2_seqlock_write_private", |b| {
        let lock: SeqLock<Snapshot, SNAPSHOT_WORDS> = SeqLock::new(Snapshot::empty());
        let snap = Snapshot::empty();
        b.iter(|| lock.write(black_box(snap)))
    });

    let repo = world::repo_root();
    c.bench_function("world_v2_git_cold_path_sample", |b| {
        let mut s = Snapshot::empty();
        b.iter(|| {
            world::sensors::sample_git_into(black_box(&repo), &mut s);
            black_box(s.git_dirty_files)
        })
    });
}

criterion_group!(benches, bench_world_v2);
criterion_main!(benches);
