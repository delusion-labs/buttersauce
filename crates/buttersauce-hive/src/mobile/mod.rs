//! iPhone Air mobile command gateway — PWA + Shortcuts + push.
//! Served from the hive HTTP bind (0.0.0.0:7855) with Bearer auth.

mod ask;
mod calibration;
mod push;

pub use ask::{mobile_ask, MobileAskError, MobileAskRequest};
pub use push::run_mobile_push;

use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde_json::json;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{AudioCommand, BusTopic, ButtersauceEvent};
use buttersauce_omniscience::SemanticWorkspace;
use uuid::Uuid;

use crate::context::SharedSnapshot;
use crate::llm::ProviderPool;
use crate::location::SharedLocation;
use crate::memory::MemoryStore;

#[derive(Clone)]
pub struct MobileState {
    pub bb: Arc<Blackboard>,
    pub loc: SharedLocation,
    pub pool: Arc<ProviderPool>,
    pub snap: SharedSnapshot,
    pub memory: Option<Arc<MemoryStore>>,
    pub semantic_db: PathBuf,
    pub bus_secret: String,
    pub sse_tx: tokio::sync::broadcast::Sender<String>,
}

pub(crate) fn semantic_workspace(state: &MobileState) -> Result<Arc<SemanticWorkspace>, String> {
    Ok(match &state.memory {
        Some(memory) => memory.workspace(),
        None => Arc::new(
            SemanticWorkspace::open(&state.semantic_db).map_err(|error| error.to_string())?,
        ),
    })
}

pub(crate) async fn record_intent(
    state: &MobileState,
    domain: &str,
    payload: &serde_json::Value,
    source: &str,
) -> Result<i64, String> {
    let workspace = semantic_workspace(state)?;
    crate::semantic_bus::record_intent(&state.bb, &workspace, domain, payload, source)
        .await
        .map(|record| record.cursor)
        .map_err(|error| error.to_string())
}

pub fn bus_secret() -> String {
    match std::env::var("BUTTERSAUCE_BUS_SECRET") {
        Ok(v) => v,
        Err(std::env::VarError::NotPresent) => String::new(),
        Err(err) => {
            tracing::warn!(%err, "invalid BUTTERSAUCE_BUS_SECRET env var");
            String::new()
        }
    }
}

pub fn router(state: MobileState) -> Router {
    let authed = Router::new()
        .route("/api/mobile/ask", post(ask_handler))
        .route("/api/control", post(control_handler))
        .route("/api/state", get(state_handler))
        .route("/api/sky", get(sky_handler))
        .route("/api/hive/eval", post(hive_eval_handler))
        .route("/api/hive/eval/scorecard", get(hive_eval_scorecard_handler))
        .route("/api/hive/turn-log", get(turn_log_handler))
        .route("/api/hive/turn-log/:turn_id", get(turn_log_detail_handler))
        .route("/api/audio/devices", get(audio_devices_handler))
        .route("/api/audio/pin", post(audio_pin_handler))
        .route("/api/mobile/shortcut-spec", get(shortcut_spec))
        .route("/api/mobile/location", get(loc_get).post(loc_post))
        .route(
            "/api/hive/memory/search",
            get(crate::hive_api::memory_search).post(crate::hive_api::memory_search_post),
        )
        .route("/api/hive/memory/stats", get(memory_stats_handler))
        .route(
            "/api/hive/semantic/changes",
            get(crate::hive_api::semantic_changes),
        )
        .route(
            "/api/hive/semantic/ack",
            post(crate::hive_api::semantic_ack),
        )
        .route("/api/hive/graph/recent", get(crate::hive_api::graph_recent))
        .route("/api/hive/telemetry", get(crate::hive_api::telemetry_now))
        .route(
            "/api/hive/autonomy",
            get(crate::hive_api::autonomy_get).post(crate::hive_api::autonomy_post),
        )
        .route(
            "/api/hive/autonomy/mode",
            post(crate::hive_api::autonomy_post),
        )
        .route("/api/hive/gps/status", get(crate::hive_api::gps_status))
        .route("/api/hive/geo/last", get(crate::hive_api::geo_last))
        .route("/api/hive/pane/action", post(crate::hive_api::pane_action))
        .route(
            "/api/hive/missions",
            get(crate::hive_api::missions_list).post(crate::hive_api::missions_create),
        )
        .route(
            "/api/hive/missions/approve",
            post(crate::hive_api::missions_approve),
        )
        .route(
            "/api/hive/missions/cancel",
            post(crate::hive_api::missions_cancel),
        )
        .route("/api/hive/mcp", get(crate::hive_api::mcp_status))
        .route(
            "/api/hive/orchestrator/matrix",
            get(crate::hive_api::orchestrator_matrix),
        )
        .route(
            "/api/hive/settings/keys",
            get(crate::settings_api::keys_get).post(crate::settings_api::keys_post),
        )
        .route(
            "/api/hive/settings/vault-broker",
            get(crate::settings_api::vault_broker_get),
        )
        .route(
            "/api/hive/settings/vault-broker/drill",
            post(crate::settings_api::vault_broker_drill_post),
        )
        .route(
            "/api/hive/settings/models",
            get(crate::settings_api::models_get).post(crate::settings_api::models_post),
        )
        .route(
            "/api/hive/settings/models/discover",
            post(crate::settings_api::models_discover_post),
        )
        .route(
            "/api/hive/settings/mcp",
            get(crate::settings_api::mcp_settings_get).post(crate::settings_api::mcp_settings_post),
        )
        .route(
            "/api/hive/settings/mcp/probe",
            post(crate::settings_api::mcp_probe_post),
        )
        .route(
            "/api/hive/settings/workstation",
            get(crate::settings_api::workstation_get).post(crate::settings_api::workstation_post),
        )
        .route(
            "/api/hive/domotics/config",
            get(crate::domotics::domotics_config_get).post(crate::domotics::domotics_config_post),
        )
        .route(
            "/api/hive/domotics/ha/states",
            post(crate::domotics::ha_states_post),
        )
        .route(
            "/api/hive/domotics/ha/service",
            post(crate::domotics::ha_service_post),
        )
        .route(
            "/api/hive/domotics/mqtt/probe",
            post(crate::domotics::mqtt_probe_post),
        )
        .route("/api/hive/manuals", get(crate::manuals::manuals_list_get))
        .route(
            "/api/hive/manuals/import",
            post(crate::manuals::manuals_import_post),
        )
        .route(
            "/api/hive/manuals/search",
            post(crate::manuals::manuals_search_post),
        )
        .route(
            "/api/hive/manuals/:id",
            delete(crate::manuals::manuals_delete),
        )
        .route(
            "/api/hive/vision/stream-token",
            post(crate::screen_stream::stream_token_post),
        )
        .route(
            "/api/hive/vision/screen/stats",
            get(crate::screen_stream::screen_stats_get),
        )
        .route(
            "/api/hive/vision/screen/stop",
            post(crate::screen_stream::screen_stop_post),
        )
        .route(
            "/api/hive/vision/windows",
            get(crate::screen_stream::windows_list_get),
        )
        .route(
            "/api/hive/vision/windows/allow",
            post(crate::screen_stream::windows_allow_post),
        )
        .route(
            "/api/hive/vision/timeline",
            get(crate::screen_stream::vision_timeline_get),
        )
        .route(
            "/api/hive/vision/watch",
            post(crate::screen_stream::vision_watch_post),
        )
        .route(
            "/api/hive/vision/presence/pending",
            get(crate::screen_stream::presence_pending_get),
        )
        .route(
            "/api/hive/vision/presence/respond",
            post(crate::screen_stream::presence_respond_post),
        )
        .route(
            "/api/hive/workspace/files",
            get(crate::ide_api::workspace_files_get),
        )
        .route(
            "/api/hive/sentinel/status",
            get(crate::ide_api::sentinel_status_get),
        )
        .route(
            "/api/hive/sentinel/cargo-check",
            post(crate::ide_api::sentinel_cargo_check_post),
        )
        .route(
            "/api/hive/skills",
            get(crate::ide_api::skills_list_get).post(crate::ide_api::skills_upsert_post),
        )
        .route(
            "/api/hive/skills/run",
            post(crate::ide_api::skills_run_post),
        )
        .route(
            "/api/hive/skills/distill",
            post(crate::ide_api::skills_distill_post),
        )
        .route(
            "/api/hive/skills/export",
            get(crate::ide_api::skills_export_get),
        )
        .route(
            "/api/hive/skills/import",
            post(crate::ide_api::skills_import_post),
        )
        .route(
            "/api/hive/skills/:name",
            delete(crate::ide_api::skills_delete_handler),
        )
        .route(
            "/api/hive/voice/status",
            get(crate::ide_api::voice_status_get),
        )
        .route(
            "/api/hive/voice/settings",
            post(crate::ide_api::voice_settings_post),
        )
        .route(
            "/api/hive/voice/scan-folder",
            post(crate::ide_api::voice_scan_folder_post),
        )
        .route(
            "/api/hive/voice/test-verify",
            post(crate::ide_api::voice_test_verify_post),
        )
        .route(
            "/api/hive/ask/stream",
            post(crate::ide_api::ask_stream_post),
        )
        .route("/api/hive/doctor", get(crate::settings_api::doctor_get))
        .route("/api/llm/pool", get(crate::llm_api::pool_status))
        .route("/api/llm/status", get(crate::llm_api::model_status))
        .route("/api/llm/probe", post(crate::llm_api::probe_all))
        .route("/api/llm/best", get(crate::llm_api::best_models))
        .route("/api/llm/smart", post(crate::llm_api::smart_reply))
        .route("/api/llm/unload", post(crate::llm_api::ollama_unload))
        .route("/api/llm/gauntlet", post(crate::llm_api::gauntlet))
        .route("/sse", get(sse_handler))
        .route("/location", get(loc_get).post(loc_post))
        .route("/recent", get(recent_handler))
        .route(
            "/api/voice/calibration/prompts",
            get(calibration::calibration_prompts),
        )
        .route(
            "/api/voice/calibration/mute",
            post(calibration::calibration_mute),
        )
        .route(
            "/api/voice/calibration/save",
            post(calibration::calibration_save),
        )
        .layer(from_fn_with_state(state.clone(), bearer_auth));

    Router::new()
        .route(
            "/health",
            get(|| async {
                Json(json!({
                    "ok": true,
                    "service": "buttersauce-hive",
                    "build_sha": env!("BUTTERSAUCE_BUILD_SHA"),
                }))
            }),
        )
        .route(
            "/api/hive/screen/stream.mjpeg",
            get(crate::screen_stream::screen_mjpeg_stream),
        )
        .route("/calibration", get(calibration::calibration_page))
        .route("/mobile", get(pwa_index))
        .route("/mobile/", get(pwa_index))
        .route("/manifest.webmanifest", get(manifest))
        .route("/mobile/manifest.webmanifest", get(manifest))
        .merge(authed)
        .with_state(state)
}

