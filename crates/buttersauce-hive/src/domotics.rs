//! Real Domotics Integration: Home Assistant REST + Native `rumqttc` MQTT Bridge.
//!
//! - Zero `docker exec` requirement.
//! - Long-Lived Access Token (`home_assistant`) and MQTT broker password (`mqtt_broker`)
//!   are stored strictly in `vault.rs` (Linux Secret Service or mode 0600 fallback) — never
//!   written to `settings_domotics.json` or returned to the UI.
//! - Mutating Home Assistant service calls (`lock`, `alarm_control_panel`, `switch`, `light`,
//!   `cover`, `climate`, `valve`, etc.) require explicit `"confirmed": true` approval (returning
//!   HTTP `409 approval_required` otherwise) so ambient/autonomous actions never unlock doors
//!   or toggle relays unapproved.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use rumqttc::{AsyncClient, Event, Incoming, MqttOptions, QoS};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const MUTATING_HA_DOMAINS: &[&str] = &[
    "lock",
    "alarm_control_panel",
    "switch",
    "light",
    "cover",
    "climate",
    "fan",
    "valve",
    "script",
    "automation",
    "siren",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomoticsConfig {
    pub ha_url: String,
    pub ha_enabled: bool,
    pub ha_allow_lan_http: bool,
    pub mqtt_host: String,
    pub mqtt_port: u16,
    pub mqtt_username: String,
    pub mqtt_tls: bool,
    pub mqtt_topics: Vec<String>,
    pub mqtt_enabled: bool,
}

impl Default for DomoticsConfig {
    fn default() -> Self {
        Self {
            ha_url: "http://127.0.0.1:8123".into(),
            ha_enabled: false,
            ha_allow_lan_http: true,
            mqtt_host: "127.0.0.1".into(),
            mqtt_port: 1883,
            mqtt_username: String::new(),
            mqtt_tls: false,
            mqtt_topics: vec!["zigbee2mqtt/#".into(), "homeassistant/#".into()],
            mqtt_enabled: false,
        }
    }
}

fn config_path() -> PathBuf {
    if let Ok(d) = std::env::var("BUTTERSAUCE_DATA_DIR") {
        if !d.trim().is_empty() {
            return PathBuf::from(d).join("settings_domotics.json");
        }
    }
    crate::config::default_repo_dir().join("data/settings_domotics.json")
}

pub fn load_config() -> DomoticsConfig {
    let p = config_path();
    match std::fs::read_to_string(&p) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        Err(_) => DomoticsConfig::default(),
    }
}

pub fn save_config(cfg: &DomoticsConfig) -> Result<(), String> {
    let p = config_path();
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir domotics config: {e}"))?;
    }
    let body = serde_json::to_string_pretty(cfg).map_err(|e| format!("serialize domotics: {e}"))?;
    std::fs::write(&p, body).map_err(|e| format!("write settings_domotics.json: {e}"))
}

pub async fn domotics_config_get() -> impl IntoResponse {
    let cfg = load_config();
    let ha_has_token = crate::vault::get_secret("home_assistant").await.is_some();
    let mqtt_has_password = crate::vault::get_secret("mqtt_broker").await.is_some();
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "config": cfg,
            "ha_has_token": ha_has_token,
            "mqtt_has_password": mqtt_has_password,
        })),
    )
}

pub async fn domotics_config_post(Json(body): Json<Value>) -> impl IntoResponse {
    let mut cfg = load_config();
    if let Some(v) = body.get("ha_url").and_then(Value::as_str) {
        cfg.ha_url = v.trim().trim_end_matches('/').to_string();
    }
    if let Some(v) = body.get("ha_enabled").and_then(Value::as_bool) {
        cfg.ha_enabled = v;
    }
    if let Some(v) = body.get("ha_allow_lan_http").and_then(Value::as_bool) {
        cfg.ha_allow_lan_http = v;
    }
    if let Some(v) = body.get("mqtt_host").and_then(Value::as_str) {
        cfg.mqtt_host = v.trim().to_string();
    }
    if let Some(v) = body.get("mqtt_port").and_then(Value::as_u64) {
        if let Ok(p) = u16::try_from(v) {
            cfg.mqtt_port = p;
        }
    }
    if let Some(v) = body.get("mqtt_username").and_then(Value::as_str) {
        cfg.mqtt_username = v.trim().to_string();
    }
    if let Some(v) = body.get("mqtt_tls").and_then(Value::as_bool) {
        cfg.mqtt_tls = v;
    }
    if let Some(v) = body.get("mqtt_enabled").and_then(Value::as_bool) {
        cfg.mqtt_enabled = v;
    }
    if let Some(arr) = body.get("mqtt_topics").and_then(Value::as_array) {
        cfg.mqtt_topics = arr
            .iter()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }

    if let Some(tok) = body
        .get("ha_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Err(e) = crate::vault::set_key("home_assistant", tok).await {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": format!("vault ha_token: {e}")})),
            );
        }
    }
    if let Some(pw) = body
        .get("mqtt_password")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Err(e) = crate::vault::set_key("mqtt_broker", pw).await {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": format!("vault mqtt_password: {e}")})),
            );
        }
    }

    if let Err(e) = save_config(&cfg) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": e})),
        );
    }
    let ha_has_token = crate::vault::get_secret("home_assistant").await.is_some();
    let mqtt_has_password = crate::vault::get_secret("mqtt_broker").await.is_some();
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "config": cfg,
            "ha_has_token": ha_has_token,
            "mqtt_has_password": mqtt_has_password,
        })),
    )
}

