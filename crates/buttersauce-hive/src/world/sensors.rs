//! Event-driven sensors with panic isolation & monotonic timestamps:
//! - GPU: NVML EventSet (XID/ECC/PState) + adaptive sampling + slowdown threshold query + backoff recovery
//! - Sys: Linux PSI (/proc/pressure/memory poll) + sysinfo
//! - Git: notify (inotify) with ignore filter + 100ms debounce + repo.path() + polling fallback
//! - Window: X11 PropertyNotify on root + active child window, libc::poll on X11 fd, auto-reconnect

use std::collections::VecDeque;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use nvml_wrapper::bitmasks::event::EventTypes;
use nvml_wrapper::enum_wrappers::device::{TemperatureSensor, TemperatureThreshold};
use nvml_wrapper::Nvml;
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt, EventMask,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

use super::seqlock::SeqLock;
use buttersauce_worldstate::{SensorHealth, Snapshot, SNAPSHOT_WORDS};

/// Compute OLS linear regression `(slope_c_per_s, r2, window_full)` over a 15s sliding window.
pub fn thermal_regression(window: &VecDeque<(f32, f32)>) -> (f32, f32, bool) {
    if window.len() < 10 {
        return (0.0, 0.0, false);
    }
    let t_min = window.front().map(|p| p.0).unwrap_or(0.0);
    let t_max = window.back().map(|p| p.0).unwrap_or(0.0);
    if (t_max - t_min) < 10.0 {
        return (0.0, 0.0, false);
    }
    let n = window.len() as f64;
    let mut sum_x = 0.0f64;
    let mut sum_y = 0.0f64;
    for &(t, y) in window {
        let x = (t - t_min) as f64;
        sum_x += x;
        sum_y += y as f64;
    }
    let mean_x = sum_x / n;
    let mean_y = sum_y / n;
    let mut sxx = 0.0f64;
    let mut sxy = 0.0f64;
    let mut syy = 0.0f64;
    for &(t, y) in window {
        let dx = (t - t_min) as f64 - mean_x;
        let dy = y as f64 - mean_y;
        sxx += dx * dx;
        sxy += dx * dy;
        syy += dy * dy;
    }
    if sxx <= 1e-9 {
        return (0.0, 0.0, true);
    }
    let slope = sxy / sxx;
    let r2 = if syy <= 1e-9 {
        0.0
    } else {
        ((sxy * sxy) / (sxx * syy)).clamp(0.0, 1.0)
    };
    (slope as f32, r2 as f32, true)
}

static MONO_EPOCH: OnceLock<Instant> = OnceLock::new();

#[inline]
pub fn now_mono_ns() -> u64 {
    let start = MONO_EPOCH.get_or_init(Instant::now);
    start.elapsed().as_nanos() as u64
}

fn vram_reserve_mb() -> u32 {
    std::env::var("BUTTERSAUCE_VRAM_RESERVE_MB")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1024)
}

struct SharedWriter {
    lock: Arc<SeqLock<Snapshot, SNAPSHOT_WORDS>>,
    staging: Mutex<Snapshot>,
}

impl SharedWriter {
    fn new(lock: Arc<SeqLock<Snapshot, SNAPSHOT_WORDS>>) -> Self {
        let init = lock.read();
        Self {
            lock,
            staging: Mutex::new(init),
        }
    }

    fn update<F: FnOnce(&mut Snapshot)>(&self, f: F) {
        let mut g = self
            .staging
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&mut g);
        g.seq = g.seq.wrapping_add(1);
        g.updated_ns = now_mono_ns();
        self.lock.write(*g);
    }
}

