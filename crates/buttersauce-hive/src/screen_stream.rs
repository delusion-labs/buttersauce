//! Live Screen MJPEG stream, short-lived scoped stream tokens, window allowlist,
//! continuous Watch Mode timeline, and presence-token desktop action approvals (Slice A).

use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::extract::Query;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

const STREAM_TOKEN_TTL_MS: u64 = 120_000;

#[derive(Clone)]
struct ScopedStreamToken {
    token: String,
    scope: String,
    expires_ms: u64,
}

static STREAM_TOKENS: Mutex<Vec<ScopedStreamToken>> = Mutex::new(Vec::new());
static ACTIVE_SCREEN_STREAMS: AtomicUsize = AtomicUsize::new(0);
static SCREEN_STREAM_GEN: AtomicU64 = AtomicU64::new(1);
static SCREEN_STREAM_SEQ: AtomicU64 = AtomicU64::new(0);
static SCREEN_STREAM_BYTES: AtomicU64 = AtomicU64::new(0);
static SCREEN_LAST_TITLE: Mutex<String> = Mutex::new(String::new());

struct ActiveStreamGuard;
impl ActiveStreamGuard {
    fn acquire() -> Self {
        ACTIVE_SCREEN_STREAMS.fetch_add(1, Ordering::SeqCst);
        Self
    }
}
impl Drop for ActiveStreamGuard {
    fn drop(&mut self) {
        ACTIVE_SCREEN_STREAMS.fetch_sub(1, Ordering::SeqCst);
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() || ab.is_empty() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn mint_scoped_stream_token(scope: &str, ttl_ms: u64) -> String {
    let clean_scope = scope.trim().to_ascii_lowercase();
    let tok = format!(
        "st-{}-{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let now = now_ms();
    if let Ok(mut guard) = STREAM_TOKENS.lock() {
        guard.retain(|entry| entry.expires_ms > now);
        guard.push(ScopedStreamToken {
            token: tok.clone(),
            scope: clean_scope,
            expires_ms: now.saturating_add(ttl_ms),
        });
    }
    tok
}

pub fn verify_scoped_stream_token(token: &str, scope: &str) -> bool {
    let tok = token.trim();
    if tok.is_empty() {
        return false;
    }
    let want_scope = scope.trim().to_ascii_lowercase();
    let now = now_ms();
    let Ok(mut guard) = STREAM_TOKENS.lock() else {
        return false;
    };
    guard.retain(|entry| entry.expires_ms > now);
    guard
        .iter()
        .any(|entry| entry.scope == want_scope && constant_time_eq(&entry.token, tok))
}

pub fn active_screen_streams() -> usize {
    ACTIVE_SCREEN_STREAMS.load(Ordering::SeqCst)
}

pub fn encode_mjpeg_part(jpeg: &[u8]) -> Bytes {
    let mut part = Vec::with_capacity(jpeg.len() + 80);
    part.extend_from_slice(b"--frame\r\nContent-Type: image/jpeg\r\nContent-Length: ");
    part.extend_from_slice(jpeg.len().to_string().as_bytes());
    part.extend_from_slice(b"\r\n\r\n");
    part.extend_from_slice(jpeg);
    part.extend_from_slice(b"\r\n");
    Bytes::from(part)
}

/// Bearer-authed endpoint to mint a short-lived loopback stream token for `<img>` MJPEG streams.
pub async fn stream_token_post(Json(body): Json<Value>) -> impl IntoResponse {
    let scope = body
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("screen")
        .trim()
        .to_ascii_lowercase();
    if scope != "screen" && scope != "camera" {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "scope must be 'screen' or 'camera'" })),
        );
    }
    let tok = mint_scoped_stream_token(&scope, STREAM_TOKEN_TTL_MS);
    let stream_url = if scope == "screen" {
        format!("/api/hive/screen/stream.mjpeg?token={tok}")
    } else {
        format!("/stream/camera.mjpeg?token={tok}")
    };
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "scope": scope,
            "token": tok,
            "expires_in_secs": STREAM_TOKEN_TTL_MS / 1000,
            "stream_url": stream_url,
        })),
    )
}

#[derive(Deserialize)]
pub struct ScreenStreamQuery {
    pub token: Option<String>,
    pub fps: Option<u64>,
    pub window_id: Option<u32>,
}