pub(crate) fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.is_empty() || ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn bearer_auth(
    State(state): State<MobileState>,
    req: Request<Body>,
    next: Next,
) -> Result<Response, StatusCode> {
    if state.bus_secret.is_empty() {
        // Misconfig: refuse rather than open the LAN.
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let authed = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|tok| constant_time_eq(tok, &state.bus_secret));
    if !authed {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(next.run(req).await)
}

/// Desk CommandDock / legacy glass deck control surface.
/// `{"action":"command","args":{"text":"..."}}` → durable `user_text` → OODA brain.
async fn control_handler(
    State(state): State<MobileState>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    let action = body
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let args = body.get("args").cloned().unwrap_or(json!({}));
    match action.as_str() {
        "command" | "ask" | "utter" | "text" => {
            let text = args
                .get("text")
                .or_else(|| args.get("query"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if text.is_empty() {
                return (
                    StatusCode::OK,
                    Json(json!({"ok": false, "error": "empty text"})),
                )
                    .into_response();
            }
            let turn_id = Uuid::new_v4().to_string();
            let cursor = match record_intent(
                &state,
                "user_text",
                &json!({
                    "text": text,
                    "turn_id": turn_id,
                    "source": "desk_control",
                }),
                "deck",
            )
            .await
            {
                Ok(cursor) => cursor,
                Err(error) => {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({"ok": false, "error": error})),
                    )
                        .into_response()
                }
            };
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "turn_id": turn_id,
                    "cursor": cursor,
                    "queued": "user_text"
                })),
            )
                .into_response()
        }
        "look" | "status" | "ping" => (
            StatusCode::OK,
            Json(json!({"ok": true, "action": action, "note": "accepted"})),
        )
            .into_response(),
        "session" => {
            let on = match args.get("on").and_then(|v| v.as_bool()) {
                Some(on) => on,
                None => {
                    let word = args
                        .get("state")
                        .and_then(|v| v.as_str())
                        .unwrap_or("toggle");
                    match word {
                        "on" | "start" | "live" => true,
                        "off" | "stop" | "deaf" => false,
                        _ => !crate::screen_session::is_on(),
                    }
                }
            };
            if let Err(error) = crate::screen_session::set_on(on) {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({"ok": false, "error": error})),
                )
                    .into_response();
            }
            crate::screen_session::ensure_pump();
            state
                .bb
                .emit(ButtersauceEvent::audio(AudioCommand::SetSession { on }))
                .await;
            if !on {
                crate::brain::interrupt_active_turn(&state.pool);
                state
                    .bb
                    .emit(ButtersauceEvent::audio(AudioCommand::Cancel {
                        reason: "session_off".into(),
                    }))
                    .await;
            }
            crate::screen_session::sync_camera().await;
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "on": on,
                    "screen": if on { "live" } else { "off" },
                    "cloud": crate::screen_session::cloud_on(),
                })),
            )
                .into_response()
        }
        "session_cloud" => {
            let on = args.get("on").and_then(|v| v.as_bool()).unwrap_or(false);
            match crate::screen_session::set_cloud(on) {
                Ok(()) => (
                    StatusCode::OK,
                    Json(json!({
                        "ok": true,
                        "on": crate::screen_session::is_on(),
                        "cloud": crate::screen_session::cloud_on(),
                    })),
                )
                    .into_response(),
                Err(error) => (
                    StatusCode::OK,
                    Json(json!({"ok": false, "error": error, "cloud": false})),
                )
                    .into_response(),
            }
        }
        "act_allow" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if !crate::screen_session::is_on() {
                return (
                    StatusCode::OK,
                    Json(json!({"ok": false, "error": "session is off"})),
                )
                    .into_response();
            }
            if args.get("origin").and_then(|v| v.as_str()) == Some("model") {
                let error = crate::screen_session::allow_window_from_model(id)
                    .err()
                    .unwrap_or_else(|| "model cannot mint or supply allow_window".into());
                return (
                    StatusCode::OK,
                    Json(json!({"ok": false, "error": error, "id": id})),
                )
                    .into_response();
            }
            let token = args
                .get("presence_token")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            match crate::screen_session::allow_window(id, token) {
                Ok(()) => (
                    StatusCode::OK,
                    Json(json!({
                        "ok": true,
                        "id": id,
                        "allowed": crate::screen_session::window_is_allowed(id),
                    })),
                )
                    .into_response(),
                Err(error) => (
                    StatusCode::OK,
                    Json(json!({"ok": false, "error": error, "id": id})),
                )
                    .into_response(),
            }
        }
        "presence_mint" => {
            let kind = args.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            let action = args.get("act").and_then(|v| v.as_str()).unwrap_or("");
            let window_id = args.get("window_id").and_then(|v| v.as_str()).unwrap_or("");
            let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
            match crate::screen_session::mint_dock_presence(kind, action, window_id, text) {
                Ok(token) => (
                    StatusCode::OK,
                    Json(json!({"ok": true, "presence_token": token, "ttl_ms": 10_000})),
                )
                    .into_response(),
                Err(error) => {
                    (StatusCode::OK, Json(json!({"ok": false, "error": error}))).into_response()
                }
            }
        }
        "dock_confirm" => match crate::screen_session::dock_confirm_pending().await {
            Ok(detail) => {
                (StatusCode::OK, Json(json!({"ok": true, "detail": detail}))).into_response()
            }
            Err(error) => {
                (StatusCode::OK, Json(json!({"ok": false, "error": error}))).into_response()
            }
        },
        "session_status" => {
            let on = crate::screen_session::is_on();
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "on": on,
                    "screen": if on { "live" } else { "off" },
                    "last_capture_ms": crate::screen_session::last_capture_ms(),
                    "focused_window": crate::screen_session::fresh_window_title(2_000),
                    "camera": crate::screen_session::camera_listening(),
                    "cloud": crate::screen_session::cloud_on(),
                    "window_id": crate::screen_session::focus_id(),
                    "pending_act": crate::screen_session::pending_act_json(),
                    "heartbeat_fresh": crate::screen_session::heartbeat_fresh(),
                })),
            )
                .into_response()
        }
        "screen_look" => {
            if !crate::screen_session::is_on() {
                return (
                    StatusCode::OK,
                    Json(json!({"ok": false, "error": "session is off"})),
                )
                    .into_response();
            }
            let focused = crate::screen_session::fresh_window_title(2_000);
            let focused = if focused.is_empty() {
                crate::screen_session::focused_window_title().await
            } else {
                focused
            };
            let looked = crate::hive_api::run_vision_analyze(
                "screen",
                &format!(
                    "This image is the focused window only. Window-manager title: {focused}. Name that window and quote one visible string from the image. If you cannot read it, say so."
                ),
            )
            .await;
            let (ok, analysis, error, model) = match looked {
                Ok(value) => (
                    true,
                    value
                        .get("analysis")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string(),
                    String::new(),
                    value
                        .get("model")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                ),
                Err(err) => (false, String::new(), err, String::new()),
            };
            (
                StatusCode::OK,
                Json(json!({
                    "ok": ok,
                    "focused_window": focused,
                    "analysis": analysis,
                    "model": model,
                    "window_id": crate::screen_session::focus_id(),
                    "error": error,
                })),
            )
                .into_response()
        }
        "desktop_act" => {
            if !crate::screen_session::is_on() {
                return (
                    StatusCode::OK,
                    Json(json!({"ok": false, "error": "session is off"})),
                )
                    .into_response();
            }
            let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
            let x = args.get("x").and_then(|v| v.as_i64()).map(|n| n as i32);
            let y = args.get("y").and_then(|v| v.as_i64()).map(|n| n as i32);
            let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let confirm_flag = args
                .get("confirm")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let token = args.get("presence_token").and_then(|v| v.as_str());
            let origin =
                if confirm_flag || args.get("origin").and_then(|v| v.as_str()) == Some("model") {
                    crate::screen_session::ActOrigin::Model { confirm_flag }
                } else {
                    crate::screen_session::ActOrigin::Dock { token }
                };
            let started = std::time::Instant::now();
            match crate::screen_session::desktop_act_confirmed(action, x, y, text, origin).await {
                Ok(detail) => (
                    StatusCode::OK,
                    Json(json!({
                        "ok": true,
                        "detail": detail,
                        "ms": started.elapsed().as_millis(),
                    })),
                )
                    .into_response(),
                Err(error) => (
                    StatusCode::OK,
                    Json(json!({
                        "ok": false,
                        "error": error,
                        "ms": started.elapsed().as_millis(),
                    })),
                )
                    .into_response(),
            }
        }
        "interrupt" | "stop" | "barge" => {
            let reason = args
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("dock_stop_button")
                .to_string();
            let turn_id = Uuid::new_v4().to_string();
            crate::brain::interrupt_active_turn(&state.pool);
            state
                .bb
                .emit(buttersauce_events::ButtersauceEvent::LlmCancel {
                    ts: jiff::Timestamp::now(),
                    reason: reason.clone(),
                })
                .await;
            state
                .bb
                .emit(buttersauce_events::ButtersauceEvent::audio(
                    buttersauce_events::AudioCommand::Cancel {
                        reason: reason.clone(),
                    },
                ))
                .await;
            state
                .bb
                .emit(buttersauce_events::ButtersauceEvent::interrupted(
                    &turn_id, &reason,
                ))
                .await;
            state
                .bb
                .emit(buttersauce_events::ButtersauceEvent::floor(
                    buttersauce_events::FloorOwner::Interrupted,
                    Some(turn_id.clone()),
                    Some(reason.clone()),
                ))
                .await;
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "interrupted": true,
                    "turn_id": turn_id,
                })),
            )
                .into_response()
        }
        "library" => {
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .unwrap_or(40)
                .min(100) as usize;
            let entries = if let Some(mem) = state.memory.clone() {
                match tokio::task::spawn_blocking(move || mem.search_like("", limit)).await {
                    Ok(Ok(rows)) => rows,
                    Ok(Err(err)) => {
                        tracing::warn!(%err, "library search_like failed");
                        Vec::new()
                    }
                    Err(err) => {
                        tracing::warn!(%err, "library search_like task failed");
                        Vec::new()
                    }
                }
            } else {
                Vec::new()
            };
            let mut domains = serde_json::Map::new();
            for e in &entries {
                let k = e.get("kind").and_then(|v| v.as_str()).unwrap_or("episode");
                let prev = domains.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
                domains.insert(k.to_string(), json!(prev + 1));
            }
            (
                StatusCode::OK,
                Json(json!({"ok": true, "entries": entries, "domains": domains})),
            )
                .into_response()
        }
        "library_read" => {
            let id_str = args.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let id_num: i64 = id_str
                .parse()
                .or_else(|_| args.get("id").and_then(|v| v.as_i64()).ok_or(()))
                .unwrap_or(0);
            let hit = if let Some(mem) = state.memory.clone() {
                match tokio::task::spawn_blocking(move || mem.search_like("", 100)).await {
                    Ok(Ok(rows)) => rows
                        .into_iter()
                        .find(|e| e.get("id").and_then(|v| v.as_i64()) == Some(id_num)),
                    Ok(Err(err)) => {
                        tracing::warn!(%err, id = id_num, "library_read search_like failed");
                        None
                    }
                    Err(err) => {
                        tracing::warn!(%err, id = id_num, "library_read task failed");
                        None
                    }
                }
            } else {
                None
            };
            if let Some(mut item) = hit {
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("ok".into(), json!(true));
                    if let Some(b) = obj.get("body").cloned() {
                        obj.insert("summary".into(), b);
                    }
                }
                (StatusCode::OK, Json(item)).into_response()
            } else {
                (
                    StatusCode::OK,
                    Json(json!({"ok": false, "error": "entry not found"})),
                )
                    .into_response()
            }
        }
        "hud_event" => {
            let pane = args
                .get("pane")
                .and_then(|v| v.as_str())
                .unwrap_or("hud")
                .to_string();
            let event = args
                .get("event")
                .and_then(|v| v.as_str())
                .unwrap_or("input")
                .to_string();
            let text = args
                .get("text")
                .or_else(|| args.get("query"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let speak = args.get("speak").and_then(|v| v.as_bool()).unwrap_or(false);
            if !text.is_empty() {
                crate::context::record_hud_event(&pane, &event, &text).await;
                if speak {
                    let turn_id = Uuid::new_v4().to_string();
                    let prompt_text = format!("[From BUTTERSAUCE · {pane} HUD]: {text}");
                    if let Err(err) = record_intent(
                        &state,
                        "user_text",
                        &json!({
                            "text": prompt_text,
                            "turn_id": turn_id,
                            "source": "hud_module",
                        }),
                        "deck",
                    )
                    .await
                    {
                        tracing::warn!(%err, %pane, "failed recording hud_event user_text intent");
                    }
                }
            }
            (
                StatusCode::OK,
                Json(json!({ "ok": true, "pane": pane, "event": event })),
            )
                .into_response()
        }
        "research" => {
            let query = args
                .get("query")
                .or_else(|| args.get("text"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if query.is_empty() {
                return (
                    StatusCode::OK,
                    Json(json!({"ok": false, "error": "empty query"})),
                )
                    .into_response();
            }
            crate::context::record_hud_event("research", "submit", &query).await;
            let looks_like_analysis = query.contains('\n')
                || query.contains("===")
                || query.len() > 140
                || query.contains("?");
            if looks_like_analysis {
                let turn_id = Uuid::new_v4().to_string();
                let prompt_text = format!(
                    "[From BUTTERSAUCE · Research HUD — analyze this and respond cleanly in voice & HUD]:\n{query}"
                );
                if let Err(err) = record_intent(
                    &state,
                    "user_text",
                    &json!({
                        "text": prompt_text,
                        "turn_id": turn_id,
                        "source": "hud_research",
                    }),
                    "deck",
                )
                .await
                {
                    tracing::warn!(%err, "failed recording research analysis user_text intent");
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({"ok": false, "error": err})),
                    )
                        .into_response();
                }
                return (
                    StatusCode::OK,
                    Json(json!({
                        "ok": true,
                        "title": "BUTTERSAUCE Voice & Brain Analyzing",
                        "spoken": "Received in BUTTERSAUCE Research — analyzing your input now and responding in voice.",
                        "turn_id": turn_id,
                        "links": []
                    })),
                )
                    .into_response();
            }
            let out =
                crate::engine::direct_research(&state.bb, state.memory.as_ref(), &query).await;
            if let Some(spoken) = out.get("spoken").and_then(|v| v.as_str()) {
                let clean = spoken.trim();
                if !clean.is_empty() {
                    let turn_id = Uuid::new_v4().to_string();
                    state
                        .bb
                        .emit(buttersauce_events::ButtersauceEvent::audio(
                            buttersauce_events::AudioCommand::Speak {
                                text: clean.chars().take(480).collect(),
                                turn_id: Some(turn_id),
                                via: Some("hud_research".into()),
                                chunk_index: None,
                            },
                        ))
                        .await;
                }
            }
            (StatusCode::OK, Json(out)).into_response()
        }
        "deck_spawn_poll" => {
            (StatusCode::OK, Json(json!({"ok": true, "spawn": null}))).into_response()
        }
        "camera_mode" => {
            let mode = args
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("live")
                .to_string();
            state
                .bb
                .emit(ButtersauceEvent::publish_topic(
                    BusTopic::CameraMode,
                    json!({ "mode": mode, "source": "deck_control" }),
                    Some("deck".into()),
                ))
                .await;
            (StatusCode::OK, Json(json!({"ok": true, "mode": mode}))).into_response()
        }
        "pin_memory" => {
            let title = args
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("Research Synthesis")
                .trim()
                .to_string();
            let body_text = args
                .get("body")
                .or_else(|| args.get("text"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let links = args.get("links").cloned().unwrap_or_else(|| json!([]));
            let id = if let Some(mem) = state.memory.clone() {
                let t = title.clone();
                let b = body_text.clone();
                let l = links.clone();
                tokio::task::spawn_blocking(move || {
                    mem.remember("pinned", &t, &b, json!({ "links": l })).ok()
                })
                .await
                .ok()
                .flatten()
            } else {
                None
            };
            (
                StatusCode::OK,
                Json(json!({"ok": true, "pinned": true, "id": id, "title": title})),
            )
                .into_response()
        }
        "export_diff" => {
            let title = args
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("research")
                .trim()
                .to_string();
            let body_text = args
                .get("body")
                .or_else(|| args.get("text"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let slug: String = title
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                        c
                    } else {
                        '_'
                    }
                })
                .take(40)
                .collect();
            let mut lines = vec![
                format!("--- a/research/{slug}.md"),
                format!("+++ b/research/{slug}.md"),
                "@@".to_string(),
            ];
            for line in body_text.lines() {
                lines.push(format!("+{line}"));
            }
            let patch = lines.join("\n");
            state
                .bb
                .emit(ButtersauceEvent::publish_topic(
                    BusTopic::ExportDiff,
                    json!({ "title": title, "patch": patch, "source": "deck_control" }),
                    Some("deck".into()),
                ))
                .await;
            (
                StatusCode::OK,
                Json(json!({"ok": true, "title": title, "patch": patch})),
            )
                .into_response()
        }
        "location" => {
            let lat = args.get("lat").and_then(|v| v.as_f64());
            let lon = args.get("lon").and_then(|v| v.as_f64());
            if let (Some(lat), Some(lon)) = (lat, lon) {
                let mut payload = match args.as_object() {
                    Some(map) => map.clone(),
                    None => serde_json::Map::new(),
                };
                payload.insert("lat".into(), json!(lat));
                payload.insert("lon".into(), json!(lon));
                payload.entry("source").or_insert_with(|| json!("deck"));
                let cursor = match record_intent(
                    &state,
                    "location_update",
                    &serde_json::Value::Object(payload),
                    "deck",
                )
                .await
                {
                    Ok(cursor) => cursor,
                    Err(error) => {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({"ok": false, "error": error})),
                        )
                            .into_response()
                    }
                };
                (
                    StatusCode::ACCEPTED,
                    Json(json!({"ok": true, "queued": "location_update", "cursor": cursor})),
                )
                    .into_response()
            } else {
                let guard = state.loc.read().await;
                (
                    StatusCode::OK,
                    Json(crate::location::status_json(guard.as_ref())),
                )
                    .into_response()
            }
        }
        "" => (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "action required"})),
        )
            .into_response(),
        _ => crate::hive_api::pane_action(
            State(state),
            Json(crate::hive_api::PaneActionBody { action, args }),
        )
        .await
        .into_response(),
    }
}

