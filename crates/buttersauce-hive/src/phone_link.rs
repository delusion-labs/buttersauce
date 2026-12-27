//! iPhone location link.
//!
//! iOS does not put CoreLocation on a Bluetooth advertisement. The Belkin
//! dongle, once the kernel enumerates it, is scanned with BlueZ. Coordinates
//! are accepted only from a BLE Location/Indoor Positioning characteristic or
//! from the phone page, which reads `navigator.geolocation` and POSTs here.

use std::net::Ipv4Addr;
use std::sync::Arc;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{ButtersauceEvent, BusTopic};
use buttersauce_omniscience::MeshRadar;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Html;
use axum::routing::{get, post};
use axum::{Json, Router};
use tracing::{info, warn};

use crate::location::{self, SharedLocation};
use crate::mobile;

#[derive(Clone)]
struct PhoneState {
    bb: Arc<Blackboard>,
    loc: SharedLocation,
    secret: String,
}

pub async fn run_phone_link(bb: Arc<Blackboard>, loc: SharedLocation) {
    let scan_bb = Arc::clone(&bb);
    let scan_loc = Arc::clone(&loc);
    tokio::spawn(async move { ble_scan_loop(scan_bb, scan_loc).await });

    // The page that iOS will allow is HTTPS, owned by buttersauce-phone.service.
    // This process must not bind :7856 as plain HTTP over the top of it.
    if std::env::var("BUTTERSAUCE_PHONE_PAGE").ok().as_deref() == Some("external") {
        info!("iPhone GPS page is buttersauce-phone.service on :7856");
        return;
    }

    let Some(ip) = house_lan_ip() else {
        warn!("phone link: no 192.168.x address to bind");
        return;
    };
    let addr = std::net::SocketAddr::from((ip, 7856));
    let state = PhoneState {
        bb,
        loc,
        secret: mobile::bus_secret(),
    };
    let app = Router::new()
        .route("/", get(page))
        .route("/location", post(post_location))
        .with_state(state);
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            warn!(error = %e, %addr, "phone link bind failed");
            return;
        }
    };
    info!(%addr, "iPhone location page ready");
    if let Err(e) = axum::serve(listener, app).await {
        warn!(error = %e, "phone link server ended");
    }
}

fn house_lan_ip() -> Option<Ipv4Addr> {
    let out = match buttersauce_sandbox::run("ip", &["-4", "-br", "addr"]) {
        Ok(o) if o.success => o,
        Ok(o) => {
            warn!(code = o.code, stderr = %o.stderr.trim(), "phone_link `ip -4 -br addr` exited non-zero");
            return None;
        }
        Err(err) => {
            warn!(%err, "phone_link failed running `ip -4 -br addr`");
            return None;
        }
    };
    let text = out.stdout.as_str();
    for line in text.lines() {
        if line.starts_with("docker") || line.starts_with("lo") || line.starts_with("wg") {
            continue;
        }
        for field in line.split_whitespace() {
            let ip = field.split('/').next()?;
            let Ok(v4) = ip.parse::<Ipv4Addr>() else {
                continue;
            };
            let o = v4.octets();
            if o[0] == 192 && o[1] == 168 {
                return Some(v4);
            }
        }
    }
    None
}

async fn page() -> Html<&'static str> {
    Html(
        r#"<!doctype html>
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>BUTTERSAUCE iPhone location</title>
<body style="font:16px sans-serif;background:#111;color:#eee;padding:16px">
<h1>Send this iPhone's GPS</h1>
<p>CoreLocation on this phone. Nothing is guessed.</p>
<input id="token" placeholder="bus token" style="width:100%;padding:8px" autocomplete="off">
<p><button id="go" style="padding:12px 16px">Allow and send location</button></p>
<pre id="out"></pre>
<script>
const $ = (id) => document.getElementById(id);
const key = "buttersauce_bus_secret";
$("token").value = localStorage.getItem(key) || new URLSearchParams(location.search).get("token") || "";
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
</body>"#,
    )
}

async fn post_location(
    State(state): State<PhoneState>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> (StatusCode, Json<serde_json::Value>) {
    if !bearer_ok(&state.secret, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "ok": false, "error": "unauthorized" })),
        );
    }
    let mut payload = body;
    if payload
        .get("source")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .is_empty()
        || payload.get("source").and_then(|v| v.as_str()) == Some("unknown")
    {
        payload["source"] = serde_json::json!("iphone");
    }
    if payload.get("accuracy_m").and_then(|v| v.as_f64()).is_none()
        && payload.get("accuracy").and_then(|v| v.as_f64()).is_none()
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "ok": false,
                "error": "refusing a fix with no accuracy"
            })),
        );
    }
    match location::parse_fix_payload(&payload) {
        Ok(fix) => {
            let path = location::default_store_path();
            match location::apply_fix(&state.loc, &path, fix).await {
                Ok(fix) => {
                    let status = location::status_json(Some(&fix));
                    state
                        .bb
                        .emit(ButtersauceEvent::SceneObservation {
                            ts: jiff::Timestamp::now(),
                            source: "iphone_location".into(),
                            detail: status.clone(),
                        })
                        .await;
                    (StatusCode::OK, Json(status))
                }
                Err(e) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({"ok": false, "error": e})),
                ),
            }
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"ok": false, "error": e})),
        ),
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn bearer_ok(secret: &str, headers: &HeaderMap) -> bool {
    let expected = secret.trim();
    if expected.is_empty() {
        return false;
    }
    let Some(raw) = headers.get(axum::http::header::AUTHORIZATION) else {
        return false;
    };
    let Ok(header_str) = raw.to_str() else {
        return false;
    };
    let Some(got) = header_str.strip_prefix("Bearer ") else {
        return false;
    };
    constant_time_eq(got.trim().as_bytes(), expected.as_bytes())
}

