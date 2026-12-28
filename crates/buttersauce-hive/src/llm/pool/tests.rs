use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};

use super::gate::{model_size_from_tags, required_vram_bytes, LocalInferenceGate};
use super::*;

type RecordedCalls = Arc<Mutex<Vec<(String, Value)>>>;

#[tokio::test]
async fn local_gate_serializes_requests_and_rejects_throttle_transitions() {
    let gate = Arc::new(LocalInferenceGate::new());
    let active = gate.acquire().await.unwrap();
    assert!(gate.try_acquire().is_err());
    let waiting_gate = Arc::clone(&gate);
    let waiting = tokio::spawn(async move {
        match waiting_gate.acquire().await {
            Ok(permit) => {
                drop(permit);
                Ok(())
            }
            Err(error) => Err(error),
        }
    });
    tokio::task::yield_now().await;
    let _transition = gate.transitions.lock().await;
    assert_eq!(
        gate.update_reason(GpuThrottleReason::Awareness, true),
        (false, true)
    );
    drop(active);
    assert!(waiting.await.unwrap().is_err());
    assert!(gate.acquire().await.is_err());
    assert_eq!(
        gate.update_reason(GpuThrottleReason::GpuGuard, true),
        (true, true)
    );
    assert_eq!(
        gate.update_reason(GpuThrottleReason::Awareness, false),
        (true, true)
    );
    assert!(gate.acquire().await.is_err());
    assert_eq!(
        gate.update_reason(GpuThrottleReason::GpuGuard, false),
        (true, false)
    );
    assert!(gate.acquire().await.is_ok());
}

#[test]
fn model_vram_budget_has_context_headroom_and_checks_overflow() {
    assert_eq!(
        required_vram_bytes(2 * 1024 * 1024 * 1024).unwrap(),
        2_415_919_104
    );
    assert!(required_vram_bytes(u64::MAX).is_err());
    // 9 GiB weight + 256 MiB KV + the 1 GiB reserve inside can_load_model
    // still fits a 12 GiB card. The old quarter-weight pad did not.
    let weight = 9 * 1024 * 1024 * 1024;
    let required = required_vram_bytes(weight).unwrap_or(0);
    let reserve = 1024 * 1024 * 1024;
    let card = 12 * 1024 * 1024 * 1024;
    assert_eq!(required, weight + 256 * 1024 * 1024);
    assert!(required + reserve <= card);
}

#[test]
fn model_size_requires_a_matching_installed_ollama_tag() {
    let tags = json!({
        "models": [
            {"name": "nomic-embed-text:latest", "size": 1_000_000_000}
        ]
    });
    assert_eq!(
        model_size_from_tags(&tags, "nomic-embed-text").unwrap(),
        1_000_000_000
    );
    assert!(model_size_from_tags(&tags, "qwen2.5:14b").is_err());
}

#[test]
fn permanent_http_errors_trip_extended_circuit_breaker() {
    let ep = ProviderEndpoint::from_spec(EndpointSpec {
        name: "test-or",
        base_url: "http://127.0.0.1:9999/v1",
        api_key: None,
        model: "test-model",
        tier: Tier::FastVoice,
        is_local_gpu: false,
        openai_compat: true,
        priority: 1,
    });
    assert!(ep.is_available(false));
    ep.trigger_http_cooldown(404);
    assert!(!ep.is_available(false));
}

#[test]
fn ewma_ttft_ms_tracks_first_sample_and_smooths_updates() {
    let ep = ProviderEndpoint::from_spec(EndpointSpec {
        name: "test-ewma",
        base_url: "http://127.0.0.1:9999/v1",
        api_key: None,
        model: "test-model",
        tier: Tier::FastVoice,
        is_local_gpu: false,
        openai_compat: true,
        priority: 1,
    });
    assert_eq!(ep.ewma_ttft_ms(), 0);
    ep.record_ttft_ms(400);
    assert_eq!(ep.ewma_ttft_ms(), 400);
    ep.record_ttft_ms(800);
    assert_eq!(ep.ewma_ttft_ms(), 500);
}

#[test]
fn compute_ollama_keep_alive_adapts_to_vram_and_throttle() {
    const MIB: u64 = 1024 * 1024;
    assert_eq!(
        compute_ollama_keep_alive(true, Some(8192 * MIB), false),
        json!(0)
    );
    assert_eq!(compute_ollama_keep_alive(false, None, false), json!(0));
    assert_eq!(
        compute_ollama_keep_alive(false, Some(1024 * MIB), false),
        json!(0)
    );
    assert_eq!(
        compute_ollama_keep_alive(false, Some(2048 * MIB), false),
        json!("90s")
    );
    assert_eq!(
        compute_ollama_keep_alive(false, Some(2048 * MIB), true),
        json!("10m")
    );
    assert_eq!(
        compute_ollama_keep_alive(false, Some(4096 * MIB), false),
        json!("5m")
    );
}

