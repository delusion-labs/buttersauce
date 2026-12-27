//! Native Rust TLS HTTPS gateway for iPhone CoreLocation -> BUTTERSAUCE hive `/location`.
//! Replaces `scripts/iphone-location.py` with zero Python runtime dependency.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::json;
use tokio_rustls::TlsAcceptor;
use tower::ServiceExt;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

#[derive(Clone)]
struct PhoneAppState {
    hive_url: String,
    hive_base: String,
    bus_secret: String,
    tls_enabled: bool,
    client: reqwest::Client,
}

const PHONE_PAGE_TEMPLATE: &str = r#"<!doctype html>
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>BUTTERSAUCE iPhone location</title>
<body style="font:16px sans-serif;background:#111;color:#eee;padding:16px">
<h1>Send this iPhone's GPS</h1>
<p>Uses this phone's location. Nothing is guessed, and no city is filled in.</p>
<input id="token" placeholder="bus token" style="width:100%;padding:8px" autocomplete="off">
<p><button id="go" style="padding:12px 16px">Allow and send location</button></p>
<pre id="out"></pre>
<script>
const $ = (id) => document.getElementById(id);
const key = "buttersauce_bus_secret";
$("token").value = localStorage.getItem(key) || new URLSearchParams(location.search).get("token") || "__BUS_TOKEN__";
$("token").addEventListener("change", () => localStorage.setItem(key, $("token").value.trim()));
async function send(pos) {
  const body = {
    lat: pos.coords.latitude,
    lon: pos.coords.longitude,
    accuracy_m: pos.coords.accuracy,
    altitude_m: pos.coords.altitude,
    source: "iphone"
  };
  const r = await fetch("/location", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "Authorization": "Bearer " + $("token").value.trim()
    },
    body: JSON.stringify(body)
  });
  $("out").textContent = await r.text();
}
function watch() {
  if (!navigator.geolocation) { $("out").textContent = "This browser has no geolocation."; return; }
  navigator.geolocation.watchPosition(send, (e) => { $("out").textContent = e.message; }, {
    enableHighAccuracy: true, maximumAge: 5000, timeout: 20000
  });
}
$("go").onclick = watch;
if ($("token").value) watch();
</script>
</body>
"#;

fn default_tls_paths() -> (PathBuf, PathBuf) {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .or_else(|| directories::UserDirs::new().map(|u| u.home_dir().to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let base = home.join(".config/buttersauce/phone-tls");
    let cert = std::env::var("BUTTERSAUCE_PHONE_CERT")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| base.join("buttersauce-phone.crt"));
    let key = std::env::var("BUTTERSAUCE_PHONE_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| base.join("buttersauce-phone.key"));
    (cert, key)
}

fn build_tls_acceptor(cert_path: &Path, key_path: &Path) -> Result<TlsAcceptor, String> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert_path)
        .map_err(|e| format!("open cert {}: {e}", cert_path.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("parse cert {}: {e}", cert_path.display()))?;
    if certs.is_empty() {
        return Err(format!("no certificates found in {}", cert_path.display()));
    }
    let key = PrivateKeyDer::from_pem_file(key_path)
        .map_err(|e| format!("load private key {}: {e}", key_path.display()))?;
    let cfg = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("rustls ServerConfig failed: {e}"))?;
    Ok(TlsAcceptor::from(Arc::new(cfg)))
}

async fn handle_health(State(st): State<PhoneAppState>) -> Json<serde_json::Value> {
    Json(json!({
        "ok": true,
        "service": "buttersauce-phone",
        "runtime": "rust",
        "tls": st.tls_enabled,
    }))
}

async fn handle_index(State(st): State<PhoneAppState>) -> Html<String> {
    Html(PHONE_PAGE_TEMPLATE.replace("__BUS_TOKEN__", &st.bus_secret))
}

async fn handle_location(
    State(st): State<PhoneAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut req = st
        .client
        .post(&st.hive_url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body);
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if !auth.is_empty() {
            req = req.header(reqwest::header::AUTHORIZATION, auth);
        }
    }
    match req.send().await {
        Ok(resp) => {
            let status =
                StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let bytes = match resp.bytes().await {
                Ok(b) => b,
                Err(err) => {
                    warn!(%err, "failed reading upstream hive response body");
                    let payload = json!({ "ok": false, "error": format!("upstream read: {err}") })
                        .to_string();
                    return Response::builder()
                        .status(StatusCode::BAD_GATEWAY)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(payload))
                        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response());
                }
            };
            Response::builder()
                .status(status)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(bytes))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        Err(err) => {
            let payload = json!({ "ok": false, "error": err.to_string() }).to_string();
            Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload))
                .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
        }
    }
}

