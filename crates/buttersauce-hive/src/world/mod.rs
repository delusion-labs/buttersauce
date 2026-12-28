//! WorldState v2: Lock-free, push-based, event-driven workstation & hardware state.

pub mod sensors;

pub mod seqlock {
    pub use buttersauce_worldstate::seqlock::SeqLock;
}

pub mod snapshot {
    pub use buttersauce_worldstate::snapshot::{SensorHealth, Snapshot, SNAPSHOT_WORDS};
}

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use serde::Serialize;

pub use self::sensors::now_mono_ns;
pub use self::seqlock::SeqLock;
pub use self::snapshot::{SensorHealth, Snapshot, SNAPSHOT_WORDS};

#[derive(Debug, Clone, Default, Serialize)]
pub struct GpuSample {
    pub ok: bool,
    pub util: u32,
    pub mem_used_mb: u32,
    pub mem_free_mb: u32,
    pub mem_total_mb: u32,
    pub temp_c: u32,
    pub power_w: f32,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SysSample {
    pub cpu_pct: f32,
    pub load_1m: f32,
    pub ram_used_mb: u64,
    pub ram_total_mb: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct GitSample {
    pub branch: String,
    pub dirty_files: usize,
    pub stat: String,
}

pub fn repo_root() -> PathBuf {
    if let Ok(p) = std::env::var("BUTTERSAUCE_REPO_ROOT") {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return pb;
        }
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if let Ok(repo) = git2::Repository::discover(&manifest) {
        if let Some(wd) = repo.workdir() {
            return wd.to_path_buf();
        }
    }
    std::env::current_dir().unwrap_or(manifest)
}

pub struct WorldState {
    lock: Arc<SeqLock<Snapshot, SNAPSHOT_WORDS>>,
    stop: Arc<AtomicBool>,
}

impl WorldState {
    pub fn start(repo_path: PathBuf) -> Self {
        let lock = Arc::new(SeqLock::new(Snapshot::empty()));
        let stop = Arc::new(AtomicBool::new(false));
        sensors::spawn_publishers(Arc::clone(&lock), repo_path, Arc::clone(&stop));
        Self { lock, stop }
    }

    #[inline]
    pub fn snapshot(&self) -> Snapshot {
        self.lock.read()
    }
}

impl Drop for WorldState {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

static GLOBAL_WORLD: OnceLock<WorldState> = OnceLock::new();

pub fn global() -> &'static WorldState {
    GLOBAL_WORLD.get_or_init(|| WorldState::start(repo_root()))
}

#[inline]
pub fn snapshot() -> Snapshot {
    global().snapshot()
}

pub fn snapshot_json() -> serde_json::Value {
    snapshot().to_json(now_mono_ns())
}

// Thin shims preserving existing call sites (zero locks, reading from SeqLock<Snapshot>).

pub fn sample_gpu_sync() -> GpuSample {
    let s = snapshot();
    GpuSample {
        ok: matches!(s.gpu_health(), SensorHealth::Ok | SensorHealth::Degraded),
        util: s.gpu_util,
        mem_used_mb: s.gpu_mem_used_mb,
        mem_free_mb: s.gpu_mem_free_mb,
        mem_total_mb: s.gpu_mem_total_mb,
        temp_c: s.gpu_temp_c,
        power_w: s.gpu_power_w,
    }
}

pub fn sample_sys_sync() -> SysSample {
    let s = snapshot();
    SysSample {
        cpu_pct: s.cpu_pct,
        load_1m: s.load_1m,
        ram_used_mb: s.ram_used_mb,
        ram_total_mb: s.ram_total_mb,
    }
}

pub fn sample_active_window_sync() -> String {
    snapshot().active_window_str().to_string()
}

pub fn sample_git_sync(repo_path: &Path) -> GitSample {
    let root = repo_root();
    if repo_path == root || repo_path == Path::new(".") {
        let s = snapshot();
        if s.git_health() == SensorHealth::Ok {
            let dirty = s.git_dirty_files as usize;
            return GitSample {
                branch: s.branch_str().to_string(),
                dirty_files: dirty,
                stat: if dirty == 0 {
                    "clean".into()
                } else {
                    format!("{dirty} changed")
                },
            };
        }
    }
    let mut tmp = Snapshot::empty();
    sensors::sample_git_into(repo_path, &mut tmp);
    let dirty = tmp.git_dirty_files as usize;
    GitSample {
        branch: tmp.branch_str().to_string(),
        dirty_files: dirty,
        stat: if tmp.git_health() != SensorHealth::Ok {
            "unavailable".into()
        } else if dirty == 0 {
            "clean".into()
        } else {
            format!("{dirty} changed")
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::time::{Duration, Instant};

    #[test]
    fn world_v2_snapshot_latency_profile() {
        let ws = global();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let s = ws.snapshot();
            if s.sys_health() == SensorHealth::Ok && s.git_health() == SensorHealth::Ok {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let s = ws.snapshot();
        assert!(s.seq > 0, "publisher never published");
        assert_eq!(s.sys_health(), SensorHealth::Ok);
        assert_eq!(s.git_health(), SensorHealth::Ok);

        // Measure 10,000 individual seqlock reads for p50 / p99 / p99.9
        let mut lats = Vec::with_capacity(10_000);
        for _ in 0..10_000 {
            let t0 = Instant::now();
            let snap = std::hint::black_box(ws.snapshot());
            std::hint::black_box(snap.seq);
            lats.push(t0.elapsed().as_nanos() as u64);
        }
        lats.sort_unstable();
        let p50 = lats[lats.len() / 2];
        let p99 = lats[(lats.len() * 99) / 100];
        let p999 = lats[(lats.len() * 999) / 1000];
        eprintln!(
            "WORLD_V2_READ_HISTOGRAM: size_of::<Snapshot>()={}B p50={}ns p99={}ns p99.9={}ns",
            std::mem::size_of::<Snapshot>(),
            p50,
            p99,
            p999
        );
        // Debug timing is not representative; enforce the latency target in optimized builds.
        if !cfg!(debug_assertions) {
            assert!(p99 < 1000, "p99 read latency {p99}ns exceeded 1us (1000ns)");
        }
    }

    #[test]
    fn git_change_to_snapshot_latency_via_inotify() {
        let dir =
            std::env::temp_dir().join(format!("buttersauce_git_lat_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let repo = git2::Repository::init(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "v1").unwrap();
        let mut idx = repo.index().unwrap();
        idx.add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        idx.write().unwrap();
        let tree_id = idx.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let sig = git2::Signature::now("buttersauce", "buttersauce@local").unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .unwrap();

        let ws = WorldState::start(dir.clone());
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && ws.snapshot().git_health() != SensorHealth::Ok {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(ws.snapshot().git_dirty_files, 0);

        let t0 = Instant::now();
        std::fs::write(dir.join("a.txt"), "v2_modified").unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && ws.snapshot().git_dirty_files == 0 {
            std::thread::sleep(Duration::from_millis(2));
        }
        let elapsed = t0.elapsed();
        assert_eq!(ws.snapshot().git_dirty_files, 1);
        eprintln!(
            "GIT_CHANGE_TO_SNAPSHOT_MS: {:.2}ms",
            elapsed.as_secs_f64() * 1000.0
        );
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup temp git latency dir failed: {err}");
        }
    }

    #[test]
    fn fault_test_git_delete_and_recover() {
        let dir =
            std::env::temp_dir().join(format!("buttersauce_git_fault_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let repo = git2::Repository::init(&dir).unwrap();
        let mut idx = repo.index().unwrap();
        std::fs::write(dir.join("a.txt"), "hi").unwrap();
        idx.add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        idx.write().unwrap();
        let tree_id = idx.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let sig = git2::Signature::now("buttersauce", "buttersauce@local").unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .unwrap();

        let ws = WorldState::start(dir.clone());
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(ws.snapshot().git_health(), SensorHealth::Ok);

        std::fs::remove_dir_all(dir.join(".git")).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && ws.snapshot().git_health() == SensorHealth::Ok {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(ws.snapshot().git_health(), SensorHealth::Unavailable);
        assert!(!ws.snapshot().safe_to_edit_repo().0);

        if let Err(err) = git2::Repository::init(&dir) {
            panic!("re-init git repo failed: {err}");
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && ws.snapshot().git_health() != SensorHealth::Ok {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(ws.snapshot().git_health(), SensorHealth::Ok);
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup temp git fault dir failed: {err}");
        }
    }

    #[test]
    fn fault_test_stale_gpu_fails_closed() {
        let mut s = Snapshot::empty();
        // Even if old numbers remain, Unavailable or stale timestamp must fail closed!
        s.gpu_mem_free_mb = 10000;
        s.gpu_temp_c = 50;
        s.set_gpu_health(SensorHealth::Unavailable);
        assert!(!s.can_load_model(1024 * 1024, 1_000_000).ok);

        // Stale > 5s must also fail closed
        s.set_gpu_health(SensorHealth::Ok);
        s.gpu_last_ok_ns = 1_000_000;
        assert!(!s.can_load_model(1024 * 1024, 10_000_000_000).ok);
        assert!(s.should_defer_heavy_work(10_000_000_000).0);
    }

    #[test]
    fn thermal_regression_constant_59c_and_ramp_series() {
        use super::sensors::thermal_regression;
        use std::collections::VecDeque;
        let now = 10_000_000_000u64;
        let mut s = Snapshot::empty();
        s.set_gpu_health(SensorHealth::Ok);
        s.gpu_last_ok_ns = now - 100_000_000;
        s.gpu_slowdown_temp_c = 95;
        s.vram_headroom_mb = 8000;
        s.set_sys_health(SensorHealth::Ok);
        s.sys_last_ok_ns = now - 100_000_000;

        // 1. Constant 59C over 15s -> slope ~ 0, no defer
        let mut flat = VecDeque::new();
        for i in 0..30 {
            flat.push_back((i as f32 * 0.5, 59.0));
        }
        let (slope_f, _r2_f, full_f) = thermal_regression(&flat);
        assert!(full_f);
        assert!(slope_f.abs() < 1e-4, "expected ~0 slope, got {slope_f}");
        s.gpu_temp_c = 59;
        s.thermal_window_full = u8::from(full_f);
        s.thermal_slope_c_per_s = slope_f;
        s.thermal_r2 = 0.0;
        assert!(!s.should_defer_heavy_work(now).0);

        // 2. Rising ramp 65C -> 85C over 15s -> R^2 > 0.8, slope > 0.2, fires gpu_thermal_slope_imminent
        let mut ramp = VecDeque::new();
        for i in 0..30 {
            let t = i as f32 * 0.5;
            ramp.push_back((t, 65.0 + t * 1.33));
        }
        let (slope_r, r2_r, full_r) = thermal_regression(&ramp);
        assert!(full_r);
        assert!(r2_r > 0.99, "expected R^2 > 0.99, got {r2_r}");
        assert!(slope_r > 1.0, "expected slope > 1.0, got {slope_r}");
        s.gpu_temp_c = 85;
        s.thermal_window_full = 1;
        s.thermal_slope_c_per_s = slope_r;
        s.thermal_r2 = r2_r;
        s.time_to_throttle_s = (95.0 - 85.0) / slope_r;
        let (defer, reason) = s.should_defer_heavy_work(now);
        assert!(defer);
        assert_eq!(reason, "gpu_thermal_slope_imminent");
        eprintln!(
            "THERMAL_REGRESSION_TEST: flat_slope={slope_f:.4} ramp_slope={slope_r:.3} ramp_r2={r2_r:.4} verdict={reason}"
        );

        // 3. Quantized integer jitter (59 <-> 60C every 100ms over 15s) must NOT trigger defer
        let mut jitter = VecDeque::new();
        for i in 0..150 {
            let t = i as f32 * 0.1;
            let temp = if i % 2 == 0 { 59.0 } else { 60.0 };
            jitter.push_back((t, temp));
        }
        let (slope_j, r2_j, full_j) = thermal_regression(&jitter);
        assert!(full_j);
        assert!(
            r2_j < 0.8,
            "quantization jitter R^2 must be < 0.8, got {r2_j}"
        );
        s.gpu_temp_c = 60;
        s.thermal_window_full = 1;
        s.thermal_slope_c_per_s = slope_j;
        s.thermal_r2 = r2_j;
        s.time_to_throttle_s = f32::INFINITY;
        assert!(
            !s.should_defer_heavy_work(now).0,
            "1C quantization jitter must never trigger thermal defer"
        );
    }

    #[test]
    fn utf8_truncation_preserves_valid_boundaries() {
        let mut s = Snapshot::empty();
        let mut title = "a".repeat(126);
        title.push('🚀'); // 4 bytes: would split across 128-byte buffer
        s.set_active_window(&title);
        assert_eq!(s.active_window_str().len(), 126);
        assert!(std::str::from_utf8(s.active_window_str().as_bytes()).is_ok());
    }

    #[test]
    #[ignore = "60s 64-thread seqlock stress test (run explicitly with --ignored)"]
    fn stress_64_readers_60s_zero_torn_reads() {
        let lock: Arc<SeqLock<Snapshot, SNAPSHOT_WORDS>> =
            Arc::new(SeqLock::new(Snapshot::empty()));
        let stop = Arc::new(AtomicBool::new(false));
        let torn_reads = Arc::new(AtomicU64::new(0));
        let writer_lock = Arc::clone(&lock);
        let writer_stop = Arc::clone(&stop);
        let writer = std::thread::spawn(move || {
            let mut counter = 1u64;
            while !writer_stop.load(Ordering::Relaxed) {
                let mut s = Snapshot::empty();
                s.seq = counter;
                s.gpu_util = (counter % 100) as u32;
                s.gpu_mem_free_mb = (1000 + (counter % 9000)) as u32;
                s.ram_total_mb = counter;
                s.set_branch(&format!("b-{counter}"));
                writer_lock.write(s);
                counter += 1;
            }
            counter
        });

        let mut readers = Vec::with_capacity(64);
        for _ in 0..64 {
            let l = Arc::clone(&lock);
            let st = Arc::clone(&stop);
            let tr = Arc::clone(&torn_reads);
            readers.push(std::thread::spawn(move || {
                let mut reads = 0u64;
                while !st.load(Ordering::Relaxed) {
                    let s = l.read();
                    if s.ram_total_mb != s.seq || s.gpu_util != (s.seq % 100) as u32 {
                        tr.fetch_add(1, Ordering::Relaxed);
                    }
                    reads += 1;
                }
                reads
            }));
        }

        std::thread::sleep(Duration::from_secs(60));
        stop.store(true, Ordering::Release);
        let writes = writer.join().unwrap();
        let total_reads: u64 = readers.into_iter().map(|h| h.join().unwrap()).sum();
        let torn = torn_reads.load(Ordering::Relaxed);
        eprintln!(
            "STRESS_64_THREADS_60S: writes={writes} total_reads={total_reads} torn_reads={torn}"
        );
        assert_eq!(torn, 0, "detected {torn} torn reads!");
    }
}
