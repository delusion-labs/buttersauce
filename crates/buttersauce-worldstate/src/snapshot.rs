//! Fixed-size, Copy-only WorldState Snapshot + Decision API (zero String/heap in hot path).
//! All fields are primitive / fixed byte arrays; UTF-8 strings truncate at char boundaries.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[repr(u8)]
pub enum SensorHealth {
    Ok = 0,
    Degraded = 1,
    #[default]
    Unavailable = 2,
}

impl SensorHealth {
    #[inline]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Ok,
            1 => Self::Degraded,
            _ => Self::Unavailable,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[repr(u8)]
pub enum RiskLevel {
    Low = 0,
    Moderate = 1,
    High = 2,
    Critical = 3,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Verdict {
    pub ok: bool,
    pub known: bool,
    pub headroom_bytes: Option<i64>,
    pub risk: RiskLevel,
}

const STALE_THRESHOLD_NS: u64 = 5_000_000_000; // 5s monotonic freshness

#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C, align(8))]
pub struct Snapshot {
    pub seq: u64,
    pub updated_ns: u64,

    // GPU (NVML)
    pub gpu_health_u8: u8,
    pub thermal_window_full: u8,
    _gpu_reserved: [u8; 6],
    pub gpu_last_ok_ns: u64,
    pub gpu_util: u32,
    pub gpu_mem_used_mb: u32,
    pub gpu_mem_free_mb: u32,
    pub gpu_mem_total_mb: u32,
    pub gpu_temp_c: u32,
    pub gpu_slowdown_temp_c: u32,
    pub gpu_power_w: f32,
    pub gpu_power_limit_w: f32,
    pub gpu_throttle_reasons: u64,
    pub gpu_xid_ecc_events: u64,

    // Derived GPU signals
    pub vram_reserve_mb: u32,
    pub vram_headroom_mb: i32,
    pub thermal_slope_c_per_s: f32,
    pub thermal_r2: f32,
    pub time_to_throttle_s: f32,
    pub power_cap_pct: f32,

    // CPU / RAM / PSI
    pub sys_health_u8: u8,
    _sys_reserved: [u8; 7],
    pub sys_last_ok_ns: u64,
    pub cpu_pct: f32,
    pub load_1m: f32,
    pub ram_used_mb: u64,
    pub ram_total_mb: u64,
    pub psi_cpu_avg10: f32,
    pub psi_mem_avg10: f32,
    pub psi_io_avg10: f32,
    pub mem_pressure_trend: f32,

    // Git (inotify + libgit2)
    pub git_health_u8: u8,
    _git_reserved: [u8; 7],
    pub git_last_ok_ns: u64,
    pub git_dirty_files: u32,
    pub git_branch_len: u8,
    pub git_branch: [u8; 64],

    // Active Window (X11 PropertyNotify / Wayland fallback)
    pub win_health_u8: u8,
    _win_reserved: [u8; 2],
    pub win_last_ok_ns: u64,
    pub active_window_len: u8,
    pub active_window: [u8; 128],
    _tail_reserved: [u8; 7],
}

pub const SNAPSHOT_WORDS: usize = std::mem::size_of::<Snapshot>() / 8;

fn copy_utf8_prefix(dst: &mut [u8], s: &str) -> u8 {
    let max = dst.len();
    let mut end = 0usize;
    for (idx, ch) in s.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max {
            break;
        }
        end = next;
    }
    dst[..end].copy_from_slice(&s.as_bytes()[..end]);
    end as u8
}

impl Snapshot {
    pub const fn empty() -> Self {
        Self {
            seq: 0,
            updated_ns: 0,
            gpu_health_u8: SensorHealth::Unavailable as u8,
            thermal_window_full: 0,
            _gpu_reserved: [0; 6],
            gpu_last_ok_ns: 0,
            gpu_util: 0,
            gpu_mem_used_mb: 0,
            gpu_mem_free_mb: 0,
            gpu_mem_total_mb: 0,
            gpu_temp_c: 0,
            gpu_slowdown_temp_c: 82,
            gpu_power_w: 0.0,
            gpu_power_limit_w: 0.0,
            gpu_throttle_reasons: 0,
            gpu_xid_ecc_events: 0,
            vram_reserve_mb: 1024,
            vram_headroom_mb: 0,
            thermal_slope_c_per_s: 0.0,
            thermal_r2: 0.0,
            time_to_throttle_s: f32::INFINITY,
            power_cap_pct: 0.0,
            sys_health_u8: SensorHealth::Unavailable as u8,
            _sys_reserved: [0; 7],
            sys_last_ok_ns: 0,
            cpu_pct: 0.0,
            load_1m: 0.0,
            ram_used_mb: 0,
            ram_total_mb: 0,
            psi_cpu_avg10: 0.0,
            psi_mem_avg10: 0.0,
            psi_io_avg10: 0.0,
            mem_pressure_trend: 0.0,
            git_health_u8: SensorHealth::Unavailable as u8,
            _git_reserved: [0; 7],
            git_last_ok_ns: 0,
            git_dirty_files: 0,
            git_branch_len: 0,
            git_branch: [0u8; 64],
            win_health_u8: SensorHealth::Unavailable as u8,
            _win_reserved: [0; 2],
            win_last_ok_ns: 0,
            active_window_len: 0,
            active_window: [0u8; 128],
            _tail_reserved: [0; 7],
        }
    }

