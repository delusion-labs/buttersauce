//! Electronics lab — serial watch, BOM/inventory, addr2line crash decode.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{ButtersauceEvent, HudSlot, UiDirective};
use tracing::{info, warn};

use crate::ledger::LifeLedger;

fn list_ttys() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir("/dev") {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with("ttyUSB") || n.starts_with("ttyACM") {
                out.push(format!("/dev/{n}"));
            }
        }
    }
    out.sort();
    out
}

/// Decode HardFault / Guru addresses with llvm/binutils addr2line against an ELF.
pub fn addr2line_decode(elf: &Path, addrs: &[String]) -> serde_json::Value {
    if !elf.exists() {
        return serde_json::json!({"ok": false, "error": format!("missing elf {}", elf.display())});
    }
    let addr2line = which::which("addr2line")
        .or_else(|_| which::which("llvm-addr2line"))
        .ok();
    let Some(bin) = addr2line else {
        return serde_json::json!({"ok": false, "error": "addr2line not found"});
    };
    let mut frames = Vec::new();
    for a in addrs {
        let a = a.trim().trim_start_matches("0x");
        let arg = format!("0x{a}");
        let bin_s = bin.display().to_string();
        match buttersauce_sandbox::run(
            &bin_s,
            &["-e", &elf.display().to_string(), "-f", "-C", "-p", &arg],
        ) {
            Ok(out) => {
                frames.push(serde_json::json!({
                    "addr": arg,
                    "line": out.stdout.as_str().trim().to_string(),
                    "ok": out.success,
                }));
            }
            Err(e) => frames.push(serde_json::json!({"addr": arg, "error": e.to_string()})),
        }
    }
    serde_json::json!({"ok": true, "elf": elf.display().to_string(), "frames": frames})
}

fn extract_fault_addrs(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in text.split_whitespace() {
        let t = token.trim_matches(|c: char| !c.is_ascii_hexdigit() && c != 'x');
        if let Some(rest) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
            if (6..=16).contains(&rest.len()) && rest.chars().all(|c| c.is_ascii_hexdigit()) {
                out.push(rest.to_string());
            }
        }
    }
    out.truncate(12);
    out
}

fn parse_kicad_bom_csv(path: &Path) -> Result<serde_json::Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut lines = text.lines();
    let header = lines.next().unwrap_or("").to_lowercase();
    let cols: Vec<&str> = header
        .split(',')
        .map(|s| s.trim().trim_matches('"'))
        .collect();
    let mut rows = Vec::new();
    for line in lines.take(200) {
        if line.trim().is_empty() {
            continue;
        }
        let cells: Vec<String> = line
            .split(',')
            .map(|s| s.trim().trim_matches('"').to_string())
            .collect();
        let mut obj = serde_json::Map::new();
        for (i, c) in cols.iter().enumerate() {
            if let Some(v) = cells.get(i) {
                obj.insert((*c).to_string(), serde_json::json!(v));
            }
        }
        rows.push(serde_json::Value::Object(obj));
    }
    Ok(
        serde_json::json!({"ok": true, "path": path.display().to_string(), "rows": rows, "count": rows.len()}),
    )
}

