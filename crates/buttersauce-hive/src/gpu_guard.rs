//! Active NVIDIA / DRM VRAM guard — real nvidia-smi + sysfs, not passive presence checks.
//! On load: set gpu_throttled, emit bus events, POST Ollama keep_alive:0 to free VRAM.

use std::sync::Arc;
use std::time::Duration;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::ButtersauceEvent;
use serde::Serialize;
use tracing::{info, warn};

use crate::llm::ProviderPool;

const POLL_SECS: u64 = 2;
const GPU_UTIL_THRESH: u32 = 88;
const GPU_TEMP_THROTTLE_C: u32 = 82;
const VRAM_FREE_MIN_MB: u32 = 1536;
const HIGH_UTIL_STREAK_REQUIRED: u32 = 5;

#[derive(Debug, Clone, Serialize)]
pub struct GpuSample {
    pub util: u32,
    pub mem_used_mb: u32,
    pub mem_total_mb: u32,
    pub mem_free_mb: u32,
    pub temp_c: u32,
}

#[repr(C)]
struct NvmlUtilization {
    gpu: u32,
    memory: u32,
}

#[repr(C)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

struct NvmlHandle {
    dev: *mut libc::c_void,
    get_util: unsafe extern "C" fn(*mut libc::c_void, *mut NvmlUtilization) -> i32,
    get_mem: unsafe extern "C" fn(*mut libc::c_void, *mut NvmlMemory) -> i32,
    get_temp: unsafe extern "C" fn(*mut libc::c_void, u32, *mut u32) -> i32,
}

unsafe impl Send for NvmlHandle {}
unsafe impl Sync for NvmlHandle {}

static NVML: std::sync::OnceLock<Option<NvmlHandle>> = std::sync::OnceLock::new();

fn init_nvml() -> Option<NvmlHandle> {
    unsafe {
        let lib = libc::dlopen(c"libnvidia-ml.so.1".as_ptr(), libc::RTLD_LAZY);
        if lib.is_null() {
            return None;
        }
        let init: unsafe extern "C" fn() -> i32 =
            std::mem::transmute(libc::dlsym(lib, c"nvmlInit_v2".as_ptr()));
        let get_handle: unsafe extern "C" fn(u32, *mut *mut libc::c_void) -> i32 =
            std::mem::transmute(libc::dlsym(lib, c"nvmlDeviceGetHandleByIndex_v2".as_ptr()));
        let get_util: unsafe extern "C" fn(*mut libc::c_void, *mut NvmlUtilization) -> i32 =
            std::mem::transmute(libc::dlsym(lib, c"nvmlDeviceGetUtilizationRates".as_ptr()));
        let get_mem: unsafe extern "C" fn(*mut libc::c_void, *mut NvmlMemory) -> i32 =
            std::mem::transmute(libc::dlsym(lib, c"nvmlDeviceGetMemoryInfo".as_ptr()));
        let get_temp: unsafe extern "C" fn(*mut libc::c_void, u32, *mut u32) -> i32 =
            std::mem::transmute(libc::dlsym(lib, c"nvmlDeviceGetTemperature".as_ptr()));
        if init() != 0 {
            return None;
        }
        let mut dev = std::ptr::null_mut();
        if get_handle(0, &mut dev) != 0 || dev.is_null() {
            return None;
        }
        Some(NvmlHandle {
            dev,
            get_util,
            get_mem,
            get_temp,
        })
    }
}

pub fn sample_nvidia_native() -> Option<GpuSample> {
    let nvml = NVML.get_or_init(init_nvml).as_ref()?;
    unsafe {
        let mut util = NvmlUtilization { gpu: 0, memory: 0 };
        let mut mem = NvmlMemory {
            total: 0,
            free: 0,
            used: 0,
        };
        let mut temp: u32 = 0;
        if (nvml.get_util)(nvml.dev, &mut util) != 0 {
            return None;
        }
        if (nvml.get_mem)(nvml.dev, &mut mem) != 0 {
            return None;
        }
        if (nvml.get_temp)(nvml.dev, 0, &mut temp) != 0 {
            temp = 0;
        }
        Some(GpuSample {
            util: util.gpu,
            mem_used_mb: (mem.used / (1024 * 1024)) as u32,
            mem_total_mb: (mem.total / (1024 * 1024)) as u32,
            mem_free_mb: (mem.free / (1024 * 1024)) as u32,
            temp_c: temp,
        })
    }
}

pub async fn sample_nvidia() -> Option<GpuSample> {
    let g = crate::world::sample_gpu_sync();
    if g.ok {
        return Some(GpuSample {
            util: g.util,
            mem_used_mb: g.mem_used_mb,
            mem_total_mb: g.mem_total_mb,
            mem_free_mb: g.mem_free_mb,
            temp_c: g.temp_c,
        });
    }
    sample_nvidia_native()
}