async fn ble_scan_loop(bb: Arc<Blackboard>, _loc: SharedLocation) {
    let mut missing_backoff_secs: u64 = 30;
    loop {
        let adapter_present = match std::fs::read_dir("/sys/class/bluetooth") {
            Ok(mut rd) => rd.next().is_some(),
            Err(err) => {
                tracing::debug!(%err, "bluetooth sysfs directory unavailable");
                false
            }
        };
        if !adapter_present {
            bb.emit(ButtersauceEvent::publish_topic(
                BusTopic::BtPhone,
                serde_json::json!({
                    "ok": false,
                    "adapter": false,
                    "error": "no HCI adapter in /sys/class/bluetooth. A scan is not run, and no coordinates are written.",
                }),
                Some("bt_phone".into()),
            ))
            .await;
            tokio::time::sleep(std::time::Duration::from_secs(missing_backoff_secs)).await;
            missing_backoff_secs = (missing_backoff_secs.saturating_mul(2)).min(300);
            continue;
        }
        missing_backoff_secs = 30;
        let scan = MeshRadar::ble_proximity_scan(6).await;
        bb.emit(ButtersauceEvent::publish_topic(
            BusTopic::BtPhone,
            scan,
            Some("bt_phone".into()),
        ))
        .await;
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::header::AUTHORIZATION;
    use axum::http::HeaderValue;

    #[test]
    fn bearer_ok_rejects_empty_secret_missing_header_and_wrong_token() {
        let mut h = HeaderMap::new();
        assert!(!bearer_ok("", &h));
        assert!(!bearer_ok("   ", &h));
        assert!(!bearer_ok("topsecret", &h));

        let val = match HeaderValue::from_str("Basic topsecret") {
            Ok(v) => v,
            Err(err) => panic!("invalid header value: {err}"),
        };
        h.insert(AUTHORIZATION, val);
        assert!(!bearer_ok("topsecret", &h));

        let wrong = match HeaderValue::from_str("Bearer wrongtoken") {
            Ok(v) => v,
            Err(err) => panic!("invalid header value: {err}"),
        };
        h.insert(AUTHORIZATION, wrong);
        assert!(!bearer_ok("topsecret", &h));

        let good = match HeaderValue::from_str("Bearer topsecret") {
            Ok(v) => v,
            Err(err) => panic!("invalid header value: {err}"),
        };
        h.insert(AUTHORIZATION, good);
        assert!(bearer_ok("topsecret", &h));
        assert!(!bearer_ok("   ", &h));
    }

    #[tokio::test]
    async fn post_location_rejects_unauthorized_and_missing_accuracy() {
        let state = PhoneState {
            bb: Arc::new(Blackboard::new(
                std::env::temp_dir().join("buttersauce-phone-link-test.sock"),
            )),
            loc: Arc::new(tokio::sync::RwLock::new(None)),
            secret: "secret-phone-token".into(),
        };

        let (st_unauth, Json(body_unauth)) = post_location(
            State(state.clone()),
            HeaderMap::new(),
            Json(serde_json::json!({ "lat": 41.1, "lon": 14.7, "accuracy_m": 10.0 })),
        )
        .await;
        assert_eq!(st_unauth, StatusCode::UNAUTHORIZED);
        assert_eq!(body_unauth.get("ok").and_then(|v| v.as_bool()), Some(false));

        let mut headers = HeaderMap::new();
        let auth_val = match HeaderValue::from_str("Bearer secret-phone-token") {
            Ok(v) => v,
            Err(err) => panic!("invalid header value: {err}"),
        };
        headers.insert(AUTHORIZATION, auth_val);

        let (st_no_acc, Json(body_no_acc)) = post_location(
            State(state),
            headers,
            Json(serde_json::json!({ "lat": 41.1, "lon": 14.7 })),
        )
        .await;
        assert_eq!(st_no_acc, StatusCode::BAD_REQUEST);
        assert_eq!(body_no_acc.get("ok").and_then(|v| v.as_bool()), Some(false));
    }
}