    #[inline]
    pub const fn gpu_health(&self) -> SensorHealth {
        SensorHealth::from_u8(self.gpu_health_u8)
    }
    #[inline]
    pub const fn sys_health(&self) -> SensorHealth {
        SensorHealth::from_u8(self.sys_health_u8)
    }
    #[inline]
    pub const fn git_health(&self) -> SensorHealth {
        SensorHealth::from_u8(self.git_health_u8)
    }
    #[inline]
    pub const fn win_health(&self) -> SensorHealth {
        SensorHealth::from_u8(self.win_health_u8)
    }

    #[inline]
    pub fn set_gpu_health(&mut self, h: SensorHealth) {
        self.gpu_health_u8 = h as u8;
    }
    #[inline]
    pub fn set_sys_health(&mut self, h: SensorHealth) {
        self.sys_health_u8 = h as u8;
    }
    #[inline]
    pub fn set_git_health(&mut self, h: SensorHealth) {
        self.git_health_u8 = h as u8;
    }
    #[inline]
    pub fn set_win_health(&mut self, h: SensorHealth) {
        self.win_health_u8 = h as u8;
    }

    pub fn set_branch(&mut self, s: &str) {
        self.git_branch_len = copy_utf8_prefix(&mut self.git_branch, s);
    }

    pub fn set_active_window(&mut self, s: &str) {
        self.active_window_len = copy_utf8_prefix(&mut self.active_window, s);
    }

    pub fn branch_str(&self) -> &str {
        let n = (self.git_branch_len as usize).min(self.git_branch.len());
        std::str::from_utf8(&self.git_branch[..n]).unwrap_or("")
    }

    pub fn active_window_str(&self) -> &str {
        let n = (self.active_window_len as usize).min(self.active_window.len());
        std::str::from_utf8(&self.active_window[..n]).unwrap_or("")
    }

    #[inline]
    fn gpu_fresh(&self, now_mono_ns: u64) -> bool {
        self.gpu_health() == SensorHealth::Ok
            && self.gpu_last_ok_ns > 0
            && now_mono_ns.saturating_sub(self.gpu_last_ok_ns) <= STALE_THRESHOLD_NS
    }

    #[inline]
    fn sys_fresh(&self, now_mono_ns: u64) -> bool {
        self.sys_health() == SensorHealth::Ok
            && self.sys_last_ok_ns > 0
            && now_mono_ns.saturating_sub(self.sys_last_ok_ns) <= STALE_THRESHOLD_NS
    }

    /// Decision API: can we safely load a model of `bytes` into GPU VRAM right now?
    pub fn can_load_model(&self, bytes: u64, now_mono_ns: u64) -> Verdict {
        if !self.gpu_fresh(now_mono_ns) {
            return Verdict {
                ok: false,
                known: false,
                headroom_bytes: None,
                risk: RiskLevel::Critical,
            };
        }
        let reserve_bytes = (self.vram_reserve_mb as i64) * 1024 * 1024;
        let free_bytes = (self.gpu_mem_free_mb as i64) * 1024 * 1024;
        let headroom = free_bytes - reserve_bytes - (bytes as i64);
        let slowdown = self.gpu_slowdown_temp_c.max(70);
        let ok = headroom >= 0 && self.gpu_temp_c < slowdown;
        let risk = if headroom < 0 || self.gpu_temp_c >= slowdown {
            RiskLevel::Critical
        } else if headroom < 512 * 1024 * 1024 || self.gpu_temp_c >= slowdown.saturating_sub(5) {
            RiskLevel::High
        } else if headroom < 1536 * 1024 * 1024 {
            RiskLevel::Moderate
        } else {
            RiskLevel::Low
        };
        Verdict {
            ok,
            known: true,
            headroom_bytes: Some(headroom),
            risk,
        }
    }