fn drm_busy_hint() -> bool {
    let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
        return false;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let busy = e.path().join("device/gpu_busy_percent");
        if let Ok(s) = std::fs::read_to_string(&busy) {
            if let Ok(v) = s.trim().parse::<u32>() {
                if v >= 50 {
                    return true;
                }
            }
        }
    }
    false
}

pub async fn force_vram_evict(pool: &ProviderPool) -> serde_json::Value {
    pool.set_gpu_throttle_reason(crate::llm::pool::GpuThrottleReason::GpuGuard, true)
        .await
}

pub(crate) fn evaluate_gpu_guard_tick(
    sample: Option<&GpuSample>,
    drm_busy: bool,
    self_busy: bool,
    high_util_streak: &mut u32,
    bench_mode: bool,
) -> (bool, String) {
    // Bench mode keeps a single admitted local model. A 9 GiB weight on a
    // 12 GiB card leaves about 1.2 GiB free, under the normal 1.5 GiB floor.
    let vram_floor = if bench_mode { 512 } else { VRAM_FREE_MIN_MB };
    let low_vram = sample.is_some_and(|s| s.mem_free_mb < vram_floor);
    let thermal_high = sample.is_some_and(|s| s.temp_c >= GPU_TEMP_THROTTLE_C);
    if self_busy {
        *high_util_streak = 0;
        if low_vram {
            let free = sample.map(|s| s.mem_free_mb).unwrap_or(0);
            return (true, format!("vram_low:{free}mb"));
        }
        if thermal_high {
            let temp = sample.map(|s| s.temp_c).unwrap_or(0);
            return (true, format!("thermal_high:{temp}c"));
        }
        return (false, "self_inference".into());
    }

    let high_compute = sample.is_some_and(|s| s.util >= GPU_UTIL_THRESH) || drm_busy;
    if high_compute {
        *high_util_streak = high_util_streak.saturating_add(1);
    } else {
        *high_util_streak = 0;
    }
    let should = low_vram || thermal_high || *high_util_streak >= HIGH_UTIL_STREAK_REQUIRED;
    let reason = match sample {
        Some(s) if s.mem_free_mb < vram_floor => format!("vram_low:{}mb", s.mem_free_mb),
        Some(s) if s.temp_c >= GPU_TEMP_THROTTLE_C => format!("thermal_high:{}c", s.temp_c),
        Some(s) if s.util >= GPU_UTIL_THRESH && should => format!("gpu_util:{}", s.util),
        _ if drm_busy && should => "drm_busy".into(),
        Some(_) => "idle".into(),
        None => "no_nvidia".into(),
    };
    (should, reason)
}

