//! Live GPS origin for geo-find + sky.
//!
//! Ingest: `location_update` on buttersauce.sock, HTTP POST /location (browser / iPhone Shortcut),
//! optional gpsd TPV when gpsd is listening. Persist last fix; geo/sky use LIVE when fresh.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use buttersauce_blackboard::Blackboard;
use buttersauce_events::ButtersauceEvent;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::RwLock;
use tracing::{info, warn};

/// Fresh fix window — a fix older than this stays stale. It is never replaced with a city.
pub const FRESH_SECS: u64 = 180;

fn planted_constant(lat: f64, lon: f64) -> bool {
    (lat - 41.1307).abs() < 1e-6 && (lon - 14.77816).abs() < 1e-6
}

fn sensor_source(source: &str) -> bool {
    matches!(
        source,
        "gpsd"
            | "geoclue"
            | "beacondb"
            | "browser"
            | "iphone"
            | "iphone-air"
            | "iphone-ble"
            | "mobile"
            | "ctl"
            | "webhook"
    )
}

pub fn accept_fix(fix: &LiveFix) -> Result<(), String> {
    if planted_constant(fix.lat, fix.lon) && fix.accuracy_m.is_none() {
        return Err("refusing planted coordinate with no accuracy".into());
    }
    if !sensor_source(&fix.source) {
        return Err(format!("refusing fix from source {}", fix.source));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LiveFix {
    pub lat: f64,
    pub lon: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accuracy_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub altitude_m: Option<f64>,
    /// browser | iphone | gpsd | ctl | webhook | unknown
    pub source: String,
    /// Unix epoch seconds when the fix was taken (device time if provided).
    pub ts_unix: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OriginKind {
    Live,
    Stale,
}

#[derive(Debug, Clone, Serialize)]
pub struct NavOrigin {
    pub lat: f64,
    pub lon: f64,
    pub kind: OriginKind,
    pub age_secs: Option<u64>,
    pub accuracy_m: Option<f64>,
    pub source: Option<String>,
    pub label: String,
    /// Honest speak line for TTS / HUD.
    pub speak: String,
}

impl NavOrigin {}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn default_store_path() -> PathBuf {
    crate::config::default_repo_dir().join("data/location/last_fix.json")
}

pub fn fresh_secs() -> u64 {
    std::env::var("BUTTERSAUCE_GPS_FRESH_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(FRESH_SECS)
        .clamp(60, 600)
}

pub type SharedLocation = Arc<RwLock<Option<LiveFix>>>;

pub fn shared_empty() -> SharedLocation {
    Arc::new(RwLock::new(None))
}

pub fn load_from_disk(path: &Path) -> Option<LiveFix> {
    let raw = std::fs::read_to_string(path).ok()?;
    let fix: LiveFix = serde_json::from_str(&raw).ok()?;
    if accept_fix(&fix).is_err() {
        let _ = std::fs::remove_file(path);
        return None;
    }
    Some(fix)
}

pub fn save_to_disk(path: &Path, fix: &LiveFix) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let raw = serde_json::to_string_pretty(fix).map_err(|e| e.to_string())?;
    std::fs::write(path, raw).map_err(|e| e.to_string())
}

pub fn parse_fix_payload(payload: &serde_json::Value) -> Result<LiveFix, String> {
    let lat = payload
        .get("lat")
        .or_else(|| payload.get("latitude"))
        .and_then(|v| v.as_f64())
        .ok_or_else(|| "missing lat".to_string())?;
    let lon = payload
        .get("lon")
        .or_else(|| payload.get("longitude"))
        .or_else(|| payload.get("lng"))
        .and_then(|v| v.as_f64())
        .ok_or_else(|| "missing lon".to_string())?;
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err("lat/lon out of range".into());
    }
    let accuracy_m = payload
        .get("accuracy_m")
        .or_else(|| payload.get("accuracy"))
        .and_then(|v| v.as_f64());
    let altitude_m = payload
        .get("altitude_m")
        .or_else(|| payload.get("altitude"))
        .and_then(|v| v.as_f64());
    let source = payload
        .get("source")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let ts_unix = payload
        .get("ts_unix")
        .or_else(|| payload.get("ts"))
        .and_then(|v| v.as_u64())
        .or_else(|| {
            payload
                .get("timestamp")
                .and_then(|v| v.as_f64())
                .map(|ms| (ms / 1000.0) as u64)
        })
        .unwrap_or_else(now_unix);
    let label = payload
        .get("label")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let fix = LiveFix {
        lat,
        lon,
        accuracy_m,
        altitude_m,
        source,
        ts_unix,
        label,
    };
    accept_fix(&fix)?;
    Ok(fix)
}

pub fn origin_from_fix(fix: Option<&LiveFix>, fresh: u64) -> Option<NavOrigin> {
    let fix = fix?;
    if accept_fix(fix).is_err() {
        return None;
    }
    let age = now_unix().saturating_sub(fix.ts_unix);
    let label = fix.label.clone().unwrap_or_else(|| {
        format!(
            "{} · {}",
            fix.source,
            if age <= fresh { "live" } else { "stale" }
        )
    });
    let acc = fix
        .accuracy_m
        .map(|a| format!(" ±{a:.0}m"))
        .unwrap_or_default();
    if age <= fresh {
        Some(NavOrigin {
            lat: fix.lat,
            lon: fix.lon,
            kind: OriginKind::Live,
            age_secs: Some(age),
            accuracy_m: fix.accuracy_m,
            source: Some(fix.source.clone()),
            label,
            speak: format!("Fix from {}{acc}, age {age} seconds.", fix.source),
        })
    } else {
        Some(NavOrigin {
            lat: fix.lat,
            lon: fix.lon,
            kind: OriginKind::Stale,
            age_secs: Some(age),
            accuracy_m: fix.accuracy_m,
            source: Some(fix.source.clone()),
            label,
            speak: format!(
                "Last {} fix is stale ({age} seconds). I am not substituting a city.",
                fix.source
            ),
        })
    }
}

pub fn fresh_origin_from_fix(fix: Option<&LiveFix>, fresh: u64) -> Option<NavOrigin> {
    origin_from_fix(fix, fresh).filter(|origin| origin.kind == OriginKind::Live)
}

pub async fn apply_fix(
    store: &SharedLocation,
    path: &Path,
    fix: LiveFix,
) -> Result<LiveFix, String> {
    save_to_disk(path, &fix)?;
    *store.write().await = Some(fix.clone());
    Ok(fix)
}

pub fn status_json(fix: Option<&LiveFix>) -> serde_json::Value {
    let origin = origin_from_fix(fix, fresh_secs());
    serde_json::json!({
        "ok": true,
        "fresh_secs": fresh_secs(),
        "fix": fix.filter(|f| accept_fix(f).is_ok()),
        "origin": origin,
        "has_live": origin.as_ref().is_some_and(|o| o.kind == OriginKind::Live),
        "speak": origin.as_ref().map(|o| o.speak.clone()).unwrap_or_else(|| {
            if std::fs::read_dir("/sys/class/bluetooth").ok().and_then(|mut d| d.next()).is_some() {
                "No GNSS fix. A Bluetooth adapter is up. A scan is not a position. I will not invent coordinates.".into()
            } else {
                "No GNSS fix. No Bluetooth HCI adapter is present. I will not invent coordinates.".into()
            }
        }),
    })
}

/// Worker: ingest location_update / location_get; optional gpsd poll.
pub async fn run_location_worker(bb: Arc<Blackboard>, store: SharedLocation) {
    let path = default_store_path();
    if let Some(fix) = load_from_disk(&path) {
        info!(
            lat = fix.lat,
            lon = fix.lon,
            source = %fix.source,
            age = now_unix().saturating_sub(fix.ts_unix),
            "loaded persisted GPS fix"
        );
        *store.write().await = Some(fix);
    }

    let workspace = match crate::semantic_bus::workspace() {
        Ok(workspace) => workspace,
        Err(error) => {
            warn!(%error, "location semantic workspace unavailable");
            return;
        }
    };
    bb.emit(ButtersauceEvent::heartbeat("location", true)).await;
    info!(path = %path.display(), "location worker online");

    let store_gpsd = Arc::clone(&store);
    let path_gpsd = path.clone();
    tokio::spawn(async move {
        gpsd_poll_loop(store_gpsd, path_gpsd).await;
    });

    let mut cursor_poll = tokio::time::interval(Duration::from_millis(250));
    loop {
        cursor_poll.tick().await;
        let changes = match workspace.pending_changes("location", 100) {
            Ok(changes) => changes,
            Err(error) => {
                warn!(%error, "location worker could not read semantic changes");
                continue;
            }
        };
        for change in changes {
            let Some(domain) = change.record.domain.strip_prefix("intent/") else {
                if let Err(error) = workspace.advance_consumer_cursor("location", change.cursor) {
                    warn!(%error, cursor = change.cursor, "location cursor advance failed");
                    break;
                }
                continue;
            };
            if !matches!(
                domain,
                "location_update" | "gps_fix" | "location_get" | "location_status"
            ) {
                if let Err(error) = workspace.advance_consumer_cursor("location", change.cursor) {
                    warn!(%error, cursor = change.cursor, "location cursor advance failed");
                    break;
                }
                continue;
            }
            if let Err(error) = process_location_intent(
                &bb,
                &workspace,
                &store,
                &path,
                domain,
                &change.record.metadata,
                change.cursor,
            )
            .await
            {
                warn!(%error, cursor = change.cursor, domain, "location intent left pending for retry");
                break;
            }
            if let Err(error) = workspace.advance_consumer_cursor("location", change.cursor) {
                warn!(%error, cursor = change.cursor, "location cursor advance failed");
                break;
            }
        }
    }
}

async fn process_location_intent(
    bb: &Blackboard,
    workspace: &buttersauce_omniscience::SemanticWorkspace,
    store: &SharedLocation,
    path: &Path,
    domain: &str,
    payload: &serde_json::Value,
    cursor: i64,
) -> Result<(), String> {
    let (response_domain, response) = match domain {
        "location_update" | "gps_fix" => match parse_fix_payload(payload) {
            Ok(mut fix) => {
                if fix.source == "unknown" {
                    fix.source = payload
                        .get("source")
                        .and_then(|value| value.as_str())
                        .unwrap_or("webhook")
                        .to_string();
                }
                match apply_fix(store, path, fix).await {
                    Ok(fix) => {
                        let origin = origin_from_fix(Some(&fix), fresh_secs());
                        info!(
                            lat = fix.lat,
                            lon = fix.lon,
                            source = %fix.source,
                            kind = ?origin.as_ref().map(|origin| origin.kind),
                            "GPS fix applied"
                        );
                        ("location_fix", status_json(Some(&fix)))
                    }
                    Err(error) => {
                        warn!(%error, "location persist failed");
                        ("location_error", serde_json::json!({"error": error}))
                    }
                }
            }
            Err(error) => {
                warn!(%error, "bad location_update");
                ("location_error", serde_json::json!({"error": error}))
            }
        },
        "location_get" | "location_status" => {
            let guard = store.read().await;
            ("location_status", status_json(guard.as_ref()))
        }
        _ => return Err(format!("unsupported location intent `{domain}`")),
    };
    crate::semantic_bus::record(
        bb,
        workspace,
        response_domain,
        &response,
        "location",
        Some(cursor),
    )
    .await
    .map_err(|error| error.to_string())?;
    Ok(())
}

async fn gpsd_poll_loop(store: SharedLocation, path: PathBuf) {
    // Soft-enable: only when BUTTERSAUCE_GPSD=1 or gpsd is clearly present.
    let enabled = std::env::var("BUTTERSAUCE_GPSD")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let host = std::env::var("BUTTERSAUCE_GPSD_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port: u16 = std::env::var("BUTTERSAUCE_GPSD_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(2947);

    if !enabled {
        // Probe once; if gpsd answers, start polling without forcing env.
        match TcpStream::connect((host.as_str(), port)).await {
            Ok(_) => info!(%host, port, "gpsd reachable — enabling poll"),
            Err(_) => {
                info!("gpsd not reachable (set BUTTERSAUCE_GPSD=1 + plug dongle to enable)");
                return;
            }
        }
    }

    let mut backoff = Duration::from_secs(2);
    loop {
        match gpsd_session(&host, port).await {
            Ok(Some(fix)) => {
                backoff = Duration::from_secs(2);
                if let Err(error) = apply_fix(&store, &path, fix).await {
                    warn!(%error, "gpsd fix could not be persisted");
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            Ok(None) => {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            Err(e) => {
                warn!(error = %e, "gpsd session failed");
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(60));
            }
        }
    }
}

async fn gpsd_session(host: &str, port: u16) -> Result<Option<LiveFix>, String> {
    let mut stream = TcpStream::connect((host, port))
        .await
        .map_err(|e| e.to_string())?;
    stream
        .write_all(b"?WATCH={\"enable\":true,\"json\":true};\n")
        .await
        .map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(stream);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    let mut line = String::new();
    while tokio::time::Instant::now() < deadline {
        line.clear();
        let n = tokio::time::timeout(Duration::from_secs(3), reader.read_line(&mut line))
            .await
            .map_err(|_| "gpsd read timeout".to_string())?
            .map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        if v.get("class").and_then(|c| c.as_str()) != Some("TPV") {
            continue;
        }
        let mode = v.get("mode").and_then(|m| m.as_u64()).unwrap_or(0);
        if mode < 2 {
            continue;
        }
        let lat = match v.get("lat").and_then(|x| x.as_f64()) {
            Some(x) => x,
            None => continue,
        };
        let lon = match v.get("lon").and_then(|x| x.as_f64()) {
            Some(x) => x,
            None => continue,
        };
        let accuracy_m = v
            .get("eph")
            .or_else(|| v.get("epx"))
            .and_then(|x| x.as_f64());
        let altitude_m = v.get("alt").and_then(|x| x.as_f64());
        return Ok(Some(LiveFix {
            lat,
            lon,
            accuracy_m,
            altitude_m,
            source: "gpsd".into(),
            ts_unix: now_unix(),
            label: Some("USB/gpsd".into()),
        }));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_lat_lon_aliases() {
        let v = serde_json::json!({
            "latitude": 41.2,
            "longitude": 14.7,
            "accuracy": 12.5,
            "source": "browser",
            "timestamp": 1_700_000_000_000f64
        });
        let f = parse_fix_payload(&v).unwrap();
        assert!((f.lat - 41.2).abs() < 1e-9);
        assert!((f.lon - 14.7).abs() < 1e-9);
        assert_eq!(f.accuracy_m, Some(12.5));
        assert_eq!(f.source, "browser");
        assert_eq!(f.ts_unix, 1_700_000_000);
    }

    #[test]
    fn fresh_vs_stale_home() {
        let fresh = LiveFix {
            lat: 41.14,
            lon: 14.79,
            accuracy_m: Some(8.0),
            altitude_m: None,
            source: "ctl".into(),
            ts_unix: now_unix(),
            label: None,
        };
        let o = origin_from_fix(Some(&fresh), 180).unwrap();
        assert_eq!(o.kind, OriginKind::Live);
        assert!((o.lat - 41.14).abs() < 1e-9);

        let stale = LiveFix {
            ts_unix: now_unix().saturating_sub(900),
            ..fresh
        };
        let o2 = origin_from_fix(Some(&stale), 180).unwrap();
        assert_eq!(o2.kind, OriginKind::Stale);
        assert!((o2.lat - 41.14).abs() < 1e-9);
        assert!(o2.speak.contains("stale"));
        assert!(fresh_origin_from_fix(Some(&stale), 180).is_none());
        assert!(fresh_origin_from_fix(None, 180).is_none());
    }

    #[test]
    fn no_fix_is_none() {
        assert!(origin_from_fix(None, 180).is_none());
    }

    #[test]
    fn planted_constant_is_refused() {
        let planted = LiveFix {
            lat: 41.1307,
            lon: 14.77816,
            accuracy_m: None,
            altitude_m: None,
            source: "iphone-air".into(),
            ts_unix: now_unix(),
            label: None,
        };
        assert!(accept_fix(&planted).is_err());
        assert!(origin_from_fix(Some(&planted), 180).is_none());
    }

    #[tokio::test]
    async fn durable_location_intent_writes_correlated_result() {
        let directory =
            std::env::temp_dir().join(format!("buttersauce-location-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let workspace =
            buttersauce_omniscience::SemanticWorkspace::open(directory.join("semantic.sqlite"))
                .unwrap();
        let bb = Blackboard::new(directory.join("buttersauce.sock"));
        let payload = serde_json::json!({
            "lat": 10.0,
            "lon": 20.0,
            "source": "ctl",
            "ts_unix": now_unix()
        });
        let request = workspace
            .record_intent("location_update", &payload, "test")
            .unwrap();
        let store = shared_empty();

        process_location_intent(
            &bb,
            &workspace,
            &store,
            &directory.join("last_fix.json"),
            "location_update",
            &payload,
            request.cursor,
        )
        .await
        .unwrap();

        let result = workspace
            .changes_since(request.cursor, 10)
            .unwrap()
            .into_iter()
            .find(|change| change.record.domain == "location_fix")
            .unwrap();
        assert_eq!(result.record.metadata["request_cursor"], request.cursor);
        assert_eq!(store.read().await.as_ref().unwrap().lat, 10.0);
        drop(workspace);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
