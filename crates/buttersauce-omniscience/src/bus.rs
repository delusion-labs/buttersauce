//! Durable semantic workspace integration for omniscience workers.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::ButtersauceEvent;
use serde_json::Value;
use tracing::warn;

use crate::graph::{GraphError, KnowledgeGraph, Triple};
use crate::mesh::MeshRadar;
use crate::sense::SenseIngest;
use crate::twin::CodeTwin;
use crate::SenseIngest as SenseApi;

pub struct OmniRuntime {
    pub graph: Arc<KnowledgeGraph>,
    pub watch_roots: Vec<PathBuf>,
    pub mesh_mqtt: Option<(String, u16)>,
}

static CLIPBOARD_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

async fn store_record(
    bb: &Blackboard,
    graph: &KnowledgeGraph,
    domain: &str,
    payload: &Value,
    source: &str,
) -> Result<(), GraphError> {
    let content =
        serde_json::to_string(payload).map_err(|error| GraphError::Msg(error.to_string()))?;
    graph
        .insert_record_and_notify(bb, domain, &content, source, payload)
        .await?;
    Ok(())
}

fn required_text<'a>(payload: &'a Value, key: &str) -> Result<&'a str, GraphError> {
    payload.get(key).and_then(Value::as_str).ok_or_else(|| {
        GraphError::Msg(format!(
            "semantic intent is missing required string field `{key}`"
        ))
    })
}

fn request_response(payload: Value, cursor: i64) -> Result<Value, GraphError> {
    let mut response = payload.as_object().cloned().ok_or_else(|| {
        GraphError::Msg("semantic intent response payload must be a JSON object".into())
    })?;
    response.insert("request_cursor".into(), Value::from(cursor));
    Ok(Value::Object(response))
}

