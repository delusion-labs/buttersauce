//! Home digital twin — appliances, SMART disks, bill OCR (tesseract), proactive HUD.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::ButtersauceEvent;
use jiff::Timestamp;
use tracing::{info, warn};

use crate::ledger::LifeLedger;

fn repo_bin(name: &str) -> PathBuf {
    crate::config::default_repo_dir().join("bin").join(name)
}

fn read_sysfs_trimmed(path: &Path) -> String {
    match std::fs::read_to_string(path) {
        Ok(raw) => raw.trim().to_string(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => {
            tracing::debug!(path = %path.display(), %err, "failed reading sysfs attribute");
            String::new()
        }
    }
}

fn read_nvme_hwmon(ctrl: &Path) -> serde_json::Value {
    let mut temps = Vec::new();
    let Ok(rd) = std::fs::read_dir(ctrl) else {
        return serde_json::json!({ "temps_c": temps });
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !name.starts_with("hwmon") {
            continue;
        }
        let hw = e.path();
        // temp*_input are millidegrees C
        if let Ok(hw_rd) = std::fs::read_dir(&hw) {
            for f in hw_rd.flatten() {
                let fname = f.file_name().to_string_lossy().to_string();
                if !(fname.starts_with("temp") && fname.ends_with("_input")) {
                    continue;
                }
                let idx = fname.trim_start_matches("temp").trim_end_matches("_input");
                let label_path = hw.join(format!("temp{idx}_label"));
                let label = std::fs::read_to_string(&label_path)
                    .unwrap_or_else(|_| format!("temp{idx}"))
                    .trim()
                    .to_string();
                if let Ok(raw) = std::fs::read_to_string(f.path()) {
                    if let Ok(milli) = raw.trim().parse::<f64>() {
                        temps.push(serde_json::json!({
                            "label": label,
                            "c": milli / 1000.0,
                        }));
                    }
                }
            }
        }
    }
    serde_json::json!({ "temps_c": temps })
}

fn run_smartctl(node: &str) -> serde_json::Value {
    let wrapper = repo_bin("buttersauce-smartctl");
    let out = if wrapper.is_file() {
        let w = wrapper.display().to_string();
        buttersauce_sandbox::run(&w, &["-H", node])
    } else {
        buttersauce_sandbox::run("smartctl", &["-H", node])
    };
    match out {
        Ok(o) => {
            let text = format!("{}{}", o.stdout, o.stderr);
            let passed = text.contains("PASSED") || text.contains("OK");
            let denied = text.contains("Permission denied");
            serde_json::json!({
                "access": if wrapper.is_file() { "buttersauce-smartctl" } else { "smartctl" },
                "ok": passed && !denied,
                "permission_denied": denied,
                "raw": text.chars().take(800).collect::<String>(),
            })
        }
        Err(e) => serde_json::json!({
            "access": "smartctl",
            "ok": false,
            "error": e,
        }),
    }
}

/// Probe MQTT energy bridge (local Mosquitto via docker exec).
pub fn probe_mqtt_energy() -> serde_json::Value {
    let broker = std::env::var("BUTTERSAUCE_MQTT_BROKER").unwrap_or_else(|_| "127.0.0.1".into());
    let port: u16 = std::env::var("BUTTERSAUCE_MQTT_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1883);
    // Prefer docker exec against aiden-mosquitto (no host mosquitto_sub needed)
    let out = buttersauce_sandbox::run(
        "docker",
        &[
            "exec",
            "aiden-mosquitto",
            "mosquitto_sub",
            "-h",
            "127.0.0.1",
            "-t",
            "buttersauce/home/#",
            "-v",
            "-C",
            "12",
            "-W",
            "2",
        ],
    );
    match out {
        Ok(o) => {
            let text = o.stdout.clone();
            let mut topics = serde_json::Map::new();
            for line in text.lines() {
                if let Some((t, v)) = line.split_once(' ') {
                    topics.insert(t.to_string(), serde_json::Value::String(v.to_string()));
                }
            }
            serde_json::json!({
                "ok": !topics.is_empty(),
                "broker": format!("{broker}:{port}"),
                "topics": topics,
                "ha_status": topics.get("buttersauce/home/ha/status").cloned(),
                "note": if topics.is_empty() {
                    "mosquitto up but no retained buttersauce/home/# — run bin/buttersauce-mqtt-up.sh"
                } else {
                    "mqtt bridge live (HA full stack optional)"
                },
            })
        }
        Err(e) => serde_json::json!({
            "ok": false,
            "broker": format!("{broker}:{port}"),
            "error": e.to_string(),
            "hint": "bin/buttersauce-mqtt-up.sh",
        }),
    }
}

/// Probe NVMe/SATA health without requiring passwordless sudo.
pub fn probe_disk_health() -> serde_json::Value {
    let mut disks = Vec::new();
    // sysfs inventory always works as user
    if let Ok(entries) = std::fs::read_dir("/sys/class/nvme") {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let model = read_sysfs_trimmed(&e.path().join("model"));
            let serial = read_sysfs_trimmed(&e.path().join("serial"));
            let hwmon = read_nvme_hwmon(&e.path());
            let mut smart = serde_json::json!({"access":"sysfs", "hwmon": hwmon});
            // Prefer nvme-cli if present (often works without sudo for smart-log)
            if which::which("nvme").is_ok() {
                let node = format!("/dev/{name}");
                if let Ok(out) = buttersauce_sandbox::run("nvme", &["smart-log", &node]) {
                    let text = format!("{}{}", out.stdout, out.stderr);
                    let critical = text.to_lowercase().contains("critical_warning")
                        && text
                            .lines()
                            .any(|l| l.contains("critical_warning") && !l.contains(": 0"));
                    let denied = text.contains("Permission denied");
                    if out.success && !denied {
                        smart = serde_json::json!({
                            "access": "nvme-cli",
                            "ok": !critical,
                            "critical_warning": critical,
                            "hwmon": hwmon,
                            "raw": text.chars().take(1200).collect::<String>(),
                        });
                    } else {
                        // Fall through to docker-elevated smartctl
                        let mut s = run_smartctl(&format!("/dev/{name}n1"));
                        if let Some(obj) = s.as_object_mut() {
                            obj.insert("hwmon".into(), hwmon.clone());
                            obj.insert("nvme_cli_denied".into(), serde_json::json!(denied));
                        }
                        smart = s;
                    }
                }
            } else if which::which("smartctl").is_ok() || repo_bin("buttersauce-smartctl").is_file()
            {
                // Controllers are nvme0; namespaces nvme0n1 — smartctl wants the ns blockdev.
                let ns = format!("/dev/{name}n1");
                let node = if Path::new(&ns).exists() {
                    ns
                } else {
                    format!("/dev/{name}")
                };
                let mut s = run_smartctl(&node);
                if let Some(obj) = s.as_object_mut() {
                    obj.insert("hwmon".into(), hwmon);
                }
                smart = s;
            }
            disks.push(serde_json::json!({
                "id": name,
                "model": model,
                "serial": serial,
                "smart": smart,
            }));
        }
    }
    // UPS / battery via sysfs
    let mut power = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let typ = read_sysfs_trimmed(&e.path().join("type"));
            let status = read_sysfs_trimmed(&e.path().join("status"));
            let capacity = match std::fs::read_to_string(e.path().join("capacity")) {
                Ok(s) => match s.trim().parse::<f64>() {
                    Ok(v) => Some(v),
                    Err(err) => {
                        tracing::debug!(%name, %err, "non-numeric power_supply capacity");
                        None
                    }
                },
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(err) => {
                    tracing::debug!(%name, %err, "failed reading power_supply capacity");
                    None
                }
            };
            power.push(serde_json::json!({
                "name": name, "type": typ, "status": status, "capacity_pct": capacity
            }));
        }
    }
    serde_json::json!({
        "ok": true,
        "disks": disks,
        "power_supply": power,
        "at": Timestamp::now().to_string(),
    })
}

