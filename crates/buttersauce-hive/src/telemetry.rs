//! 1Hz live desk telemetry — real nvidia-smi, /proc/stat, /proc/meminfo,
//! voice-live.json (buttersauce-audio), ProviderPool, Tailscale, sqlite presence.
//! Published on the bus as `Publish { kind: "desk_telemetry" }` for /sse consumers.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{ButtersauceEvent, BusTopic};
use tracing::info;

use crate::gpu_guard;
use crate::llm::ProviderPool;
use crate::memory::MemoryStore;

struct CpuTicks {
    total: u64,
    idle: u64,
}

fn read_cpu(prev: &mut Option<CpuTicks>) -> serde_json::Value {
    let Ok(raw) = std::fs::read_to_string("/proc/stat") else {
        return serde_json::json!({"ok": false});
    };
    let Some(line) = raw.lines().next() else {
        return serde_json::json!({"ok": false});
    };
    let nums: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .filter_map(|s| s.parse().ok())
        .collect();
    if nums.len() < 4 {
        return serde_json::json!({"ok": false});
    }
    let idle = nums[3] + nums.get(4).copied().unwrap_or(0);
    let total: u64 = nums.iter().sum();
    let pct = if let Some(p) = prev.as_ref() {
        let dt = total.saturating_sub(p.total);
        let di = idle.saturating_sub(p.idle);
        if dt == 0 {
            0.0
        } else {
            ((dt - di) as f64) / (dt as f64) * 100.0
        }
    } else {
        0.0
    };
    *prev = Some(CpuTicks { total, idle });
    serde_json::json!({
        "ok": true,
        "percent": (pct * 10.0).round() / 10.0,
        "source": "/proc/stat",
    })
}

fn read_meminfo() -> serde_json::Value {
    let Ok(raw) = std::fs::read_to_string("/proc/meminfo") else {
        return serde_json::json!({"ok": false});
    };
    let mut total_kb = 0u64;
    let mut avail_kb = 0u64;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        }
    }
    let used_kb = total_kb.saturating_sub(avail_kb);
    let gb = |kb: u64| (kb as f64 / 1024.0 / 1024.0 * 10.0).round() / 10.0;
    serde_json::json!({
        "ok": true,
        "total_mib": total_kb / 1024,
        "available_mib": avail_kb / 1024,
        "used_mib": used_kb / 1024,
        "total_gb": gb(total_kb),
        "used_gb": gb(used_kb),
        "source": "/proc/meminfo",
    })
}

fn pipewire_source() -> serde_json::Value {
    let name = buttersauce_sandbox::run("pactl", &["get-default-source"])
        .ok()
        .filter(|o| o.success)
        .map(|o| o.stdout.as_str().trim().to_string())
        .filter(|s| !s.is_empty());
    serde_json::json!({
        "ok": name.is_some(),
        "default_source": name,
        "source": "pactl get-default-source",
    })
}

fn tailscale_ip() -> serde_json::Value {
    let ip = buttersauce_sandbox::run("tailscale", &["ip", "-4"])
        .ok()
        .filter(|o| o.success)
        .map(|o| o.stdout.as_str().trim().to_string())
        .filter(|s| !s.is_empty());
    serde_json::json!({
        "ok": ip.is_some(),
        "ipv4": ip,
    })
}

fn memory_entries(path: &Path) -> serde_json::Value {
    if !path.exists() {
        return serde_json::json!({"ok": false, "episodes": 0, "path": path.display().to_string()});
    }
    let conn = match rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) {
        Ok(c) => c,
        Err(e) => {
            return serde_json::json!({"ok": false, "error": e.to_string()});
        }
    };
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM episodes", [], |r| r.get(0))
        .unwrap_or(0);
    serde_json::json!({
        "ok": true,
        "episodes": n,
        "path": path.display().to_string(),
    })
}

fn agy_queue() -> serde_json::Value {
    let out = buttersauce_sandbox::run("pgrep", &["-c", "-f", "agy"]);
    let n = out
        .ok()
        .map(|o| o.stdout.as_str().trim().parse::<u64>().unwrap_or(0))
        .unwrap_or(0);
    serde_json::json!({"ok": true, "running": n})
}