    /// Decision API: should background heavy work be deferred right now?
    pub fn should_defer_heavy_work(&self, now_mono_ns: u64) -> (bool, &'static str) {
        if !self.gpu_fresh(now_mono_ns) {
            return (true, "gpu_sensor_unavailable_or_stale");
        }
        let slowdown = self.gpu_slowdown_temp_c.max(70);
        if self.gpu_temp_c >= slowdown {
            return (true, "gpu_thermal_throttle");
        }
        // Only fire thermal slope verdict when 15s sliding window is full (>=10s), R^2 > 0.8, and sustained > 0.2C/s.
        if self.thermal_window_full != 0
            && self.thermal_r2 > 0.8
            && self.thermal_slope_c_per_s > 0.2
            && self.time_to_throttle_s.is_finite()
            && self.time_to_throttle_s < 15.0
        {
            return (true, "gpu_thermal_slope_imminent");
        }
        if self.vram_headroom_mb < 512 {
            return (true, "vram_headroom_low");
        }
        if !self.sys_fresh(now_mono_ns) {
            return (true, "sys_sensor_unavailable_or_stale");
        }
        if self.psi_cpu_avg10 > 25.0 || self.cpu_pct >= 90.0 {
            return (true, "cpu_psi_saturated");
        }
        if self.psi_mem_avg10 > 15.0 {
            return (true, "mem_psi_pressure");
        }
        (false, "clear")
    }

    /// Decision API: is the workspace git tree clean & healthy for automated edits?
    pub fn safe_to_edit_repo(&self) -> (bool, &'static str) {
        match self.git_health() {
            SensorHealth::Unavailable => (false, "git_unavailable"),
            SensorHealth::Degraded => (false, "git_degraded"),
            SensorHealth::Ok => {
                if self.git_dirty_files == 0 {
                    (true, "clean")
                } else {
                    (false, "dirty_worktree")
                }
            }
        }
    }

    pub fn to_json(self, now_mono_ns: u64) -> serde_json::Value {
        let age_ms = |ts: u64| -> Option<u64> {
            if ts == 0 {
                None
            } else {
                Some(now_mono_ns.saturating_sub(ts) / 1_000_000)
            }
        };
        let (defer, defer_reason) = self.should_defer_heavy_work(now_mono_ns);
        let (safe_edit, edit_reason) = self.safe_to_edit_repo();
        let model_4g = self.can_load_model(4 * 1024 * 1024 * 1024, now_mono_ns);
        serde_json::json!({
            "seq": self.seq,
            "snapshot_bytes": std::mem::size_of::<Snapshot>(),
            "gpu": {
                "health": self.gpu_health(),
                "age_ms": age_ms(self.gpu_last_ok_ns),
                "util": self.gpu_util,
                "mem_used_mb": self.gpu_mem_used_mb,
                "mem_free_mb": self.gpu_mem_free_mb,
                "mem_total_mb": self.gpu_mem_total_mb,
                "temp_c": self.gpu_temp_c,
                "slowdown_temp_c": self.gpu_slowdown_temp_c,
                "power_w": self.gpu_power_w,
                "power_limit_w": self.gpu_power_limit_w,
                "power_cap_pct": self.power_cap_pct,
                "vram_reserve_mb": self.vram_reserve_mb,
                "vram_headroom_mb": self.vram_headroom_mb,
                "thermal_window_full": self.thermal_window_full != 0,
                "thermal_slope_c_per_s": self.thermal_slope_c_per_s,
                "thermal_r2": self.thermal_r2,
                "time_to_throttle_s": if self.time_to_throttle_s.is_finite() { Some(self.time_to_throttle_s) } else { None },
                "throttle_reasons": self.gpu_throttle_reasons,
                "xid_ecc_events": self.gpu_xid_ecc_events,
            },
            "sys": {
                "health": self.sys_health(),
                "age_ms": age_ms(self.sys_last_ok_ns),
                "cpu_pct": self.cpu_pct,
                "load_1m": self.load_1m,
                "ram_used_mb": self.ram_used_mb,
                "ram_total_mb": self.ram_total_mb,
                "psi_cpu_avg10": self.psi_cpu_avg10,
                "psi_mem_avg10": self.psi_mem_avg10,
                "psi_io_avg10": self.psi_io_avg10,
                "mem_pressure_trend": self.mem_pressure_trend,
            },
            "git": {
                "health": self.git_health(),
                "age_ms": age_ms(self.git_last_ok_ns),
                "branch": self.branch_str(),
                "dirty_files": self.git_dirty_files,
            },
            "window": {
                "health": self.win_health(),
                "age_ms": age_ms(self.win_last_ok_ns),
                "title": self.active_window_str(),
            },
            "verdicts": {
                "should_defer_heavy_work": defer,
                "defer_reason": defer_reason,
                "safe_to_edit_repo": safe_edit,
                "edit_reason": edit_reason,
                "can_load_4gb_model": model_4g,
            }
        })
    }
}
