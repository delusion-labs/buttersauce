//! Automotive ledger — VIN/service/DTC + optional ELM327 serial; maps for parts.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{BusTopic, ButtersauceEvent};
use tracing::info;

use crate::ledger::LifeLedger;

/// Minimal DTC dictionary (extend via docs).
fn decode_dtc(code: &str) -> serde_json::Value {
    let c = code.trim().to_uppercase();
    let (title, hint) = match c.as_str() {
        "P0300" => (
            "Random/Multiple Cylinder Misfire",
            "Ignition, fuel, vacuum — check plugs/coils before cats",
        ),
        "P0171" => (
            "System Too Lean (Bank 1)",
            "MAF, vacuum leak, fuel pressure, O2",
        ),
        "P0420" => (
            "Catalyst Efficiency Below Threshold (Bank 1)",
            "Exhaust leak / aging CAT / O2 sensors — confirm before replacing CAT",
        ),
        "P0455" => ("EVAP Large Leak", "Gas cap, purge valve, EVAP lines"),
        "P0401" => ("EGR Insufficient Flow", "EGR valve/passages carbon"),
        "U0100" => (
            "Lost Communication With ECM/PCM",
            "Wiring/power/ground to PCM",
        ),
        _ => (
            "Unknown / look up in factory manual",
            "Cross-check TSB + PDF vault for this VIN",
        ),
    };
    serde_json::json!({
        "code": c,
        "title": title,
        "hint": hint,
        "needs_fsm": true,
    })
}