/// Real continuous multipart MJPEG screen stream backed by `screen_source.rs` + `screen_session.rs`.
/// Mounted outside the Bearer middleware because `<img>` cannot attach Authorization headers;
/// strictly enforces short-lived scoped stream tokens (401) and window allowlist (403).
pub async fn screen_mjpeg_stream(Query(q): Query<ScreenStreamQuery>) -> Response {
    let token = q.token.as_deref().unwrap_or("");
    if !verify_scoped_stream_token(token, "screen") {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "invalid or expired screen stream token" })),
        )
            .into_response();
    }

    // Check allowlist enforcement before opening stream
    let enforced = crate::screen_session::allowlist_enforced();
    let target_win_id = q.window_id;
    if enforced {
        let check_id = match target_win_id {
            Some(id) => id.to_string(),
            None => tokio::task::spawn_blocking(crate::screen_source::focused_window)
                .await
                .ok()
                .and_then(Result::ok)
                .map(|w| w.id.to_string())
                .unwrap_or_default(),
        };
        if check_id.is_empty() || !crate::screen_session::window_is_allowed(&check_id) {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({
                    "ok": false,
                    "error": format!("window '{check_id}' is not allowlisted for screen capture"),
                    "allowlist_enforced": true,
                })),
            )
                .into_response();
        }
    }

    let fps = q.fps.unwrap_or(4).clamp(1, 10);
    let interval = Duration::from_millis((1000 / fps).max(100));
    let my_gen = SCREEN_STREAM_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let guard = ActiveStreamGuard::acquire();

    let stream = futures::stream::unfold(
        (
            guard,
            tokio::time::interval(interval),
            target_win_id,
            my_gen,
        ),
        |(guard, mut ticker, win_id, stream_gen)| async move {
            ticker.tick().await;

            // Abort immediately if a newer stream connected or stop was requested (prevents WebKitGTK socket leaks)
            if SCREEN_STREAM_GEN.load(Ordering::SeqCst) != stream_gen {
                return None;
            }

            // Enforce allowlist dynamically on every frame if active
            if crate::screen_session::allowlist_enforced() {
                if let Some(id) = win_id {
                    if !crate::screen_session::window_is_allowed(&id.to_string()) {
                        return None;
                    }
                }
            }

            let captured = tokio::task::spawn_blocking(move || {
                crate::screen_source::capture_window_or_root_jpeg(win_id)
            })
            .await;
            match captured {
                Ok(Ok((win, jpeg))) => {
                    if crate::screen_session::window_is_sensitive(&win.title, &win.class) {
                        return Some((
                            Ok::<_, Infallible>(Bytes::new()),
                            (guard, ticker, win_id, stream_gen),
                        ));
                    }
                    if crate::screen_session::allowlist_enforced()
                        && !crate::screen_session::window_is_allowed(&win.id.to_string())
                    {
                        return Some((
                            Ok::<_, Infallible>(Bytes::new()),
                            (guard, ticker, win_id, stream_gen),
                        ));
                    }
                    SCREEN_STREAM_SEQ.fetch_add(1, Ordering::Relaxed);
                    SCREEN_STREAM_BYTES.fetch_add(jpeg.len() as u64, Ordering::Relaxed);
                    if let Ok(mut title) = SCREEN_LAST_TITLE.lock() {
                        *title = win.title;
                    }
                    let part = encode_mjpeg_part(&jpeg);
                    Some((
                        Ok::<_, Infallible>(part),
                        (guard, ticker, win_id, stream_gen),
                    ))
                }
                Ok(Err(err)) => {
                    tracing::debug!(%err, "screen stream frame capture skipped");
                    Some((
                        Ok::<_, Infallible>(Bytes::new()),
                        (guard, ticker, win_id, stream_gen),
                    ))
                }
                Err(_) => None,
            }
        },
    );

    Response::builder()
        .status(StatusCode::OK)
        .header(
            header::CONTENT_TYPE,
            "multipart/x-mixed-replace; boundary=frame",
        )
        .header(header::CACHE_CONTROL, "no-cache, no-store, must-revalidate")
        .header(header::PRAGMA, "no-cache")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "screen stream build failed",
            )
                .into_response()
        })
}

pub async fn screen_stop_post() -> impl IntoResponse {
    SCREEN_STREAM_GEN.fetch_add(1, Ordering::SeqCst);
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "active_streams": active_screen_streams(),
        })),
    )
}

pub async fn screen_stats_get() -> impl IntoResponse {
    let title = SCREEN_LAST_TITLE
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "active_streams": active_screen_streams(),
            "seq": SCREEN_STREAM_SEQ.load(Ordering::Relaxed),
            "bytes_sent": SCREEN_STREAM_BYTES.load(Ordering::Relaxed),
            "window_title": title,
            "allowlist_enforced": crate::screen_session::allowlist_enforced(),
            "allowed_windows": crate::screen_session::allowed_windows_list(),
        })),
    )
}