async fn proxy_hive_path(
    st: &PhoneAppState,
    method: reqwest::Method,
    path: &str,
    headers: HeaderMap,
    body: Option<Bytes>,
    default_ct: &'static str,
) -> Response {
    let url = format!("{}{}", st.hive_base.trim_end_matches('/'), path);
    let mut req = st.client.request(method, &url);
    if let Some(ct) = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    {
        if !ct.is_empty() {
            req = req.header(reqwest::header::CONTENT_TYPE, ct);
        }
    }
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if !auth.is_empty() {
            req = req.header(reqwest::header::AUTHORIZATION, auth);
        }
    }
    if let Some(b) = body {
        req = req.body(b);
    }
    match req.send().await {
        Ok(resp) => {
            let status =
                StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let ct = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or(default_ct)
                .to_string();
            let bytes = match resp.bytes().await {
                Ok(b) => b,
                Err(err) => {
                    warn!(%err, path, "failed reading upstream hive response body");
                    let payload = json!({ "ok": false, "error": format!("upstream read: {err}") })
                        .to_string();
                    return Response::builder()
                        .status(StatusCode::BAD_GATEWAY)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(payload))
                        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response());
                }
            };
            Response::builder()
                .status(status)
                .header(header::CONTENT_TYPE, ct)
                .body(Body::from(bytes))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        Err(err) => {
            let payload = json!({ "ok": false, "error": err.to_string() }).to_string();
            Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload))
                .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
        }
    }
}

async fn handle_mobile_page(State(st): State<PhoneAppState>, headers: HeaderMap) -> Response {
    proxy_hive_path(
        &st,
        reqwest::Method::GET,
        "/mobile",
        headers,
        None,
        "text/html; charset=utf-8",
    )
    .await
}

async fn handle_mobile_status(State(st): State<PhoneAppState>, headers: HeaderMap) -> Response {
    proxy_hive_path(
        &st,
        reqwest::Method::GET,
        "/api/mobile/status",
        headers,
        None,
        "application/json",
    )
    .await
}

async fn handle_mobile_ask(
    State(st): State<PhoneAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy_hive_path(
        &st,
        reqwest::Method::POST,
        "/api/mobile/ask",
        headers,
        Some(body),
        "application/json",
    )
    .await
}

async fn handle_mobile_upload(
    State(st): State<PhoneAppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy_hive_path(
        &st,
        reqwest::Method::POST,
        "/api/mobile/upload",
        headers,
        Some(body),
        "application/json",
    )
    .await
}