pub fn spawn_publishers(
    lock: Arc<SeqLock<Snapshot, SNAPSHOT_WORDS>>,
    repo_path: PathBuf,
    stop: Arc<AtomicBool>,
) {
    let writer = Arc::new(SharedWriter::new(lock));

    for (name, func) in [
        (
            "world-gpu",
            gpu_thread as fn(Arc<SharedWriter>, PathBuf, Arc<AtomicBool>),
        ),
        (
            "world-sys",
            sys_thread as fn(Arc<SharedWriter>, PathBuf, Arc<AtomicBool>),
        ),
        (
            "world-git",
            git_thread as fn(Arc<SharedWriter>, PathBuf, Arc<AtomicBool>),
        ),
        (
            "world-win",
            window_thread as fn(Arc<SharedWriter>, PathBuf, Arc<AtomicBool>),
        ),
    ] {
        let w = Arc::clone(&writer);
        let p = repo_path.clone();
        let s = Arc::clone(&stop);
        if let Err(err) = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| func(w, p, s))).is_err()
                {
                    tracing::error!(sensor = name, "world sensor thread panicked");
                }
            })
        {
            tracing::error!(sensor = name, %err, "failed spawning world sensor thread");
        }
    }
}

fn gpu_thread(writer: Arc<SharedWriter>, _repo: PathBuf, stop: Arc<AtomicBool>) {
    let reserve_mb = vram_reserve_mb();
    let mut nvml: Option<Nvml> = None;
    let mut backoff_ms = 250u64;
    let start = Instant::now();
    let mut temp_window: VecDeque<(f32, f32)> = VecDeque::with_capacity(160);

    while !stop.load(Ordering::Relaxed) {
        if nvml.is_none() {
            match Nvml::init() {
                Ok(n) => {
                    nvml = Some(n);
                    backoff_ms = 250;
                }
                Err(_) => {
                    writer.update(|snap| {
                        snap.set_gpu_health(SensorHealth::Unavailable);
                        snap.gpu_util = 0;
                        snap.gpu_mem_free_mb = 0;
                        snap.gpu_mem_used_mb = 0;
                        snap.vram_headroom_mb = 0;
                    });
                    std::thread::sleep(Duration::from_millis(backoff_ms));
                    backoff_ms = (backoff_ms * 2).min(2000);
                    continue;
                }
            }
        }

        let mut device_lost = false;
        {
            let Some(n) = nvml.as_ref() else {
                continue;
            };
            let event_set = n.create_event_set().ok().and_then(|set| {
                let dev = n.device_by_index(0).ok()?;
                dev.register_events(
                    EventTypes::CRITICAL_XID_ERROR
                        | EventTypes::SINGLE_BIT_ECC_ERROR
                        | EventTypes::PSTATE_CHANGE,
                    set,
                )
                .ok()
            });

            while !stop.load(Ordering::Relaxed) {
                let Ok(dev) = n.device_by_index(0) else {
                    writer.update(|snap| {
                        snap.set_gpu_health(SensorHealth::Unavailable);
                        snap.gpu_util = 0;
                        snap.gpu_mem_free_mb = 0;
                        snap.gpu_mem_used_mb = 0;
                        snap.vram_headroom_mb = 0;
                    });
                    device_lost = true;
                    break;
                };

                let util = dev.utilization_rates().map(|u| u.gpu).ok();
                let mem = dev.memory_info().ok();
                let temp = dev.temperature(TemperatureSensor::Gpu).ok();
                let slowdown = dev
                    .temperature_threshold(TemperatureThreshold::Slowdown)
                    .unwrap_or(82);
                let power_mw = dev.power_usage().ok();
                let limit_mw = dev.power_management_limit().ok();
                let throttle = dev
                    .current_throttle_reasons()
                    .map(|r| r.bits())
                    .unwrap_or(0);

                let t_sec = start.elapsed().as_secs_f32();
                if let Some(t) = temp {
                    temp_window.push_back((t_sec, t as f32));
                    while let Some(&(front_t, _)) = temp_window.front() {
                        if t_sec - front_t > 15.0 {
                            temp_window.pop_front();
                        } else {
                            break;
                        }
                    }
                }
                let (slope, r2, win_full) = thermal_regression(&temp_window);

                let ok_all = util.is_some() && mem.is_some() && temp.is_some();
                let ts = now_mono_ns();
                writer.update(|snap| {
                    snap.vram_reserve_mb = reserve_mb;
                    snap.gpu_slowdown_temp_c = slowdown;
                    snap.set_gpu_health(if ok_all {
                        SensorHealth::Ok
                    } else if util.is_some() || mem.is_some() {
                        SensorHealth::Degraded
                    } else {
                        SensorHealth::Unavailable
                    });
                    if snap.gpu_health() != SensorHealth::Unavailable {
                        snap.gpu_last_ok_ns = ts;
                    }
                    if let Some(u) = util {
                        snap.gpu_util = u;
                    } else {
                        snap.gpu_util = 0;
                    }
                    if let Some(m) = mem {
                        snap.gpu_mem_used_mb = (m.used / (1024 * 1024)) as u32;
                        snap.gpu_mem_free_mb = (m.free / (1024 * 1024)) as u32;
                        snap.gpu_mem_total_mb = (m.total / (1024 * 1024)) as u32;
                        snap.vram_headroom_mb = snap.gpu_mem_free_mb as i32 - reserve_mb as i32;
                    } else {
                        snap.gpu_mem_free_mb = 0;
                        snap.gpu_mem_used_mb = 0;
                        snap.vram_headroom_mb = 0;
                    }
                    if let Some(t) = temp {
                        snap.gpu_temp_c = t;
                        snap.thermal_window_full = u8::from(win_full);
                        snap.thermal_slope_c_per_s = slope;
                        snap.thermal_r2 = r2;
                        snap.time_to_throttle_s = if t >= slowdown {
                            0.0
                        } else if win_full && r2 > 0.8 && slope > 0.05 {
                            (slowdown as f32 - t as f32) / slope
                        } else {
                            f32::INFINITY
                        };
                    }
                    if let Some(pmw) = power_mw {
                        snap.gpu_power_w = pmw as f32 / 1000.0;
                    }
                    if let Some(lmw) = limit_mw {
                        snap.gpu_power_limit_w = lmw as f32 / 1000.0;
                        if snap.gpu_power_limit_w > 0.0 {
                            snap.power_cap_pct =
                                (snap.gpu_power_w / snap.gpu_power_limit_w) * 100.0;
                        }
                    }
                    snap.gpu_throttle_reasons = throttle;
                });

                let wait_ms = if util.unwrap_or(0) >= 40 { 100 } else { 750 };
                if let Some(set) = event_set.as_ref() {
                    if let Ok(ev) = set.wait(wait_ms) {
                        if matches!(
                            ev.event_type,
                            EventTypes::CRITICAL_XID_ERROR | EventTypes::SINGLE_BIT_ECC_ERROR
                        ) {
                            writer.update(|snap| {
                                snap.gpu_xid_ecc_events = snap.gpu_xid_ecc_events.saturating_add(1);
                            });
                        }
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(wait_ms as u64));
                }
            }
        }
        if device_lost {
            nvml = None;
        }
    }
}