async fn state_handler(State(state): State<MobileState>) -> Json<serde_json::Value> {
    let sky = crate::sky::cached_snapshot(&state.loc).await;
    let world = crate::world::snapshot_json();
    let repo = crate::config::default_repo_dir();
    let (br_out, diff_out) = tokio::join!(
        buttersauce_sandbox::run_async_in(
            "git",
            &["rev-parse", "--abbrev-ref", "HEAD"],
            Some(&repo)
        ),
        buttersauce_sandbox::run_async_in("git", &["diff", "-U3"], Some(&repo)),
    );
    let branch = br_out
        .ok()
        .map(|o| o.stdout.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            world
                .pointer("/git/branch")
                .and_then(|v| v.as_str())
                .unwrap_or("main")
                .to_string()
        });
    let diff = match diff_out {
        Ok(o) => o.stdout.chars().take(24_000).collect::<String>(),
        Err(err) => {
            tracing::warn!(%err, "state_handler git diff failed");
            String::new()
        }
    };
    let recent = state.bb.recent(30).await;
    let agent: Vec<serde_json::Value> = recent
        .into_iter()
        .filter_map(|e| serde_json::to_value(e).ok())
        .collect();
    let prof = crate::profile::load_profile();
    let headline = sky
        .get("conclusion")
        .and_then(|v| v.as_str())
        .unwrap_or("BUTTERSAUCE Entity Online")
        .to_string();
    let brief = sky
        .get("spoken")
        .and_then(|v| v.as_str())
        .unwrap_or("Live workstation, memory, and telemetry systems ready.")
        .to_string();
    Json(json!({
        "ok": true,
        "jobs": [],
        "world": world,
        "sky": sky,
        "profile": prof,
        "worktrees": {
            "branch": branch,
            "dirty_files": world.pointer("/git/dirty_files").cloned().unwrap_or(json!(0)),
            "diff": diff,
        },
        "ops": {
            "headline": headline,
            "brief": brief,
        },
        "local_model_status": crate::llm::pool::local_warmup_status(),
        "agent": agent,
    }))
}

