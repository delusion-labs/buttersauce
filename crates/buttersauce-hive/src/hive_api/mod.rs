//! Typed Hive Mind HTTP API for the glass deck (Bearer BUTTERSAUCE_BUS_SECRET).
//! Deck must never open SQLite or spawn CLI tools — all pane engines live here.

mod memory_graph;
mod missions_mcp;
mod pane_actions;
mod vision;

pub use memory_graph::{
    graph_recent, memory_search, memory_search_post, semantic_ack, semantic_changes,
};
pub use missions_mcp::{
    mcp_status, missions_approve, missions_cancel, missions_create, missions_list,
};
pub use pane_actions::{apply_voice_fx_control, pane_action, PaneActionBody};
pub use vision::{run_vision_analyze, run_vision_analyze_local, LOCAL_VISION_IN_FLIGHT};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde_json::json;

use crate::mobile::MobileState;
use crate::telemetry;

pub(super) fn default_limit() -> usize {
    20
}

/// GET /api/hive/geo/last — latest verified GeoRadar resolution for HUD pane hydration.
pub async fn geo_last() -> impl IntoResponse {
    match crate::geo::last_resolution() {
        Some(res) => (StatusCode::OK, Json(json!({ "ok": res.ok, "result": res }))),
        None => (StatusCode::OK, Json(json!({ "ok": false, "result": null }))),
    }
}

/// GET /api/hive/orchestrator/matrix — live model fleet probe + supervisor task counters.
pub async fn orchestrator_matrix(State(state): State<MobileState>) -> impl IntoResponse {
    (StatusCode::OK, Json(state.pool.orchestrator_matrix().await))
}

/// GET /api/hive/telemetry — one live sample (nvidia-smi + /proc) for glass dock pills.
pub async fn telemetry_now(State(state): State<MobileState>) -> impl IntoResponse {
    let mut sample = telemetry::sample_once(&state.semantic_db).await;
    if let Some(obj) = sample.as_object_mut() {
        obj.insert(
            "local_model_status".to_string(),
            crate::llm::pool::local_warmup_status(),
        );
        obj.insert("autonomy".to_string(), crate::autonomy::snapshot_json());
        let local_only = matches!(
            std::env::var("BUTTERSAUCE_LOCAL_ONLY").ok().as_deref(),
            Some("1") | Some("true") | Some("yes")
        ) || crate::profile::load_profile().local_only;
        obj.insert("local_only".to_string(), json!(local_only));
        obj.insert(
            "screen_session".to_string(),
            json!({
                "active": crate::screen_session::is_on(),
                "cloud": crate::screen_session::cloud_on(),
            }),
        );
    }
    (StatusCode::OK, Json(sample))
}

/// GET /api/hive/autonomy — current 5-mode autonomy state, active proposal, and recent events.
pub async fn autonomy_get() -> impl IntoResponse {
    (StatusCode::OK, Json(crate::autonomy::snapshot_json()))
}

/// POST /api/hive/autonomy — switch autonomy mode, evaluate ambient candidate, or act on proposal.
pub async fn autonomy_post(
    State(state): State<MobileState>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    let action = body
        .get("action")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if body.get("mode").is_some() {
                "set_mode".to_string()
            } else {
                String::new()
            }
        });
    let result = match action.as_str() {
        "set_mode" => {
            let raw_mode = body.get("mode").and_then(|v| v.as_str()).unwrap_or("");
            let Some(mode) = crate::autonomy::AutonomyMode::parse(raw_mode) else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(
                        json!({"ok": false, "error": format!("invalid autonomy mode '{raw_mode}'")}),
                    ),
                );
            };
            crate::autonomy::set_mode(mode)
        }
        "evaluate" => {
            let topic = body
                .get("topic")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let title = body
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or(&topic)
                .to_string();
            let offer = body
                .get("offer")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let confidence = body
                .get("confidence")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.8);
            let source = body
                .get("source")
                .and_then(|v| v.as_str())
                .unwrap_or("ambient_transcript")
                .to_string();
            let call_active = body.get("call_active").and_then(|v| v.as_bool());
            crate::autonomy::evaluate_candidate(crate::autonomy::AutonomyCandidate {
                topic,
                title,
                offer,
                confidence,
                source,
                call_active,
            })
        }
        "accept" | "later" | "dismiss" => {
            let pid = body.get("proposal_id").and_then(|v| v.as_str());
            crate::autonomy::act_on_proposal(&action, pid)
        }
        other => {
            return (
                StatusCode::BAD_REQUEST,
                Json(
                    json!({"ok": false, "error": format!("unsupported autonomy action '{other}'")}),
                ),
            );
        }
    };
    match result {
        Ok(val) => {
            let snap = crate::autonomy::snapshot_json();
            state
                .bb
                .emit(buttersauce_events::ButtersauceEvent::trace(
                    "autonomy",
                    buttersauce_events::TraceEvent::ToolResult {
                        step: 0,
                        call_id: "autonomy".into(),
                        tool: "autonomy_update".into(),
                        ok: true,
                        summary: snap.to_string(),
                        output_preview: String::new(),
                        duration_ms: 0,
                    },
                ))
                .await;
            (StatusCode::OK, Json(val))
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": err})),
        ),
    }
}

/// GET /api/hive/gps/status — live iPhone GPS fix state held in the Hive Blackboard.
pub async fn gps_status(State(state): State<MobileState>) -> impl IntoResponse {
    let guard = state.loc.read().await;
    match guard.as_ref() {
        Some(fix) => {
            let nav = crate::location::origin_from_fix(Some(fix), crate::location::fresh_secs());
            let age_secs = nav.as_ref().and_then(|n| n.age_secs);
            let kind = nav.as_ref().map(|n| n.kind);
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "lat": fix.lat,
                    "lon": fix.lon,
                    "accuracy_m": fix.accuracy_m,
                    "source": fix.source,
                    "ts_unix": fix.ts_unix,
                    "age_secs": age_secs,
                    "kind": kind,
                })),
            )
        }
        None => (
            StatusCode::OK,
            Json(json!({
                "ok": false,
                "error": "EngineState::Disconnected",
                "detail": "no live iPhone GPS fix active on :7856",
            })),
        ),
    }
}