pub async fn ha_states_impl(
    ha_url: &str,
    token: Option<&str>,
    allow_lan_http: bool,
    local_only: bool,
) -> Result<Value, (StatusCode, String)> {
    let validation =
        crate::settings_api::validate_endpoint_url(ha_url, local_only, false, allow_lan_http)?;
    let base = ha_url.trim().trim_end_matches('/');
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .build()
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("http client: {e}"),
            )
        })?;

    let t0 = Instant::now();
    let mut req = client.get(format!("{base}/api/states"));
    if let Some(tok) = token.filter(|s| !s.trim().is_empty()) {
        req = req.bearer_auth(tok.trim());
    }
    let resp = req.send().await.map_err(|e| {
        let msg = crate::vault::scrub_secrets(
            &format!("Home Assistant /api/states failed: {e}"),
            token.map(|t| vec![t]).unwrap_or_default().as_slice(),
        );
        (StatusCode::BAD_GATEWAY, msg)
    })?;
    if !resp.status().is_success() {
        return Err((
            StatusCode::BAD_GATEWAY,
            format!("Home Assistant HTTP {}", resp.status()),
        ));
    }
    let raw_states: Vec<Value> = resp
        .json()
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("parse HA states: {e}")))?;

    let entities: Vec<Value> = raw_states
        .into_iter()
        .take(120)
        .map(|s| {
            let eid = s.get("entity_id").and_then(Value::as_str).unwrap_or("");
            let domain = eid.split('.').next().unwrap_or("unknown");
            let attrs = s.get("attributes");
            let friendly = attrs
                .and_then(|a| a.get("friendly_name"))
                .and_then(Value::as_str)
                .unwrap_or(eid);
            let unit = attrs
                .and_then(|a| a.get("unit_of_measurement"))
                .and_then(Value::as_str);
            json!({
                "entity_id": eid,
                "domain": domain,
                "friendly_name": friendly,
                "state": s.get("state").and_then(Value::as_str).unwrap_or("unknown"),
                "unit": unit,
                "last_changed": s.get("last_changed").and_then(Value::as_str),
                "requires_approval": MUTATING_HA_DOMAINS.contains(&domain),
            })
        })
        .collect();

    Ok(json!({
        "ok": true,
        "latency_ms": t0.elapsed().as_millis() as u64,
        "count": entities.len(),
        "entities": entities,
        "warning": validation.warning,
    }))
}

pub async fn ha_states_post(Json(body): Json<Value>) -> impl IntoResponse {
    let cfg = load_config();
    let ha_url = body
        .get("ha_url")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(cfg.ha_url.as_str());
    let allow_lan = body
        .get("ha_allow_lan_http")
        .and_then(Value::as_bool)
        .unwrap_or(cfg.ha_allow_lan_http);
    let inline_tok = body
        .get("ha_token")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(String::from);
    let tok = match inline_tok {
        Some(t) => Some(t),
        None => crate::vault::get_secret("home_assistant").await,
    };

    match ha_states_impl(
        ha_url,
        tok.as_deref(),
        allow_lan,
        crate::settings_api::is_local_only_active(),
    )
    .await
    {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((status, msg)) => (status, Json(json!({"ok": false, "error": msg}))),
    }
}

pub struct HaServiceCall<'a> {
    pub ha_url: &'a str,
    pub token: Option<&'a str>,
    pub domain: &'a str,
    pub service: &'a str,
    pub entity_id: &'a str,
    pub confirmed: bool,
    pub allow_lan_http: bool,
    pub local_only: bool,
}