#[test]
fn estimate_cost_usd_uses_models_config_and_zero_for_local() {
    let local_cost = estimate_cost_usd("qwen2.5:14b", 10_000, 2_000, None);
    assert_eq!(local_cost, 0.0);

    let cloud_cost = estimate_cost_usd("anthropic/claude-3.5-haiku", 1_000_000, 500_000, None);
    assert!((cloud_cost - 2.80).abs() < 1e-6, "got {cloud_cost}");
}

#[test]
fn provider_pool_builds_endpoints_from_models_toml() {
    let cfg =
        crate::hive::config::ModelsConfig::load(&crate::hive::config::ModelsConfig::default_path())
            .expect("load models.toml");
    let pool = ProviderPool::from_models_config(&cfg);
    let snap = pool.snapshot();
    let eps = snap["endpoints"].as_array().expect("endpoints array");
    assert!(
        eps.iter().any(|m| {
            m["name"] == "ollama-qwen14b"
                && m["tier"] == "DeepReasoning"
                && m["local_gpu"] == true
                && m.get("ewma_ttft_ms").is_some()
        }),
        "expected ollama-qwen14b in pool from models.toml: {snap:?}"
    );
    assert!(
        eps.iter().any(|m| {
            m["name"] == "ollama-embed" && m["tier"] == "Embedding" && m["local_gpu"] == true
        }),
        "expected ollama-embed in pool from models.toml: {snap:?}"
    );
}

#[tokio::test]
async fn prewarm_respects_throttle_low_vram_cooldown_and_hits_ollama_endpoints() {
    let seen: RecordedCalls = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route(
            "/api/embed",
            post(
                |State(log): State<RecordedCalls>, Json(body): Json<Value>| async move {
                    log.lock().unwrap().push(("embed".into(), body));
                    Json(json!({"embeddings": []}))
                },
            ),
        )
        .route(
            "/api/generate",
            post(
                |State(log): State<RecordedCalls>, Json(body): Json<Value>| async move {
                    log.lock().unwrap().push(("generate".into(), body));
                    Json(json!({"done": true}))
                },
            ),
        )
        .with_state(Arc::clone(&seen));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let base = format!("http://{addr}");
    let v1 = format!("{base}/v1");
    let pool = ProviderPool {
        client: reqwest::Client::new(),
        endpoints: vec![
            Arc::new(ProviderEndpoint::from_spec(EndpointSpec {
                name: "ollama-embed",
                base_url: &base,
                api_key: None,
                model: "nomic-embed-text",
                tier: Tier::Embedding,
                is_local_gpu: true,
                openai_compat: false,
                priority: 1,
            })),
            Arc::new(ProviderEndpoint::from_spec(EndpointSpec {
                name: "ollama-hermes3",
                base_url: &v1,
                api_key: None,
                model: "hermes3:latest",
                tier: Tier::FastVoice,
                is_local_gpu: true,
                openai_compat: true,
                priority: 1,
            })),
        ],
        stream_cancel: AtomicBool::new(false),
        dynamic_overrides: std::sync::RwLock::new(Vec::new()),
        last_prewarm_epoch_s: AtomicU64::new(0),
    };

    const MIB: u64 = 1024 * 1024;
    let low = pool
        .prewarm_endpoints_with_headroom(Some(1024 * MIB), 20)
        .await;
    assert_eq!(
        low.skipped_reason.as_deref(),
        Some("insufficient_vram_headroom")
    );
    assert!(low.warmed_models.is_empty());

    let ok = pool
        .prewarm_endpoints_with_headroom(Some(6144 * MIB), 20)
        .await;
    assert_eq!(ok.skipped_reason, None);
    assert_eq!(
        ok.warmed_models,
        vec!["nomic-embed-text".to_string(), "hermes3:latest".to_string()]
    );

    let cd = pool
        .prewarm_endpoints_with_headroom(Some(6144 * MIB), 20)
        .await;
    assert_eq!(cd.skipped_reason.as_deref(), Some("cooldown"));

    {
        let calls = seen.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].0, "embed");
        assert_eq!(calls[0].1["model"], "nomic-embed-text");
        assert_eq!(calls[1].0, "generate");
        assert_eq!(calls[1].1["model"], "hermes3:latest");
    }

    srv.abort();
}