pub async fn run_lab_bench(bb: Arc<Blackboard>, ledger: Arc<parking_lot::Mutex<LifeLedger>>) {
    let workspace = match crate::semantic_bus::workspace() {
        Ok(workspace) => workspace,
        Err(error) => {
            warn!(%error, "lab bench semantic workspace unavailable");
            return;
        }
    };
    bb.emit(ButtersauceEvent::heartbeat("lab_bench", true))
        .await;
    info!("lab_bench online");

    let mut last_ports = list_ttys();
    if let Err(error) = crate::semantic_bus::record(
        &bb,
        &workspace,
        "lab_serial_ports",
        &serde_json::json!({"ports": last_ports}),
        "lab_bench",
        None,
    )
    .await
    {
        warn!(%error, "could not persist initial serial port census");
    }

    let mut poll = tokio::time::interval(Duration::from_secs(5));
    let mut cursor_poll = tokio::time::interval(Duration::from_millis(250));
    loop {
        tokio::select! {
            _ = poll.tick() => {
                let now = list_ttys();
                if now != last_ports {
                    let added: Vec<_> = now.iter().filter(|p| !last_ports.contains(p)).cloned().collect();
                    let removed: Vec<_> = last_ports.iter().filter(|p| !now.contains(p)).cloned().collect();
                    last_ports = now.clone();
                    if let Err(error) = crate::semantic_bus::record(
                        &bb,
                        &workspace,
                        "lab_serial_change",
                        &serde_json::json!({"ports": now, "added": added, "removed": removed}),
                        "lab_bench",
                        None,
                    ).await {
                        warn!(%error, "could not persist serial port change");
                    }
                }
            }
            _ = cursor_poll.tick() => {
                let changes = match workspace.pending_changes("lab_bench", 100) {
                    Ok(changes) => changes,
                    Err(error) => {
                        warn!(%error, "lab bench could not read semantic changes");
                        continue;
                    }
                };
                for change in changes {
                    let Some(domain) = change.record.domain.strip_prefix("intent/") else {
                        if let Err(error) = workspace.advance_consumer_cursor("lab_bench", change.cursor) {
            warn!(%error, cursor = change.cursor, "lab bench cursor advance failed");
            break;
                        }
                        continue;
                    };
                    let payload = &change.record.metadata;
                    let response_domain = match domain {
                        "lab_inventory" | "lab_part_lookup" => Some("lab_inventory_result"),
                        "lab_bom" => Some("lab_bom_result"),
                        "lab_crash_decode" | "lab_addr2line" => Some("lab_crash_result"),
                        "lab_status" => Some("lab_status_result"),
                        _ => None,
                    };
                    let Some(response_domain) = response_domain else {
                        if let Err(error) = workspace.advance_consumer_cursor("lab_bench", change.cursor) {
            warn!(%error, cursor = change.cursor, "lab bench cursor advance failed");
            break;
                        }
                        continue;
                    };
                    let response = match domain {
                        "lab_inventory" | "lab_part_lookup" => {
            let query = payload.get("query").or_else(|| payload.get("part")).and_then(|v| v.as_str()).unwrap_or("");
            let hits = {
                let ledger = ledger.lock();
                match ledger.inventory_search(query) {
                    Ok(rows) => rows,
                    Err(err) => {
                        warn!(%err, %query, "lab inventory_search failed");
                        Vec::new()
                    }
                }
            };
            let response = serde_json::json!({"ok": true, "query": query, "hits": hits});
            bb.emit(ButtersauceEvent::ui(UiDirective::OpenModule {
                window_id: "lab-bench".into(),
                route: "research.html".into(),
                title: "BUTTERSAUCE · Lab Bench".into(),
                monitor_slot: HudSlot::LeftResearch,
                payload: response.clone(),
                always_on_top: Some(false),
                dismiss_ms: Some(120_000),
                ttl_secs: None,
                user_initiated: None,
            })).await;
            response
                        }
                        "lab_bom" => {
                            match payload
                                .get("path")
                                .and_then(|v| v.as_str())
                                .map(PathBuf::from)
                            {
                                None => serde_json::json!({"ok": false, "error": "path required"}),
                                Some(path) => {
                                    let bom = tokio::task::spawn_blocking(move || parse_kicad_bom_csv(&path))
                                        .await
                                        .unwrap_or_else(|error| Err(error.to_string()));
                                    match bom {
                                        Ok(mut doc) => {
                                            let mut missing = Vec::new();
                                            if let Some(rows) = doc.get("rows").and_then(|v| v.as_array()) {
                                                let ledger = ledger.lock();
                                                for row in rows.iter().take(30) {
                                                    let name = row
                                                        .get("value")
                                                        .or_else(|| row.get("Value"))
                                                        .or_else(|| row.get("part"))
                                                        .or_else(|| row.get("Part"))
                                                        .and_then(|v| v.as_str())
                                                        .unwrap_or("");
                                                    if !name.is_empty() {
                                                        let found = match ledger.inventory_search(name) {
                                                            Ok(rows) => !rows.is_empty(),
                                                            Err(err) => {
                                                                warn!(%err, part = name, "lab BOM inventory lookup failed");
                                                                false
                                                            }
                                                        };
                                                        if !found {
                                                            missing.push(name.to_string());
                                                        }
                                                    }
                                                }
                            }
                                            doc["missing_local"] = serde_json::json!(missing);
                                            doc
                        }
                                        Err(error) => serde_json::json!({"ok": false, "error": error}),
                    }
                }
            }
                        }
                        "lab_crash_decode" | "lab_addr2line" => {
                            match payload
                                .get("elf")
                                .and_then(|v| v.as_str())
                                .map(PathBuf::from)
                            {
                                None => serde_json::json!({"ok": false, "error": "elf path required"}),
                                Some(elf) => {
                                    let mut addrs: Vec<String> = match payload
                                        .get("addrs")
                                        .and_then(|v| v.as_array())
                                    {
                                        Some(items) => items
                                            .iter()
                                            .filter_map(|item| item.as_str().map(str::to_owned))
                                            .collect(),
                                        None => Vec::new(),
                                    };
                                    if addrs.is_empty() {
                                        if let Some(text) = payload.get("log").and_then(|v| v.as_str()) {
                                            addrs = extract_fault_addrs(text);
                                        }
                                    }
                                    let decoded =
                                        tokio::task::spawn_blocking(move || addr2line_decode(&elf, &addrs))
                                            .await
                                            .unwrap_or_else(|error| {
                                                serde_json::json!({"ok": false, "error": error.to_string()})
                                            });
                                    bb.emit(ButtersauceEvent::ui(UiDirective::OpenModule {
                                        window_id: "lab-crash".into(),
                                        route: "activity.html".into(),
                                        title: "BUTTERSAUCE · Crash Decode".into(),
                                        monitor_slot: HudSlot::BottomDiffDrawer,
                                        payload: decoded.clone(),
                                        always_on_top: Some(false),
                                        dismiss_ms: Some(180_000),
                                        ttl_secs: None,
                                        user_initiated: None,
                                    }))
                                    .await;
                                    decoded
                }
            }
                        }
                        "lab_status" => serde_json::json!({"ports": list_ttys()}),
                        "lab_decode_hex" => {
                            let hex = payload.get("hex").and_then(|v| v.as_str()).unwrap_or("");
                            match decode_hex_frame(hex) {
                                Ok(v) => v,
                                Err(e) => serde_json::json!({"ok": false, "error": e}),
                            }
                        }
                        other => serde_json::json!({
                            "ok": false,
                            "error": format!("unsupported lab intent `{other}`")
                        }),
                    };
                    if let Err(error) = crate::semantic_bus::record(
                        &bb,
                        &workspace,
                        response_domain,
                        &response,
                        "lab_bench",
                        Some(change.cursor),
                    ).await {
                        warn!(%error, cursor = change.cursor, "lab bench could not persist request result");
                        break;
                    }
                    if let Err(error) = workspace.advance_consumer_cursor("lab_bench", change.cursor) {
                        warn!(%error, cursor = change.cursor, "lab bench cursor advance failed");
                        break;
                    }
                }
            }
        }
    }
}

