//! Proactive OS triggers: notify on project dirs; zbus/PipeWire awareness; Ollama throttle.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{BusTopic, ButtersauceEvent};
use notify::{Config, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc;
use tracing::{info, warn};

// zbus optional at runtime via busctl — no compile dep required for awareness.

fn watch_dirs() -> Vec<PathBuf> {
    if let Ok(raw) = std::env::var("BUTTERSAUCE_WATCH_DIRS") {
        return raw
            .split(':')
            .map(PathBuf::from)
            .filter(|p| p.exists())
            .collect();
    }
    let home = crate::config::default_home_dir();
    [
        crate::config::default_repo_dir(),
        home.join("Products/CANONE"),
        home.join("Armagedoom/armagedoom-tma"),
    ]
    .into_iter()
    .filter(|p| p.exists())
    .collect()
}

/// Set / clear throttle flag consumed by workers that call Ollama.
#[derive(Default)]
pub struct ThrottleState {
    pub ollama_paused: std::sync::atomic::AtomicBool,
    pub reason: std::sync::Mutex<String>,
}

impl ThrottleState {
    pub fn set(&self, paused: bool, reason: &str) {
        self.ollama_paused
            .store(paused, std::sync::atomic::Ordering::SeqCst);
        if let Ok(mut r) = self.reason.lock() {
            *r = reason.into();
        }
    }

    pub fn paused(&self) -> bool {
        self.ollama_paused.load(std::sync::atomic::Ordering::SeqCst)
    }
}

pub async fn run_fs_watcher(bb: Arc<Blackboard>) {
    let dirs = watch_dirs();
    if dirs.is_empty() {
        warn!("no watch dirs — fs triggers idle");
        return;
    }
    let (tx, mut rx) = mpsc::channel::<notify::Event>(64);
    let mut watcher = match RecommendedWatcher::new(
        move |res: Result<notify::Event, notify::Error>| {
            if let Ok(ev) = res {
                let _ = tx.blocking_send(ev);
            }
        },
        Config::default(),
    ) {
        Ok(w) => w,
        Err(e) => {
            warn!(error = %e, "notify watcher failed — fs triggers idle");
            return;
        }
    };

    for d in &dirs {
        if let Err(e) = watcher.watch(d, RecursiveMode::Recursive) {
            warn!(path = %d.display(), error = %e, "watch failed");
        } else {
            info!(path = %d.display(), "watching project dir");
        }
    }

    let mut last_emit = Instant::now() - Duration::from_secs(60);
    while let Some(ev) = rx.recv().await {
        // throttle bursty FS events
        if last_emit.elapsed() < Duration::from_millis(400) {
            continue;
        }
        let kind = match ev.kind {
            EventKind::Create(_) => "fs_create",
            EventKind::Modify(_) => "fs_modify",
            EventKind::Remove(_) => "fs_remove",
            _ => continue,
        };
        let path = ev
            .paths
            .first()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        // skip target/ and .git noise
        if path.contains("/target/") || path.contains("/.git/") || path.ends_with(".sock") {
            continue;
        }
        last_emit = Instant::now();
        bb.emit(ButtersauceEvent::os_trigger(
            kind,
            &path,
            serde_json::json!({"paths": ev.paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>()}),
        ))
        .await;
        // Surface to deck via publish patch
        bb.emit(ButtersauceEvent::publish_topic(
            BusTopic::DeckPatch,
            serde_json::json!({
                "surface": "os_trigger",
                "kind": kind,
                "path": path,
            }),
            Some("triggers".into()),
        ))
        .await;
    }
}

/// Poll PipeWire / session hints and throttle Ollama during fullscreen/call/heavy compile.
pub async fn run_awareness(
    bb: Arc<Blackboard>,
    throttle: Arc<ThrottleState>,
    pool: Arc<crate::llm::ProviderPool>,
) {
    let mut tick = tokio::time::interval(Duration::from_secs(3));
    loop {
        tick.tick().await;
        let (busy, reason) = detect_busy().await;
        let was = throttle.paused();
        if busy != was {
            throttle.set(busy, &reason);
            if busy {
                let admission = pool
                    .set_gpu_throttle_reason(crate::llm::pool::GpuThrottleReason::Awareness, true)
                    .await;
                let free_after = nvidia_free_mb().await;
                let freed = serde_json::json!({"free_mb_after": free_after});
                bb.emit(ButtersauceEvent::os_trigger(
                    "throttle_on",
                    "system",
                    serde_json::json!({
                        "reason": reason,
                        "ollama_paused": true,
                        "admission": admission.clone(),
                        "vram_evict": freed,
                    }),
                ))
                .await;
                bb.emit(ButtersauceEvent::publish_topic(
                    BusTopic::DeckPatch,
                    serde_json::json!({
                        "surface": "throttle",
                        "ollama_paused": true,
                        "admission": admission,
                        "vram_evict": freed,
                        "reason": reason,
                    }),
                    Some("awareness".into()),
                ))
                .await;
            } else {
                let admission = pool
                    .set_gpu_throttle_reason(crate::llm::pool::GpuThrottleReason::Awareness, false)
                    .await;
                bb.emit(ButtersauceEvent::os_trigger(
                    "throttle_off",
                    "system",
                    serde_json::json!({"reason": reason, "ollama_paused": false, "admission": admission}),
                ))
                .await;
                bb.emit(ButtersauceEvent::publish_topic(
                    BusTopic::DeckPatch,
                    serde_json::json!({
                        "surface": "throttle",
                        "ollama_paused": false,
                        "admission": admission,
                        "reason": reason,
                    }),
                    Some("awareness".into()),
                ))
                .await;
            }
        }
    }
}

/// Unload heavy Ollama weights so gaming VRAM returns to the driver.
async fn nvidia_free_mb() -> Option<u32> {
    let g = crate::world::sample_gpu_sync();
    if g.ok {
        Some(g.mem_free_mb)
    } else {
        None
    }
}

fn sink_inputs_indicate_active_call(stdout: &str) -> bool {
    let s = stdout.to_ascii_lowercase();
    s.contains("media.role = \"phone\"")
        || s.contains("application.name = \"zoom\"")
        || s.contains("application.name = \"skype\"")
}

async fn detect_busy() -> (bool, String) {
    // GPU/VRAM/thermal throttling is owned solely by `gpu_guard`.
    // Awareness only pauses non-urgent Ollama work for active screensaver or live phone/video calls.
    if let Ok(Some(reason)) = tokio::task::spawn_blocking(dbus_busy_hint).await {
        return (true, reason);
    }

    if let Ok(out) = buttersauce_sandbox::run_async("pactl", &["list", "sink-inputs"]).await {
        if sink_inputs_indicate_active_call(out.stdout.as_str()) {
            return (true, "call_or_meeting".into());
        }
    }

    (false, "idle".into())
}

fn dbus_busy_hint() -> Option<String> {
    // Best-effort via busctl (avoids brittle zbus blocking API differences).
    let out = buttersauce_sandbox::run(
        "busctl",
        &[
            "--user",
            "call",
            "org.freedesktop.ScreenSaver",
            "/org/freedesktop/ScreenSaver",
            "org.freedesktop.ScreenSaver",
            "GetActive",
        ],
    )
    .ok()?;
    let s = out.stdout.as_str();
    if s.contains("true") {
        return Some("screensaver_active".into());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::sink_inputs_indicate_active_call;

    #[test]
    fn sink_inputs_call_detection_ignores_notification_events_and_idle_apps() {
        let notif = "Sink Input #12\n\tProperties:\n\t\tmedia.role = \"event\"\n\t\tapplication.name = \"PipeWire Notification\"";
        assert!(!sink_inputs_indicate_active_call(notif));

        let discord_idle = "Sink Input #14\n\tProperties:\n\t\tapplication.name = \"Discord\"";
        assert!(!sink_inputs_indicate_active_call(discord_idle));

        let zoom_call = "Sink Input #15\n\tProperties:\n\t\tapplication.name = \"Zoom\"";
        assert!(sink_inputs_indicate_active_call(zoom_call));

        let phone_call = "Sink Input #16\n\tProperties:\n\t\tmedia.role = \"phone\"";
        assert!(sink_inputs_indicate_active_call(phone_call));
    }
}