pub async fn windows_list_get() -> impl IntoResponse {
    let focused_id = tokio::task::spawn_blocking(crate::screen_source::focused_window)
        .await
        .ok()
        .and_then(Result::ok)
        .map(|w| w.id)
        .unwrap_or(0);
    let listed = tokio::task::spawn_blocking(crate::screen_source::list_open_windows).await;
    let allowed_list = crate::screen_session::allowed_windows_list();
    let enforced = crate::screen_session::allowlist_enforced();
    match listed {
        Ok(Ok(wins)) => {
            let items: Vec<Value> = wins
                .into_iter()
                .map(|w| {
                    let id_str = w.id.to_string();
                    let sensitive = crate::screen_session::window_is_sensitive(&w.title, &w.class);
                    let is_self = crate::screen_source::is_self_window(&w.title, &w.class);
                    json!({
                        "id": id_str,
                        "title": if w.title.is_empty() { format!("Window {}", w.id) } else { w.title },
                        "class": w.class,
                        "width": w.width,
                        "height": w.height,
                        "focused": w.id == focused_id,
                        "sensitive": sensitive,
                        "is_self": is_self,
                        "allowed": allowed_list.contains(&id_str),
                    })
                })
                .collect();
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "allowlist_enforced": enforced,
                    "allowed_windows": allowed_list,
                    "windows": items,
                })),
            )
        }
        Ok(Err(err)) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "allowlist_enforced": enforced,
                "allowed_windows": allowed_list,
                "windows": [],
                "warning": err,
            })),
        ),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err.to_string() })),
        ),
    }
}

pub async fn windows_allow_post(Json(body): Json<Value>) -> impl IntoResponse {
    if let Some(enforce) = body.get("enforce").and_then(Value::as_bool) {
        crate::screen_session::set_allowlist_enforced(enforce);
    }
    if let Some(win_id) = body.get("window_id").and_then(Value::as_str) {
        let clean = win_id.trim();
        let allow = body.get("allow").and_then(Value::as_bool).unwrap_or(true);
        if !clean.is_empty() {
            if allow {
                // Mint a dock-bound single-use allow presence token (requires session on;
                // if session is off, enable session explicitly when operator allows a window).
                if !crate::screen_session::is_on() {
                    if let Err(err) = crate::screen_session::set_on(true) {
                        return (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({ "ok": false, "error": err })),
                        );
                    }
                }
                match crate::screen_session::mint_dock_presence("allow", "allow", clean, "")
                    .and_then(|tok| crate::screen_session::allow_window(clean, &tok))
                {
                    Ok(()) => {}
                    Err(err) => {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "ok": false, "error": err })),
                        );
                    }
                }
            } else if let Err(err) = crate::screen_session::revoke_window(clean) {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "error": err })),
                );
            }
        }
    }
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "allowlist_enforced": crate::screen_session::allowlist_enforced(),
            "allowed_windows": crate::screen_session::allowed_windows_list(),
        })),
    )
}

pub async fn vision_timeline_get() -> impl IntoResponse {
    let entries = crate::vision::timeline_entries_json().await;
    let mode = crate::autonomy::current_mode();
    let watch = crate::vision::watch_enabled();
    let paused_by_standby = matches!(mode, crate::autonomy::AutonomyMode::Standby);
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "watch_enabled": watch,
            "paused_by_standby": paused_by_standby,
            "autonomy_mode": format!("{mode:?}").to_ascii_lowercase(),
            "local_only": crate::settings_api::is_local_only_active(),
            "camera_live": crate::vision::camera_is_live(),
            "entries": entries,
        })),
    )
}

pub async fn vision_watch_post(Json(body): Json<Value>) -> impl IntoResponse {
    let enabled = body
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    crate::vision::set_watch_enabled(enabled);
    let mode = crate::autonomy::current_mode();
    let paused_by_standby = matches!(mode, crate::autonomy::AutonomyMode::Standby);
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "watch_enabled": enabled,
            "paused_by_standby": paused_by_standby,
            "autonomy_mode": format!("{mode:?}").to_ascii_lowercase(),
            "local_only": crate::settings_api::is_local_only_active(),
        })),
    )
}

pub async fn presence_pending_get() -> impl IntoResponse {
    let pending = crate::screen_session::pending_act_json();
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "pending": pending,
            "session_on": crate::screen_session::is_on(),
        })),
    )
}

