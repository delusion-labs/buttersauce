//! HTTP surface for the full orchestrator.py port (probe / status / smart / best).

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use serde_json::json;

use crate::mobile::MobileState;

#[derive(Debug, Deserialize)]
pub struct BestQuery {
    #[serde(default = "default_role")]
    pub role: String,
}

fn default_role() -> String {
    "smart".into()
}

#[derive(Debug, Deserialize)]
pub struct SmartBody {
    pub prompt: String,
    #[serde(default)]
    pub spoken: bool,
    #[serde(default)]
    pub background: bool,
}

/// GET /api/llm/pool — live ProviderPool snapshot.
pub async fn pool_status(State(state): State<MobileState>) -> impl IntoResponse {
    Json(state.pool.snapshot())
}

/// GET /api/llm/status — last probe report + pool snapshot.
pub async fn model_status(State(state): State<MobileState>) -> impl IntoResponse {
    Json(json!({
        "pool": state.pool.snapshot(),
        "model_status": state.pool.load_status(),
        "best_smart": state.pool.best_models("smart"),
        "best_code": state.pool.best_models("code"),
        "best_background": state.pool.best_models("background"),
        "ollama_keep_alive": state.pool.ollama_keep_alive_value().await,
    }))
}

/// POST /api/llm/probe — live probe every registered backend; persists run/model-status.json.
pub async fn probe_all(State(state): State<MobileState>) -> impl IntoResponse {
    let report = state.pool.probe_all().await;
    (StatusCode::OK, Json(report))
}

/// GET /api/llm/best?role=smart|code|background
pub async fn best_models(
    State(state): State<MobileState>,
    Query(q): Query<BestQuery>,
) -> impl IntoResponse {
    Json(json!({
        "role": q.role,
        "models": state.pool.best_models(&q.role),
    }))
}

/// POST /api/llm/smart — Python `smart_reply` cascade (race → failover ladder).
pub async fn smart_reply(
    State(state): State<MobileState>,
    Json(body): Json<SmartBody>,
) -> impl IntoResponse {
    if body.prompt.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "empty prompt"})),
        )
            .into_response();
    }
    let prepared = crate::llm_deterministic::prepare_smart_prompt(&body.prompt);
    if let Some(text) = crate::llm_deterministic::deterministic_smart_reply(&prepared) {
        return Json(json!({
            "ok": true,
            "provider": "deterministic",
            "model": "local-guard",
            "ttft_ms": 0,
            "text": text,
            "failovers": [],
            "spoken": body.spoken,
            "background": body.background,
        }))
        .into_response();
    }
    match state
        .pool
        .smart_reply(&prepared, body.spoken, body.background)
        .await
    {
        Ok(r) => {
            let text = crate::llm_deterministic::finalize_smart_reply(&prepared, &r.text);
            Json(json!({
                "ok": true,
                "provider": r.provider,
                "model": r.model,
                "ttft_ms": r.ttft_ms,
                "text": text,
                "failovers": r.failovers,
                "spoken": body.spoken,
                "background": body.background,
            }))
            .into_response()
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub struct UnloadBody {
    pub model: String,
}

/// POST /api/llm/unload — Ollama VRAM unload (Python `ollama_unload`).
pub async fn ollama_unload(
    State(state): State<MobileState>,
    Json(body): Json<UnloadBody>,
) -> impl IntoResponse {
    let ok = state.pool.ollama_unload(&body.model).await;
    Json(json!({"ok": ok, "model": body.model}))
}

#[derive(Debug, Deserialize)]
pub struct GauntletBody {
    #[serde(default = "default_gauntlet_prompt")]
    pub prompt: String,
}

fn default_gauntlet_prompt() -> String {
    "Reply with exactly OK".into()
}

/// POST /api/llm/gauntlet — timed_call across FastVoice + DeepReasoning winners.
pub async fn gauntlet(
    State(state): State<MobileState>,
    Json(body): Json<GauntletBody>,
) -> impl IntoResponse {
    use crate::llm::orchestrate::timed_call;
    use crate::llm::Tier;

    let prompt = body.prompt.clone();
    let pool = state.pool.clone();
    let fast = timed_call("fast_voice", || {
        let pool = pool.clone();
        let prompt = prompt.clone();
        async move {
            pool.chat(
                Tier::FastVoice,
                &prompt,
                Some("You are Buttersauce. Reply briefly."),
                64,
                false,
            )
            .await
        }
    })
    .await;

    let pool = state.pool.clone();
    let prompt = body.prompt.clone();
    let deep = timed_call("deep_reasoning", || {
        let pool = pool.clone();
        let prompt = prompt.clone();
        async move {
            pool.chat(
                Tier::DeepReasoning,
                &prompt,
                Some("You are Buttersauce. Reply briefly."),
                64,
                false,
            )
            .await
        }
    })
    .await;

    let pool = state.pool.clone();
    let prompt = body.prompt.clone();
    let smart = timed_call("smart_reply", || {
        let pool = pool.clone();
        let prompt = prompt.clone();
        async move { pool.smart_reply(&prompt, false, false).await }
    })
    .await;

    Json(json!({
        "ok": true,
        "lanes": [fast, deep, smart],
        "keep_alive": state.pool.ollama_keep_alive_value().await,
    }))
}