pub async fn ha_service_impl(call: HaServiceCall<'_>) -> Result<Value, (StatusCode, Value)> {
    let HaServiceCall {
        ha_url,
        token,
        domain,
        service,
        entity_id,
        confirmed,
        allow_lan_http,
        local_only,
    } = call;
    let dom = domain.trim().to_ascii_lowercase();
    let svc = service.trim().to_ascii_lowercase();
    if dom.is_empty()
        || svc.is_empty()
        || !dom.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        || !svc.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err((
            StatusCode::BAD_REQUEST,
            json!({"ok": false, "error": "invalid Home Assistant domain or service"}),
        ));
    }

    if MUTATING_HA_DOMAINS.contains(&dom.as_str()) && !confirmed {
        return Err((
            StatusCode::CONFLICT,
            json!({
                "ok": false,
                "approval_required": true,
                "domain": dom,
                "service": svc,
                "entity_id": entity_id,
                "prompt": format!("Confirm Home Assistant action {dom}.{svc} on {entity_id}?"),
            }),
        ));
    }

    if let Err((st, msg)) =
        crate::settings_api::validate_endpoint_url(ha_url, local_only, false, allow_lan_http)
    {
        return Err((st, json!({"ok": false, "error": msg})));
    }

    let base = ha_url.trim().trim_end_matches('/');
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .build()
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"ok": false, "error": e.to_string()}),
            )
        })?;

    let mut req = client
        .post(format!("{base}/api/services/{dom}/{svc}"))
        .json(&json!({ "entity_id": entity_id }));
    if let Some(tok) = token.filter(|s| !s.trim().is_empty()) {
        req = req.bearer_auth(tok.trim());
    }
    let resp = req.send().await.map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            json!({"ok": false, "error": format!("HA service call failed: {e}")}),
        )
    })?;
    if !resp.status().is_success() {
        return Err((
            StatusCode::BAD_GATEWAY,
            json!({"ok": false, "error": format!("HA service HTTP {}", resp.status())}),
        ));
    }
    Ok(json!({
        "ok": true,
        "domain": dom,
        "service": svc,
        "entity_id": entity_id,
        "confirmed": confirmed,
    }))
}

pub async fn ha_service_post(Json(body): Json<Value>) -> impl IntoResponse {
    let cfg = load_config();
    let ha_url = body
        .get("ha_url")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(cfg.ha_url.as_str());
    let domain = body.get("domain").and_then(Value::as_str).unwrap_or("");
    let service = body.get("service").and_then(Value::as_str).unwrap_or("");
    let entity_id = body.get("entity_id").and_then(Value::as_str).unwrap_or("");
    let confirmed = body
        .get("confirmed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let tok = crate::vault::get_secret("home_assistant").await;

    match ha_service_impl(HaServiceCall {
        ha_url,
        token: tok.as_deref(),
        domain,
        service,
        entity_id,
        confirmed,
        allow_lan_http: cfg.ha_allow_lan_http,
        local_only: crate::settings_api::is_local_only_active(),
    })
    .await
    {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((status, val)) => (status, Json(val)),
    }
}

/// Native `rumqttc` MQTT broker probe (zero `docker exec`).
pub async fn mqtt_probe_impl(
    host: &str,
    port: u16,
    username: &str,
    password: Option<&str>,
    topic: &str,
) -> Result<Value, (StatusCode, String)> {
    let h = host.trim();
    if h.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "MQTT broker host is required".into(),
        ));
    }
    let t0 = Instant::now();
    let client_id = format!(
        "buttersauce-probe-{}",
        &uuid::Uuid::new_v4().to_string()[..8]
    );
    let mut opts = MqttOptions::new(client_id, h, port);
    opts.set_keep_alive(Duration::from_secs(5));
    if !username.trim().is_empty() {
        opts.set_credentials(username.trim(), password.unwrap_or(""));
    }

    let (client, mut eventloop) = AsyncClient::new(opts, 16);
    let sub_topic = if topic.trim().is_empty() {
        "zigbee2mqtt/#"
    } else {
        topic.trim()
    };

    let mut connected = false;
    let mut messages: Vec<Value> = Vec::new();
    let deadline = Instant::now() + Duration::from_millis(1200);

    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break;
        }
        match tokio::time::timeout(rem, eventloop.poll()).await {
            Ok(Ok(Event::Incoming(Incoming::ConnAck(_)))) => {
                connected = true;
                if let Err(err) = client.subscribe(sub_topic, QoS::AtMostOnce).await {
                    tracing::warn!(%err, "mqtt probe subscribe error");
                }
            }
            Ok(Ok(Event::Incoming(Incoming::Publish(p)))) => {
                let payload_str = String::from_utf8_lossy(&p.payload)
                    .chars()
                    .take(240)
                    .collect::<String>();
                messages.push(json!({
                    "topic": p.topic,
                    "payload": payload_str,
                    "retain": p.retain,
                }));
                if messages.len() >= 10 {
                    break;
                }
            }
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                if connected {
                    break;
                }
                return Err((
                    StatusCode::BAD_GATEWAY,
                    format!("MQTT connection to {h}:{port} failed: {e}"),
                ));
            }
            Err(_) => break, // bounded capture window elapsed
        }
    }

    if let Err(err) = client.disconnect().await {
        tracing::debug!(%err, "mqtt probe disconnect");
    }

    if !connected {
        return Err((
            StatusCode::BAD_GATEWAY,
            format!("MQTT broker {h}:{port} did not acknowledge ConnAck within 1.2s"),
        ));
    }

    Ok(json!({
        "ok": true,
        "connected": true,
        "broker": format!("{h}:{port}"),
        "topic": sub_topic,
        "latency_ms": t0.elapsed().as_millis() as u64,
        "message_count": messages.len(),
        "messages": messages,
    }))
}