pub async fn presence_respond_post(Json(body): Json<Value>) -> impl IntoResponse {
    let decision = body
        .get("decision")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let pending = crate::screen_session::pending_act_json();
    if pending.is_null() {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "ok": false, "error": "no pending presence-gated action" })),
        );
    }
    if decision == "deny" {
        crate::screen_session::clear_pending_act();
        return (
            StatusCode::OK,
            Json(json!({ "ok": true, "status": "denied" })),
        );
    }
    if decision != "approve" {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "decision must be 'approve' or 'deny'" })),
        );
    }
    if pending["expired"].as_bool().unwrap_or(true) {
        crate::screen_session::clear_pending_act();
        return (
            StatusCode::CONFLICT,
            Json(json!({ "ok": false, "error": "presence approval expired; action rejected" })),
        );
    }
    let action = pending["action"].as_str().unwrap_or("").to_string();
    let window_id = pending["window_id"].as_str().unwrap_or("").to_string();
    let text = pending["text"].as_str().unwrap_or("").to_string();
    let x = pending["x"].as_i64().map(|v| v as i32);
    let y = pending["y"].as_i64().map(|v| v as i32);

    let token =
        match crate::screen_session::mint_dock_presence("confirm", &action, &window_id, &text) {
            Ok(t) => t,
            Err(err) => {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "ok": false, "error": err })),
                );
            }
        };
    crate::screen_session::clear_pending_act();
    let t0 = Instant::now();
    match crate::screen_session::desktop_act_confirmed(
        &action,
        x,
        y,
        &text,
        crate::screen_session::ActOrigin::Dock {
            token: Some(&token),
        },
    )
    .await
    {
        Ok(msg) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "status": "approved",
                "result": msg,
                "latency_ms": t0.elapsed().as_millis() as u64,
            })),
        ),
        Err(err) => (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": err })),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_stream_token_verifies_scope_and_rejects_expired_and_wrong_scope() {
        let tok = mint_scoped_stream_token("screen", 30_000);
        assert!(verify_scoped_stream_token(&tok, "screen"));
        assert!(!verify_scoped_stream_token(&tok, "camera"));
        assert!(!verify_scoped_stream_token("invalid-tok", "screen"));

        let expired = mint_scoped_stream_token("screen", 0);
        std::thread::sleep(Duration::from_millis(5));
        assert!(!verify_scoped_stream_token(&expired, "screen"));
    }

    #[test]
    fn mjpeg_part_framing_and_raii_stream_guard_cleanup() {
        let jpeg = [0xFFu8, 0xD8, 0x01, 0x02, 0xFF, 0xD9];
        let part = encode_mjpeg_part(&jpeg);
        let head = String::from_utf8_lossy(&part);
        assert!(
            head.starts_with("--frame\r\nContent-Type: image/jpeg\r\nContent-Length: 6\r\n\r\n")
        );

        let before = active_screen_streams();
        {
            let _g = ActiveStreamGuard::acquire();
            assert_eq!(active_screen_streams(), before + 1);
        }
        assert_eq!(active_screen_streams(), before);
    }

    #[tokio::test]
    async fn screen_mjpeg_rejects_unauthorized_and_non_allowlisted_window_with_401_and_403() {
        // 1. Missing/invalid token -> 401
        let resp_401 = screen_mjpeg_stream(Query(ScreenStreamQuery {
            token: Some("bad-token".into()),
            fps: Some(2),
            window_id: None,
        }))
        .await;
        assert_eq!(resp_401.status(), StatusCode::UNAUTHORIZED);

        // 2. Valid token + allowlist enforced on non-allowlisted window -> 403
        let tok = mint_scoped_stream_token("screen", 30_000);
        crate::screen_session::set_allowlist_enforced(true);
        let resp_403 = screen_mjpeg_stream(Query(ScreenStreamQuery {
            token: Some(tok),
            fps: Some(2),
            window_id: Some(999_999),
        }))
        .await;
        crate::screen_session::set_allowlist_enforced(false);
        assert_eq!(resp_403.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn presence_respond_rejects_expired_and_allows_explicit_deny() {
        // Expired pending action -> 409 Conflict
        crate::screen_session::set_pending_act_for_approval(
            "click",
            Some(10),
            Some(20),
            "",
            "42",
            0,
        );
        std::thread::sleep(Duration::from_millis(5));
        let exp_resp = presence_respond_post(Json(json!({ "decision": "approve" })))
            .await
            .into_response();
        assert_eq!(exp_resp.status(), StatusCode::CONFLICT);

        // Fresh pending action -> explicit deny clears cleanly
        crate::screen_session::set_pending_act_for_approval(
            "click",
            Some(10),
            Some(20),
            "",
            "42",
            10_000,
        );
        let deny_resp = presence_respond_post(Json(json!({ "decision": "deny" })))
            .await
            .into_response();
        assert_eq!(deny_resp.status(), StatusCode::OK);
        assert!(crate::screen_session::pending_act_json().is_null());
    }
}