pub fn ocr_document(path: &Path) -> Result<serde_json::Value, String> {
    if !path.exists() {
        return Err(format!("missing {}", path.display()));
    }
    if which::which("tesseract").is_err() {
        return Err("tesseract not installed".into());
    }
    let path_s = path
        .to_str()
        .ok_or_else(|| format!("non-UTF-8 OCR path: {}", path.display()))?
        .to_string();
    let out = buttersauce_sandbox::run("tesseract", &[path_s.as_str(), "stdout", "-l", "ita+eng"])
        .map_err(|e| e.to_string())?;
    let text = out.stdout.clone();
    if !out.success && text.trim().is_empty() {
        return Err(format!("tesseract failed: {}", out.stderr));
    }
    // Heuristic extraction for Italian bollette / receipts
    let lower = text.to_lowercase();
    let mut kwh = None;
    for line in text.lines() {
        let l = line.to_lowercase();
        if l.contains("kwh") {
            if let Some(n) = l
                .split_whitespace()
                .find_map(|t| t.replace(',', ".").parse::<f64>().ok())
            {
                kwh = Some(n);
                break;
            }
        }
    }
    let amount = lower
        .split_whitespace()
        .filter_map(|t| {
            let t = t.replace(',', ".").replace('€', "");
            t.parse::<f64>().ok()
        })
        .find(|n| *n > 5.0);
    Ok(serde_json::json!({
        "ok": true,
        "path": path.display().to_string(),
        "engine": "tesseract",
        "text": text.chars().take(4000).collect::<String>(),
        "kwh_hint": kwh,
        "amount_hint_eur": amount,
        "kind_guess": if lower.contains("bolletta") || lower.contains("energia") {
            "utility_bill"
        } else if lower.contains("fattura") || lower.contains("receipt") {
            "receipt"
        } else {
            "document"
        },
    }))
}

