//! Live camera activity watcher — polls :8765/stream/camera.info without competing on /dev/video0,
//! triggers chronological burst vision analysis on real motion or periodic live updates, and maintains a rolling timeline.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{BusTopic, ButtersauceEvent};
use serde_json::json;
use tokio::sync::RwLock;
use tracing::{info, warn};

const MAX_TIMELINE: usize = 6;
const TIMELINE_TTL_SECS: u64 = 12;
const MOTION_TRIGGER_PCT: f64 = 28.0;
const MIN_ANALYZE_GAP_SECS: u64 = 180;

#[derive(Clone)]
struct TimelineEntry {
    ts_local: String,
    observed_at: Instant,
    source: String,
    model: String,
    latency_ms: u64,
    motion_pct: f64,
    region: String,
    summary: String,
}

static TIMELINE: OnceLock<Arc<RwLock<VecDeque<TimelineEntry>>>> = OnceLock::new();
static CAMERA_LIVE: AtomicBool = AtomicBool::new(false);
static WATCH_ENABLED: AtomicBool = AtomicBool::new(false);

pub fn watch_enabled() -> bool {
    WATCH_ENABLED.load(Ordering::SeqCst)
}

pub fn set_watch_enabled(enabled: bool) {
    WATCH_ENABLED.store(enabled, Ordering::SeqCst);
}

pub fn camera_is_live() -> bool {
    CAMERA_LIVE.load(Ordering::SeqCst)
}

/// Attach Bearer `BUTTERSAUCE_BUS_SECRET` when configured for authenticated `:8765` camera requests.
pub fn cam_get(client: &reqwest::Client, url: &str) -> reqwest::RequestBuilder {
    let rb = client.get(url);
    if let Ok(secret) = std::env::var("BUTTERSAUCE_BUS_SECRET") {
        let trimmed = secret.trim();
        if !trimmed.is_empty() {
            return rb.bearer_auth(trimmed);
        }
    }
    rb
}

pub fn cam_post(client: &reqwest::Client, url: &str) -> reqwest::RequestBuilder {
    let rb = client.post(url);
    if let Ok(secret) = std::env::var("BUTTERSAUCE_BUS_SECRET") {
        let trimmed = secret.trim();
        if !trimmed.is_empty() {
            return rb.bearer_auth(trimmed);
        }
    }
    rb
}

fn timeline_store() -> &'static Arc<RwLock<VecDeque<TimelineEntry>>> {
    TIMELINE.get_or_init(|| Arc::new(RwLock::new(VecDeque::with_capacity(MAX_TIMELINE))))
}

pub async fn clear_timeline() {
    CAMERA_LIVE.store(false, Ordering::SeqCst);
    timeline_store().write().await.clear();
}

pub async fn record_observation(summary: &str, motion_pct: f64, region: &str) {
    record_observation_meta(summary, motion_pct, region, "camera", "local", 0).await;
}

pub async fn record_observation_meta(
    summary: &str,
    motion_pct: f64,
    region: &str,
    source: &str,
    model: &str,
    latency_ms: u64,
) {
    let trimmed = summary.trim();
    if trimmed.is_empty() {
        return;
    }
    CAMERA_LIVE.store(true, Ordering::SeqCst);
    let compact: String = trimmed.chars().take(320).collect();
    let entry = TimelineEntry {
        ts_local: jiff::Zoned::now().strftime("%H:%M:%S").to_string(),
        observed_at: Instant::now(),
        source: source.to_string(),
        model: model.to_string(),
        latency_ms,
        motion_pct,
        region: region.to_string(),
        summary: compact,
    };
    let mut guard = timeline_store().write().await;
    if guard.len() >= MAX_TIMELINE {
        guard.pop_front();
    }
    guard.push_back(entry);
}

pub async fn timeline_entries_json() -> Vec<serde_json::Value> {
    let guard = timeline_store().read().await;
    guard
        .iter()
        .rev()
        .map(|e| {
            json!({
                "ts_local": e.ts_local,
                "age_secs": e.observed_at.elapsed().as_secs(),
                "source": e.source,
                "model": e.model,
                "latency_ms": e.latency_ms,
                "motion_pct": e.motion_pct,
                "region": e.region,
                "summary": e.summary,
            })
        })
        .collect()
}

pub async fn recent_timeline_block() -> String {
    if !CAMERA_LIVE.load(Ordering::SeqCst) {
        return String::new();
    }
    let mut guard = timeline_store().write().await;
    while let Some(front) = guard.front() {
        if front.observed_at.elapsed().as_secs() > TIMELINE_TTL_SECS {
            guard.pop_front();
        } else {
            break;
        }
    }
    if guard.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = guard
        .iter()
        .rev()
        .take(3)
        .rev()
        .map(|e| {
            format!(
                "- [{} | motion={:.1}% ({})] {}",
                e.ts_local, e.motion_pct, e.region, e.summary
            )
        })
        .collect();
    format!(
        "\n\n[live_camera_timeline (background motion events ONLY — NEVER claim objects or scenes from this block are visible NOW; always call vision_look(action='look', source='camera') instead)]\n{}\n[/live_camera_timeline]",
        lines.join("\n")
    )
}

