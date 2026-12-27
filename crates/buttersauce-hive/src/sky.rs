//! Live Sky, Weather & Astronomy Telemetry for `sky_observe`, `/api/sky`, and `/api/state`.
//! Sources (all real live HTTP APIs, no API keys required):
//! - Weather & cloud cover: Open-Meteo (`api.open-meteo.com`)
//! - ISS orbit telemetry: WhereTheISS (`api.wheretheiss.at`)
//! - Planetary geomagnetic Kp index: NOAA SWPC (`services.swpc.noaa.gov`)

use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tokio::sync::RwLock;

use crate::location::{self, OriginKind, SharedLocation};

const CACHE_TTL_SECS: u64 = 60;

struct SkyCache {
    fetched_at: Instant,
    payload: Value,
}

static SKY_CACHE: OnceLock<RwLock<Option<SkyCache>>> = OnceLock::new();

fn cache_lock() -> &'static RwLock<Option<SkyCache>> {
    SKY_CACHE.get_or_init(|| RwLock::new(None))
}

fn wmo_description(code: i64) -> &'static str {
    match code {
        0 => "clear sky",
        1 => "mainly clear",
        2 => "partly cloudy",
        3 => "overcast",
        45 | 48 => "foggy",
        51 | 53 | 55 => "drizzle",
        56 | 57 => "freezing drizzle",
        61 | 63 | 65 => "rain",
        66 | 67 => "freezing rain",
        71 | 73 | 75 | 77 => "snow",
        80..=82 => "rain showers",
        85 | 86 => "snow showers",
        95 => "thunderstorm",
        96 | 99 => "thunderstorm with hail",
        _ => "unknown sky condition",
    }
}

fn gmst_deg(unix_secs: f64) -> f64 {
    let jd = unix_secs / 86400.0 + 2440587.5;
    let t = (jd - 2451545.0) / 36525.0;
    let gmst = 280.46061837 + 360.98564736629 * (jd - 2451545.0) + 0.000387933 * t * t
        - (t * t * t) / 38710000.0;
    gmst.rem_euclid(360.0)
}

fn haversine_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let r = 6371.0_f64;
    let dlat = (lat2 - lat1).to_radians();
    let dlon = (lon2 - lon1).to_radians();
    let a = (dlat / 2.0).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (dlon / 2.0).sin().powi(2);
    2.0 * r * a.sqrt().asin()
}

/// Parse NOAA SWPC `noaa-planetary-k-index.json` (array-of-arrays or array-of-objects).
pub fn parse_noaa_kp(v: &Value) -> Option<(f64, String)> {
    let arr = v.as_array()?;
    for row in arr.iter().rev() {
        if let Some(obj) = row.as_object() {
            let kp = obj
                .get("Kp")
                .or_else(|| obj.get("kp_index"))
                .and_then(|x| x.as_f64().or_else(|| x.as_str()?.parse().ok()));
            let tag = obj
                .get("time_tag")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            if let Some(k) = kp {
                return Some((k, tag));
            }
        } else if let Some(cols) = row.as_array() {
            if cols.len() >= 2 {
                let tag = cols[0].as_str().unwrap_or("").to_string();
                let kp = cols[1]
                    .as_f64()
                    .or_else(|| cols[1].as_str().and_then(|s| s.parse::<f64>().ok()));
                if let Some(k) = kp {
                    return Some((k, tag));
                }
            }
        }
    }
    None
}

async fn fetch_open_meteo(client: &reqwest::Client, lat: f64, lon: f64) -> Result<Value, String> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat:.5}&longitude={lon:.5}&current=temperature_2m,apparent_temperature,relative_humidity_2m,cloud_cover,precipitation,weather_code,wind_speed_10m,wind_direction_10m,is_day,surface_pressure&daily=sunrise,sunset&timezone=auto&forecast_days=1"
    );
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("http {}", resp.status()));
    }
    let body: Value = resp.json().await.map_err(|e| format!("json parse: {e}"))?;
    let cur = &body["current"];
    let wmo = cur["weather_code"].as_i64().unwrap_or(-1);
    let sunrise = body["daily"]["sunrise"][0]
        .as_str()
        .unwrap_or("")
        .to_string();
    let sunset = body["daily"]["sunset"][0]
        .as_str()
        .unwrap_or("")
        .to_string();
    Ok(json!({
        "ok": true,
        "source": "api.open-meteo.com",
        "timezone": body["timezone"].as_str().unwrap_or("unknown"),
        "observed_time": cur["time"].as_str().unwrap_or(""),
        "temperature_c": cur["temperature_2m"],
        "apparent_temperature_c": cur["apparent_temperature"],
        "humidity_pct": cur["relative_humidity_2m"],
        "cloud_cover_pct": cur["cloud_cover"],
        "precipitation_mm": cur["precipitation"],
        "wind_kmh": cur["wind_speed_10m"],
        "wind_direction_deg": cur["wind_direction_10m"],
        "surface_pressure_hpa": cur["surface_pressure"],
        "is_day": cur["is_day"].as_i64().map(|d| d == 1),
        "weather_code": wmo,
        "condition": wmo_description(wmo),
        "sunrise": sunrise,
        "sunset": sunset,
    }))
}