async fn emit_maintenance_hud(
    bb: &Arc<Blackboard>,
    workspace: &buttersauce_omniscience::SemanticWorkspace,
    items: &[serde_json::Value],
) {
    let payload = serde_json::json!({
        "kind": "home_maintenance",
        "due": items,
        "spoken": items.first().and_then(|i| i.get("name")).cloned(),
    });
    if let Err(error) = crate::semantic_bus::record(
        bb,
        workspace,
        "home_maintenance_card",
        &payload,
        "home_twin",
        None,
    )
    .await
    {
        warn!(%error, "could not persist home maintenance card");
    }
}

async fn maybe_iphone_push_to_url(url: &str, title: &str, body: &str) -> bool {
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            warn!(%err, "failed building reqwest client for iPhone webhook push");
            return false;
        }
    };
    match client
        .post(url)
        .header("Title", title)
        .header("Priority", "default")
        .header("Tags", "house,buttersauce")
        .body(body.to_string())
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => true,
        Ok(resp) => {
            warn!(status = %resp.status(), %title, "iPhone webhook push returned non-success status");
            false
        }
        Err(err) => {
            warn!(%err, %title, "iPhone webhook push request failed");
            false
        }
    }
}

async fn maybe_iphone_push(title: &str, body: &str) -> bool {
    let Ok(url) = std::env::var("BUTTERSAUCE_IPHONE_WEBHOOK_URL") else {
        return true;
    };
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return true;
    }
    maybe_iphone_push_to_url(trimmed, title, body).await
}

