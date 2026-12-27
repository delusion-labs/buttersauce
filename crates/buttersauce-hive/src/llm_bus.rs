//! Durable request consumer for local and remote LLM operations.

use std::sync::Arc;
use std::time::Duration;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::ButtersauceEvent;
use buttersauce_omniscience::SemanticWorkspace;
use serde_json::{json, Value};
use tracing::{info, warn};

use crate::context::SharedSnapshot;
use crate::llm::{ProviderPool, Tier};

const LLM_CONSUMER: &str = "llm_bus";

pub async fn run_llm_bus(bb: Arc<Blackboard>, pool: Arc<ProviderPool>, snap: SharedSnapshot) {
    let workspace = match buttersauce_omniscience::shared_workspace() {
        Ok(workspace) => workspace,
        Err(error) => {
            warn!(%error, "LLM semantic workspace unavailable");
            return;
        }
    };
    bb.emit(ButtersauceEvent::heartbeat("llm-pool", true)).await;
    if let Err(error) = crate::semantic_bus::record(
        &bb,
        &workspace,
        "llm_pool_online",
        &pool.snapshot(),
        "llm",
        None,
    )
    .await
    {
        warn!(%error, "could not persist LLM pool status");
    }

    let cancel_pool = Arc::clone(&pool);
    let mut cancel_rx = bb.subscribe();
    tokio::spawn(async move {
        while let Ok(event) = cancel_rx.recv().await {
            if matches!(event, ButtersauceEvent::LlmCancel { .. }) {
                cancel_pool.request_stream_cancel();
            }
        }
    });

    info!("Rust ProviderPool durable consumer online");
    let mut poll = tokio::time::interval(Duration::from_millis(100));
    loop {
        poll.tick().await;
        let changes = match workspace.pending_changes(LLM_CONSUMER, 100) {
            Ok(changes) => changes,
            Err(error) => {
                warn!(%error, "LLM consumer could not read semantic changes");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        for change in changes {
            let domain = change.record.domain.strip_prefix("intent/");
            let result = if let Some(domain) = domain.filter(|domain| is_llm_intent(domain)) {
                process_intent(
                    &bb,
                    &workspace,
                    &pool,
                    &snap,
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
                    %error,
                    cursor = change.cursor,
                    domain = %change.record.domain,
                    "LLM intent left pending for retry"
                );
                break;
            }
            if let Err(error) = workspace.advance_consumer_cursor(LLM_CONSUMER, change.cursor) {
                warn!(%error, cursor = change.cursor, "LLM consumer cursor advance failed");
                break;
            }
        }
    }
}

fn is_llm_intent(domain: &str) -> bool {
    matches!(
        domain,
        "llm_request"
            | "llm_chat"
            | "llm_embed"
            | "llm_throttle"
            | "gpu_throttle"
            | "llm_status"
            | "llm_probe"
            | "llm_smart"
            | "llm_smart_reply"
            | "llm_best_models"
            | "llm_stream"
    )
}

async fn process_intent(
    bb: &Arc<Blackboard>,
    workspace: &SemanticWorkspace,
    pool: &Arc<ProviderPool>,
    snap: &SharedSnapshot,
    domain: &str,
    payload: &Value,
    cursor: i64,
) -> Result<(), String> {
    match domain {
        "llm_request" | "llm_chat" => {
            let request_id = request_id(payload);
            let raw_prompt = payload
                .get("prompt")
                .or_else(|| payload.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if raw_prompt.is_empty() {
                return record_reply(
                    bb,
                    workspace,
                    cursor,
                    &request_id,
                    json!({"ok": false, "error": "prompt required"}),
                )
                .await;
            }
            let mut prompt = raw_prompt.to_owned();
            let context = snap.read().await.prompt_block();
            if !context.is_empty() {
                prompt = format!("{context}\n\n{prompt}");
            }
            let tier = requested_tier(payload);
            let spoken = payload
                .get("spoken")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let background = payload
                .get("background")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let use_smart = payload
                .get("smart")
                .and_then(Value::as_bool)
                .unwrap_or(spoken || background);
            let max_tokens = payload
                .get("max_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(if spoken { 160 } else { 1024 }) as u32;
            let system = if spoken {
                "You are BUTTERSAUCE, a calm, concise local-first Linux systems assistant. \
Speak directly in 1–2 natural sentences (max 35 words). Never output markdown, hashtags (#), asterisks (*), pipes (|), backticks, lists, or canned chatbot filler."
            } else {
                "You are BUTTERSAUCE on Pop!_OS. Reason cleanly from first principles; precise and concise — never walls of text."
            };
            let result = if use_smart {
                pool.smart_reply(&prompt, spoken, background).await
            } else if spoken || tier == Tier::FastVoice {
                match pool.race_fast(&prompt).await {
                    Ok(result) => Ok(result),
                    Err(_) => {
                        pool.chat(tier, &prompt, Some(system), max_tokens, false)
                            .await
                    }
                }
            } else {
                pool.chat(tier, &prompt, Some(system), max_tokens, false)
                    .await
            };
            match result {
                Ok(result) => {
                    for failover in &result.failovers {
                        crate::semantic_bus::record(
                            bb,
                            workspace,
                            "provider_failover",
                            failover,
                            "llm",
                            Some(cursor),
                        )
                        .await
                        .map_err(|error| error.to_string())?;
                    }
                    record_reply(
                        bb,
                        workspace,
                        cursor,
                        &request_id,
                        json!({
                            "ok": true,
                            "provider": result.provider,
                            "model": result.model,
                            "ttft_ms": result.ttft_ms,
                            "text": result.text,
                            "cost_usd": 0.0,
                            "failovers": result.failovers,
                        }),
                    )
                    .await
                }
                Err(error) => {
                    record_reply(
                        bb,
                        workspace,
                        cursor,
                        &request_id,
                        json!({"ok": false, "error": error}),
                    )
                    .await
                }
            }
        }
        "llm_embed" => {
            let request_id = request_id(payload);
            let text = payload
                .get("text")
                .or_else(|| payload.get("prompt"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let response = match pool.embed(text).await {
                Ok((provider, embedding, ttft_ms)) => json!({
                    "request_id": request_id,
                    "ok": true,
                    "provider": provider,
                    "dims": embedding.len(),
                    "ttft_ms": ttft_ms,
                    "embedding": embedding,
                }),
                Err(error) => json!({"request_id": request_id, "ok": false, "error": error}),
            };
            record_response(bb, workspace, "llm_embed_reply", cursor, &response).await
        }
        "llm_throttle" | "gpu_throttle" => {
            let throttled = payload
                .get("throttled")
                .or_else(|| payload.get("on"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let response = pool.set_gpu_throttled(throttled).await;
            record_response(bb, workspace, "gpu_throttle_changed", cursor, &response).await
        }
        "llm_status" => {
            let mut response = pool.snapshot();
            if let Some(object) = response.as_object_mut() {
                object.insert("model_status".into(), pool.load_status());
                object.insert("best_smart".into(), json!(pool.best_models("smart")));
            }
            record_response(bb, workspace, "llm_pool_status", cursor, &response).await
        }
        "llm_probe" => {
            let report = pool.probe_all().await;
            record_response(
                bb,
                workspace,
                "llm_probe_done",
                cursor,
                &json!({"request_id": request_id(payload), "report": report}),
            )
            .await
        }
        "llm_smart" | "llm_smart_reply" => {
            let request_id = request_id(payload);
            let prompt = payload
                .get("prompt")
                .or_else(|| payload.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if prompt.is_empty() {
                return record_reply(
                    bb,
                    workspace,
                    cursor,
                    &request_id,
                    json!({"ok": false, "smart": true, "error": "prompt required"}),
                )
                .await;
            }
            let spoken = payload
                .get("spoken")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let background = payload
                .get("background")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            match pool.smart_reply(prompt, spoken, background).await {
                Ok(result) => {
                    record_reply(
                        bb,
                        workspace,
                        cursor,
                        &request_id,
                        json!({
                            "ok": true,
                            "smart": true,
                            "provider": result.provider,
                            "model": result.model,
                            "ttft_ms": result.ttft_ms,
                            "text": result.text,
                            "failovers": result.failovers,
                            "cost_usd": 0.0,
                        }),
                    )
                    .await
                }
                Err(error) => {
                    record_reply(
                        bb,
                        workspace,
                        cursor,
                        &request_id,
                        json!({"ok": false, "smart": true, "error": error}),
                    )
                    .await
                }
            }
        }
        "llm_best_models" => {
            let role = payload
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("smart");
            let models = pool.best_models(role);
            record_response(
                bb,
                workspace,
                "llm_best_models_reply",
                cursor,
                &json!({"role": role, "models": models}),
            )
            .await
        }
        "llm_stream" => {
            let request_id = request_id(payload);
            let prompt = payload
                .get("prompt")
                .or_else(|| payload.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if prompt.is_empty() {
                return record_reply(
                    bb,
                    workspace,
                    cursor,
                    &request_id,
                    json!({"ok": false, "streamed": true, "error": "prompt required"}),
                )
                .await;
            }
            let (token_tx, mut token_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            let token_bb = Arc::clone(bb);
            let token_request_id = request_id.clone();
            let token_pump = tokio::spawn(async move {
                while let Some(token) = token_rx.recv().await {
                    token_bb
                        .emit(ButtersauceEvent::llm_token(&token_request_id, token))
                        .await;
                }
            });
            let result = pool
                .chat_stream(
                    requested_tier(payload),
                    prompt,
                    Some("You are Buttersauce."),
                    512,
                    move |token| {
                        let _ = token_tx.send(token);
                    },
                )
                .await;
            if let Err(error) = token_pump.await {
                warn!(%error, request_id, "LLM token event pump failed");
            }
            match result {
                Ok(result) => {
                    record_reply(
                        bb,
                        workspace,
                        cursor,
                        &request_id,
                        json!({
                            "ok": true,
                            "streamed": true,
                            "provider": result.provider,
                            "model": result.model,
                            "ttft_ms": result.ttft_ms,
                            "text": result.text,
                            "cost_usd": 0.0,
                        }),
                    )
                    .await
                }
                Err(error) => {
                    record_reply(
                        bb,
                        workspace,
                        cursor,
                        &request_id,
                        json!({"ok": false, "streamed": true, "error": error}),
                    )
                    .await
                }
            }
        }
        _ => Ok(()),
    }
}

fn requested_tier(payload: &Value) -> Tier {
    match payload
        .get("tier")
        .and_then(Value::as_str)
        .unwrap_or("fast")
    {
        "deep" | "reasoning" | "critic" => Tier::DeepReasoning,
        _ => Tier::FastVoice,
    }
}

fn request_id(payload: &Value) -> String {
    payload
        .get("request_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

async fn record_reply(
    bb: &Arc<Blackboard>,
    workspace: &SemanticWorkspace,
    cursor: i64,
    request_id: &str,
    mut payload: Value,
) -> Result<(), String> {
    if let Some(object) = payload.as_object_mut() {
        object.insert("request_id".into(), Value::String(request_id.to_owned()));
    }
    record_response(bb, workspace, "llm_reply", cursor, &payload).await
}

async fn record_response(
    bb: &Arc<Blackboard>,
    workspace: &SemanticWorkspace,
    domain: &str,
    cursor: i64,
    payload: &Value,
) -> Result<(), String> {
    crate::semantic_bus::record(bb, workspace, domain, payload, "llm", Some(cursor))
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}
