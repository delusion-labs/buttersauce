//! LAN radar + MQTT ping + BLE proximity — local only.

use std::time::Duration;

use pnet_datalink;
use rumqttc::{AsyncClient, EventLoop, MqttOptions};
use serde_json::{json, Value};
use thiserror::Error;
use tracing::warn;

#[derive(Debug, Error)]
pub enum MeshError {
    #[error("{0}")]
    Msg(String),
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ArpEntry {
    pub ip: String,
    pub mac: String,
    pub device: String,
}

pub struct MeshRadar;

impl MeshRadar {
    pub fn list_interfaces() -> Vec<Value> {
        pnet_datalink::interfaces()
            .into_iter()
            .filter(|i| !i.is_loopback() && i.is_up())
            .map(|i| {
                json!({
                    "name": i.name,
                    "ips": i.ips.iter().map(|ip| ip.to_string()).collect::<Vec<_>>(),
                })
            })
            .collect()
    }

    pub fn read_arp_table() -> Vec<ArpEntry> {
        let mut out = Vec::new();
        let Ok(data) = std::fs::read_to_string("/proc/net/arp") else {
            return out;
        };
        for line in data.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 6 {
                continue;
            }
            let ip = cols[0];
            let mac = cols[3];
            if mac == "00:00:00:00:00:00" {
                continue;
            }
            out.push(ArpEntry {
                ip: ip.to_string(),
                mac: mac.to_string(),
                device: cols[5].to_string(),
            });
        }
        out
    }

    pub fn mdns_hint_from_arp() -> Value {
        let arp = Self::read_arp_table();
        let locals: Vec<_> = arp
            .iter()
            .filter(|e| e.ip.starts_with("192.168.") || e.ip.starts_with("10."))
            .take(32)
            .map(|e| json!({"ip": e.ip, "mac": e.mac, "if": e.device}))
            .collect();
        json!({
            "arp_count": arp.len(),
            "lan_hosts": locals,
            "interfaces": Self::list_interfaces(),
        })
    }

    /// BLE proximity scan (btleplug) — returns nearby peripheral names/RSSI when adapter up.
    pub async fn ble_proximity_scan(secs: u64) -> Value {
        match ble_scan_inner(secs).await {
            Ok(v) => v,
            Err(e) => {
                warn!(error = %e, "ble scan");
                json!({"ok": false, "error": e, "devices": []})
            }
        }
    }

    /// Try MQTT connect; Ok(true) if broker alive, Ok(false) if refused/timeout.
    pub async fn mqtt_probe(broker: &str, port: u16) -> Result<bool, MeshError> {
        let id = format!("buttersauce-mesh-{}", uuid::Uuid::new_v4());
        let mut opts = MqttOptions::new(id, broker, port);
        opts.set_keep_alive(Duration::from_secs(5));
        let (_client, mut eventloop): (AsyncClient, EventLoop) = AsyncClient::new(opts, 10);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => return Ok(false),
                ev = eventloop.poll() => {
                    match ev {
                        Ok(rumqttc::Event::Incoming(rumqttc::Packet::ConnAck(_))) => return Ok(true),
                        Err(_) => return Ok(false),
                        _ => {}
                    }
                }
            }
        }
    }
}

async fn ble_scan_inner(secs: u64) -> Result<Value, String> {
    use btleplug::api::{Central, Manager as _, Peripheral as _, ScanFilter};
    use btleplug::platform::Manager;

    let manager = Manager::new().await.map_err(|e| e.to_string())?;
    let adapters = manager.adapters().await.map_err(|e| e.to_string())?;
    let central = adapters
        .into_iter()
        .next()
        .ok_or_else(|| "no bluetooth adapter".to_string())?;
    central
        .start_scan(ScanFilter::default())
        .await
        .map_err(|e| e.to_string())?;
    tokio::time::sleep(Duration::from_secs(secs.max(1))).await;
    let peris = central.peripherals().await.map_err(|e| e.to_string())?;
    let mut devices = Vec::new();
    for p in peris.into_iter().take(32) {
        let props = p.properties().await.ok().flatten();
        let Some(props) = props else { continue };
        devices.push(json!({
            "name": props.local_name,
            "address": props.address.to_string(),
            "rssi": props.rssi,
            "tx_power": props.tx_power_level,
        }));
    }
    if let Err(err) = central.stop_scan().await {
        tracing::debug!(error = %err, "bluetooth stop_scan failed");
    }
    Ok(json!({
        "ok": true,
        "adapter": "default",
        "count": devices.len(),
        "devices": devices,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arp_or_interfaces_nonempty_on_linux() {
        let arp = MeshRadar::read_arp_table();
        let ifs = MeshRadar::list_interfaces();
        assert!(!arp.is_empty() || !ifs.is_empty());
    }

    #[tokio::test]
    async fn mqtt_localhost_best_effort() {
        match MeshRadar::mqtt_probe("127.0.0.1", 1883).await {
            Ok(_reachable) => {}
            Err(err) => assert!(
                !err.to_string().is_empty(),
                "mqtt_probe Err must include context"
            ),
        }
    }
}
