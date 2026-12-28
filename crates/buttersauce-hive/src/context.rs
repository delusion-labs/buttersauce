//! Live situational awareness — rolling snapshot injected into every prompt.
//! Sources: notify watches, /proc, git, nvidia-smi, focused window (best-effort).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{BusTopic, ButtersauceEvent};
use serde::Serialize;
use tokio::sync::RwLock;
use tracing::info;

use crate::config::SharedConfig;

const SHELL_RING: usize = 20;

#[derive(Debug, Clone, Default, Serialize)]
pub struct ShellSnippet {
    pub exit: i32,
    pub cmd: String,
    pub stderr: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct LiveSnapshot {
    pub active_window: String,
    pub workspace_hint: String,
    pub git_branch: String,
    pub git_diff_stat: String,
    pub cwd_repo: String,
    pub last_compile_error: String,
    pub shell: Vec<ShellSnippet>,
    pub hud_windows: Vec<String>,
    pub gpu_util: u32,
    pub gpu_free_mb: u32,
    pub cpu_load: f32,
    pub updated_unix: u64,
    /// Real wall clocks — never invent these in the LLM.
    pub clock_utc: String,
    pub clock_local: String,
    pub clock_tz: String,
    pub clock_london: String,
    pub ntp_synchronized: bool,
}

impl LiveSnapshot {
    /// Compressed prompt block (token-budget friendly).
    pub fn prompt_block(&self) -> String {
        format!(
            "[live_context]\n\
clock_utc={}\n\
clock_local={}\n\
clock_tz={}\n\
clock_london={}\n\
ntp_synchronized={}\n\
unix={}\n\
window={}\n\
workspace={}\n\
repo={}\n\
branch={}\n\
git_stat={}\n\
hud={}\n\
last_error={}\n\
gpu={}% free={}MB cpu_load={:.2}\n\
shell={}\n\
[/live_context]\n\
RULE: For any time/date/clock question, cite clock_local / clock_london / clock_utc from this block (or sys_inspect action=clock). Never invent the time.",
            trunc(&self.clock_utc, 40),
            trunc(&self.clock_local, 48),
            trunc(&self.clock_tz, 40),
            trunc(&self.clock_london, 48),
            self.ntp_synchronized,
            self.updated_unix,
            trunc(&self.active_window, 80),
            trunc(&self.workspace_hint, 60),
            trunc(&self.cwd_repo, 80),
            trunc(&self.git_branch, 40),
            trunc(&self.git_diff_stat, 200),
            trunc(&self.hud_windows.join(","), 160),
            trunc(&self.last_compile_error, 300),
            self.gpu_util,
            self.gpu_free_mb,
            self.cpu_load,
            self.shell
                .iter()
                .rev()
                .take(5)
                .map(|s| format!("e{}:{}", s.exit, trunc(&s.cmd, 40)))
                .collect::<Vec<_>>()
                .join(" | ")
        )
    }

    /// Minimal context block for casual FastVoice turns (avoids git/shell/compile token overhead).
    pub fn compact_prompt_block(&self) -> String {
        format!(
            "[live_context]\n\
clock_local={}\n\
clock_utc={}\n\
window={}\n\
gpu={}% free={}MB cpu_load={:.2}\n\
[/live_context]\n\
RULE: Cite clock_local / clock_utc from this block for time questions; never invent the time.",
            trunc(&self.clock_local, 48),
            trunc(&self.clock_utc, 40),
            trunc(&self.active_window, 80),
            self.gpu_util,
            self.gpu_free_mb,
            self.cpu_load
        )
    }
}

/// Fresh wall-clock sample from the OS (UTC + local TZ + Europe/Rome + NTP).
pub fn sample_clocks() -> (String, String, String, String, bool, u64) {
    let now = jiff::Timestamp::now();
    let now_utc = now.to_zoned(jiff::tz::TimeZone::UTC);
    let local = jiff::Zoned::now();
    let unix = now.as_second().max(0) as u64;
    let clock_utc = now_utc.strftime("%Y-%m-%d %H:%M:%S UTC").to_string();
    let clock_local = local.strftime("%Y-%m-%d %H:%M:%S %Z").to_string();
    let clock_tz = std::fs::read_to_string("/etc/timezone")
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::fs::read_link("/etc/localtime").ok().and_then(|p| {
                p.to_string_lossy()
                    .rsplit("zoneinfo/")
                    .next()
                    .map(str::to_string)
            })
        })
        .unwrap_or_else(|| "Europe/Rome".into());
    let clock_rome = if clock_tz == "Europe/Rome" || clock_tz.contains("Rome") {
        local.strftime("%Y-%m-%d %H:%M:%S Europe/Rome").to_string()
    } else {
        format!(
            "{} Europe/Rome (host TZ={})",
            now_utc.strftime("%Y-%m-%d %H:%M:%S"),
            clock_tz
        )
    };
    let ntp = std::fs::read_to_string("/run/systemd/timesync/synchronized")
        .map(|_| true)
        .unwrap_or_else(|_| {
            // Best-effort: timedatectl status file not always present; default true on this desk if clock sane.
            unix > 1_700_000_000
        });
    (clock_utc, clock_local, clock_tz, clock_rome, ntp, unix)
}