pub async fn run_home_twin(bb: Arc<Blackboard>, ledger: Arc<parking_lot::Mutex<LifeLedger>>) {
    let workspace = match crate::semantic_bus::workspace() {
        Ok(workspace) => workspace,
        Err(error) => {
            warn!(%error, "home twin semantic workspace unavailable");
            return;
        }
    };
    bb.emit(ButtersauceEvent::heartbeat("home_twin", true))
        .await;
    info!("home_twin online");

    // Immediate disk probe (life proof)
    let health = probe_disk_health();
    {
        let lg = ledger.lock();
        if let Err(error) =
            lg.record_telemetry("home", "disk", "smart_snapshot", None, None, &health)
        {
            warn!(%error, "failed to record initial home disk telemetry");
        }
        for d in health
            .get("disks")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
        {
            let id = format!(
                "disk.{}",
                d.get("id").and_then(|v| v.as_str()).unwrap_or("x")
            );
            if let Err(error) = lg.upsert_asset(&crate::ledger::AssetUpsert {
                id: &id,
                domain: "home",
                name: d.get("model").and_then(|v| v.as_str()).unwrap_or("disk"),
                kind: "storage",
                location: Some("desk PC"),
                serial: d.get("serial").and_then(|v| v.as_str()),
                installed_on: None,
                next_service_on: None,
                interval_days: None,
                notes: None,
                meta: d,
            }) {
                warn!(%error, %id, "failed to upsert disk asset");
            }
            let smart_ok = d
                .pointer("/smart/ok")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            if !smart_ok {
                if let Err(error) = lg.raise_alert(&crate::ledger::AlertRaise {
                    id: &format!("alert-{id}"),
                    domain: "home",
                    severity: "critical",
                    title: "Disk SMART warning",
                    body: &format!("{id} reported unhealthy"),
                    due_on: None,
                    asset_id: Some(&id),
                }) {
                    warn!(%error, %id, "failed to raise disk SMART alert");
                }
            }
        }
    }
    if let Err(error) = crate::semantic_bus::record(
        &bb,
        &workspace,
        "home_disk_health",
        &health,
        "home_twin",
        None,
    )
    .await
    {
        warn!(%error, "could not persist initial disk health");
    }

    let mut tick = tokio::time::interval(std::time::Duration::from_secs(300));
    let mut cursor_poll = tokio::time::interval(std::time::Duration::from_millis(250));
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let due = {
                    let lg = ledger.lock();
                    match lg.due_within_days(14) {
                        Ok(items) => items,
                        Err(error) => {
                            warn!(%error, "failed querying home due maintenance items");
                            Vec::new()
                        }
                    }
                };
                if !due.is_empty() {
                    for item in &due {
                        let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("x");
                        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("asset");
                        let when = item.get("next_service_on").and_then(|v| v.as_str()).unwrap_or("?");
                        let alert_id = format!("due-{id}-{when}");
                        {
                            let lg = ledger.lock();
                            if let Err(error) = lg.raise_alert(&crate::ledger::AlertRaise {
                                id: &alert_id,
                                domain: "home",
                                severity: "warn",
                                title: &format!("Due: {name}"),
                                body: &format!("{name} service window hits {when}"),
                                due_on: Some(when),
                                asset_id: Some(id),
                            }) {
                                warn!(%error, %alert_id, "failed to raise home due alert");
                            }
                        }
                    }
                    emit_maintenance_hud(&bb, &workspace, &due).await;
                    let payload = serde_json::json!({"items": due});
                    if let Err(error) = crate::semantic_bus::record(
                        &bb, &workspace, "home_due", &payload, "home_twin", None
                    ).await {
                        warn!(%error, "could not persist scheduled home due list");
                    }
                }
                // push unpushed
                let alerts = {
                    let lg = ledger.lock();
                    match lg.unpushed_alerts() {
                        Ok(items) => items,
                        Err(error) => {
                            warn!(%error, "failed querying unpushed home alerts");
                            Vec::new()
                        }
                    }
                };
                for a in alerts {
                    let title = a.get("title").and_then(|v| v.as_str()).unwrap_or("BUTTERSAUCE home");
                    let body = a.get("body").and_then(|v| v.as_str()).unwrap_or("");
                    if maybe_iphone_push(title, body).await {
                        if let Some(id) = a.get("id").and_then(|v| v.as_str()) {
                            let lg = ledger.lock();
                            if let Err(error) = lg.mark_alert_pushed(id) {
                                warn!(%error, %id, "failed to mark alert pushed");
                            }
                        }
                    }
                }
            }
            _ = cursor_poll.tick() => {
                let changes = match workspace.pending_changes("home_twin", 100) {
                    Ok(changes) => changes,
                    Err(error) => {
                        warn!(%error, "home twin could not read semantic changes");
                        continue;
                    }
                };
                for change in changes {
                    let Some(domain) = change.record.domain.strip_prefix("intent/") else {
                        if let Err(error) = workspace.advance_consumer_cursor("home_twin", change.cursor) {
                            warn!(%error, cursor = change.cursor, "home twin cursor advance failed");
                            break;
                        }
                        continue;
                    };
                    if !matches!(
                        domain,
                        "home_due_check" | "home_status" | "home_ocr" | "bill_ocr"
                            | "home_inventory" | "home_disk_probe" | "home_mqtt_probe"
                            | "home_energy_probe"
                    ) {
                        if let Err(error) = workspace.advance_consumer_cursor("home_twin", change.cursor) {
                            warn!(%error, cursor = change.cursor, "home twin cursor advance failed");
                            break;
                        }
                        continue;
                    }
                    let result = process_home_intent(
                        &bb,
                        &workspace,
                        &ledger,
                        domain,
                        &change.record.metadata,
                        change.cursor,
                    ).await;
                    if let Err(error) = result {
                        warn!(%error, cursor = change.cursor, domain, "home intent left pending for retry");
                        break;
                    }
                    if let Err(error) = workspace.advance_consumer_cursor("home_twin", change.cursor) {
                        warn!(%error, cursor = change.cursor, "home twin cursor advance failed");
                        break;
                    }
                }
            }
        }
    }
}