async fn fetch_iss(client: &reqwest::Client, obs: Option<(f64, f64)>) -> Result<Value, String> {
    let resp = client
        .get("https://api.wheretheiss.at/v1/satellites/25544")
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("http {}", resp.status()));
    }
    let v: Value = resp.json().await.map_err(|e| format!("json parse: {e}"))?;
    let lat = v["latitude"].as_f64().ok_or("missing iss latitude")?;
    let lon = v["longitude"].as_f64().ok_or("missing iss longitude")?;
    let alt = v["altitude"].as_f64().unwrap_or(0.0);
    let vel = v["velocity"].as_f64().unwrap_or(0.0);
    let visibility = v["visibility"].as_str().unwrap_or("unknown").to_string();
    let now_s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let ra = (gmst_deg(now_s) + lon).rem_euclid(360.0);
    let dec = lat;
    let dist_km = obs.map(|(olat, olon)| haversine_km(olat, olon, lat, lon));
    // Geometric horizon distance for LEO at ~420km altitude is ~2,300 km.
    let horizon_km = (2.0 * 6371.0 * alt + alt * alt).sqrt();
    let verdict = match dist_km {
        Some(d) if d <= horizon_km => {
            format!("ISS above horizon (~{:.0} km away, {visibility})", d)
        }
        Some(d) => format!("ISS below horizon ({:.0} km away, {visibility})", d),
        None => format!("ISS at {:.1}°, {:.1}° ({visibility})", lat, lon),
    };
    Ok(json!({
        "ok": true,
        "source": "api.wheretheiss.at",
        "lat": lat,
        "lon": lon,
        "ra": ra,
        "dec": dec,
        "altitude_km": (alt * 10.0).round() / 10.0,
        "velocity_kmh": vel.round(),
        "visibility": visibility,
        "distance_km": dist_km.map(|d| d.round()),
        "verdict": verdict,
    }))
}

async fn fetch_kp(client: &reqwest::Client) -> Result<Value, String> {
    let resp = client
        .get("https://services.swpc.noaa.gov/products/noaa-planetary-k-index.json")
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("http {}", resp.status()));
    }
    let v: Value = resp.json().await.map_err(|e| format!("json parse: {e}"))?;
    let (kp, time_tag) = parse_noaa_kp(&v).ok_or_else(|| "no Kp entries".to_string())?;
    let storm = if kp >= 7.0 {
        "strong geomagnetic storm"
    } else if kp >= 5.0 {
        "geomagnetic storm (aurora possible)"
    } else if kp >= 4.0 {
        "unsettled"
    } else {
        "quiet"
    };
    Ok(json!({
        "ok": true,
        "source": "services.swpc.noaa.gov",
        "kp_index": kp,
        "time_tag": time_tag,
        "status": storm,
    }))
}

