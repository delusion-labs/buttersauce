//! Hive HTTP hydrate — GET /recent then long-lived /sse on 127.0.0.1:7855.
//! Auth: Bearer BUTTERSAUCE_BUS_SECRET (env or ~/buttersauce/.env). Consumes frozen UiDirective only.

use crate::hud_manager;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Manager};

fn agent(read_secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(2))
        .timeout_write(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(read_secs))
        .build()
}

fn auth_header(secret: &str) -> String {
    format!("Bearer {secret}")
}

fn emit_status(app: &AppHandle, connected: bool, detail: &str) {
    crate::emit_logged(
        app,
        "buttersauce-core-status",
        json!({
            "connected": connected,
            "source": "hive_sse",
            "detail": detail,
            "at": SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
                .to_string(),
        }),
    );
}

/// Apply a single ButtersauceEvent JSON if it is a UiDirective (and not expired).
fn apply_event_json(app: &AppHandle, ev: &Value, hydrate: bool) {
    let ety = ev.get("type").and_then(|v| v.as_str()).unwrap_or("");
    if ety != "UiDirective" {
        if !hydrate
            && (matches!(ety, "TurnBegin" | "FinalTranscript")
                || (ety == "CognitiveTrace"
                    && matches!(
                        ev.pointer("/trace/kind").and_then(|k| k.as_str()),
                        Some("heard")
                    )))
        {
            let app2 = app.clone();
            crate::run_on_main_logged(app, "hive_sse_wake_main", move || {
                if let Some(win) = app2.get_webview_window("main") {
                    if win.is_minimized().unwrap_or(false) {
                        if let Err(err) = win.unminimize() {
                            eprintln!("[hive_sse] unminimize main failed: {err}");
                        }
                    }
                    if !win.is_visible().unwrap_or(true) {
                        if let Err(err) = win.show() {
                            eprintln!("[hive_sse] show main failed: {err}");
                        }
                    }
                }
            });
        }
        // Still fan-out for dock telemetry / voice UI.
        crate::emit_logged(
            app,
            "buttersauce-core",
            json!({ "event": "buttersauce", "data": ev, "hydrate": hydrate }),
        );
        return;
    }
    let directive = match ev.get("directive") {
        Some(d) => d.clone(),
        None => return,
    };

    // Strict allowlist on every OpenModule (hydrate + live). Unknown → ticker reject, no Tools.
    {
        let op = directive.get("op").and_then(|v| v.as_str()).unwrap_or("");
        if op == "OpenModule" {
            let wid = directive
                .get("window_id")
                .or_else(|| directive.get("role"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if crate::spatial_registry::WindowRole::from_window_id(wid).is_none() {
                let line = format!("rejected unknown window_id `{wid}` (no Transient Tools)");
                crate::emit_logged(app, "silent-feed", json!({ "line": line }));
                return;
            }
        }
    }

    // Never restore OpenModule from /recent hydrate — user closed panes stay closed.
    // Live SSE after connect is the only path that may open HUD windows.
    if hydrate {
        let op = directive.get("op").and_then(|v| v.as_str()).unwrap_or("");
        if op == "OpenModule" {
            return;
        }
    }

    let app2 = app.clone();
    let d2 = directive.clone();
    crate::run_on_main_logged(app, "hive_sse_apply_directive", move || {
        match hud_manager::apply_directive(&app2, &d2) {
            Ok(id) => {
                crate::emit_logged(
                    &app2,
                    "hud-choreography",
                    json!({
                        "ok": true,
                        "window_id": id,
                        "directive": d2,
                        "hydrate": hydrate,
                    }),
                );
            }
            Err(e) => {
                crate::emit_logged(
                    &app2,
                    "hud-choreography",
                    json!({ "ok": false, "error": e, "directive": d2, "hydrate": hydrate }),
                );
            }
        }
    });
}

const HYDRATE_TTL_MS: u64 = 120_000;

/// Minimal RFC3339 → epoch ms (enough for hydrate TTL).
fn chrono_parse_approx(ts: &str) -> Result<u64, ()> {
    // Prefer unix millis if numeric.
    if let Ok(n) = ts.parse::<u64>() {
        return Ok(if n < 10_000_000_000 { n * 1000 } else { n });
    }
    // 2026-11-15T16:00:00Z / with fractional
    let cleaned = ts.trim().trim_end_matches('Z');
    let (date, time) = cleaned.split_once('T').ok_or(())?;
    let mut dp = date.split('-');
    let y: i64 = dp.next().ok_or(())?.parse().map_err(|_| ())?;
    let mo: u32 = dp.next().ok_or(())?.parse().map_err(|_| ())?;
    let d: u32 = dp.next().ok_or(())?.parse().map_err(|_| ())?;
    let time = time.split('+').next().unwrap_or(time);
    let time = time.split('.').next().unwrap_or(time);
    let mut tp = time.split(':');
    let h: u32 = tp.next().ok_or(())?.parse().map_err(|_| ())?;
    let mi: u32 = tp.next().ok_or(())?.parse().map_err(|_| ())?;
    let s: u32 = tp.next().unwrap_or("0").parse().unwrap_or(0);
    // days from civil (Howard Hinnant) — UTC assumed
    let y = y - if mo <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u32;
    let mp = if mo > 2 { mo - 3 } else { mo + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + i64::from(doe) - 719468;
    let secs = days * 86400 + i64::from(h) * 3600 + i64::from(mi) * 60 + i64::from(s);
    Ok((secs.max(0) as u64).saturating_mul(1000))
}

fn is_within_hydrate_ttl(ev: &Value, now_ms: u64, ttl_ms: u64) -> bool {
    let ev_ms = match ev.get("ts") {
        Some(Value::String(s)) => chrono_parse_approx(s).ok(),
        Some(Value::Number(n)) => n
            .as_u64()
            .map(|v| if v < 10_000_000_000 { v * 1000 } else { v }),
        _ => None,
    };
    match ev_ms {
        Some(ms) => now_ms.saturating_sub(ms) <= ttl_ms,
        None => true,
    }
}

fn hydrate_recent(app: &AppHandle, base_url: &str, secret: &str) -> Result<usize, String> {
    if secret.is_empty() {
        return Err("BUTTERSAUCE_BUS_SECRET empty".into());
    }
    let url = format!("{base_url}/recent");
    let resp = agent(8)
        .get(&url)
        .set("Authorization", &auth_header(secret))
        .call()
        .map_err(|e| e.to_string())?;
    let events: Vec<Value> = resp.into_json().map_err(|e| e.to_string())?;
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mut n = 0usize;
    // Apply oldest → newest so final state wins, filtering stale events via hydrate TTL.
    for ev in events.iter() {
        if !is_within_hydrate_ttl(ev, now_ms, HYDRATE_TTL_MS) {
            continue;
        }
        apply_event_json(app, ev, true);
        n += 1;
    }
    Ok(n)
}

fn classify_sse_line(line: &str) -> SseLine {
    if line.is_empty() {
        return SseLine::Dispatch;
    }
    if line.starts_with(':') {
        return SseLine::KeepAlive;
    }
    if let Some(rest) = line.strip_prefix("event:") {
        return SseLine::Event(rest.trim().to_string());
    }
    if let Some(rest) = line.strip_prefix("data:") {
        return SseLine::Data(rest.trim_start().to_string());
    }
    SseLine::Other
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SseLine {
    KeepAlive,
    Dispatch,
    Event(String),
    Data(String),
    Other,
}

fn sse_loop(app: AppHandle) {
    let mut fail: u32 = 0;
    loop {
        let resolved = crate::hive_http_base().and_then(|u| {
            crate::hive_secret()
                .map(|s| (u, s))
                .ok_or_else(|| "missing BUTTERSAUCE_BUS_SECRET".to_string())
        });
        if let Err(err) = &resolved {
            emit_status(&app, false, err);
            std::thread::sleep(Duration::from_secs(3));
            continue;
        }
        let Ok((base_url, secret)) = resolved else {
            continue;
        };

        match hydrate_recent(&app, &base_url, &secret) {
            Ok(n) => {
                emit_status(&app, true, &format!("hydrated {n} recent"));
                crate::emit_logged(
                    &app,
                    "silent-feed",
                    json!({ "line": format!("hive hydrate {n} events") }),
                );
            }
            Err(e) => {
                emit_status(&app, false, &format!("hydrate: {e}"));
            }
        }

        let url = format!("{base_url}/sse");
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(3))
            .timeout_read(Duration::from_secs(120))
            .build();
        match agent
            .get(&url)
            .set("Authorization", &auth_header(&secret))
            .call()
        {
            Ok(resp) => {
                fail = 0;
                emit_status(&app, true, "sse live");
                let reader = BufReader::new(resp.into_reader());
                let mut event = String::from("buttersauce");
                let mut data = String::new();
                let mut stream_ok = true;
                for line in reader.lines() {
                    let line = match line {
                        Ok(l) => l,
                        Err(err) => {
                            eprintln!("[hive_sse] stream read error: {err}");
                            stream_ok = false;
                            break;
                        }
                    };
                    match classify_sse_line(&line) {
                        SseLine::KeepAlive | SseLine::Other => {}
                        SseLine::Event(name) => event = name,
                        SseLine::Data(chunk) => {
                            if !data.is_empty() {
                                data.push('\n');
                            }
                            data.push_str(&chunk);
                        }
                        SseLine::Dispatch => {
                            if !data.is_empty() {
                                match serde_json::from_str::<Value>(&data) {
                                    Ok(ev) => apply_event_json(&app, &ev, false),
                                    Err(err) => {
                                        eprintln!(
                                            "[hive_sse] non-JSON SSE payload on event `{event}`: {err}"
                                        );
                                        crate::emit_logged(
                                            &app,
                                            "buttersauce-core",
                                            json!({ "event": event, "data": { "raw": data } }),
                                        );
                                    }
                                }
                            }
                            event = String::from("buttersauce");
                            data.clear();
                        }
                    }
                }
                if !stream_ok {
                    emit_status(&app, false, "sse stream reset");
                }
            }
            Err(e) => {
                emit_status(&app, false, &e.to_string());
                let wait = (250u64 << fail.min(4)).min(4_000);
                fail = fail.saturating_add(1);
                std::thread::sleep(Duration::from_millis(wait));
                continue;
            }
        }
        emit_status(&app, false, "sse disconnected");
        let wait = (250u64 << fail.min(4)).min(4_000);
        fail = fail.saturating_add(1);
        std::thread::sleep(Duration::from_millis(wait));
    }
}

pub fn spawn_hive_sse_thread(app: AppHandle) -> Result<(), String> {
    std::thread::Builder::new()
        .name("buttersauce-hive-sse".into())
        .spawn(move || sse_loop(app))
        .map(|_| ())
        .map_err(|e| format!("spawn buttersauce-hive-sse failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rfc3339_approx() {
        let ms = chrono_parse_approx("2026-11-15T16:00:00Z").unwrap();
        assert!(ms > 1_700_000_000_000);
    }

    #[test]
    fn classifies_sse() {
        assert_eq!(classify_sse_line(": ping"), SseLine::KeepAlive);
        assert_eq!(classify_sse_line(""), SseLine::Dispatch);
        assert!(matches!(
            classify_sse_line("event: buttersauce"),
            SseLine::Event(_)
        ));
    }

    #[test]
    fn filters_stale_hydrate_events() {
        let now = chrono_parse_approx("2026-11-15T16:05:00Z").unwrap();
        let fresh = json!({ "ts": "2026-11-15T16:04:30Z", "type": "Ping" });
        let stale = json!({ "ts": "2026-11-15T16:00:00Z", "type": "Ping" });
        assert!(is_within_hydrate_ttl(&fresh, now, HYDRATE_TTL_MS));
        assert!(!is_within_hydrate_ttl(&stale, now, HYDRATE_TTL_MS));
    }
}
