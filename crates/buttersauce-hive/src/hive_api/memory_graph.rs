//! Memory hybrid search, durable consumer change log, and knowledge graph recent APIs.

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::default_limit;
use crate::mobile::MobileState;

#[derive(Debug, Deserialize)]
pub struct MemorySearchQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default = "default_limit")]
    pub limit: usize,
}

#[derive(Debug, Deserialize)]
pub struct GraphRecentQuery {
    #[serde(default = "default_limit")]
    pub limit: usize,
}

#[derive(Debug, Deserialize)]
pub struct SemanticChangesQuery {
    pub consumer: String,
    #[serde(default = "default_limit")]
    pub limit: usize,
}

#[derive(Debug, Deserialize)]
pub struct SemanticAckBody {
    pub consumer: String,
    pub cursor: i64,
}

/// GET /api/hive/memory/search — live rusqlite + sqlite-vec hybrid recall.
pub async fn memory_search(
    State(state): State<MobileState>,
    Query(q): Query<MemorySearchQuery>,
) -> impl IntoResponse {
    run_memory_search(state, q.q, q.limit).await
}

/// POST /api/hive/memory/search — JSON body variant for hybrid recall.
pub async fn memory_search_post(
    State(state): State<MobileState>,
    Json(q): Json<MemorySearchQuery>,
) -> impl IntoResponse {
    run_memory_search(state, q.q, q.limit).await
}

/// GET /api/hive/semantic/changes — read pending durable records for one consumer.
pub async fn semantic_changes(
    State(state): State<MobileState>,
    Query(query): Query<SemanticChangesQuery>,
) -> (StatusCode, Json<Value>) {
    let consumer = query.consumer.trim();
    if consumer.is_empty() || consumer.len() > 128 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "consumer must be 1..=128 bytes"})),
        );
    }
    let workspace = match crate::mobile::semantic_workspace(&state) {
        Ok(workspace) => workspace,
        Err(error) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"ok": false, "error": error})),
            )
        }
    };
    match workspace.pending_changes(consumer, query.limit.clamp(1, 1000)) {
        Ok(changes) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "consumer": consumer,
                "changes": changes
            })),
        ),
        Err(error) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": error.to_string()})),
        ),
    }
}

/// POST /api/hive/semantic/ack — durably advance a consumer after processing changes.
pub async fn semantic_ack(
    State(state): State<MobileState>,
    Json(body): Json<SemanticAckBody>,
) -> (StatusCode, Json<Value>) {
    let consumer = body.consumer.trim();
    if consumer.is_empty() || consumer.len() > 128 || body.cursor < 0 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "invalid consumer or cursor"})),
        );
    }
    let workspace = match crate::mobile::semantic_workspace(&state) {
        Ok(workspace) => workspace,
        Err(error) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"ok": false, "error": error})),
            )
        }
    };
    match workspace.advance_consumer_cursor(consumer, body.cursor) {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({"ok": true, "consumer": consumer, "cursor": body.cursor})),
        ),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": error.to_string()})),
        ),
    }
}

async fn run_memory_search(
    state: MobileState,
    raw_q: String,
    raw_limit: usize,
) -> (StatusCode, Json<Value>) {
    let query = raw_q.trim().to_string();
    let Some(store) = state.memory.clone() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "ok": false,
                "error": "EngineState::Disconnected",
                "detail": "memory store not online"
            })),
        );
    };
    let limit = raw_limit.clamp(1, 200);
    let fetch_limit = (limit * 2).min(400);
    let vector_enabled = store.vector_enabled();
    let vector_status = store.vector_status().clone();
    let hits = match tokio::task::spawn_blocking(move || {
        let raw_hits = if query.is_empty() {
            store.search_like("", fetch_limit)
        } else {
            store.search_hybrid_or_fts(&query, fetch_limit)
        }?;
        let mut seen = std::collections::HashSet::<String>::new();
        let mut deduped = Vec::new();
        for h in raw_hits {
            let kind = h.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            if matches!(
                kind,
                "turn" | "brain_turn" | "brain_reply" | "brain_done" | "brain_observe" | "scene"
            ) || kind.starts_with("sense_")
            {
                continue;
            }
            let title = h.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
            let body = h.get("body").and_then(|v| v.as_str()).unwrap_or("").trim();
            let key = format!(
                "{}|{}",
                title.to_ascii_lowercase(),
                body.chars()
                    .take(60)
                    .collect::<String>()
                    .to_ascii_lowercase()
            );
            if seen.insert(key) {
                deduped.push(h);
                if deduped.len() >= limit {
                    break;
                }
            }
        }
        Ok::<Vec<Value>, String>(deduped)
    })
    .await
    {
        Ok(Ok(hits)) => hits,
        Ok(Err(e)) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": "EngineError", "message": e })),
            );
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": "EngineError", "message": e.to_string() })),
            );
        }
    };
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "hits": hits,
            "engine": if vector_enabled { "fts5+sqlite-vec" } else { "fts5" },
            "vector": vector_status,
        })),
    )
}

/// GET /api/hive/graph/recent — knowledge graph edges (omniscience sqlite).
pub async fn graph_recent(
    State(state): State<MobileState>,
    Query(q): Query<GraphRecentQuery>,
) -> impl IntoResponse {
    let limit = q.limit.clamp(1, 250);
    let path = state.semantic_db;
    if !path.exists() {
        return (
            StatusCode::OK,
            Json(json!({
                "ok": false,
                "error": "EngineState::Disconnected",
                "detail": "graph db missing",
                "triples": []
            })),
        );
    }
    let result = tokio::task::spawn_blocking(move || read_graph_recent(&path, limit)).await;
    match result {
        Ok(Ok(body)) => (StatusCode::OK, Json(body)),
        Ok(Err(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": "EngineError", "message": e, "triples": [] })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "ok": false,
                "error": "EngineError",
                "message": e.to_string(),
                "triples": []
            })),
        ),
    }
}

fn read_graph_recent(path: &std::path::Path, limit: usize) -> Result<Value, String> {
    let conn = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| e.to_string())?;
    let mut triples = Vec::new();

    let mut stmt = conn
        .prepare(
            "SELECT e1.label, ed.relation, e2.label, e1.kind, e2.kind, ed.source, ed.created_at, ed.meta
             FROM edges ed
             JOIN entities e1 ON e1.id = ed.from_id
             JOIN entities e2 ON e2.id = ed.to_id
             WHERE ed.relation != 'copied' AND e1.kind != 'clipboard' AND e2.kind != 'snippet'
             ORDER BY ed.rowid DESC LIMIT ?1",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params![limit as i64], |row| {
            Ok(json!({
                "subject": row.get::<_, String>(0)?,
                "predicate": row.get::<_, String>(1)?,
                "object": row.get::<_, String>(2)?,
                "subject_kind": row.get::<_, String>(3)?,
                "object_kind": row.get::<_, String>(4)?,
                "source": row.get::<_, String>(5)?,
                "ts": row.get::<_, String>(6)?,
                "meta": row.get::<_, String>(7)?,
            }))
        })
        .map_err(|e| e.to_string())?;
    for r in rows {
        triples.push(r.map_err(|e| e.to_string())?);
    }
    Ok(json!({ "ok": true, "triples": triples, "engine": "knowledge-graph" }))
}