async fn process_intent(
    bb: &Blackboard,
    runtime: &OmniRuntime,
    twin: &mut CodeTwin,
    sense: &mut SenseIngest,
    domain: &str,
    payload: &Value,
    cursor: i64,
) -> Result<(), GraphError> {
    match domain {
        "graph_store" => {
            let triple = Triple {
                from_kind: payload
                    .get("from_kind")
                    .and_then(Value::as_str)
                    .unwrap_or("entity")
                    .into(),
                from_label: required_text(payload, "from")?.into(),
                relation: payload
                    .get("relation")
                    .and_then(Value::as_str)
                    .unwrap_or("relates")
                    .into(),
                to_kind: payload
                    .get("to_kind")
                    .and_then(Value::as_str)
                    .unwrap_or("entity")
                    .into(),
                to_label: required_text(payload, "to")?.into(),
                source: payload
                    .get("source")
                    .and_then(Value::as_str)
                    .unwrap_or("semantic-intent")
                    .into(),
                meta: payload
                    .get("meta")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({})),
            };
            let edge_id = runtime.graph.upsert_triple(&triple)?;
            let response = request_response(
                serde_json::json!({
                    "edge_id": edge_id,
                    "stats": runtime.graph.stats()?
                }),
                cursor,
            )?;
            store_record(bb, &runtime.graph, "graph_stored", &response, "omniscience").await
        }
        "graph_query" => {
            let label = required_text(payload, "label")?;
            let relation = payload.get("relation").and_then(Value::as_str);
            let limit = payload.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize;
            let hits = runtime.graph.neighbors(label, relation, limit)?;
            let response =
                request_response(serde_json::json!({"label": label, "hits": hits}), cursor)?;
            store_record(bb, &runtime.graph, "graph_hit", &response, "omniscience").await
        }
        "symbol_lookup" => {
            let symbol = required_text(payload, "symbol")?;
            let entries: Result<Vec<_>, _> = twin
                .lookup(symbol)
                .into_iter()
                .chain(twin.lookup_fuzzy(symbol, 5))
                .map(serde_json::to_value)
                .collect();
            let response = request_response(
                serde_json::json!({
                    "symbol": symbol,
                    "hits": entries.map_err(|error| GraphError::Msg(error.to_string()))?
                }),
                cursor,
            )?;
            store_record(bb, &runtime.graph, "symbol_hit", &response, "omniscience").await
        }
        "sense_clipboard_ingest" => {
            let text = required_text(payload, "text")?;
            let event = sense.ingest_clipboard_text(text);
            runtime.graph.upsert_triple(&Triple {
                from_kind: "clipboard".into(),
                from_label: format!("clip:{}", &text[..text.len().min(32)]),
                relation: "copied".into(),
                to_kind: "snippet".into(),
                to_label: uuid::Uuid::new_v4().to_string(),
                source: "sense".into(),
                meta: serde_json::json!({"text": text, "ts": event.ts}),
            })?;
            let response = request_response(serde_json::json!(event), cursor)?;
            store_record(
                bb,
                &runtime.graph,
                "sense_clipboard",
                &response,
                "omniscience",
            )
            .await
        }
        "screen_index_path" => {
            if SenseIngest::fullscreen_game_active() {
                let response =
                    request_response(serde_json::json!({"reason": "fullscreen_game"}), cursor)?;
                return store_record(bb, &runtime.graph, "screen_paused", &response, "sense").await;
            }
            let path = PathBuf::from(required_text(payload, "path")?);
            let mut diff = sense
                .screen_diff_png(&path)
                .map_err(|error| GraphError::Msg(error.to_string()))?;
            if diff
                .get("changed")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                match SenseIngest::ocr_image(&path) {
                    Ok(text) if !text.is_empty() => {
                        diff["ocr"] = serde_json::json!(text);
                        runtime.graph.upsert_triple(&Triple {
                            from_kind: "screen".into(),
                            from_label: format!(
                                "screen:{}",
                                diff.get("hash_hex").and_then(Value::as_str).unwrap_or("?")
                            ),
                            relation: "ocr_text".into(),
                            to_kind: "snippet".into(),
                            to_label: text.chars().take(48).collect(),
                            source: "tesseract".into(),
                            meta: serde_json::json!({"text": text}),
                        })?;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        warn!(%error, path = %path.display(), "screen OCR failed");
                        diff["ocr_error"] = serde_json::json!(error.to_string());
                    }
                }
            }
            let response = request_response(diff, cursor)?;
            store_record(bb, &runtime.graph, "screen_diff", &response, "sense").await
        }
        "twin_reindex" => {
            let count = twin
                .index_roots(&runtime.watch_roots, 400)
                .map_err(|error| GraphError::Msg(error.to_string()))?;
            let response = request_response(
                serde_json::json!({
                    "files_indexed": count,
                    "symbols": twin.export_summary()
                }),
                cursor,
            )?;
            store_record(bb, &runtime.graph, "twin_index", &response, "omniscience").await
        }
        "mesh_rescan" => {
            let scan = MeshRadar::mdns_hint_from_arp();
            let response = request_response(scan, cursor)?;
            store_record(bb, &runtime.graph, "mesh_scan", &response, "mesh").await?;
            let ble = MeshRadar::ble_proximity_scan(2).await;
            store_record(bb, &runtime.graph, "mesh_ble", &ble, "mesh").await
        }
        "ble_scan" => {
            let ble = match tokio::time::timeout(
                Duration::from_secs(6),
                MeshRadar::ble_proximity_scan(2),
            )
            .await
            {
                Ok(result) => result,
                Err(_) => serde_json::json!({
                    "ok": false,
                    "error": "ble_scan_timeout",
                    "devices": []
                }),
            };
            let response = request_response(ble, cursor)?;
            store_record(bb, &runtime.graph, "mesh_ble", &response, "mesh").await
        }
        _ => Ok(()),
    }
}