pub async fn run_vision_watcher(bb: Arc<Blackboard>) {
    bb.emit(ButtersauceEvent::heartbeat("vision", true)).await;
    info!("live camera burst watcher online");

    let client = match crate::frame_firewall::vision_http_client() {
        Ok(c) => c,
        Err(e) => {
            warn!(error = %e, "vision watcher failed to build http client");
            return;
        }
    };

    let mut rx = bb.subscribe();
    let mut tick = tokio::time::interval(Duration::from_millis(1500));
    let mut last_analysis: Option<Instant> = None;
    let mut last_seq: u64 = 0;

    loop {
        tokio::select! {
            _ = tick.tick() => {
                let Ok(resp) = cam_get(client, "http://127.0.0.1:8765/stream/camera.info").send().await else {
                    clear_timeline().await;
                    last_seq = 0;
                    continue;
                };
                if !resp.status().is_success() {
                    clear_timeline().await;
                    last_seq = 0;
                    continue;
                }
                let Ok(info) = resp.json::<serde_json::Value>().await else {
                    clear_timeline().await;
                    last_seq = 0;
                    continue;
                };
                let live = info.get("live").and_then(|v| v.as_bool()).unwrap_or(false);
                let seq = info.get("latest_seq").and_then(|v| v.as_u64()).unwrap_or(0);
                if !live {
                    clear_timeline().await;
                    last_seq = 0;
                    continue;
                }
                CAMERA_LIVE.store(true, Ordering::SeqCst);
                if seq == 0 || seq == last_seq {
                    continue;
                }
                let motion_peak = info.get("motion_peak_2s").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let motion_pct = info.get("motion_pct").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let region = info.get("motion_region").and_then(|v| v.as_str()).unwrap_or("still").to_string();
                let elapsed = last_analysis.map(|t| t.elapsed().as_secs()).unwrap_or(u64::MAX);

                let autonomy_mode = crate::autonomy::current_mode();
                let should_analyze = watch_enabled()
                    && !matches!(autonomy_mode, crate::autonomy::AutonomyMode::Standby)
                    && motion_peak >= MOTION_TRIGGER_PCT
                    && elapsed >= MIN_ANALYZE_GAP_SECS
                    && !crate::hive_api::LOCAL_VISION_IN_FLIGHT
                        .load(std::sync::atomic::Ordering::Relaxed);
                if !should_analyze {
                    continue;
                }

                last_seq = seq;
                last_analysis = Some(Instant::now());
                let t0 = Instant::now();
                let prompt = "LIVE ACTION MONITOR: In 2 factual sentences, state (1) what movement/action just occurred across the chronological frames and (2) objective visible traits of any person WITHOUT guessing any name.";
                if let Ok(res) = crate::hive_api::run_vision_analyze_local("camera", prompt).await {
                    if let Some(analysis) = res.get("analysis").and_then(|v| v.as_str()) {
                        let model = res.get("model").and_then(|v| v.as_str()).unwrap_or("qwen2.5vl:3b");
                        let lat = t0.elapsed().as_millis() as u64;
                        record_observation_meta(
                            analysis,
                            motion_peak.max(motion_pct),
                            &region,
                            "camera",
                            model,
                            lat,
                        )
                        .await;
                        bb.emit(ButtersauceEvent::SceneObservation {
                            ts: jiff::Timestamp::now(),
                            source: "camera_live".into(),
                            detail: json!({
                                "analysis": analysis,
                                "motion_pct": motion_pct,
                                "motion_peak_2s": motion_peak,
                                "motion_region": region,
                                "ok": true,
                            }),
                        })
                        .await;
                    }
                }
            }
            ev = rx.recv() => {
                if let Ok(ButtersauceEvent::Publish { kind, .. }) = ev {
                    if matches!(
                        BusTopic::parse(&kind),
                        Some(BusTopic::Look | BusTopic::VisionLook)
                    ) {
                        let prompt = "Explicit look trigger: describe current people and any ongoing movement across recent frames without guessing unconfirmed names.";
                        if let Ok(res) = crate::hive_api::run_vision_analyze("camera", prompt).await {
                            if let Some(analysis) = res.get("analysis").and_then(|v| v.as_str()) {
                                let mp = res.get("motion_pct").and_then(|v| v.as_f64()).unwrap_or(0.0);
                                let mr = res.get("motion_region").and_then(|v| v.as_str()).unwrap_or("still");
                                record_observation(analysis, mp, mr).await;
                                bb.emit(ButtersauceEvent::SceneObservation {
                                    ts: jiff::Timestamp::now(),
                                    source: "camera".into(),
                                    detail: json!({
                                        "analysis": analysis,
                                        "motion_pct": mp,
                                        "motion_region": mr,
                                        "ok": true,
                                    }),
                                })
                                .await;
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{recent_timeline_block, record_observation};

    #[tokio::test]
    async fn timeline_records_chronological_motion_events() {
        record_observation("Person standing left raising hand", 4.5, "left").await;
        record_observation("Operator seated centered typing", 1.2, "center").await;
        let block = recent_timeline_block().await;
        assert!(block.contains("[live_camera_timeline"));
        assert!(block.contains("motion=4.5% (left)"));
        assert!(block.contains("Operator seated centered typing"));
    }
}