async fn sky_handler(State(state): State<MobileState>) -> Json<serde_json::Value> {
    Json(crate::sky::fetch_sky(&state.loc, false).await)
}

#[derive(serde::Deserialize)]
struct TurnLogQuery {
    limit: Option<usize>,
}

async fn turn_log_handler(
    axum::extract::Query(q): axum::extract::Query<TurnLogQuery>,
) -> (StatusCode, Json<serde_json::Value>) {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    match crate::turn_log::TurnLogStore::global() {
        Some(s) => match s.recent_with_traces(limit) {
            Ok(rows) => (StatusCode::OK, Json(json!({ "ok": true, "turns": rows }))),
            Err(err) => {
                tracing::warn!(%err, "turn_log_handler recent_with_traces query failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "error": err })),
                )
            }
        },
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": "turn log store unavailable" })),
        ),
    }
}

async fn turn_log_detail_handler(
    axum::extract::Path(turn_id): axum::extract::Path<String>,
) -> (StatusCode, Json<serde_json::Value>) {
    let tid = turn_id.trim();
    if tid.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "turn_id required" })),
        );
    }
    match crate::turn_log::TurnLogStore::global() {
        Some(s) => match s.turn_detail(tid) {
            Ok(Some(turn)) => (StatusCode::OK, Json(json!({ "ok": true, "turn": turn }))),
            Ok(None) => (
                StatusCode::NOT_FOUND,
                Json(json!({ "ok": false, "error": format!("turn `{tid}` not found") })),
            ),
            Err(err) => {
                tracing::warn!(%err, turn_id = tid, "turn_log_detail_handler query failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "error": err })),
                )
            }
        },
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": "turn log store unavailable" })),
        ),
    }
}