fn trunc(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

async fn enrich_clocks_from_timedatectl(mut clock_london: String, mut ntp: bool) -> (String, bool) {
    let Ok(out) = buttersauce_sandbox::run_async(
        "timedatectl",
        &[
            "show",
            "-p",
            "Timezone",
            "-p",
            "NTPSynchronized",
            "-p",
            "TimeUSec",
        ],
    )
    .await
    else {
        return (clock_london, ntp);
    };
    if !out.success {
        return (clock_london, ntp);
    }
    for line in out.stdout.lines() {
        if let Some(tz) = line.strip_prefix("Timezone=") {
            if tz.contains("Rome") {
                let local = jiff::Zoned::now();
                clock_london = local.strftime("%Y-%m-%d %H:%M:%S Europe/Rome").to_string();
            }
        }
        if let Some(v) = line.strip_prefix("NTPSynchronized=") {
            ntp = v.eq_ignore_ascii_case("yes");
        }
    }
    (clock_london, ntp)
}

pub type SharedSnapshot = Arc<RwLock<LiveSnapshot>>;

#[derive(Clone)]
pub struct HudActivityEntry {
    pub ts_local: String,
    pub observed_unix: u64,
    pub pane: String,
    pub action: String,
    pub text: String,
}

static HUD_ACTIVITY: std::sync::OnceLock<Arc<RwLock<VecDeque<HudActivityEntry>>>> =
    std::sync::OnceLock::new();

fn hud_activity_store() -> &'static Arc<RwLock<VecDeque<HudActivityEntry>>> {
    HUD_ACTIVITY.get_or_init(|| Arc::new(RwLock::new(VecDeque::with_capacity(8))))
}

pub async fn record_hud_event(pane: &str, action: &str, text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    let entry = HudActivityEntry {
        ts_local: jiff::Zoned::now().strftime("%H:%M:%S").to_string(),
        observed_unix: now_unix(),
        pane: pane.trim().to_string(),
        action: action.trim().to_string(),
        text: trimmed.chars().take(1200).collect(),
    };
    let mut guard = hud_activity_store().write().await;
    if guard.len() >= 6 {
        guard.pop_front();
    }
    guard.push_back(entry);
}

pub async fn hud_activity_block(memory: Option<&Arc<crate::memory::MemoryStore>>) -> String {
    let now = now_unix();
    let mut items = Vec::new();
    {
        let mut guard = hud_activity_store().write().await;
        while let Some(front) = guard.front() {
            if now.saturating_sub(front.observed_unix) > 600 {
                guard.pop_front();
            } else {
                break;
            }
        }
        for e in guard.iter().rev().take(4).rev() {
            items.push(format!(
                "- [{} | pane={} | event={}] {}",
                e.ts_local, e.pane, e.action, e.text
            ));
        }
    }
    if let Some(mem) = memory {
        let m = Arc::clone(mem);
        let cutoff = now.saturating_sub(180) as i64;
        let clip = tokio::task::spawn_blocking(move || {
            let recs = m.workspace().list_domain("sense_clipboard", 1).ok()?;
            let rec = recs.into_iter().next()?;
            if rec.created_at < cutoff {
                return None;
            }
            let val: serde_json::Value = serde_json::from_str(&rec.content).ok()?;
            let t = val.get("text").and_then(|v| v.as_str())?;
            let clean = t.trim();
            if clean.is_empty() {
                None
            } else {
                Some(clean.chars().take(800).collect::<String>())
            }
        })
        .await
        .ok()
        .flatten();
        if let Some(c) = clip {
            items.push(format!("- [recent_clipboard (last 3m)] {c}"));
        }
    }
    if items.is_empty() {
        String::new()
    } else {
        format!(
            "\n\n[hud_and_clipboard (what user just pasted/typed in HUD modules or copied)]\n{}\n[/hud_and_clipboard]",
            items.join("\n")
        )
    }
}

pub fn shared_snapshot() -> SharedSnapshot {
    Arc::new(RwLock::new(LiveSnapshot::default()))
}

