//! Hive HTTP gateway — SSE + live GPS + iPhone Air mobile command surface.
//! Binds 0.0.0.0:7855 (or BUTTERSAUCE_SSE_BIND). API routes require Bearer BUTTERSAUCE_BUS_SECRET.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{ButtersauceEvent, BusTopic};
use tracing::info;

use crate::context::SharedSnapshot;
use crate::llm::ProviderPool;
use crate::location::SharedLocation;
use crate::memory::MemoryStore;
use crate::mobile::{self, MobileState};

pub struct BridgeDeps {
    pub bb: Arc<Blackboard>,
    pub loc: SharedLocation,
    pub pool: Arc<ProviderPool>,
    pub snap: SharedSnapshot,
    pub memory: Option<Arc<MemoryStore>>,
    pub semantic_db: PathBuf,
}

pub async fn run_sse_bridge(bind: SocketAddr, deps: BridgeDeps) {
    let secret = mobile::bus_secret();
    if secret.is_empty() {
        tracing::error!("BUTTERSAUCE_BUS_SECRET empty — HTTP API will return 503 on authed routes");
    }

    let (tx, _) = tokio::sync::broadcast::channel::<String>(256);
    {
        let bb2 = Arc::clone(&deps.bb);
        let tx2 = tx.clone();
        tokio::spawn(async move {
            let mut rx = bb2.subscribe();
            while let Ok(ev) = rx.recv().await {
                if let Ok(s) = serde_json::to_string(&ev) {
                    let _ = tx2.send(s);
                }
            }
        });
    }

    let state = MobileState {
        bb: Arc::clone(&deps.bb),
        loc: Arc::clone(&deps.loc),
        pool: Arc::clone(&deps.pool),
        snap: Arc::clone(&deps.snap),
        memory: deps.memory.clone(),
        semantic_db: deps.semantic_db.clone(),
        bus_secret: secret,
        sse_tx: tx,
    };

    let allowed_origins = [
        axum::http::HeaderValue::from_static("tauri://localhost"),
        axum::http::HeaderValue::from_static("http://tauri.localhost"),
        axum::http::HeaderValue::from_static("https://tauri.localhost"),
        axum::http::HeaderValue::from_static("http://127.0.0.1:1420"),
        axum::http::HeaderValue::from_static("http://localhost:1420"),
    ];
    let cors = tower_http::cors::CorsLayer::new()
        .allow_origin(allowed_origins)
        .allow_methods([
            axum::http::Method::GET,
            axum::http::Method::POST,
            axum::http::Method::OPTIONS,
        ])
        .allow_headers([
            axum::http::header::AUTHORIZATION,
            axum::http::header::CONTENT_TYPE,
        ]);
    let app = mobile::router(state).layer(cors);

    info!(%bind, "BUTTERSAUCE HTTP gateway (SSE + /mobile + /api/mobile/* + /location)");
    let listener = match tokio::net::TcpListener::bind(bind).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!(error = %e, %bind, "HTTP bind failed");
            return;
        }
    };
    // Announce for Shortcuts / PWA docs
    deps.bb
        .emit(ButtersauceEvent::publish_topic(
            BusTopic::MobileGatewayOnline,
            serde_json::json!({
                "bind": bind.to_string(),
                "pwa": format!("http://{bind}/mobile"),
                "ask": format!("http://{bind}/api/mobile/ask"),
                "auth": "Bearer BUTTERSAUCE_BUS_SECRET",
            }),
            Some("bridge".into()),
        ))
        .await;

    if let Err(e) = axum::serve(listener, app).await {
        tracing::error!(error = %e, "HTTP serve ended");
    }
}