pub async fn run_gpu_guard(bb: Arc<Blackboard>, pool: Arc<ProviderPool>) {
    let workspace = match crate::semantic_bus::workspace() {
        Ok(workspace) => workspace,
        Err(error) => {
            warn!(%error, "GPU guard semantic workspace unavailable");
            return;
        }
    };
    info!("gpu_guard online (nvidia-smi + drm)");
    let mut was_throttled = pool.gpu_throttled();
    let mut high_util_streak: u32 = 0;
    let mut tick = tokio::time::interval(Duration::from_secs(POLL_SECS));
    let mut re_evict_ticks: u32 = 0;
    loop {
        tick.tick().await;
        let sample = sample_nvidia().await;
        let drm_busy = tokio::task::spawn_blocking(drm_busy_hint)
            .await
            .unwrap_or(false);
        let self_busy = crate::hive_api::LOCAL_VISION_IN_FLIGHT
            .load(std::sync::atomic::Ordering::Relaxed)
            || crate::llm::pool::is_recently_local_inference_active(
                crate::llm::pool::SELF_INFERENCE_COOLDOWN_MS,
            );
        let bench_mode = matches!(
            std::env::var("BUTTERSAUCE_BENCH_MODE").ok().as_deref(),
            Some("1") | Some("true") | Some("yes")
        );
        let (should, reason) = evaluate_gpu_guard_tick(
            sample.as_ref(),
            drm_busy,
            self_busy,
            &mut high_util_streak,
            bench_mode,
        );

        if should != was_throttled {
            was_throttled = should;
            let detail = if should {
                let evict = force_vram_evict(&pool).await;
                let after = sample_nvidia().await;
                info!(%reason, ?after, "gpu_guard throttle ON + VRAM evict");
                serde_json::json!({
                    "throttled": true,
                    "reason": reason,
                    "sample": sample,
                    "evict": evict,
                    "after": after,
                })
            } else {
                drop(
                    pool.set_gpu_throttle_reason(
                        crate::llm::pool::GpuThrottleReason::GpuGuard,
                        false,
                    )
                    .await,
                );
                info!(%reason, "gpu_guard throttle OFF");
                serde_json::json!({
                    "throttled": false,
                    "reason": reason,
                    "sample": sample,
                })
            };
            bb.emit(ButtersauceEvent::os_trigger(
                if should {
                    "throttle_on"
                } else {
                    "throttle_off"
                },
                "gpu_guard",
                detail.clone(),
            ))
            .await;
            if let Err(error) = crate::semantic_bus::record(
                &bb,
                &workspace,
                "gpu_throttle_changed",
                &detail,
                "gpu_guard",
                None,
            )
            .await
            {
                warn!(%error, "could not persist GPU throttle transition");
            }
        } else if should {
            // Re-evict at most every ~30s while already throttled (avoid log/IO storms).
            re_evict_ticks = re_evict_ticks.saturating_add(1);
            if re_evict_ticks >= 15 {
                re_evict_ticks = 0;
                if let Some(s) = &sample {
                    if s.mem_free_mb < VRAM_FREE_MIN_MB {
                        warn!(free = s.mem_free_mb, "VRAM still low — re-evict");
                        drop(pool.evict_loaded_local_models().await);
                    }
                }
            }
        } else {
            re_evict_ticks = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(util: u32, mem_free_mb: u32, temp_c: u32) -> GpuSample {
        GpuSample {
            util,
            mem_used_mb: 12288_u32.saturating_sub(mem_free_mb),
            mem_total_mb: 12288,
            mem_free_mb,
            temp_c,
        }
    }

    #[test]
    fn gpu_guard_policy_ignores_brief_and_self_inference_bursts() {
        let mut streak = 0u32;
        let burst = sample(91, 10_000, 62);
        for _ in 0..3 {
            let (should, _) =
                evaluate_gpu_guard_tick(Some(&burst), false, false, &mut streak, false);
            assert!(!should, "3-tick burst must not throttle yet");
        }
        let (should_4, _) = evaluate_gpu_guard_tick(Some(&burst), false, false, &mut streak, false);
        assert!(!should_4, "4-tick burst must not throttle yet");
        let (should_5, reason_5) =
            evaluate_gpu_guard_tick(Some(&burst), false, false, &mut streak, false);
        assert!(should_5);
        assert_eq!(reason_5, "gpu_util:91");

        let busy = sample(95, 4_000, 65);
        let (self_should, self_reason) =
            evaluate_gpu_guard_tick(Some(&busy), false, true, &mut streak, false);
        assert!(!self_should);
        assert_eq!(self_reason, "self_inference");
        assert_eq!(streak, 0);

        let low_vram = sample(20, 1_200, 60);
        let (vram_should, vram_reason) =
            evaluate_gpu_guard_tick(Some(&low_vram), false, true, &mut streak, false);
        assert!(vram_should);
        assert_eq!(vram_reason, "vram_low:1200mb");

        let hot = sample(40, 8_000, 84);
        let (hot_should, hot_reason) =
            evaluate_gpu_guard_tick(Some(&hot), false, true, &mut streak, false);
        assert!(hot_should);
        assert_eq!(hot_reason, "thermal_high:84c");

        let resident = sample(30, 1_200, 60);
        let (bench_should, bench_reason) =
            evaluate_gpu_guard_tick(Some(&resident), false, true, &mut streak, true);
        assert!(!bench_should, "{bench_reason}");
        assert_eq!(bench_reason, "self_inference");
    }

    #[test]
    fn gpu_guard_distinguishes_self_cooldown_spike_from_sustained_external_load() {
        let mut streak = 4u32;
        let spike = sample(96, 5_000, 68);
        // Transient self-induced util spike during post-turn cooldown resets streak instead of throttling.
        let (should_self, reason_self) =
            evaluate_gpu_guard_tick(Some(&spike), false, true, &mut streak, false);
        assert!(!should_self);
        assert_eq!(reason_self, "self_inference");
        assert_eq!(streak, 0);

        // Once external load persists for HIGH_UTIL_STREAK_REQUIRED ticks with self_busy=false, it throttles.
        let mut throttled = false;
        for _ in 0..HIGH_UTIL_STREAK_REQUIRED {
            let (s, _) = evaluate_gpu_guard_tick(Some(&spike), false, false, &mut streak, false);
            throttled = s;
        }
        assert!(throttled, "sustained external GPU saturation must throttle");
    }
}