fn ollama_loaded() -> serde_json::Value {
    let out = buttersauce_sandbox::run("curl", &["-sS", "-m", "1", "http://127.0.0.1:11434/api/ps"]);
    match out {
        Ok(o) if o.success => {
            serde_json::from_str(&o.stdout).unwrap_or(serde_json::json!({"ok": false}))
        }
        _ => serde_json::json!({"ok": false}),
    }
}

fn read_loadavg() -> serde_json::Value {
    let Ok(raw) = std::fs::read_to_string("/proc/loadavg") else {
        return serde_json::json!({"ok": false});
    };
    let mut parts = raw.split_whitespace();
    let a = parts.next().and_then(|s| s.parse::<f64>().ok());
    let b = parts.next().and_then(|s| s.parse::<f64>().ok());
    let c = parts.next().and_then(|s| s.parse::<f64>().ok());
    serde_json::json!({ "ok": true, "load1": a, "load5": b, "load15": c })
}

fn read_voice_live(home: &str) -> serde_json::Value {
    let path = PathBuf::from(home).join("buttersauce/run/voice-live.json");
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or(serde_json::json!({"ok": false})),
        Err(_) => serde_json::json!({
            "ok": false,
            "mode": "idle",
            "note": "voice-live.json absent — buttersauce-audio not writing yet",
        }),
    }
}

fn sock_ok(home: &str) -> bool {
    let sock = std::env::var("BUTTERSAUCE_SOCK")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(home).join("buttersauce/run/buttersauce.sock"));
    sock.exists()
}

fn worktree_count() -> usize {
    let root = crate::config::default_repo_dir();
    let root_str = root.to_string_lossy();
    let out = buttersauce_sandbox::run(
        "git",
        &[
            "-C",
            root_str.as_ref(),
            "worktree",
            "list",
            "--porcelain",
        ],
    );
    match out {
        Ok(o) if o.success => o
            .stdout
            .as_str()
            .lines()
            .filter(|l| l.starts_with("worktree "))
            .count()
            .saturating_sub(1),
        _ => 0,
    }
}

fn tailscale_air() -> serde_json::Value {
    let out = buttersauce_sandbox::run("tailscale", &["status", "--json"]);
    let Ok(o) = out else {
        return serde_json::json!({"ok": false, "status": "missing"});
    };
    if !o.success {
        return serde_json::json!({"ok": false, "status": "down"});
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&o.stdout) else {
        return serde_json::json!({"ok": false, "status": "parse"});
    };
    let peers = v.get("Peer").and_then(|p| p.as_object());
    let phone = peers
        .map(|peers| {
            peers.values().any(|p| {
                p.get("Online").and_then(|x| x.as_bool()).unwrap_or(false)
                    && p.get("HostName")
                        .and_then(|x| x.as_str())
                        .map(|h| {
                            let h = h.to_ascii_lowercase();
                            h.contains("iphone") || h.contains("ios") || h.contains("air")
                        })
                        .unwrap_or(false)
            })
        })
        .unwrap_or(false);
    serde_json::json!({
        "ok": true,
        "status": if phone { "up" } else { "idle" },
        "iphone_online": phone,
    })
}

fn sqlite_vec_ok(memory: Option<&Arc<MemoryStore>>) -> serde_json::Value {
    match memory {
        Some(store) => {
            let path = store.db_path();
            serde_json::json!({
                "ok": store.vector_enabled(),
                "status": store.vector_status(),
                "path": path.display().to_string(),
            })
        }
        None => serde_json::json!({
            "ok": false,
            "status": "memory store not online",
            "path": null
        }),
    }
}

/// One-shot live sample for `/api/hive/telemetry` (glass dock bridge).
pub async fn sample_once(semantic_db: &Path) -> serde_json::Value {
    let home = crate::config::default_home_dir().to_string_lossy().into_owned();
    let mut cpu_prev = None;
    let gpu = gpu_guard::sample_nvidia().await;
    let voice = read_voice_live(&home);
    serde_json::json!({
        "ok": true,
        "type": "DeskTelemetry",
        "ts": jiff::Timestamp::now().to_string(),
        "hz": 1,
        "gpu": gpu,
        "cpu": read_cpu(&mut cpu_prev),
        "mem": read_meminfo(),
        "load": read_loadavg(),
        "audio": pipewire_source(),
        "voice": voice,
        "bus_ok": sock_ok(&home),
        "worktrees": worktree_count(),
        "agy": agy_queue(),
        "tailscale": tailscale_ip(),
        "tailscale_peers": tailscale_air(),
        "memory": memory_entries(semantic_db),
        "ollama_ps": ollama_loaded(),
    })
}