async fn process_home_intent(
    bb: &Arc<Blackboard>,
    workspace: &buttersauce_omniscience::SemanticWorkspace,
    ledger: &Arc<parking_lot::Mutex<LifeLedger>>,
    domain: &str,
    payload: &serde_json::Value,
    cursor: i64,
) -> Result<(), String> {
    let (response_domain, response) = match domain {
        "home_due_check" | "home_status" => {
            let due = ledger
                .lock()
                .due_within_days(14)
                .map_err(|error| error.to_string())?;
            emit_maintenance_hud(bb, workspace, &due).await;
            (
                "home_due",
                serde_json::json!({"items": due, "disk": probe_disk_health()}),
            )
        }
        "home_ocr" | "bill_ocr" => {
            let Some(path) = payload
                .get("path")
                .and_then(|value| value.as_str())
                .map(PathBuf::from)
            else {
                crate::semantic_bus::record(
                    bb,
                    workspace,
                    "home_ocr_result",
                    &serde_json::json!({"ok": false, "error": "path required"}),
                    "home_twin",
                    Some(cursor),
                )
                .await
                .map_err(|error| error.to_string())?;
                return Ok(());
            };
            let response = match tokio::task::spawn_blocking(move || ocr_document(&path)).await {
                Ok(Ok(doc)) => {
                    let id = uuid::Uuid::new_v4().to_string();
                    if let Err(error) =
                        ledger
                            .lock()
                            .insert_document(&crate::ledger::DocumentInsert {
                                id: &id,
                                domain: "home",
                                kind: doc
                                    .get("kind_guess")
                                    .and_then(|value| value.as_str())
                                    .unwrap_or("document"),
                                title: path_file_name_fallback(&doc),
                                path: doc.get("path").and_then(|value| value.as_str()),
                                extracted: &doc,
                                due_on: None,
                                asset_id: None,
                            })
                    {
                        warn!(%error, "could not store OCR document in life ledger");
                    }
                    doc
                }
                Ok(Err(error)) => serde_json::json!({"ok": false, "error": error}),
                Err(error) => serde_json::json!({"ok": false, "error": error.to_string()}),
            };
            ("home_ocr_result", response)
        }
        "home_inventory" => {
            let query = payload
                .get("query")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let response = match ledger.lock().inventory_search(query) {
                Ok(hits) => serde_json::json!({"ok": true, "hits": hits}),
                Err(error) => serde_json::json!({"ok": false, "error": error.to_string()}),
            };
            ("home_inventory_result", response)
        }
        "home_disk_probe" => ("home_disk_health", probe_disk_health()),
        "home_mqtt_probe" | "home_energy_probe" => {
            let response = match tokio::task::spawn_blocking(probe_mqtt_energy).await {
                Ok(response) => response,
                Err(error) => serde_json::json!({"ok": false, "error": error.to_string()}),
            };
            ("home_mqtt_energy", response)
        }
        _ => return Err(format!("unsupported home intent `{domain}`")),
    };
    crate::semantic_bus::record(
        bb,
        workspace,
        response_domain,
        &response,
        "home_twin",
        Some(cursor),
    )
    .await
    .map_err(|error| error.to_string())?;
    Ok(())
}

fn path_file_name_fallback(doc: &serde_json::Value) -> &str {
    doc.get("path")
        .and_then(|v| v.as_str())
        .and_then(|p| Path::new(p).file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("document")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::StatusCode, routing::post, Router};

    #[tokio::test]
    async fn maybe_iphone_push_reports_http_failure_and_success() {
        let app = Router::new()
            .route("/ok", post(|| async { StatusCode::OK }))
            .route(
                "/fail",
                post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            );
        let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(l) => l,
            Err(err) => panic!("bind webhook test listener failed: {err}"),
        };
        let addr = match listener.local_addr() {
            Ok(a) => a,
            Err(err) => panic!("local_addr failed: {err}"),
        };
        tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                eprintln!("webhook test server error: {err}");
            }
        });

        assert!(
            maybe_iphone_push_to_url(&format!("http://{addr}/ok"), "Test", "Body").await,
            "200 OK webhook must return true"
        );
        assert!(
            !maybe_iphone_push_to_url(&format!("http://{addr}/fail"), "Test", "Body").await,
            "500 webhook must return false so alert stays unpushed for retry"
        );
    }

    #[test]
    fn ocr_document_rejects_missing_file() {
        let missing = std::env::temp_dir().join(format!(
            "buttersauce-ocr-missing-{}.png",
            uuid::Uuid::new_v4()
        ));
        let err = match ocr_document(&missing) {
            Ok(v) => panic!("expected missing OCR path to fail, got {v}"),
            Err(e) => e,
        };
        assert!(err.contains("missing"), "unexpected error: {err}");
    }

    #[test]
    fn read_sysfs_trimmed_reads_existing_and_handles_missing() {
        let dir = std::env::temp_dir().join(format!("buttersauce-sysfs-{}", uuid::Uuid::new_v4()));
        if let Err(err) = std::fs::create_dir_all(&dir) {
            panic!("create temp sysfs dir failed: {err}");
        }
        let existing = dir.join("model");
        if let Err(err) = std::fs::write(&existing, "  Samsung 990 PRO \n") {
            panic!("write temp model failed: {err}");
        }
        assert_eq!(read_sysfs_trimmed(&existing), "Samsung 990 PRO");
        assert_eq!(read_sysfs_trimmed(&dir.join("absent")), "");
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup temp sysfs dir failed: {err}");
        }
    }
}