async fn hive_eval_handler(
    State(state): State<MobileState>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    let suite = body
        .get("suite")
        .and_then(|v| v.as_str())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::turn_log::ReplayDataset::default_path);
    let models = body
        .get("models")
        .and_then(|v| v.as_str())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::hive::config::ModelsConfig::default_path);
    let runs = body
        .get("runs")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);
    let ws = crate::world::repo_root();
    match crate::hive::eval::run_hive_eval(&suite, &models, &ws, Arc::clone(&state.pool), runs)
        .await
    {
        Ok(rep) => {
            let markdown = crate::hive::eval::format_markdown_table(&rep);
            let json_rep = crate::hive::eval::serialize_report_json(&rep);
            (
                StatusCode::OK,
                Json(json!({ "ok": true, "markdown": markdown, "report": json_rep })),
            )
                .into_response()
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

async fn hive_eval_scorecard_handler() -> impl IntoResponse {
    let suite = crate::turn_log::ReplayDataset::default_path();
    let models = crate::hive::config::ModelsConfig::default_path();
    let ws = crate::world::repo_root();
    let ds = match crate::turn_log::ReplayDataset::load(&suite) {
        Ok(d) => d,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": err })),
            )
                .into_response()
        }
    };
    let cfg = match crate::hive::config::ModelsConfig::load(&models) {
        Ok(c) => c,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": err })),
            )
                .into_response()
        }
    };
    match crate::hive::eval::evaluate_replay_suite_offline(&ds, &cfg, &ws).await {
        Ok(scorecard) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "scorecard": scorecard })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

async fn memory_stats_handler(State(state): State<MobileState>) -> impl IntoResponse {
    let workspace = match semantic_workspace(&state) {
        Ok(workspace) => workspace,
        Err(error) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "ok": false, "error": error })),
            )
                .into_response();
        }
    };
    match workspace.memory_health_stats() {
        Ok(stats) => (StatusCode::OK, Json(json!({ "ok": true, "stats": stats }))).into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": error.to_string() })),
        )
            .into_response(),
    }
}