fn read_psi_avg10(path: &str) -> Option<f32> {
    let raw = std::fs::read_to_string(path).ok()?;
    let line = raw.lines().next()?;
    for tok in line.split_whitespace() {
        if let Some(val) = tok.strip_prefix("avg10=") {
            return val.parse().ok();
        }
    }
    None
}

fn sys_thread(writer: Arc<SharedWriter>, _repo: PathBuf, stop: Arc<AtomicBool>) {
    let mut sys = System::new_with_specifics(
        RefreshKind::new()
            .with_cpu(CpuRefreshKind::everything())
            .with_memory(MemoryRefreshKind::everything()),
    );
    // Optional Linux PSI trigger fd on /proc/pressure/memory
    // Only keep the fd for poll() when the kernel actually accepted the trigger; an
    // unregistered PSI fd reports POLLPRI|POLLERR immediately and would busy-spin this thread.
    let mut psi_fd = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/proc/pressure/memory")
        .ok()
        .and_then(|mut f| {
            use std::io::Write;
            // Wake on >50ms stall in 1s window
            match f.write_all(b"some 50000 1000000\0") {
                Ok(()) => Some(f),
                Err(error) => {
                    tracing::warn!(%error, "PSI memory trigger rejected; falling back to 500ms timed sampling");
                    None
                }
            }
        });

    let mut prev_psi_mem: Option<f32> = None;

    while !stop.load(Ordering::Relaxed) {
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        let cpu_pct = sys.global_cpu_usage();
        let load = System::load_average().one as f32;
        let ram_used_mb = sys.used_memory() / (1024 * 1024);
        let ram_total_mb = sys.total_memory() / (1024 * 1024);

        let psi_cpu = read_psi_avg10("/proc/pressure/cpu");
        let psi_mem = read_psi_avg10("/proc/pressure/memory");
        let psi_io = read_psi_avg10("/proc/pressure/io");
        let psi_ok = psi_cpu.is_some() && psi_mem.is_some() && psi_io.is_some();

        let trend = match (psi_mem, prev_psi_mem) {
            (Some(cur), Some(prev)) => cur - prev,
            _ => 0.0,
        };
        if let Some(cur) = psi_mem {
            prev_psi_mem = Some(cur);
        }

        let ts = now_mono_ns();
        writer.update(|snap| {
            let health = if ram_total_mb > 0 && psi_ok {
                SensorHealth::Ok
            } else if ram_total_mb > 0 {
                SensorHealth::Degraded
            } else {
                SensorHealth::Unavailable
            };
            snap.set_sys_health(health);
            if health != SensorHealth::Unavailable {
                snap.sys_last_ok_ns = ts;
            }
            snap.cpu_pct = cpu_pct;
            snap.load_1m = load;
            snap.ram_used_mb = ram_used_mb;
            snap.ram_total_mb = ram_total_mb;
            snap.psi_cpu_avg10 = psi_cpu.unwrap_or(f32::NAN);
            snap.psi_mem_avg10 = psi_mem.unwrap_or(f32::NAN);
            snap.psi_io_avg10 = psi_io.unwrap_or(f32::NAN);
            snap.mem_pressure_trend = trend;
        });

        if let Some(ref f) = psi_fd {
            let mut pfd = libc::pollfd {
                fd: f.as_raw_fd(),
                events: libc::POLLPRI,
                revents: 0,
            };
            let started = Instant::now();
            unsafe {
                libc::poll(&mut pfd, 1, 500);
            }
            // If the kernel returns immediately (e.g. POLLERR), disable PSI poll and fall back to the timed branch.
            if started.elapsed() < Duration::from_millis(100) {
                psi_fd = None;
            }
        } else {
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

pub fn sample_git_into(repo_path: &Path, snap: &mut Snapshot) {
    let Ok(repo) = git2::Repository::discover(repo_path) else {
        snap.set_git_health(SensorHealth::Unavailable);
        snap.git_dirty_files = 0;
        snap.set_branch("");
        return;
    };
    let branch = repo
        .head()
        .ok()
        .and_then(|h| h.shorthand().ok().map(str::to_string))
        .unwrap_or_else(|| "HEAD".into());
    let mut opts = git2::StatusOptions::new();
    opts.include_untracked(true).recurse_untracked_dirs(false);
    let dirty = repo
        .statuses(Some(&mut opts))
        .map(|s| s.len() as u32)
        .unwrap_or(0);
    snap.set_git_health(SensorHealth::Ok);
    snap.git_last_ok_ns = now_mono_ns();
    snap.git_dirty_files = dirty;
    snap.set_branch(&branch);
}

fn should_ignore_git_event(p: &Path) -> bool {
    for comp in p.components() {
        let s = comp.as_os_str().to_string_lossy();
        if matches!(
            s.as_ref(),
            "target" | "node_modules" | "objects" | "logs" | "dist"
        ) {
            return true;
        }
    }
    false
}

fn git_thread(writer: Arc<SharedWriter>, repo_path: PathBuf, stop: Arc<AtomicBool>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watcher: Option<RecommendedWatcher> = RecommendedWatcher::new(
        move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                if ev.paths.iter().any(|p| !should_ignore_git_event(p)) {
                    if let Err(err) = tx.send(()) {
                        tracing::debug!(%err, "git watcher channel closed during shutdown");
                    }
                }
            }
        },
        notify::Config::default(),
    )
    .ok();

    let mut watcher_active = false;
    if let Some(w) = watcher.as_mut() {
        if w.watch(&repo_path, RecursiveMode::Recursive).is_ok() {
            watcher_active = true;
        }
        if let Ok(repo) = git2::Repository::discover(&repo_path) {
            if let Err(err) = w.watch(repo.path(), RecursiveMode::NonRecursive) {
                tracing::warn!(
                    path = %repo.path().display(),
                    %err,
                    "failed watching .git metadata directory"
                );
            }
        }
    }

    writer.update(|s| sample_git_into(&repo_path, s));

    while !stop.load(Ordering::Relaxed) {
        if watcher_active {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(_) => {
                    // 100ms debounce to coalesce compile/save bursts
                    std::thread::sleep(Duration::from_millis(100));
                    while rx.try_recv().is_ok() {}
                    writer.update(|s| sample_git_into(&repo_path, s));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    // Detect .git deletion or recreation even if inotify missed parent unlink
                    let discovered = git2::Repository::discover(&repo_path).is_ok();
                    let cur_ok = writer.lock.read().git_health() == SensorHealth::Ok;
                    if discovered != cur_ok {
                        writer.update(|s| sample_git_into(&repo_path, s));
                        if discovered {
                            if let (Some(w), Ok(repo)) =
                                (watcher.as_mut(), git2::Repository::discover(&repo_path))
                            {
                                if let Err(err) = w.watch(repo.path(), RecursiveMode::NonRecursive)
                                {
                                    tracing::warn!(
                                        path = %repo.path().display(),
                                        %err,
                                        "failed re-watching .git metadata directory"
                                    );
                                }
                            }
                        }
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    watcher_active = false;
                }
            }
        } else {
            // Fallback polling if inotify init failed or disconnected
            std::thread::sleep(Duration::from_millis(500));
            writer.update(|s| sample_git_into(&repo_path, s));
        }
    }
}

struct X11Atoms {
    active_window: Atom,
    net_wm_name: Atom,
    utf8_string: Atom,
}

fn read_x11_active_win(
    conn: &RustConnection,
    root: u32,
    atoms: &X11Atoms,
) -> Option<(u32, String)> {
    let prop = conn
        .get_property(false, root, atoms.active_window, AtomEnum::WINDOW, 0, 1)
        .ok()?
        .reply()
        .ok()?;
    let win = prop.value32().and_then(|mut it| it.next()).unwrap_or(0);
    if win == 0 {
        return Some((0, String::new()));
    }
    if let Ok(c) = conn.get_property(false, win, atoms.net_wm_name, atoms.utf8_string, 0, 256) {
        if let Ok(r) = c.reply() {
            let s = String::from_utf8_lossy(&r.value).trim().to_string();
            if !s.is_empty() {
                return Some((win, s));
            }
        }
    }
    if let Ok(c) = conn.get_property(false, win, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 256) {
        if let Ok(r) = c.reply() {
            return Some((win, String::from_utf8_lossy(&r.value).trim().to_string()));
        }
    }
    Some((win, String::new()))
}

fn connect_x11_window() -> Option<(RustConnection, usize)> {
    if std::env::var_os("DISPLAY").is_some() {
        return RustConnection::connect(None).ok();
    }
    for target in [None, Some(":1"), Some(":0")] {
        if let Ok(pair) = RustConnection::connect(target) {
            return Some(pair);
        }
    }
    None
}

fn subscribe_x11_root(conn: &RustConnection, root: u32) -> bool {
    if let Err(err) = conn.change_window_attributes(
        root,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    ) {
        tracing::warn!(%err, "failed subscribing to X11 root property changes");
        return false;
    }
    if let Err(err) = conn.flush() {
        tracing::warn!(%err, "X11 flush failed after root attribute subscription");
        return false;
    }
    true
}

fn window_thread(writer: Arc<SharedWriter>, _repo: PathBuf, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Relaxed) {
        let Some((conn, screen_num)) = connect_x11_window() else {
            let is_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
            writer.update(|s| {
                s.set_win_health(if is_wayland {
                    SensorHealth::Degraded
                } else {
                    SensorHealth::Unavailable
                });
                s.set_active_window("");
            });
            std::thread::sleep(Duration::from_millis(500));
            continue;
        };

        let Some(root) = conn
            .setup()
            .roots
            .get(screen_num)
            .map(|r| r.root)
            .filter(|&root| subscribe_x11_root(&conn, root))
        else {
            writer.update(|s| {
                s.set_win_health(SensorHealth::Unavailable);
                s.set_active_window("");
            });
            std::thread::sleep(Duration::from_millis(500));
            continue;
        };

        let Ok(active_window) = conn
            .intern_atom(false, b"_NET_ACTIVE_WINDOW")
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.atom)
            .ok_or(())
        else {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        };
        let net_wm_name = conn
            .intern_atom(false, b"_NET_WM_NAME")
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.atom)
            .unwrap_or(AtomEnum::WM_NAME.into());
        let utf8_string = conn
            .intern_atom(false, b"UTF8_STRING")
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.atom)
            .unwrap_or(AtomEnum::STRING.into());

        let atoms = X11Atoms {
            active_window,
            net_wm_name,
            utf8_string,
        };

        let mut watched_child: u32 = 0;
        if let Some((win, title)) = read_x11_active_win(&conn, root, &atoms) {
            if win != 0 {
                if let Err(err) = conn.change_window_attributes(
                    win,
                    &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
                ) {
                    tracing::debug!(window = win, %err, "failed subscribing to initial active window");
                } else if let Err(err) = conn.flush() {
                    tracing::debug!(window = win, %err, "X11 flush failed after initial active window subscribe");
                } else {
                    watched_child = win;
                }
            }
            let ts = now_mono_ns();
            writer.update(|s| {
                s.set_win_health(SensorHealth::Ok);
                s.win_last_ok_ns = ts;
                s.set_active_window(&title);
            });
        }

        let xfd = conn.stream().as_raw_fd();
        while !stop.load(Ordering::Relaxed) {
            // Drain queued X11 events first
            let mut disconnected = false;
            loop {
                match conn.poll_for_event() {
                    Ok(Some(Event::PropertyNotify(ev))) => {
                        if ev.atom == atoms.active_window
                            || ev.atom == atoms.net_wm_name
                            || ev.atom == Atom::from(AtomEnum::WM_NAME)
                        {
                            if let Some((win, title)) = read_x11_active_win(&conn, root, &atoms) {
                                if win != 0 && win != watched_child {
                                    if watched_child != 0 {
                                        if let Err(err) = conn.change_window_attributes(
                                            watched_child,
                                            &ChangeWindowAttributesAux::new()
                                                .event_mask(EventMask::NO_EVENT),
                                        ) {
                                            tracing::debug!(
                                                window = watched_child,
                                                %err,
                                                "failed unsubscribing previous X11 active window"
                                            );
                                        }
                                    }
                                    if let Err(err) = conn.change_window_attributes(
                                        win,
                                        &ChangeWindowAttributesAux::new()
                                            .event_mask(EventMask::PROPERTY_CHANGE),
                                    ) {
                                        tracing::debug!(
                                            window = win,
                                            %err,
                                            "failed subscribing to new X11 active window"
                                        );
                                    } else if let Err(err) = conn.flush() {
                                        tracing::debug!(
                                            window = win,
                                            %err,
                                            "X11 flush failed after active window switch"
                                        );
                                    } else {
                                        watched_child = win;
                                    }
                                }
                                let ts = now_mono_ns();
                                writer.update(|s| {
                                    s.set_win_health(SensorHealth::Ok);
                                    s.win_last_ok_ns = ts;
                                    s.set_active_window(&title);
                                });
                            }
                        }
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if disconnected {
                writer.update(|s| {
                    s.set_win_health(SensorHealth::Unavailable);
                    s.set_active_window("");
                });
                break;
            }
            let mut pfd = libc::pollfd {
                fd: xfd,
                events: libc::POLLIN | libc::POLLHUP | libc::POLLERR,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd, 1, 500) };
            if rc > 0 && (pfd.revents & (libc::POLLHUP | libc::POLLERR)) != 0 {
                writer.update(|s| {
                    s.set_win_health(SensorHealth::Unavailable);
                    s.set_active_window("");
                });
                break;
            }
        }
    }
}