/// Deterministic hex/CAN frame decoder (`LAB-06`) so serial/OBD hex payloads are decoded
/// without relying on LLM mental arithmetic.
pub fn decode_hex_frame(raw: &str) -> Result<serde_json::Value, String> {
    let cleaned: String = raw.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if cleaned.is_empty() || !cleaned.len().is_multiple_of(2) {
        return Err("hex frame must contain a non-empty even number of hex digits".into());
    }
    let mut bytes = Vec::with_capacity(cleaned.len() / 2);
    for i in (0..cleaned.len()).step_by(2) {
        let b = u8::from_str_radix(&cleaned[i..i + 2], 16)
            .map_err(|e| format!("invalid hex byte: {e}"))?;
        bytes.push(b);
    }
    let ascii: String = bytes
        .iter()
        .map(|&b| {
            if (0x20..=0x7e).contains(&b) {
                b as char
            } else {
                '.'
            }
        })
        .collect();
    let u16_be = if bytes.len() >= 2 {
        Some(u16::from_be_bytes([bytes[0], bytes[1]]))
    } else {
        None
    };
    Ok(serde_json::json!({
        "ok": true,
        "len": bytes.len(),
        "bytes": bytes,
        "ascii": ascii,
        "u16_be": u16_be,
    }))
}

#[cfg(test)]
mod tests {
    use super::decode_hex_frame;

    #[test]
    fn decode_hex_frame_parses_bytes_ascii_and_rejects_odd_input() {
        let out = decode_hex_frame("48 65 6C 6C 6F").expect("valid hex");
        assert_eq!(out["len"], 5);
        assert_eq!(out["ascii"], "Hello");
        assert_eq!(out["u16_be"], 0x4865);
        assert!(decode_hex_frame("ABC").is_err());
    }
}
