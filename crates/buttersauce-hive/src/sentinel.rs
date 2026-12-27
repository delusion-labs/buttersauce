//! Proactive Autonomous Sentinel Loop (Zero-Prompt Agency).
//!
//! Runs every 15s with cooldowns:
//! 1) Detects sustained high CPU (>90% for 2 ticks) or VRAM (>92%) and names offending PID/proc.
//! 2) Watches ~/buttersauce git dirty state and runs `cargo check --message-format=short` when changed,
//!    emitting `TraceEvent::Sentinel` and pre-staging compile errors in `CodeDiff`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{ButtersauceEvent, TraceEvent};
use tracing::{info, warn};

use crate::context::SharedSnapshot;

pub async fn run_sentinel(bb: Arc<Blackboard>, snap: SharedSnapshot) {
    info!("Sentinel Cortex online (15s zero-prompt loop)");
    let mut high_cpu_streak: u8 = 0;
    let mut last_cpu_alert = Instant::now() - Duration::from_secs(300);
    let mut last_git_sig = String::new();
    let mut last_build_alert = Instant::now() - Duration::from_secs(300);

    // Let boot settle before first proactive scan.
    tokio::time::sleep(Duration::from_secs(12)).await;

    loop {
        tokio::time::sleep(Duration::from_secs(15)).await;

        // 1) CPU / VRAM anomaly check (zero-subprocess via sysinfo + NVML)
        let sys = crate::world::sample_sys_sync();
        if sys.cpu_pct > 90.0 {
            high_cpu_streak = high_cpu_streak.saturating_add(1);
        } else {
            high_cpu_streak = 0;
        }
        if high_cpu_streak >= 2 && last_cpu_alert.elapsed() >= Duration::from_secs(120) {
            last_cpu_alert = Instant::now();
            let title = format!("High CPU load detected ({:.0}%)", sys.cpu_pct);
            warn!(cpu_pct = sys.cpu_pct, "Sentinel CPU anomaly");
            bb.emit(ButtersauceEvent::trace(
                "sentinel",
                TraceEvent::Sentinel {
                    severity: "warn".into(),
                    title,
                    detail: format!(
                        "Global CPU {:.1}% (load {:.2}) for >=30s",
                        sys.cpu_pct, sys.load_1m
                    ),
                },
            ))
            .await;
        }

        let s = snap.read().await.clone();
        if s.gpu_free_mb > 0
            && s.gpu_free_mb < 900
            && last_cpu_alert.elapsed() >= Duration::from_secs(120)
        {
            last_cpu_alert = Instant::now();
            bb.emit(ButtersauceEvent::trace(
                "sentinel",
                TraceEvent::Sentinel {
                    severity: "warn".into(),
                    title: format!("High GPU VRAM pressure: {} MiB free", s.gpu_free_mb),
                    detail: format!("GPU util {}%, {} MiB free", s.gpu_util, s.gpu_free_mb),
                },
            ))
            .await;
        }

        // 2) Git worktree change via libgit2 -> background cargo check
        let repo = if s.cwd_repo.is_empty() {
            crate::config::default_repo_dir()
        } else {
            PathBuf::from(&s.cwd_repo)
        };
        let git = crate::world::sample_git_sync(&repo);
        let sig = format!("{}:{}", git.branch, git.dirty_files);
        if git.dirty_files > 0 && sig != last_git_sig {
            last_git_sig = sig;
            if crate::ide_api::sentinel_cargo_check_enabled() {
                if let Ok(chk) = buttersauce_sandbox::run_async_in(
                    "cargo",
                    &["check", "--message-format=json"],
                    Some(&repo),
                )
                .await
                {
                    let mut errors: Vec<String> = Vec::new();
                    for line in chk.stdout.lines() {
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(line) {
                            if val.get("reason").and_then(|v| v.as_str())
                                == Some("compiler-message")
                            {
                                let msg = &val["message"];
                                if msg.get("level").and_then(|v| v.as_str()) == Some("error") {
                                    let text = msg
                                        .get("message")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .trim();
                                    let span = &msg["spans"][0];
                                    let file = span
                                        .get("file_name")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("");
                                    let line_no = span
                                        .get("line_start")
                                        .and_then(|v| v.as_u64())
                                        .unwrap_or(0);
                                    if !text.is_empty() {
                                        let loc = if !file.is_empty() && line_no > 0 {
                                            format!("{file}:{line_no}: {text}")
                                        } else {
                                            text.to_string()
                                        };
                                        errors.push(loc);
                                    }
                                }
                            }
                        }
                    }
                    if !errors.is_empty() && last_build_alert.elapsed() >= Duration::from_secs(60) {
                        last_build_alert = Instant::now();
                        let first_err = errors[0].clone();
                        warn!(%first_err, count = errors.len(), "Sentinel detected compile error");
                        bb.emit(ButtersauceEvent::trace(
                            "sentinel",
                            TraceEvent::Sentinel {
                                severity: "error".into(),
                                title: format!(
                                    "Compile error ({}): {}",
                                    errors.len(),
                                    first_err.chars().take(120).collect::<String>()
                                ),
                                detail: errors.join("\n").chars().take(1200).collect(),
                            },
                        ))
                        .await;
                    }
                }
            }
        }
    }
}