fn phone_relay_info() -> serde_json::Value {
    let bind = std::env::var("BUTTERSAUCE_PHONE_BIND")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "192.168.1.237:7856".into());
    let home = crate::config::default_home_dir();
    let cert_path = std::env::var("BUTTERSAUCE_PHONE_CERT")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.join(".config/buttersauce/phone-tls/buttersauce-phone.crt"));
    let key_path = std::env::var("BUTTERSAUCE_PHONE_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.join(".config/buttersauce/phone-tls/buttersauce-phone.key"));
    let tls = cert_path.is_file() && key_path.is_file();
    let scheme = if tls { "https" } else { "http" };
    let host = bind.split(':').next().unwrap_or("127.0.0.1");
    serde_json::json!({
        "ok": true,
        "url": format!("{scheme}://{bind}/mobile"),
        "gps_url": format!("{scheme}://{bind}/"),
        "bind": bind,
        "ipv4": host,
        "tls": tls,
    })
}

pub async fn run_telemetry(
    bb: Arc<Blackboard>,
    pool: Arc<ProviderPool>,
    memory: Option<Arc<MemoryStore>>,
) {
    info!("desk telemetry online (1Hz /proc+gpu, 0.1Hz slow subprocess probes)");
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut cpu_prev = None;
    let mut tick_idx: u64 = 0;
    let mut cached_audio = serde_json::json!({"ok": false});
    let mut cached_worktrees: usize = 0;
    let mut cached_agy = serde_json::json!({"ok": false});
    let mut cached_ts_ip = serde_json::json!({"ok": false});
    let mut cached_ts_air = serde_json::json!({"ok": false});
    let mut cached_ollama = serde_json::json!({"ok": false});
    let mut cached_memory = serde_json::json!({"ok": false, "episodes": 0});
    let mut cached_vec = serde_json::json!({"ok": false, "status": "initializing"});
    loop {
        tick.tick().await;
        let home = crate::config::default_home_dir().to_string_lossy().into_owned();
        let gpu = gpu_guard::sample_nvidia().await;
        let voice = read_voice_live(&home);
        if tick_idx.is_multiple_of(10) {
            cached_audio = pipewire_source();
            cached_worktrees = worktree_count();
            cached_agy = agy_queue();
            cached_ts_ip = tailscale_ip();
            cached_ts_air = tailscale_air();
            cached_ollama = ollama_loaded();
            cached_memory = memory
                .as_deref()
                .map(|store| memory_entries(store.db_path()))
                .unwrap_or_else(|| serde_json::json!({"ok": false, "episodes": 0}));
            cached_vec = sqlite_vec_ok(memory.as_ref());
        }
        tick_idx = tick_idx.wrapping_add(1);
        let local = pool
            .endpoints()
            .iter()
            .find(|e| e.is_local_gpu && matches!(e.tier, crate::llm::Tier::FastVoice));
        let payload = serde_json::json!({
            "type": "DeskTelemetry",
            "ts": jiff::Timestamp::now().to_string(),
            "hz": 1,
            "gpu": gpu,
            "cpu": read_cpu(&mut cpu_prev),
            "mem": read_meminfo(),
            "load": read_loadavg(),
            "audio": cached_audio,
            "voice": voice,
            "bus_ok": sock_ok(&home),
            "worktrees": cached_worktrees,
            "agy": cached_agy,
            "tailscale": cached_ts_ip,
            "tailscale_peers": cached_ts_air,
            "phone_relay": phone_relay_info(),
            "lan": { "ipv4": phone_relay_info()["ipv4"].clone() },
            "memory": cached_memory,
            "sqlite_vec": cached_vec,
            "ollama_ps": cached_ollama,
            "provider_pool": {
                "gpu_throttled": pool.gpu_throttled(),
                "local_fast": local.map(|e| e.name.clone()),
                "local_model": local.map(|e| e.model.clone()),
            },
        });
        bb.emit(ButtersauceEvent::publish_topic(
            BusTopic::DeskTelemetry,
            payload,
            Some("telemetry".into()),
        ))
        .await;
    }
}