#[tokio::test]
async fn anthropic_2026_10_21_strips_temperature_top_p_top_k() {
    use axum::{http::HeaderMap, routing::post, Json, Router};
    use std::sync::Mutex;

    type CapturedReqs = Arc<Mutex<Vec<(Option<String>, serde_json::Value)>>>;
    let captured: CapturedReqs = Arc::new(Mutex::new(Vec::new()));
    let cap_clone = Arc::clone(&captured);

    let app = Router::new().route(
        "/v1/chat/completions",
        post(
            move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                let cap = Arc::clone(&cap_clone);
                async move {
                    let ver = headers
                        .get("anthropic-version")
                        .and_then(|v| v.to_str().ok())
                        .map(String::from);
                    cap.lock().unwrap().push((ver, body));
                    Json(serde_json::json!({
                        "choices": [{"message": {"content": "ok-anthropic"}}],
                        "usage": {"prompt_tokens": 5, "completion_tokens": 2}
                    }))
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let base_v1 = format!("http://{addr}/v1");
    let ep = Arc::new(ProviderEndpoint::from_spec(EndpointSpec {
        name: "anthropic-direct",
        base_url: &base_v1,
        api_key: Some("test-anthropic-key".into()),
        model: "claude-sonnet-5-5",
        tier: Tier::FastVoice,
        is_local_gpu: false,
        openai_compat: true,
        priority: 1,
    }));
    let pool = ProviderPool {
        client: reqwest::Client::new(),
        endpoints: vec![ep],
        dynamic_overrides: std::sync::RwLock::new(Vec::new()),
        stream_cancel: AtomicBool::new(false),
        last_prewarm_epoch_s: AtomicU64::new(0),
    };

    let res = pool
        .chat(Tier::FastVoice, "ping", Some("sys"), 32, false)
        .await
        .expect("anthropic chat succeeds");
    assert_eq!(res.text, "ok-anthropic");

    let seen = captured.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0.as_deref(), Some("2026-10-21"));
    assert!(
        seen[0].1.get("temperature").is_none(),
        "temperature must be stripped under anthropic-version 2026-10-21"
    );
    assert!(seen[0].1.get("top_p").is_none());
    assert!(seen[0].1.get("top_k").is_none());
    srv.abort();
}

#[tokio::test]
async fn provider_pool_hot_reloads_role_route_without_restart() {
    use axum::{routing::post, Json, Router};
    use std::sync::Mutex;

    let seen_models: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sm_clone = Arc::clone(&seen_models);

    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<serde_json::Value>| {
            let sm = Arc::clone(&sm_clone);
            async move {
                let m = body
                    .get("model")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                sm.lock().unwrap().push(m.clone());
                Json(serde_json::json!({
                    "choices": [{"message": {"content": format!("routed:{m}")}}],
                    "usage": {"prompt_tokens": 4, "completion_tokens": 2}
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    // Start pool with ZERO endpoints, then hot-reload a new role route without restart
    let pool = ProviderPool {
        client: reqwest::Client::new(),
        endpoints: Vec::new(),
        dynamic_overrides: std::sync::RwLock::new(Vec::new()),
        stream_cancel: AtomicBool::new(false),
        last_prewarm_epoch_s: AtomicU64::new(0),
    };

    let cfg = crate::settings_api::ModelsSettingsFile {
        providers: vec![crate::settings_api::ProviderPresetConfig {
            id: "hot-custom".into(),
            label: "Hot Custom".into(),
            kind: "openai_compat".into(),
            base_url: format!("http://{addr}"),
            anthropic_version: None,
            enabled: true,
        }],
        roles: crate::settings_api::RoleRoutingConfig {
            worker: "hot-custom:worker-v2".into(),
            planner_critic: "hot-custom:planner-v2".into(),
            fast_voice: "hot-custom:fast-v2".into(),
            vision: String::new(),
            embeddings: String::new(),
        },
        onboarded_models: true,
    };

    pool.reload_from_settings(&cfg).await;
    let res = pool
        .chat(Tier::FastVoice, "hello hot reload", None, 32, false)
        .await
        .expect("hot-reloaded endpoint responds immediately");
    assert_eq!(res.text, "routed:fast-v2");
    assert_eq!(res.model, "fast-v2");
    assert_eq!(seen_models.lock().unwrap().as_slice(), &["fast-v2"]);
    srv.abort();
}

#[test]
fn qwen14_requires_post_load_vram_floor() {
    // Desktop already occupies ~1.3 GiB on this 12 GiB card, so a cold 9.5 GiB
    // load would drop free VRAM under the 1.5 GiB gpu_guard floor.
    assert!(!super::transport::qwen14_fits_sample(10_900, 1_350, 12_288));
    assert!(!super::transport::qwen14_fits_sample(1_100, 11_200, 12_288));
    assert!(super::transport::qwen14_fits_sample(12_000, 400, 24_576));
    assert!(super::transport::qwen14_fits_sample(2_000, 10_200, 12_288));
}