/// Fetch live weather + ISS + NOAA Kp telemetry from real HTTP APIs (with optional 60s cache).
pub async fn fetch_sky(loc: &SharedLocation, force_refresh: bool) -> Value {
    if !force_refresh {
        let guard = cache_lock().read().await;
        if let Some(c) = guard.as_ref() {
            if c.fetched_at.elapsed().as_secs() < CACHE_TTL_SECS {
                return c.payload.clone();
            }
        }
    }

    let origin_info = {
        let guard = loc.read().await;
        let fix_ref = guard.as_ref();
        location::origin_from_fix(fix_ref, location::FRESH_SECS)
    };
    let coords = origin_info.as_ref().map(|o| (o.lat, o.lon));
    let gps_status = match origin_info.as_ref().map(|o| o.kind) {
        Some(OriginKind::Live) => "live",
        Some(OriginKind::Stale) => "stale_last_known",
        None => "no_gnss_fix",
    };

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .user_agent("BUTTERSAUCE-Hive/1.0")
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let weather_fut = async {
        match coords {
            Some((lat, lon)) => fetch_open_meteo(&client, lat, lon).await,
            None => Err("no GNSS fix available".into()),
        }
    };
    let (weather_res, iss_res, kp_res) =
        tokio::join!(weather_fut, fetch_iss(&client, coords), fetch_kp(&client));

    let weather = match &weather_res {
        Ok(v) => v.clone(),
        Err(e) => json!({ "ok": false, "source": "api.open-meteo.com", "error": e }),
    };
    let iss = match &iss_res {
        Ok(v) => v.clone(),
        Err(e) => json!({ "ok": false, "source": "api.wheretheiss.at", "error": e }),
    };
    let kp = match &kp_res {
        Ok(v) => v.clone(),
        Err(e) => json!({ "ok": false, "source": "services.swpc.noaa.gov", "error": e }),
    };

    let any_ok = weather_res.is_ok() || iss_res.is_ok() || kp_res.is_ok();
    let mut summary_parts = Vec::new();
    if let Ok(ref w) = weather_res {
        let temp = w["temperature_c"].as_f64().unwrap_or(0.0);
        let clouds = w["cloud_cover_pct"].as_i64().unwrap_or(0);
        let cond = w["condition"].as_str().unwrap_or("unknown");
        let wind = w["wind_kmh"].as_f64().unwrap_or(0.0);
        let day_str = match w["is_day"].as_bool() {
            Some(true) => "daylight",
            Some(false) => "nighttime",
            None => "",
        };
        summary_parts.push(format!(
            "Local sky ({gps_status}): {cond}{}, {temp:.1}°C, {clouds}% cloud cover, wind {wind:.0} km/h",
            if day_str.is_empty() { String::new() } else { format!(", {day_str}") }
        ));
    } else if let Err(ref e) = weather_res {
        summary_parts.push(format!("Weather API unavailable ({e})"));
    }
    if let Ok(ref i) = iss_res {
        if let Some(v) = i["verdict"].as_str() {
            summary_parts.push(v.to_string());
        }
    }
    if let Ok(ref k) = kp_res {
        let kval = k["kp_index"].as_f64().unwrap_or(0.0);
        let kst = k["status"].as_str().unwrap_or("unknown");
        summary_parts.push(format!("Geomagnetic Kp {kval:.1} ({kst})"));
    }

    let conclusion = if let Ok(ref w) = weather_res {
        let temp = w["temperature_c"].as_f64().unwrap_or(0.0);
        let clouds = w["cloud_cover_pct"].as_i64().unwrap_or(0);
        let cond = w["condition"].as_str().unwrap_or("sky");
        format!("Live Sky · {cond}, {temp:.1}°C, {clouds}% clouds ({gps_status})")
    } else {
        format!("Sky Hub · weather offline ({gps_status})")
    };

    let payload = json!({
        "ok": any_ok,
        "gps_status": gps_status,
        "origin": origin_info,
        "api_connections": {
            "open_meteo": { "ok": weather_res.is_ok(), "endpoint": "api.open-meteo.com", "error": weather_res.as_ref().err() },
            "wheretheiss": { "ok": iss_res.is_ok(), "endpoint": "api.wheretheiss.at", "error": iss_res.as_ref().err() },
            "noaa_swpc": { "ok": kp_res.is_ok(), "endpoint": "services.swpc.noaa.gov", "error": kp_res.as_ref().err() },
        },
        "weather": weather,
        "iss": iss,
        "kp": kp,
        "conclusion": conclusion,
        "spoken": summary_parts.join(". "),
        "fetched_unix": SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
    });

    {
        let mut guard = cache_lock().write().await;
        *guard = Some(SkyCache {
            fetched_at: Instant::now(),
            payload: payload.clone(),
        });
    }
    payload
}

/// Fast snapshot for `/api/state` (uses 60s cache if warm).
pub async fn cached_snapshot(loc: &SharedLocation) -> Value {
    fetch_sky(loc, false).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_noaa_kp_array_and_wmo_codes() {
        let sample = json!([
            [
                "time_tag",
                "Kp",
                "Kp_fraction",
                "a_running",
                "station_count"
            ],
            ["2026-11-23 15:00:00.000", "2.33", "2", "9", "8"]
        ]);
        let (kp, tag) = parse_noaa_kp(&sample).expect("kp parse");
        assert!((kp - 2.33).abs() < 1e-6);
        assert!(tag.contains("2026-11-23"));
        assert_eq!(wmo_description(0), "clear sky");
        assert_eq!(wmo_description(3), "overcast");
    }
}
