//! Researcher role worker — HTTP/research jobs emit Job events.

use std::sync::Arc;
use std::time::Duration;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{BusTopic, ButtersauceEvent};
use tracing::{info, warn};

pub async fn run_researcher(bb: Arc<Blackboard>) {
    let mut rx = bb.subscribe();
    bb.emit(ButtersauceEvent::heartbeat("researcher", true))
        .await;
    info!("researcher worker online");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    while let Ok(ev) = rx.recv().await {
        if let ButtersauceEvent::Publish { kind, payload, .. } = ev {
            if !matches!(
                BusTopic::parse(&kind),
                Some(BusTopic::Research | BusTopic::ResearchJob)
            ) {
                continue;
            }
            let job_id = payload
                .get("job_id")
                .or_else(|| payload.get("task_id"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let url = payload
                .get("url")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let query = payload
                .get("query")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            bb.emit(ButtersauceEvent::job(
                &job_id,
                "researcher",
                "running",
                Some(payload.clone()),
            ))
            .await;

            let bb2 = Arc::clone(&bb);
            let client = client.clone();
            tokio::spawn(async move {
                let local_only = std::env::var("BUTTERSAUCE_LOCAL_ONLY")
                    .ok()
                    .is_some_and(|v| {
                        let t = v.trim();
                        t == "1" || t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("yes")
                    });
                let result = if local_only {
                    serde_json::json!({
                        "error": "Outbound research fetch disabled in Local Only mode (BUTTERSAUCE_LOCAL_ONLY=1).",
                        "local_only": true,
                        "query": query,
                        "url": url,
                    })
                } else if let Some(url) = url {
                    match client.get(&url).send().await {
                        Ok(resp) => {
                            let status = resp.status().as_u16();
                            let body = resp.text().await.unwrap_or_default();
                            serde_json::json!({
                                "url": url,
                                "status": status,
                                "chars": body.len(),
                                "preview": body.chars().take(500).collect::<String>(),
                            })
                        }
                        Err(e) => {
                            warn!(error = %e, "research fetch failed");
                            serde_json::json!({"error": e.to_string(), "url": url})
                        }
                    }
                } else if !query.is_empty() {
                    // DuckDuckGo lite HTML search (no key)
                    let q = urlencoding_lite(&query);
                    let search_url = format!("https://duckduckgo.com/html/?q={q}");
                    match client
                        .get(&search_url)
                        .header("User-Agent", "BUTTERSAUCE-researcher/0.1")
                        .send()
                        .await
                    {
                        Ok(resp) => {
                            let body = resp.text().await.unwrap_or_default();
                            serde_json::json!({
                                "query": query,
                                "source": "duckduckgo_html",
                                "chars": body.len(),
                                "preview": body.chars().take(400).collect::<String>(),
                            })
                        }
                        Err(e) => serde_json::json!({"error": e.to_string(), "query": query}),
                    }
                } else {
                    serde_json::json!({"error": "need url or query"})
                };

                let ok = result.get("error").is_none();
                bb2.emit(ButtersauceEvent::job(
                    &job_id,
                    "researcher",
                    if ok { "done" } else { "failed" },
                    Some(result.clone()),
                ))
                .await;
                bb2.emit(ButtersauceEvent::publish_topic(
                    BusTopic::ResearchResult,
                    result,
                    Some("researcher".into()),
                ))
                .await;
            });
        }
    }
}

fn urlencoding_lite(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