async fn audio_devices_handler() -> Json<serde_json::Value> {
    let def_sink = buttersauce_sandbox::run("pactl", &["get-default-sink"])
        .ok()
        .filter(|o| o.success)
        .map(|o| o.stdout.trim().to_string());
    let def_src = buttersauce_sandbox::run("pactl", &["get-default-source"])
        .ok()
        .filter(|o| o.success)
        .map(|o| o.stdout.trim().to_string());
    let parse_list =
        |kind: &str, def: Option<&str>, skip_monitor: bool| -> Vec<serde_json::Value> {
            let Ok(out) = buttersauce_sandbox::run("pactl", &["list", "short", kind]) else {
                return Vec::new();
            };
            out.stdout
                .lines()
                .filter_map(|l| {
                    let cols: Vec<&str> = l.split_whitespace().collect();
                    let name = *cols.get(1)?;
                    if skip_monitor && name.to_lowercase().contains(".monitor") {
                        return None;
                    }
                    let state = *cols.last().unwrap_or(&"UNKNOWN");
                    Some(json!({
                        "name": name,
                        "state": state,
                        "is_default": def == Some(name),
                    }))
                })
                .collect()
        };
    Json(json!({
        "ok": true,
        "default_sink": def_sink,
        "default_source": def_src,
        "sinks": parse_list("sinks", def_sink.as_deref(), false),
        "sources": parse_list("sources", def_src.as_deref(), true),
    }))
}

async fn audio_pin_handler(
    State(state): State<MobileState>,
    Json(body): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let sink = body
        .get("sink")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let source = body
        .get("source")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    if let Some(ref s) = sink {
        if !s.is_empty() {
            if let Err(err) = buttersauce_sandbox::run("pactl", &["set-default-sink", s]) {
                tracing::warn!(error = %err, sink = %s, "pactl set-default-sink failed");
            }
        }
    }
    if let Some(ref src) = source {
        if !src.is_empty() {
            if let Err(err) = buttersauce_sandbox::run("pactl", &["set-default-source", src]) {
                tracing::warn!(error = %err, source = %src, "pactl set-default-source failed");
            }
        }
    }
    state
        .bb
        .emit(ButtersauceEvent::audio(AudioCommand::PinDevices {
            sink: sink.clone(),
            source: source.clone(),
        }))
        .await;
    Json(json!({ "ok": true, "sink": sink, "source": source }))
}

async fn ask_handler(
    State(state): State<MobileState>,
    Json(body): Json<MobileAskRequest>,
) -> impl IntoResponse {
    let hedge_override = body.disable_hedge.map(|d| !d);
    let critic_override = body.critic_mode.clone();
    match crate::llm::pool::HEDGE_OVERRIDE
        .scope(
            hedge_override,
            crate::engine::CRITIC_OVERRIDE.scope(critic_override, mobile_ask(&state, body)),
        )
        .await
    {
        Ok(resp) => (StatusCode::OK, Json(resp)).into_response(),
        Err(MobileAskError { turn_id, message })
            if message.contains("OODA_OVERLOAD_429")
                || message.contains("OODA busy")
                || message.contains("http_429") =>
        {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                [(header::RETRY_AFTER, "3")],
                Json(json!({"ok": false, "turn_id": turn_id, "error": message})),
            )
                .into_response()
        }
        Err(MobileAskError { turn_id, message }) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "turn_id": turn_id, "error": message})),
        )
            .into_response(),
    }
}

async fn loc_get(State(state): State<MobileState>) -> Json<serde_json::Value> {
    let guard = state.loc.read().await;
    Json(crate::location::status_json(guard.as_ref()))
}

async fn loc_post(
    State(state): State<MobileState>,
    Json(body): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    if let Err(error) = crate::location::parse_fix_payload(&body) {
        return Json(json!({"ok": false, "error": error}));
    }
    match record_intent(&state, "location_update", &body, "mobile").await {
        Ok(cursor) => Json(json!({
            "ok": true,
            "queued": "location_update",
            "cursor": cursor
        })),
        Err(error) => Json(json!({"ok": false, "error": error})),
    }
}

async fn recent_handler(
    State(state): State<MobileState>,
) -> Json<Vec<buttersauce_events::ButtersauceEvent>> {
    let evs = state
        .bb
        .recent(50)
        .await
        .into_iter()
        .filter(|e| !matches!(e, buttersauce_events::ButtersauceEvent::UiDirective { .. }))
        .collect();
    Json(evs)
}

async fn sse_handler(
    State(state): State<MobileState>,
) -> axum::response::sse::Sse<
    impl futures::stream::Stream<Item = Result<axum::response::sse::Event, Infallible>>,
> {
    use axum::response::sse::{Event, KeepAlive, Sse};
    use futures::stream::StreamExt;
    use tokio_stream::wrappers::BroadcastStream;

    let rx = state.sse_tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| async move {
        match msg {
            Ok(data) => Some(Ok(Event::default().event("buttersauce").data(data))),
            Err(_) => None,
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn shortcut_spec(
    State(state): State<MobileState>,
    headers: HeaderMap,
) -> Json<serde_json::Value> {
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("0.0.0.0:7855");
    let base = format!("http://{host}");
    Json(json!({
        "ok": true,
        "name": "BUTTERSAUCE Air Ask",
        "base_url": base,
        "ask_url": format!("{base}/api/mobile/ask"),
        "auth_header": "Authorization: Bearer <BUTTERSAUCE_BUS_SECRET>",
        "blocks": [
            {
                "step": 1,
                "action": "Dictate Text",
                "note": "Spoken prompt → Text variable"
            },
            {
                "step": 2,
                "action": "Get Current Location",
                "note": "Optional; pass as coords.lat / coords.lon"
            },
            {
                "step": 3,
                "action": "Get Contents of URL",
                "method": "POST",
                "url": format!("{base}/api/mobile/ask"),
                "headers": {
                    "Authorization": "Bearer <paste BUTTERSAUCE_BUS_SECRET>",
                    "Content-Type": "application/json"
                },
                "body": {
                    "text": "<Dictated Text>",
                    "coords": {"lat": "<Latitude>", "lon": "<Longitude>", "accuracy_m": "<Accuracy>"},
                    "device": "iphone-shortcut"
                }
            },
            {
                "step": 4,
                "action": "Speak Text / Show Result",
                "fields": ["speech"],
                "then": "If actions.waze_url not empty → Open URLs"
            }
        ],
        "secret_configured": !state.bus_secret.is_empty(),
        "pwa": format!("{base}/mobile"),
        "manifest": format!("{base}/manifest.webmanifest")
    }))
}

async fn manifest() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/manifest+json")],
        MANIFEST_JSON,
    )
}

async fn pwa_index() -> Html<&'static str> {
    Html(PWA_HTML)
}