pub async fn mqtt_probe_post(Json(body): Json<Value>) -> impl IntoResponse {
    let cfg = load_config();
    let host = body
        .get("mqtt_host")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(cfg.mqtt_host.as_str());
    let port = body
        .get("mqtt_port")
        .and_then(Value::as_u64)
        .and_then(|v| u16::try_from(v).ok())
        .unwrap_or(cfg.mqtt_port);
    let user = body
        .get("mqtt_username")
        .and_then(Value::as_str)
        .unwrap_or(cfg.mqtt_username.as_str());
    let topic = body
        .get("topic")
        .and_then(Value::as_str)
        .unwrap_or_else(|| {
            cfg.mqtt_topics
                .first()
                .map(String::as_str)
                .unwrap_or("zigbee2mqtt/#")
        });
    let pw = crate::vault::get_secret("mqtt_broker").await;

    match mqtt_probe_impl(host, port, user, pw.as_deref(), topic).await {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err((status, msg)) => (status, Json(json!({"ok": false, "error": msg}))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::{get, post};
    use axum::Router;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn ha_states_and_approval_gated_service_and_native_mqtt_probe() {
        // 1. Local loopback Home Assistant test server
        let app = Router::new()
            .route(
                "/api/states",
                get(|| async {
                    Json(json!([
                        {
                            "entity_id": "sensor.living_room_temperature",
                            "state": "21.4",
                            "attributes": { "friendly_name": "Living Room Temp", "unit_of_measurement": "°C" }
                        },
                        {
                            "entity_id": "lock.front_door",
                            "state": "locked",
                            "attributes": { "friendly_name": "Front Door Lock" }
                        }
                    ]))
                }),
            )
            .route(
                "/api/services/lock/unlock",
                post(|| async { Json(json!([])) }),
            );
        let ha_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ha_addr = ha_listener.local_addr().unwrap();
        let ha_srv = tokio::spawn(async move {
            axum::serve(ha_listener, app).await.unwrap();
        });
        let ha_url = format!("http://{ha_addr}");

        let states = ha_states_impl(&ha_url, Some("ha-test-tok"), true, false)
            .await
            .expect("HA states should succeed");
        assert_eq!(states["count"], 2);
        assert_eq!(states["entities"][0]["friendly_name"], "Living Room Temp");
        assert_eq!(states["entities"][1]["requires_approval"], true);

        // Unconfirmed lock.unlock MUST return 409 approval_required
        let unconf = ha_service_impl(HaServiceCall {
            ha_url: &ha_url,
            token: Some("ha-test-tok"),
            domain: "lock",
            service: "unlock",
            entity_id: "lock.front_door",
            confirmed: false,
            allow_lan_http: true,
            local_only: false,
        })
        .await;
        let (st, val) = unconf.expect_err("unconfirmed lock.unlock must block");
        assert_eq!(st, StatusCode::CONFLICT);
        assert_eq!(val["approval_required"], true);

        // Confirmed lock.unlock succeeds
        let conf = ha_service_impl(HaServiceCall {
            ha_url: &ha_url,
            token: Some("ha-test-tok"),
            domain: "lock",
            service: "unlock",
            entity_id: "lock.front_door",
            confirmed: true,
            allow_lan_http: true,
            local_only: false,
        })
        .await
        .expect("confirmed lock.unlock succeeds");
        assert_eq!(conf["ok"], true);
        ha_srv.abort();

        // 2. Local loopback MQTT v3.1.1 ConnAck TCP listener (proves native rumqttc, zero docker exec)
        let mqtt_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mqtt_addr = mqtt_listener.local_addr().unwrap();
        let mqtt_srv = tokio::spawn(async move {
            if let Ok((mut sock, _)) = mqtt_listener.accept().await {
                let mut buf = [0u8; 256];
                let _ = sock.read(&mut buf).await;
                // MQTT v3.1.1 CONNACK (0x20, len=2, flags=0, rc=0)
                let _ = sock.write_all(&[0x20, 0x02, 0x00, 0x00]).await;
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        });

        let probe = mqtt_probe_impl("127.0.0.1", mqtt_addr.port(), "", None, "zigbee2mqtt/#")
            .await
            .expect("native rumqttc probe should receive ConnAck");
        assert_eq!(probe["connected"], true);
        mqtt_srv.abort();
    }
}
