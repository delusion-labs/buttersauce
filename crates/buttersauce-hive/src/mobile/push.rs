//! Mobile push fan-out — ReadyToMerge / commerce / critical alerts → ntfy/APNs webhook.

use std::sync::Arc;
use std::time::Duration;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{BusTopic, ButtersauceEvent};
use tracing::{info, warn};

/// Subscribe to hive events and POST deep-link payloads to BUTTERSAUCE_IPHONE_PUSH_URL
/// (ntfy topic URL or APNs relay webhook). Falls back to BUTTERSAUCE_IPHONE_WEBHOOK_URL.
pub async fn run_mobile_push(bb: Arc<Blackboard>) {
    let url = std::env::var("BUTTERSAUCE_IPHONE_PUSH_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("BUTTERSAUCE_IPHONE_WEBHOOK_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
        });

    let Some(url) = url else {
        info!("mobile push idle — set BUTTERSAUCE_IPHONE_PUSH_URL (ntfy/APNs) to enable");
        // Still subscribe so we can hot-enable via env is not possible without restart;
        // keep a lightweight wait so the task doesn't exit the join set oddly.
        loop {
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
    };

    info!(%url, "mobile push online");
    bb.emit(ButtersauceEvent::heartbeat("mobile_push", true))
        .await;
    let mut rx = bb.subscribe();
    while let Ok(ev) = rx.recv().await {
        match ev {
            ButtersauceEvent::ReadyToMerge {
                task_id,
                path,
                branch,
                tests_ok,
                ..
            } => {
                let title = format!("BUTTERSAUCE · Ready to merge · {task_id}");
                let body = format!("{branch}\n{path}\ntests_ok={tests_ok}");
                push_ntfy(&url, &title, &body, None, "git,buttersauce").await;
            }
            ButtersauceEvent::Publish { kind, payload, .. }
                if matches!(
                    BusTopic::parse(&kind),
                    Some(
                        BusTopic::GeoFinderResult
                            | BusTopic::CommerceAnswer
                            | BusTopic::MobileHudCard
                    )
                ) =>
            {
                let waze = payload
                    .pointer("/lead/deep_links/waze")
                    .or_else(|| payload.pointer("/actions/waze_url"))
                    .or_else(|| payload.get("waze_url"))
                    .and_then(|v| v.as_str());
                let title = payload
                    .pointer("/lead/name")
                    .or_else(|| payload.get("title"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("BUTTERSAUCE · Navigate");
                let body = payload
                    .get("spoken")
                    .and_then(|v| {
                        if v.is_string() {
                            v.as_str().map(|s| s.to_string())
                        } else {
                            None
                        }
                    })
                    .or_else(|| {
                        payload
                            .pointer("/lead/address")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                    })
                    .unwrap_or_else(|| title.to_string());
                push_ntfy(&url, title, &body, waze, "car,buttersauce").await;
            }
            ButtersauceEvent::Publish { kind, payload, .. }
                if matches!(
                    BusTopic::parse(&kind),
                    Some(
                        BusTopic::CriticalAlert
                            | BusTopic::AlertCritical
                            | BusTopic::HomeAlert
                            | BusTopic::GpuShed
                    )
                ) =>
            {
                let title = payload
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("BUTTERSAUCE · Alert");
                let body = payload
                    .get("text")
                    .or_else(|| payload.get("message"))
                    .or_else(|| payload.get("detail"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(kind.as_str());
                let click = payload.get("url").and_then(|v| v.as_str());
                push_ntfy(&url, title, body, click, "warning,buttersauce").await;
            }
            ButtersauceEvent::Health {
                agent, ok: false, ..
            } => {
                push_ntfy(
                    &url,
                    &format!("BUTTERSAUCE · Health · {agent}"),
                    "agent reported not-ok",
                    None,
                    "warning,buttersauce",
                )
                .await;
            }
            _ => {}
        }
    }
}

async fn push_ntfy(url: &str, title: &str, body: &str, click: Option<&str>, tags: &str) {
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            warn!(error = %e, "mobile push client");
            return;
        }
    };
    let mut req = client
        .post(url)
        .header("Title", title)
        .header("Priority", "high")
        .header("Tags", tags)
        .body(body.to_string());
    if let Some(c) = click {
        req = req.header("Click", c);
    }
    match req.send().await {
        Ok(r) if r.status().is_success() => info!(%title, "mobile push sent"),
        Ok(r) => warn!(status = %r.status(), %title, "mobile push non-ok"),
        Err(e) => warn!(error = %e, %title, "mobile push failed"),
    }
}