const MANIFEST_JSON: &str = r##"{
  "name": "BUTTERSAUCE Air",
  "short_name": "BUTTERSAUCE",
  "start_url": "/mobile",
  "display": "standalone",
  "background_color": "#070b10",
  "theme_color": "#0a121c",
  "description": "BUTTERSAUCE iPhone Air mobile command HUD",
  "icons": [
    {
      "src": "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 128 128'%3E%3Crect fill='%230a121c' width='128' height='128' rx='28'/%3E%3Ccircle cx='64' cy='64' r='28' fill='none' stroke='%235ec8ff' stroke-width='8'/%3E%3Ccircle cx='64' cy='64' r='10' fill='%233dff9a'/%3E%3C/svg%3E",
      "sizes": "128x128",
      "type": "image/svg+xml",
      "purpose": "any maskable"
    }
  ]
}"##;

const PWA_HTML: &str = r##"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover" />
  <meta name="apple-mobile-web-app-capable" content="yes" />
  <meta name="theme-color" content="#0a121c" />
  <link rel="manifest" href="/manifest.webmanifest" />
  <title>BUTTERSAUCE Air</title>
  <style>
    :root { color-scheme: dark; --safe-top: env(safe-area-inset-top); --safe-bot: env(safe-area-inset-bottom); }
    * { box-sizing: border-box; }
    html, body { margin:0; min-height:100%; font-family: ui-sans-serif, system-ui, -apple-system, Segoe UI, sans-serif;
      background: radial-gradient(1200px 800px at 20% -10%, #16324a 0%, #070b10 55%); color:#e8f2f8; }
    #app { padding: calc(12px + var(--safe-top)) 16px calc(18px + var(--safe-bot)); max-width: 560px; margin: 0 auto; }
    h1 { font-size: 1.25rem; letter-spacing: .06em; font-weight: 650; margin: 0 0 8px; }
    .glass { background: rgba(10,18,28,.55); backdrop-filter: blur(18px) saturate(1.2); border: 1px solid rgba(120,200,255,.18);
      border-radius: 16px; padding: 14px; margin: 10px 0; }
    .meta { opacity:.8; font-size:.85rem; line-height:1.4; }
    textarea, input, button { width:100%; font: inherit; }
    textarea, input[type=password], input[type=text] {
      background: rgba(0,0,0,.35); color:#eaf6ff; border:1px solid rgba(140,210,255,.28);
      border-radius: 12px; padding: 12px; margin: 8px 0; }
    button { appearance:none; border:1px solid rgba(140,210,255,.35); background: rgba(20,40,58,.85);
      color:#eaf6ff; border-radius: 12px; padding: 14px 12px; margin: 6px 0; font-weight:600; }
    button.primary { background: linear-gradient(135deg,#1a5a7a,#123048); }
    button.ptt { min-height: 72px; font-size: 1.05rem; }
    .row { display:grid; grid-template-columns:1fr 1fr; gap:8px; }
    #telemetry { max-height: 180px; overflow:auto; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size:.75rem; white-space:pre-wrap; }
    #speech { font-size: 1.05rem; line-height:1.45; }
    video, canvas { display:none; }
    a.nav { display:block; text-align:center; text-decoration:none; color:#eaf6ff; padding:12px; border-radius:12px;
      border:1px solid rgba(140,210,255,.35); background:rgba(20,40,58,.85); }
    .ok { color:#3dff9a } .warn { color:#ffc14a } .bad { color:#ff6b6b }
  </style>
</head>
<body>
  <div id="app">
    <h1>BUTTERSAUCE AIR</h1>
    <div class="glass meta" id="status">Paste Bearer token once · SSE + ask over Tailscale/LAN</div>
    <div class="glass">
      <input id="token" type="password" placeholder="BUTTERSAUCE_BUS_SECRET (Bearer)" autocomplete="off" />
      <textarea id="prompt" rows="3" placeholder="Ask Buttersauce…"></textarea>
      <div class="row">
        <button class="primary ptt" id="btn-ask" type="button">Ask</button>
        <button class="ptt" id="btn-ptt" type="button">Hold to talk</button>
      </div>
      <div class="row">
        <button id="btn-cam" type="button">Camera · environment</button>
        <button id="btn-gps" type="button">Send GPS</button>
      </div>
      <input id="file" type="file" accept="image/*" capture="environment" />
    </div>
    <div class="glass">
      <div id="speech">—</div>
      <div class="meta" id="card"></div>
      <div class="row" style="margin-top:10px">
        <a class="nav" id="btn-waze" href="#" target="_blank" rel="noreferrer">Waze</a>
        <a class="nav" id="btn-apple" href="#" target="_blank" rel="noreferrer">Apple Maps</a>
      </div>
    </div>
    <div class="glass">
      <div class="meta">Live telemetry</div>
      <div id="telemetry">connecting…</div>
    </div>
  </div>
  <video id="vid" playsinline muted></video>
  <canvas id="cv"></canvas>
  <script>
  const $ = (id) => document.getElementById(id);
  const tokKey = 'buttersauce_bus_secret';
  $("token").value = localStorage.getItem(tokKey) || '';
  $("token").addEventListener('change', () => localStorage.setItem(tokKey, $("token").value.trim()));
  const authHeaders = () => ({
    'Authorization': 'Bearer ' + ($("token").value.trim() || localStorage.getItem(tokKey) || ''),
    'Content-Type': 'application/json'
  });
  function setNav(waze, apple) {
    const w = $("btn-waze"), a = $("btn-apple");
    if (waze) { w.href = waze; w.style.opacity = 1; } else { w.href = '#'; w.style.opacity = .4; }
    if (apple) { a.href = apple; a.style.opacity = 1; } else { a.href = '#'; a.style.opacity = .4; }
  }
  async function currentCoords() {
    return new Promise((resolve) => {
      if (!navigator.geolocation) return resolve(null);
      navigator.geolocation.getCurrentPosition(
        (p) => resolve({ lat: p.coords.latitude, lon: p.coords.longitude, accuracy_m: p.coords.accuracy }),
        () => resolve(null),
        { enableHighAccuracy: true, timeout: 8000, maximumAge: 5000 }
      );
    });
  }
  async function ask(text, image_base64) {
    $("status").textContent = 'asking…';
    const coords = await currentCoords();
    const body = { text, device: 'iphone-pwa', coords: coords || undefined, image_base64: image_base64 || undefined };
    const r = await fetch('/api/mobile/ask', { method:'POST', headers: authHeaders(), body: JSON.stringify(body) });
    if (r.status === 401) { $("status").innerHTML = '<span class="bad">401 — set Bearer token</span>'; return; }
    const j = await r.json();
    $("speech").textContent = j.speech || j.error || JSON.stringify(j);
    $("card").textContent = j.hud_card ? JSON.stringify(j.hud_card).slice(0, 280) : '';
    setNav(j.actions?.waze_url, j.actions?.apple_maps_url);
    $("status").innerHTML = r.ok ? '<span class="ok">ok</span>' : '<span class="bad">error</span>';
    if (j.actions?.clipboard_text) {
      try { await navigator.clipboard.writeText(j.actions.clipboard_text); } catch {}
    }
    if (j.speech && 'speechSynthesis' in window) {
      const u = new SpeechSynthesisUtterance(j.speech); speechSynthesis.speak(u);
    }
  }
  $("btn-ask").onclick = () => ask($("prompt").value.trim() || 'status');
  $("btn-gps").onclick = async () => {
    const coords = await currentCoords();
    if (!coords) { $("status").textContent = 'GPS denied'; return; }
    const r = await fetch('/api/mobile/location', { method:'POST', headers: authHeaders(),
      body: JSON.stringify({ ...coords, source: 'browser' }) });
    $("status").textContent = r.ok ? `GPS posted ${coords.lat.toFixed(5)},${coords.lon.toFixed(5)}` : 'GPS post failed';
  };
  // Push-to-talk via Web Speech API when available
  let rec = null;
  $("btn-ptt").onpointerdown = () => {
    const SR = window.SpeechRecognition || window.webkitSpeechRecognition;
    if (!SR) { $("status").textContent = 'SpeechRecognition unavailable — type instead'; return; }
    rec = new SR(); rec.lang = 'en-US'; rec.interimResults = false;
    rec.onresult = (e) => { const t = e.results[0][0].transcript; $("prompt").value = t; ask(t); };
    rec.onerror = (e) => { $("status").textContent = 'PTT: ' + e.error; };
    rec.start(); $("status").textContent = 'listening…';
  };
  $("btn-ptt").onpointerup = () => { try { rec && rec.stop(); } catch {} };
  $("btn-cam").onclick = () => $("file").click();
  $("file").onchange = async () => {
    const f = $("file").files?.[0]; if (!f) return;
    const buf = await f.arrayBuffer();
    const b64 = btoa(String.fromCharCode(...new Uint8Array(buf)));
    const text = $("prompt").value.trim() || 'What do you see?';
    ask(text, b64);
  };
  // SSE telemetry over Authorization header (never ?token= query string)
  let sseController = null;
  function appendTelemetryEvent(rawData) {
    const el = $("telemetry");
    let line = rawData;
    try {
      const j = JSON.parse(rawData);
      const kind = j.type || j.kind || '?';
      if (j.type === 'Publish') line = `Publish ${j.kind} ${JSON.stringify(j.payload).slice(0,120)}`;
      else if (j.type === 'ReadyToMerge') line = `ReadyToMerge ${j.task_id} ${j.branch} tests_ok=${j.tests_ok}`;
      else if (j.type === 'Health') line = `Health ${j.agent} ok=${j.ok}`;
      else if (j.type === 'UiDirective') line = `HUD ${j.directive?.op || ''} ${j.directive?.window_id || ''}`;
      else line = kind + ' ' + rawData.slice(0, 140);
    } catch {}
    el.textContent = (line + '\n' + el.textContent).slice(0, 4000);
  }
  async function connectSse() {
    if (sseController) sseController.abort();
    const t = $("token").value.trim() || localStorage.getItem(tokKey) || '';
    if (!t) {
      $("status").innerHTML = '<span class="warn">Set Bearer token to connect SSE</span>';
      return;
    }
    sseController = new AbortController();
    try {
      const resp = await fetch('/sse', {
        headers: { 'Authorization': 'Bearer ' + t, 'Accept': 'text/event-stream' },
        signal: sseController.signal
      });
      if (!resp.ok || !resp.body) {
        $("status").innerHTML = resp.status === 401
          ? '<span class="bad">401 — set Bearer token</span>'
          : '<span class="warn">SSE reconnecting…</span>';
        setTimeout(connectSse, 2000);
        return;
      }
      $("status").innerHTML = '<span class="ok">SSE live</span>';
      const reader = resp.body.getReader();
      const dec = new TextDecoder();
      let buf = '';
      while (true) {
        const { value, done } = await reader.read();
        if (done) break;
        buf += dec.decode(value, { stream: true });
        const frames = buf.split('\n\n');
        buf = frames.pop() || '';
        for (const frame of frames) {
          const dataLines = frame.split('\n')
            .filter((l) => l.startsWith('data:'))
            .map((l) => l.slice(5).trimStart());
          if (dataLines.length) appendTelemetryEvent(dataLines.join('\n'));
        }
      }
      if (!sseController.signal.aborted) {
        $("status").innerHTML = '<span class="warn">SSE reconnecting…</span>';
        setTimeout(connectSse, 2000);
      }
    } catch (err) {
      if (err?.name !== 'AbortError') {
        $("status").innerHTML = '<span class="warn">SSE reconnecting…</span>';
        setTimeout(connectSse, 2000);
      }
    }
  }
  $("token").addEventListener('change', connectSse);
  connectSse();
  </script>
</body>
</html>
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Method;
    use tower::ServiceExt;

    fn test_mobile_state(secret: &str) -> MobileState {
        let sock =
            std::env::temp_dir().join(format!("buttersauce-mobile-test-{}.sock", Uuid::new_v4()));
        let db =
            std::env::temp_dir().join(format!("buttersauce-mobile-test-{}.db", Uuid::new_v4()));
        let (sse_tx, _) = tokio::sync::broadcast::channel(16);
        MobileState {
            bb: Arc::new(Blackboard::new(sock)),
            loc: crate::location::shared_empty(),
            pool: ProviderPool::from_env(),
            snap: crate::context::shared_snapshot(),
            memory: None,
            semantic_db: db,
            bus_secret: secret.to_string(),
            sse_tx,
        }
    }

    #[tokio::test]
    async fn query_token_auth_is_rejected_while_bearer_header_succeeds() {
        let app = router(test_mobile_state("test-secret-token"));

        let Ok(query_req) = Request::builder()
            .method(Method::GET)
            .uri("/api/state?token=test-secret-token")
            .body(Body::empty())
        else {
            panic!("failed to build query_req");
        };
        let Ok(query_resp) = app.clone().oneshot(query_req).await;
        assert_eq!(query_resp.status(), StatusCode::UNAUTHORIZED);

        let Ok(header_req) = Request::builder()
            .method(Method::GET)
            .uri("/api/state")
            .header(header::AUTHORIZATION, "Bearer test-secret-token")
            .body(Body::empty())
        else {
            panic!("failed to build header_req");
        };
        let Ok(header_resp) = app.oneshot(header_req).await;
        assert_eq!(header_resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn control_handler_rejects_empty_action_with_bad_request() {
        let app = router(test_mobile_state("test-secret-token"));
        for payload in [r#"{"action":""}"#, r#"{"action":"   "}"#, r#"{}"#] {
            let Ok(req) = Request::builder()
                .method(Method::POST)
                .uri("/api/control")
                .header(header::AUTHORIZATION, "Bearer test-secret-token")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload))
            else {
                panic!("failed to build /api/control request for {payload}");
            };
            let Ok(resp) = app.clone().oneshot(req).await;
            assert_eq!(
                resp.status(),
                StatusCode::BAD_REQUEST,
                "expected 400 for payload {payload}"
            );
            let Ok(bytes) = axum::body::to_bytes(resp.into_body(), 4096).await else {
                panic!("failed reading response body");
            };
            let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                panic!("invalid JSON body");
            };
            assert_eq!(val["ok"], json!(false));
            assert_eq!(val["error"], json!("action required"));
        }
    }
}
