//! Durable engineering mission HTTP handlers and MCP server registry status endpoint.

use axum::extract::Query;
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::default_limit;

#[derive(Debug, Deserialize)]
pub struct MissionsListQuery {
    #[serde(default)]
    pub id: String,
    #[serde(default = "default_limit")]
    pub limit: usize,
}

#[derive(Debug, Deserialize)]
pub struct MissionCreateBody {
    pub goal: String,
    #[serde(default)]
    pub max_steps: Option<usize>,
    #[serde(default)]
    pub approval_required: Option<bool>,
    #[serde(default)]
    pub repo_path: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MissionIdBody {
    pub mission_id: String,
}

#[derive(Debug, Deserialize)]
pub struct McpStatusQuery {
    #[serde(default)]
    pub refresh: bool,
}

/// GET /api/hive/missions — list recent missions or inspect one mission (`?id=<uuid>`).
pub async fn missions_list(Query(q): Query<MissionsListQuery>) -> (StatusCode, Json<Value>) {
    let Some(store) = crate::mission::MissionStore::global() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": "mission store unavailable" })),
        );
    };
    let id = q.id.trim().to_string();
    if !id.is_empty() {
        return match store.get_mission(&id) {
            Ok(Some(detail)) => (
                StatusCode::OK,
                Json(json!({ "ok": true, "detail": detail })),
            ),
            Ok(None) => (
                StatusCode::NOT_FOUND,
                Json(json!({ "ok": false, "error": "mission not found" })),
            ),
            Err(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": e })),
            ),
        };
    }
    match store.list_missions(q.limit.clamp(1, 100)) {
        Ok(missions) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "missions": missions })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e })),
        ),
    }
}

/// POST /api/hive/missions — enqueue a new durable engineering mission.
pub async fn missions_create(Json(body): Json<MissionCreateBody>) -> (StatusCode, Json<Value>) {
    let goal = body.goal.trim();
    if goal.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "mission goal must be non-empty" })),
        );
    }
    let Some(store) = crate::mission::MissionStore::global() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": "mission store unavailable" })),
        );
    };
    let repo = body
        .repo_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::config::default_repo_dir);
    let max_steps = body.max_steps.unwrap_or(30).clamp(1, 100);
    let approval_required = body.approval_required.unwrap_or(false);
    match store.create_mission(goal, &repo, max_steps, approval_required) {
        Ok(mission) => (
            StatusCode::CREATED,
            Json(json!({ "ok": true, "mission": mission })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        ),
    }
}

/// POST /api/hive/missions/approve — approve a mission waiting for HUD/operator review.
pub async fn missions_approve(Json(body): Json<MissionIdBody>) -> (StatusCode, Json<Value>) {
    let Some(store) = crate::mission::MissionStore::global() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": "mission store unavailable" })),
        );
    };
    let id = body.mission_id.trim();
    if id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "mission_id must be non-empty" })),
        );
    }
    match store.approve_mission(id) {
        Ok(true) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "approved": true, "mission_id": id })),
        ),
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "mission not found" })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e })),
        ),
    }
}

/// POST /api/hive/missions/cancel — cancel an active or queued mission.
pub async fn missions_cancel(Json(body): Json<MissionIdBody>) -> (StatusCode, Json<Value>) {
    let Some(store) = crate::mission::MissionStore::global() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": "mission store unavailable" })),
        );
    };
    let id = body.mission_id.trim();
    if id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "mission_id must be non-empty" })),
        );
    }
    match store.cancel_mission(id) {
        Ok(true) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "cancelled": true, "mission_id": id })),
        ),
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "mission not found or already completed" })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e })),
        ),
    }
}

/// GET /api/hive/mcp — list configured MCP servers, connection health, discovered tools, and tiers.
pub async fn mcp_status(Query(q): Query<McpStatusQuery>) -> (StatusCode, Json<Value>) {
    let reg = crate::mcp::McpRegistry::global();
    let payload = if q.refresh {
        reg.refresh().await
    } else {
        reg.status_snapshot()
    };
    (StatusCode::OK, Json(payload))
}