async fn run_semantic_consumer(bb: Arc<Blackboard>, runtime: Arc<OmniRuntime>) {
    let mut twin = CodeTwin::new();
    let mut sense = SenseIngest::new();
    match twin.index_roots(&runtime.watch_roots, 400) {
        Ok(count) => {
            let payload = serde_json::json!({
                "files_indexed": count,
                "symbols": twin.export_summary()
            });
            if let Err(error) =
                store_record(&bb, &runtime.graph, "twin_index", &payload, "omniscience").await
            {
                warn!(%error, "could not persist initial code-twin index");
            }
        }
        Err(error) => warn!(%error, "initial code-twin index failed"),
    }
    let mesh = MeshRadar::mdns_hint_from_arp();
    if let Err(error) = store_record(&bb, &runtime.graph, "mesh_scan", &mesh, "omniscience").await {
        warn!(%error, "could not persist initial mesh scan");
    }
    if let Some((host, port)) = &runtime.mesh_mqtt {
        let payload = match MeshRadar::mqtt_probe(host, *port).await {
            Ok(connected) => serde_json::json!({
                "broker": host,
                "port": port,
                "connected": connected
            }),
            Err(error) => {
                warn!(%error, broker = %host, port, "MQTT probe failed");
                serde_json::json!({
                    "broker": host,
                    "port": port,
                    "error": error.to_string()
                })
            }
        };
        if let Err(error) =
            store_record(&bb, &runtime.graph, "mesh_mqtt", &payload, "omniscience").await
        {
            warn!(%error, "could not persist MQTT probe");
        }
    }

    const CONSUMER: &str = "omniscience";
    loop {
        let changes = match runtime
            .graph
            .wait_for_consumer_changes(CONSUMER, 100, Duration::from_millis(250))
            .await
        {
            Ok(changes) => changes,
            Err(error) => {
                warn!(%error, "omniscience consumer could not read semantic changes");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        for change in changes {
            let result = if let Some(domain) = change.record.domain.strip_prefix("intent/") {
                process_intent(
                    &bb,
                    &runtime,
                    &mut twin,
                    &mut sense,
                    domain,
                    &change.record.metadata,
                    change.cursor,
                )
                .await
            } else {
                Ok(())
            };
            if let Err(error) = result {
                warn!(
                    cursor = change.cursor,
                    domain = %change.record.domain,
                    %error,
                    "omniscience left semantic change pending for retry"
                );
                break;
            }
            if let Err(error) = runtime
                .graph
                .advance_consumer_cursor(CONSUMER, change.cursor)
            {
                warn!(
                    cursor = change.cursor,
                    %error,
                    "omniscience could not advance its durable cursor"
                );
                break;
            }
        }
    }
}

pub async fn run_omniscience_bus(bb: Arc<Blackboard>, rt: Arc<OmniRuntime>) {
    bb.emit(ButtersauceEvent::heartbeat("omniscience", true)).await;
    let consumer_bb = Arc::clone(&bb);
    let consumer_runtime = Arc::clone(&rt);
    tokio::spawn(async move { run_semantic_consumer(consumer_bb, consumer_runtime).await });

    let mut sense = SenseIngest::new();
    let mut clip_tick = tokio::time::interval(Duration::from_secs(2));
    let mut browser_tick = tokio::time::interval(Duration::from_secs(30));
    let mut mesh_tick = tokio::time::interval(Duration::from_secs(120));
    let mut last_browser_key: Option<String> = None;
    let mut last_mesh_key: Option<String> = None;

    loop {
        tokio::select! {
            _ = clip_tick.tick() => {
                match sense.poll_clipboard() {
                    Ok(Some(event)) => {
                        CLIPBOARD_DOWN.store(false, std::sync::atomic::Ordering::Relaxed);
                        let graph = Arc::clone(&rt.graph);
                        let triple = Triple {
                            from_kind: "clipboard".into(),
                            from_label: format!("clip:{}", &event.text[..event.text.len().min(24)]),
                            relation: "copied".into(),
                            to_kind: "snippet".into(),
                            to_label: uuid::Uuid::new_v4().to_string(),
                            source: "arboard".into(),
                            meta: serde_json::json!({"text": event.text, "ts": event.ts}),
                        };
                        match graph.upsert_triple(&triple) {
                            Ok(_) => {
                                let payload = serde_json::json!(event);
                                if let Err(error) = store_record(&bb, &graph, "sense_clipboard", &payload, "sense").await {
                                    warn!(%error, "could not persist clipboard observation");
                                }
                            }

                            Err(error) => warn!(%error, "could not persist clipboard graph edge"),
                        }
                    }
                    Ok(None) => {
                        CLIPBOARD_DOWN.store(false, std::sync::atomic::Ordering::Relaxed);
                    }
                    Err(error) => {
                        if !CLIPBOARD_DOWN.swap(true, std::sync::atomic::Ordering::Relaxed) {
                            warn!(%error, "clipboard poll failed (waiting for display session)");
                        } else {
                            tracing::debug!(%error, "clipboard poll skipped while display unavailable");
                        }
                    }
                }
            }
            _ = browser_tick.tick() => {
                if let Some(places) = SenseApi::discover_firefox_places() {
                    match SenseApi::read_firefox_places(&places, 3) {
                        Ok(urls) if !urls.is_empty() => {
                            let dedup_key = serde_json::to_string(&urls).ok();
                            if dedup_key != last_browser_key {
                                last_browser_key = dedup_key;
                                let payload = serde_json::json!({
                                    "places": places.display().to_string(),
                                    "recent": urls
                                });
                                if let Err(error) = store_record(&bb, &rt.graph, "sense_browser", &payload, "sense").await {
                                    warn!(%error, "could not persist browser observation");
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(error) => warn!(%error, "browser history read failed"),
                    }
                }
            }
            _ = mesh_tick.tick() => {
                let payload = MeshRadar::mdns_hint_from_arp();
                let dedup_key = serde_json::to_string(&payload["lan_hosts"]).ok();
                if dedup_key != last_mesh_key {
                    last_mesh_key = dedup_key;
                    if let Err(error) = store_record(&bb, &rt.graph, "mesh_scan", &payload, "mesh").await {
                        warn!(%error, "could not persist periodic mesh scan");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn graph_store_intent_writes_durable_correlated_result() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = Arc::new(
            KnowledgeGraph::open_with_vector_extension(
                directory.path().join("semantic.sqlite"),
                None,
            )
            .unwrap(),
        );
        let runtime = OmniRuntime {
            graph: Arc::clone(&workspace),
            watch_roots: Vec::new(),
            mesh_mqtt: None,
        };
        let bb = Blackboard::new(directory.path().join("buttersauce.sock"));
        let intent = serde_json::json!({
            "from": "pump",
            "to": "workshop",
            "relation": "located_in"
        });

        process_intent(
            &bb,
            &runtime,
            &mut CodeTwin::new(),
            &mut SenseIngest::new(),
            "graph_store",
            &intent,
            7,
        )
        .await
        .unwrap();

        let changes = workspace.changes_since(0, 10).unwrap();
        let response = changes
            .iter()
            .find(|change| change.record.domain == "graph_stored")
            .unwrap();
        assert_eq!(response.record.metadata["request_cursor"], 7);
        assert!(response.record.metadata["edge_id"].as_i64().is_some());
        assert_eq!(
            workspace
                .neighbors("pump", Some("located_in"), 5)
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn malformed_graph_intent_is_not_acknowledged_as_a_success() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = Arc::new(
            KnowledgeGraph::open_with_vector_extension(
                directory.path().join("semantic.sqlite"),
                None,
            )
            .unwrap(),
        );
        let runtime = OmniRuntime {
            graph: Arc::clone(&workspace),
            watch_roots: Vec::new(),
            mesh_mqtt: None,
        };
        let error = process_intent(
            &Blackboard::new(directory.path().join("buttersauce.sock")),
            &runtime,
            &mut CodeTwin::new(),
            &mut SenseIngest::new(),
            "graph_store",
            &serde_json::json!({"from": "pump"}),
            7,
        )
        .await
        .unwrap_err();

        assert!(error.to_string().contains("to"));
        assert!(workspace.changes_since(0, 10).unwrap().is_empty());
    }
}