fn list_serial_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    // Explicit port (physical adapter or PTY sim via BUTTERSAUCE_OBD_PORT / run/elm327)
    if let Ok(p) = std::env::var("BUTTERSAUCE_OBD_PORT") {
        let pb = PathBuf::from(p);
        if pb.exists() {
            out.push(pb);
        }
    }
    let sim = crate::config::default_repo_dir().join("run/elm327");
    if sim.exists() && !out.iter().any(|p| p == &sim) {
        out.push(sim);
    }
    for pat in ["/dev/ttyUSB", "/dev/ttyACM", "/dev/rfcomm"] {
        if let Ok(rd) = std::fs::read_dir("/dev") {
            for e in rd.flatten() {
                let p = e.path();
                let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if name.starts_with(pat.trim_start_matches("/dev/")) {
                    out.push(p);
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Best-effort ELM327 ATI probe — non-destructive.
pub fn probe_elm327() -> serde_json::Value {
    let ports = list_serial_candidates();
    if ports.is_empty() {
        return serde_json::json!({
            "ok": false,
            "adapter": null,
            "error": "no /dev/ttyUSB* ttyACM* rfcomm* — plug ELM327 or use Bluetooth rfcomm bind",
            "ports": [],
        });
    }
    // Try opening first port briefly with ATZ (requires serialport crate — use std::fs + stty if missing)
    #[cfg(target_os = "linux")]
    {
        if let Some(port) = ports.first() {
            match crate::serial_io::serial_transact(
                port,
                38400,
                "ATZ",
                std::time::Duration::from_millis(1200),
            ) {
                Ok(text) => {
                    let looks =
                        text.to_uppercase().contains("ELM") || text.to_uppercase().contains("OBD");
                    return serde_json::json!({
                        "ok": !text.is_empty(),
                        "adapter_path": port.display().to_string(),
                        "elm_banner": text,
                        "looks_like_elm": looks,
                        "ports": ports.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                        "native_serial": true,
                    });
                }
                Err(err) => {
                    return serde_json::json!({
                        "ok": false,
                        "adapter_path": port.display().to_string(),
                        "ports": ports.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                        "error": err,
                    });
                }
            }
        }
    }
    serde_json::json!({
        "ok": false,
        "ports": ports.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "error": "could not probe",
    })
}

fn parts_supplier_packet(query: &str) -> serde_json::Value {
    // Honest empty — live Overpass geo_finder owns store lookup; never invent a shop.
    serde_json::json!({
        "query": query,
        "ok": false,
        "lead": serde_json::Value::Null,
        "error": "No live Overpass ricambi result yet — ask Buttersauce to open the map for nearest auto parts.",
        "oem_hints": serde_json::Value::Null,
    })
}

pub async fn run_auto_obd(bb: Arc<Blackboard>, ledger: Arc<parking_lot::Mutex<LifeLedger>>) {
    bb.emit(ButtersauceEvent::heartbeat("auto_obd", true)).await;
    info!("auto_obd online");

    let elm = tokio::task::spawn_blocking(probe_elm327)
        .await
        .unwrap_or_else(|e| serde_json::json!({"ok": false, "error": e.to_string()}));
    bb.emit(ButtersauceEvent::publish_topic(
        BusTopic::AutoObdProbe,
        elm,
        Some("auto_obd".into()),
    ))
    .await;

    let mut rx = bb.subscribe();
    let mut tick = tokio::time::interval(Duration::from_secs(320));
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let due = {
                    let lg = ledger.lock();
                    lg.due_within_days(30).unwrap_or_default()
                        .into_iter()
                        .filter(|i| i.get("domain").and_then(|v| v.as_str()) == Some("auto"))
                        .collect::<Vec<_>>()
                };
                if !due.is_empty() {
                    for item in &due {
                        let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("x");
                        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("auto");
                        let when = item.get("next_service_on").and_then(|v| v.as_str()).unwrap_or("?");
                        let lg = ledger.lock();
                        if let Err(err) = lg.raise_alert(&crate::ledger::AlertRaise {
                            id: &format!("auto-due-{id}-{when}"),
                            domain: "auto",
                            severity: "warn",
                            title: &format!("Auto due: {name}"),
                            body: &format!("{name} by {when}"),
                            due_on: Some(when),
                            asset_id: Some(id),
                        }) {
                            tracing::warn!(%err, %id, "failed to raise auto alert");
                        }
                    }
                    // Timer due → bus only (speak/push). No unsolicited HUD.
                    bb.emit(ButtersauceEvent::publish_topic(
                        BusTopic::AutoDue,
                        serde_json::json!({"items": due}),
                        Some("auto_obd".into()),
                    )).await;
                }
            }
            ev = rx.recv() => {
                let Ok(ev) = ev else { continue };
                match ev {
                    ButtersauceEvent::Publish { kind, payload, .. } if BusTopic::parse(&kind) == Some(BusTopic::AutoDtc) => {
                        let code = payload.get("code").and_then(|v| v.as_str()).unwrap_or("");
                        let decoded = decode_dtc(code);
                        bb.emit(ButtersauceEvent::publish_topic(
                            BusTopic::AutoDtcResult,
                            decoded,
                            Some("auto_obd".into()),
                        )).await;
                    }
                    ButtersauceEvent::Publish { kind, payload, .. } if matches!(BusTopic::parse(&kind), Some(BusTopic::AutoTorque | BusTopic::AutoSpec)) => {
                        let q = payload.get("query").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                        let car = {
                            let lg = ledger.lock();
                            lg.asset_by_id("auto.mustang_gt").ok().flatten()
                        };
                        let mut answer = serde_json::json!({
                            "ok": true,
                            "vehicle": car,
                            "query": q,
                        });
                        if q.contains("caliper") || q.contains("pinza") {
                            answer["spoken"] = serde_json::json!(
                                "Rear caliper bolt torque depends on year and hardware. Confirm VIN/year; do not guess from a generic table. I can open the FSM PDF once year is set in buttersauce life config."
                            );
                        } else if q.contains("drain") || q.contains("oil") || q.contains("olio") {
                            answer["spoken"] = serde_json::json!(
                                "Coyote GT drain plug consensus is 19 pound-feet, 26 newton-metres. Oil and capacity fork by year: 2018 to 2020 usually 5W-20 ten quarts with FL-500-S; 2021 to 2023 usually 5W-30 ten quarts. Confirm the oil-fill cap and manual before pouring."
                            );
                            answer["parts"] = parts_supplier_packet("FL-500-S oil filter");
                        } else {
                            answer["spoken"] = serde_json::json!(
                                "Set VIN and model year in the auto ledger for VIN-specific torque. I have Mustang GT Coyote oil defaults loaded."
                            );
                        }
                        if answer.get("parts").is_some() {
                            // Live Overpass via geo_finder — never open a fabricated store pack.
                            bb.emit(ButtersauceEvent::publish_topic(
                                BusTopic::GeoFind,
                                serde_json::json!({"query": q, "turn_id": "auto_obd"}),
                                Some("auto_obd".into()),
                            ))
                            .await;
                        }
                        bb.emit(ButtersauceEvent::publish_topic(
                            BusTopic::AutoSpecResult,
                            answer,
                            Some("auto_obd".into()),
                        )).await;
                    }
                    ButtersauceEvent::Publish { kind, payload, .. } if BusTopic::parse(&kind) == Some(BusTopic::AutoParts) => {
                        let q = payload
                            .get("query")
                            .and_then(|v| v.as_str())
                            .unwrap_or("auto parts");
                        bb.emit(ButtersauceEvent::publish_topic(
                            BusTopic::GeoFind,
                            serde_json::json!({"query": q, "source": "auto_parts"}),
                            Some("auto_obd".into()),
                        ))
                        .await;
                        bb.emit(ButtersauceEvent::publish_topic(
                            BusTopic::AutoPartsResult,
                            parts_supplier_packet(q),
                            Some("auto_obd".into()),
                        ))
                        .await;
                    }
                    ButtersauceEvent::Publish { kind, .. } if matches!(BusTopic::parse(&kind), Some(BusTopic::AutoObdProbe | BusTopic::AutoStatus)) => {
                        let elm = tokio::task::spawn_blocking(probe_elm327).await.unwrap_or_else(|e| serde_json::json!({"error": e.to_string()}));
                        let due = {
                            let lg = ledger.lock();
                            lg.due_within_days(30).unwrap_or_default()
                        };
                        bb.emit(ButtersauceEvent::publish_topic(
                            BusTopic::AutoStatusResult,
                            serde_json::json!({"obd": elm, "due": due}),
                            Some("auto_obd".into()),
                        )).await;
                    }
                    ButtersauceEvent::Publish { kind, payload, .. } if BusTopic::parse(&kind) == Some(BusTopic::AutoSetVin) => {
                        let vin = payload.get("vin").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let year = payload.get("year").cloned();
                        {
                            let lg = ledger.lock();
                            if let Ok(Some(car)) = lg.asset_by_id("auto.mustang_gt") {
                                let name = car
                                    .get("name")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("Mustang GT")
                                    .to_string();
                                let location = car
                                    .get("location")
                                    .and_then(|v| v.as_str())
                                    .map(|s| s.to_string());
                                let next = car
                                    .get("next_service_on")
                                    .and_then(|v| v.as_str())
                                    .map(|s| s.to_string());
                                let notes = car
                                    .get("notes")
                                    .and_then(|v| v.as_str())
                                    .map(|s| s.to_string());
                                let mut meta =
                                    car.get("meta").cloned().unwrap_or(serde_json::json!({}));
                                if let Some(m) = meta.as_object_mut() {
                                    m.insert("vin".into(), serde_json::json!(vin));
                                    if let Some(y) = year {
                                        m.insert("year".into(), y);
                                    }
                                }
                                if let Err(err) = lg.upsert_asset(&crate::ledger::AssetUpsert {
                                    id: "auto.mustang_gt",
                                    domain: "auto",
                                    name: &name,
                                    kind: "vehicle",
                                    location: location.as_deref(),
                                    serial: Some(&vin),
                                    installed_on: None,
                                    next_service_on: next.as_deref(),
                                    interval_days: Some(365),
                                    notes: notes.as_deref(),
                                    meta: &meta,
                                }) {
                                    tracing::warn!(%err, "failed to update Mustang GT VIN asset");
                                }
                            }
                        }
                        bb.emit(ButtersauceEvent::publish_topic(
                            BusTopic::AutoVinSet,
                            serde_json::json!({"ok": true, "vin": vin}),
                            Some("auto_obd".into()),
                        )).await;
                    }
                    _ => {}
                }
            }
        }
    }
}