fn build_router(state: PhoneAppState) -> Router {
    Router::new()
        .route("/health", get(handle_health))
        .route("/", get(handle_index))
        .route("/mobile", get(handle_mobile_page))
        .route("/api/mobile/status", get(handle_mobile_status))
        .route("/api/mobile/ask", post(handle_mobile_ask))
        .route("/api/mobile/upload", post(handle_mobile_upload))
        .route("/location", post(handle_location))
        .with_state(state)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Intentional: install_default returns Err only if another crypto provider was already installed.
    drop(rustls::crypto::ring::default_provider().install_default());
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let bind_raw =
        std::env::var("BUTTERSAUCE_PHONE_BIND").unwrap_or_else(|_| "192.168.1.237:7856".into());
    let bind: SocketAddr = bind_raw.parse()?;
    let hive_url = std::env::var("BUTTERSAUCE_PHONE_HIVE")
        .unwrap_or_else(|_| "http://127.0.0.1:7855/location".into());
    let bus_secret = match std::env::var("BUTTERSAUCE_BUS_SECRET") {
        Ok(v) => v,
        Err(std::env::VarError::NotPresent) => String::new(),
        Err(err) => {
            warn!(%err, "invalid BUTTERSAUCE_BUS_SECRET env var");
            String::new()
        }
    };
    let (cert_path, key_path) = default_tls_paths();

    let tls_acceptor = if cert_path.is_file() && key_path.is_file() {
        match build_tls_acceptor(&cert_path, &key_path) {
            Ok(acc) => Some(acc),
            Err(err) => {
                error!(%err, "failed loading TLS cert/key — aborting");
                return Err(err.into());
            }
        }
    } else {
        warn!(
            cert = %cert_path.display(),
            key = %key_path.display(),
            "TLS cert/key missing — serving plain HTTP"
        );
        None
    };

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()?;
    let hive_base = hive_url
        .trim_end_matches('/')
        .strip_suffix("/location")
        .unwrap_or(&hive_url)
        .to_string();
    let state = PhoneAppState {
        hive_url: hive_url.clone(),
        hive_base,
        bus_secret,
        tls_enabled: tls_acceptor.is_some(),
        client,
    };
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind(bind).await?;

    if let Some(acceptor) = tls_acceptor {
        info!(%bind, %hive_url, cert = %cert_path.display(), "buttersauce-phone HTTPS ready");
        loop {
            let (tcp, peer) = listener.accept().await?;
            let acceptor_c = acceptor.clone();
            let app_c = app.clone();
            tokio::spawn(async move {
                let tls_stream = match acceptor_c.accept(tcp).await {
                    Ok(s) => s,
                    Err(err) => {
                        warn!(%peer, %err, "TLS handshake failed");
                        return;
                    }
                };
                let io = TokioIo::new(tls_stream);
                let svc = service_fn(move |req: Request<Incoming>| {
                    let app_i = app_c.clone();
                    async move {
                        let req = req.map(Body::new);
                        app_i.oneshot(req).await
                    }
                });
                if let Err(err) = http1::Builder::new().serve_connection(io, svc).await {
                    warn!(%peer, %err, "HTTPS connection error");
                }
            });
        }
    } else {
        info!(%bind, %hive_url, "buttersauce-phone HTTP ready (no TLS cert)");
        axum::serve(listener, app).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Method;

    #[tokio::test]
    async fn health_index_and_location_proxy_work() {
        let upstream = Router::new().route(
            "/location",
            post(|headers: HeaderMap, body: Bytes| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                let parsed: serde_json::Value = match serde_json::from_slice(&body) {
                    Ok(v) => v,
                    Err(err) => panic!("invalid JSON in test upstream: {err}"),
                };
                Json(json!({
                    "ok": auth == "Bearer test-secret",
                    "lat": parsed["lat"],
                    "lon": parsed["lon"],
                }))
            }),
        );
        let up_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_addr = up_listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Err(err) = axum::serve(up_listener, upstream).await {
                eprintln!("test upstream serve ended: {err}");
            }
        });

        let st = PhoneAppState {
            hive_url: format!("http://{up_addr}/location"),
            hive_base: format!("http://{up_addr}"),
            bus_secret: "test-secret".into(),
            tls_enabled: false,
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(3))
                .build()
                .unwrap(),
        };
        let app = build_router(st);

        let health_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(health_resp.status(), StatusCode::OK);
        let health_bytes = axum::body::to_bytes(health_resp.into_body(), 4096)
            .await
            .unwrap();
        let health_json: serde_json::Value = serde_json::from_slice(&health_bytes).unwrap();
        assert_eq!(health_json["ok"], true);
        assert_eq!(health_json["runtime"], "rust");

        let idx_resp = app
            .clone()
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(idx_resp.status(), StatusCode::OK);
        let idx_bytes = axum::body::to_bytes(idx_resp.into_body(), 16384)
            .await
            .unwrap();
        let html = String::from_utf8_lossy(&idx_bytes);
        assert!(html.contains("test-secret"));
        assert!(html.contains("navigator.geolocation"));

        let loc_resp = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/location")
                    .header(header::AUTHORIZATION, "Bearer test-secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"lat":41.13,"lon":14.78}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(loc_resp.status(), StatusCode::OK);
        let loc_bytes = axum::body::to_bytes(loc_resp.into_body(), 4096)
            .await
            .unwrap();
        let loc_json: serde_json::Value = serde_json::from_slice(&loc_bytes).unwrap();
        assert_eq!(loc_json["ok"], true);
        assert_eq!(loc_json["lat"], 41.13);
    }
}