pub async fn run_context_engine(bb: Arc<Blackboard>, snap: SharedSnapshot, cfg: SharedConfig) {
    info!("context engine online");
    // Refresh snapshot often; publish to bus sparingly so the ring is not flooded.
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    let mut shell: VecDeque<ShellSnippet> = VecDeque::with_capacity(SHELL_RING);
    let mut last_pub = String::new();
    let mut ticks: u64 = 0;
    loop {
        tick.tick().await;
        ticks = ticks.wrapping_add(1);
        let paths = cfg.read().paths.clone();
        let repo = paths.repo.clone();
        // parking_lot guard ends with statement above (Sync); paths owned.

        let (branch, diff_stat) = git_state(&repo).await;
        let (gpu_util, gpu_free) = gpu_sample().await;
        let cpu_load = loadavg();
        let window = focused_window().await;
        let workspace = workspace_from_window(&window, &paths.watch);
        let hud_windows = list_hud_windows().await;
        let (clock_utc, clock_local, clock_tz, clock_london, ntp_synchronized, clock_unix) =
            sample_clocks();
        // Prefer timedatectl for NTP + London when available (sandbox-gated).
        let (clock_london, ntp_synchronized) =
            enrich_clocks_from_timedatectl(clock_london, ntp_synchronized).await;

        // Harvest recent compiler/test failures from bus
        let mut last_err = String::new();
        let evs = bb.recent(40).await;
        for e in evs.iter().rev() {
            if let ButtersauceEvent::Publish { kind, payload, .. } = e {
                if matches!(
                    BusTopic::parse(kind),
                    Some(BusTopic::CriticResult | BusTopic::CompileError | BusTopic::HeavyTaskDone)
                ) {
                    let body = payload
                        .get("error")
                        .or_else(|| payload.get("stderr"))
                        .or_else(|| payload.get("body"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if body.contains("error") || kind == "compile_error" {
                        last_err = body.chars().take(400).collect();
                        break;
                    }
                }
            }
        }

        // Optional: scrape last failed shell from ~/.local/state/buttersauce/shell.jsonl
        if let Some(s) = read_shell_tail() {
            if shell.back().map(|b| b.ts_unix != s.ts_unix).unwrap_or(true) {
                if shell.len() >= SHELL_RING {
                    shell.pop_front();
                }
                shell.push_back(s);
            }
        }

        let block = {
            let mut st = snap.write().await;
            st.active_window = window;
            st.workspace_hint = workspace;
            st.git_branch = branch;
            st.git_diff_stat = diff_stat;
            st.cwd_repo = repo.display().to_string();
            if !last_err.is_empty() {
                st.last_compile_error = last_err;
            }
            st.shell = shell.iter().cloned().collect();
            st.hud_windows = hud_windows;
            st.gpu_util = gpu_util;
            st.gpu_free_mb = gpu_free;
            st.cpu_load = cpu_load;
            st.clock_utc = clock_utc;
            st.clock_local = clock_local;
            st.clock_tz = clock_tz;
            st.clock_london = clock_london;
            st.ntp_synchronized = ntp_synchronized;
            st.updated_unix = clock_unix.max(now_unix());
            st.prompt_block()
        };

        // Publish only on change or every ~15s — avoids drowning FinalTranscript in /recent.
        if block != last_pub || ticks.is_multiple_of(8) {
            last_pub = block.clone();
            bb.emit(ButtersauceEvent::publish_topic(
                BusTopic::LiveContext,
                serde_json::json!({"block": block}),
                Some("context".into()),
            ))
            .await;
        }
    }
}

async fn git_state(repo: &Path) -> (String, String) {
    let g = crate::world::sample_git_sync(repo);
    (
        if g.branch.is_empty() {
            "?".into()
        } else {
            g.branch
        },
        g.stat,
    )
}

async fn gpu_sample() -> (u32, u32) {
    let g = crate::world::sample_gpu_sync();
    (g.util, g.mem_free_mb)
}

fn loadavg() -> f32 {
    crate::world::sample_sys_sync().load_1m
}

async fn focused_window() -> String {
    crate::world::sample_active_window_sync()
}

async fn list_hud_windows() -> Vec<String> {
    let w = crate::world::sample_active_window_sync();
    if w.contains("BUTTERSAUCE") && !w.contains("Antigravity") {
        vec![w]
    } else {
        Vec::new()
    }
}

fn workspace_from_window(window: &str, watches: &[PathBuf]) -> String {
    let w = window.to_lowercase();
    for p in watches {
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        if !name.is_empty() && w.contains(&name.to_lowercase()) {
            return name;
        }
    }
    if w.contains("canone") {
        return "CANONE".into();
    }
    if w.contains("armagedoom") {
        return "armagedoom-tma".into();
    }
    if w.contains("buttersauce") {
        return "buttersauce".into();
    }
    String::new()
}

fn read_shell_tail() -> Option<ShellSnippet> {
    let path = directories::UserDirs::new()?
        .home_dir()
        .join(".local/state/buttersauce/shell.jsonl");
    let text = std::fs::read_to_string(path).ok()?;
    let line = text.lines().rev().find(|l| !l.trim().is_empty())?;
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    Some(ShellSnippet {
        exit: v.get("exit").and_then(|x| x.as_i64()).unwrap_or(0) as i32,
        cmd: v.get("cmd").and_then(|x| x.as_str()).unwrap_or("").into(),
        stderr: v
            .get("stderr")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .chars()
            .take(200)
            .collect(),
        ts_unix: v.get("ts").and_then(|x| x.as_u64()).unwrap_or(0),
    })
}
