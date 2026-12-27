//! Shared life-ops SQLite ledger — home / auto / lab / fleet.
//! Path: `~/buttersauce/data/life/life.sqlite` (override `BUTTERSAUCE_LIFE_DB`).

use std::path::{Path, PathBuf};

use jiff::{tz::TimeZone, SignedDuration, Timestamp};
use rusqlite::{params, Connection};
use tracing::info;

pub fn default_db_path() -> PathBuf {
    std::env::var("BUTTERSAUCE_LIFE_DB")
        .map(PathBuf::from)
        .unwrap_or_else(|_| crate::config::default_repo_dir().join("data/life/life.sqlite"))
}

pub struct AssetUpsert<'a> {
    pub id: &'a str,
    pub domain: &'a str,
    pub name: &'a str,
    pub kind: &'a str,
    pub location: Option<&'a str>,
    pub serial: Option<&'a str>,
    pub installed_on: Option<&'a str>,
    pub next_service_on: Option<&'a str>,
    pub interval_days: Option<i64>,
    pub notes: Option<&'a str>,
    pub meta: &'a serde_json::Value,
}

pub struct InventoryUpsert<'a> {
    pub id: &'a str,
    pub domain: &'a str,
    pub name: &'a str,
    pub qty: f64,
    pub location: Option<&'a str>,
    pub barcode: Option<&'a str>,
    pub meta: &'a serde_json::Value,
}

pub struct DocumentInsert<'a> {
    pub id: &'a str,
    pub domain: &'a str,
    pub kind: &'a str,
    pub title: &'a str,
    pub path: Option<&'a str>,
    pub extracted: &'a serde_json::Value,
    pub due_on: Option<&'a str>,
    pub asset_id: Option<&'a str>,
}

pub struct AlertRaise<'a> {
    pub id: &'a str,
    pub domain: &'a str,
    pub severity: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    pub due_on: Option<&'a str>,
    pub asset_id: Option<&'a str>,
}

pub struct LifeLedger {
    _path: PathBuf,
    conn: Connection,
}

impl LifeLedger {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let conn = Connection::open(&path).map_err(|e| e.to_string())?;
        conn.execute_batch(
            r#"
            PRAGMA journal_mode=WAL;
            CREATE TABLE IF NOT EXISTS assets (
              id TEXT PRIMARY KEY,
              domain TEXT NOT NULL,
              name TEXT NOT NULL,
              kind TEXT,
              location TEXT,
              serial TEXT,
              installed_on TEXT,
              next_service_on TEXT,
              interval_days INTEGER,
              notes TEXT,
              meta_json TEXT,
              updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS documents (
              id TEXT PRIMARY KEY,
              domain TEXT NOT NULL,
              asset_id TEXT,
              kind TEXT,
              title TEXT,
              path TEXT,
              extracted_json TEXT,
              due_on TEXT,
              created_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS inventory (
              id TEXT PRIMARY KEY,
              domain TEXT NOT NULL,
              sku TEXT,
              name TEXT NOT NULL,
              qty REAL NOT NULL,
              unit TEXT,
              location TEXT,
              barcode TEXT,
              meta_json TEXT,
              updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS telemetry (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              domain TEXT NOT NULL,
              source TEXT NOT NULL,
              metric TEXT NOT NULL,
              value REAL,
              unit TEXT,
              detail_json TEXT,
              at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS alerts (
              id TEXT PRIMARY KEY,
              domain TEXT NOT NULL,
              severity TEXT NOT NULL,
              title TEXT NOT NULL,
              body TEXT,
              due_on TEXT,
              asset_id TEXT,
              pushed INTEGER NOT NULL DEFAULT 0,
              created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_assets_next ON assets(next_service_on);
            CREATE INDEX IF NOT EXISTS idx_alerts_due ON alerts(due_on);
            "#,
        )
        .map_err(|e| e.to_string())?;
        info!(path = %path.display(), "life ledger open");
        Ok(Self { _path: path, conn })
    }

    pub fn upsert_asset(&self, asset: &AssetUpsert<'_>) -> Result<(), String> {
        let now = Timestamp::now().to_string();
        self.conn
            .execute(
                r#"INSERT INTO assets(id,domain,name,kind,location,serial,installed_on,next_service_on,interval_days,notes,meta_json,updated_at)
                   VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
                   ON CONFLICT(id) DO UPDATE SET
                     name=excluded.name, kind=excluded.kind, location=excluded.location,
                     serial=excluded.serial, installed_on=excluded.installed_on,
                     next_service_on=excluded.next_service_on, interval_days=excluded.interval_days,
                     notes=excluded.notes, meta_json=excluded.meta_json, updated_at=excluded.updated_at"#,
                params![
                    asset.id,
                    asset.domain,
                    asset.name,
                    asset.kind,
                    asset.location,
                    asset.serial,
                    asset.installed_on,
                    asset.next_service_on,
                    asset.interval_days,
                    asset.notes,
                    asset.meta.to_string(),
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn upsert_inventory(&self, item: &InventoryUpsert<'_>) -> Result<(), String> {
        let now = Timestamp::now().to_string();
        self.conn
            .execute(
                r#"INSERT INTO inventory(id,domain,sku,name,qty,unit,location,barcode,meta_json,updated_at)
                   VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
                   ON CONFLICT(id) DO UPDATE SET qty=excluded.qty, location=excluded.location,
                     barcode=excluded.barcode, meta_json=excluded.meta_json, updated_at=excluded.updated_at"#,
                params![
                    item.id,
                    item.domain,
                    item.meta.get("sku").and_then(|v| v.as_str()),
                    item.name,
                    item.qty,
                    item.meta.get("unit").and_then(|v| v.as_str()).unwrap_or("ea"),
                    item.location,
                    item.barcode,
                    item.meta.to_string(),
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn insert_document(&self, doc: &DocumentInsert<'_>) -> Result<(), String> {
        let now = Timestamp::now().to_string();
        self.conn
            .execute(
                r#"INSERT OR REPLACE INTO documents(id,domain,asset_id,kind,title,path,extracted_json,due_on,created_at)
                   VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)"#,
                params![
                    doc.id,
                    doc.domain,
                    doc.asset_id,
                    doc.kind,
                    doc.title,
                    doc.path,
                    doc.extracted.to_string(),
                    doc.due_on,
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn record_telemetry(
        &self,
        domain: &str,
        source: &str,
        metric: &str,
        value: Option<f64>,
        unit: Option<&str>,
        detail: &serde_json::Value,
    ) -> Result<(), String> {
        let now = Timestamp::now().to_string();
        self.conn
            .execute(
                r#"INSERT INTO telemetry(domain,source,metric,value,unit,detail_json,at)
                   VALUES(?1,?2,?3,?4,?5,?6,?7)"#,
                params![domain, source, metric, value, unit, detail.to_string(), now],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn raise_alert(&self, alert: &AlertRaise<'_>) -> Result<(), String> {
        let now = Timestamp::now().to_string();
        self.conn
            .execute(
                r#"INSERT OR IGNORE INTO alerts(id,domain,severity,title,body,due_on,asset_id,pushed,created_at)
                   VALUES(?1,?2,?3,?4,?5,?6,?7,0,?8)"#,
                params![
                    alert.id,
                    alert.domain,
                    alert.severity,
                    alert.title,
                    alert.body,
                    alert.due_on,
                    alert.asset_id,
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn due_within_days(&self, days: i64) -> Result<Vec<serde_json::Value>, String> {
        let now = Timestamp::now();
        let today = now.to_zoned(TimeZone::UTC).date();
        let limit_date = (now + SignedDuration::from_hours(days.saturating_mul(24)))
            .to_zoned(TimeZone::UTC)
            .date();
        let limit = limit_date.strftime("%Y-%m-%d").to_string();
        let today_s = today.strftime("%Y-%m-%d").to_string();
        let mut stmt = self
            .conn
            .prepare(
                r#"SELECT id, domain, name, kind, next_service_on, notes, meta_json
                   FROM assets
                   WHERE next_service_on IS NOT NULL AND next_service_on <= ?1
                   ORDER BY next_service_on ASC"#,
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![limit], |r| {
                Ok(serde_json::json!({
                    "id": r.get::<_, String>(0)?,
                    "domain": r.get::<_, String>(1)?,
                    "name": r.get::<_, String>(2)?,
                    "kind": r.get::<_, Option<String>>(3)?,
                    "next_service_on": r.get::<_, String>(4)?,
                    "notes": r.get::<_, Option<String>>(5)?,
                    "meta": serde_json::from_str::<serde_json::Value>(
                        &r.get::<_, String>(6).unwrap_or_else(|_| "{}".into())
                    ).unwrap_or(serde_json::json!({})),
                    "window_start": today_s,
                }))
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn unpushed_alerts(&self) -> Result<Vec<serde_json::Value>, String> {
        let mut stmt = self
            .conn
            .prepare(
                r#"SELECT id, domain, severity, title, body, due_on, asset_id
                   FROM alerts WHERE pushed=0 ORDER BY created_at ASC"#,
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok(serde_json::json!({
                    "id": r.get::<_, String>(0)?,
                    "domain": r.get::<_, String>(1)?,
                    "severity": r.get::<_, String>(2)?,
                    "title": r.get::<_, String>(3)?,
                    "body": r.get::<_, Option<String>>(4)?,
                    "due_on": r.get::<_, Option<String>>(5)?,
                    "asset_id": r.get::<_, Option<String>>(6)?,
                }))
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn mark_alert_pushed(&self, id: &str) -> Result<(), String> {
        self.conn
            .execute("UPDATE alerts SET pushed=1 WHERE id=?1", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn asset_by_id(&self, id: &str) -> Result<Option<serde_json::Value>, String> {
        let mut stmt = self
            .conn
            .prepare(
                r#"SELECT id, domain, name, kind, location, serial, installed_on, next_service_on, notes, meta_json
                   FROM assets WHERE id=?1"#,
            )
            .map_err(|e| e.to_string())?;
        let mut rows = stmt
            .query_map(params![id], |r| {
                Ok(serde_json::json!({
                    "id": r.get::<_, String>(0)?,
                    "domain": r.get::<_, String>(1)?,
                    "name": r.get::<_, String>(2)?,
                    "kind": r.get::<_, Option<String>>(3)?,
                    "location": r.get::<_, Option<String>>(4)?,
                    "serial": r.get::<_, Option<String>>(5)?,
                    "installed_on": r.get::<_, Option<String>>(6)?,
                    "next_service_on": r.get::<_, Option<String>>(7)?,
                    "notes": r.get::<_, Option<String>>(8)?,
                    "meta": serde_json::from_str::<serde_json::Value>(
                        &r.get::<_, String>(9).unwrap_or_else(|_| "{}".into())
                    ).unwrap_or(serde_json::json!({})),
                }))
            })
            .map_err(|e| e.to_string())?;
        rows.next().transpose().map_err(|e| e.to_string())
    }

    pub fn inventory_search(&self, q: &str) -> Result<Vec<serde_json::Value>, String> {
        let like = format!("%{q}%");
        let mut stmt = self
            .conn
            .prepare(
                r#"SELECT id, domain, name, qty, location, barcode, meta_json FROM inventory
                   WHERE name LIKE ?1 OR IFNULL(barcode,'') LIKE ?1 OR IFNULL(sku,'') LIKE ?1
                   LIMIT 40"#,
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![like], |r| {
                Ok(serde_json::json!({
                    "id": r.get::<_, String>(0)?,
                    "domain": r.get::<_, String>(1)?,
                    "name": r.get::<_, String>(2)?,
                    "qty": r.get::<_, f64>(3)?,
                    "location": r.get::<_, Option<String>>(4)?,
                    "barcode": r.get::<_, Option<String>>(5)?,
                    "meta": serde_json::from_str::<serde_json::Value>(
                        &r.get::<_, String>(6).unwrap_or_else(|_| "{}".into())
                    ).unwrap_or(serde_json::json!({})),
                }))
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn list_alerts(&self, limit: usize) -> Result<Vec<serde_json::Value>, String> {
        let lim = limit.clamp(1, 500) as i64;
        let mut stmt = self
            .conn
            .prepare(
                r#"SELECT id, domain, severity, title, body, due_on, asset_id, pushed, created_at
                   FROM alerts ORDER BY created_at DESC LIMIT ?1"#,
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![lim], |r| {
                Ok(serde_json::json!({
                    "id": r.get::<_, String>(0)?,
                    "domain": r.get::<_, String>(1)?,
                    "severity": r.get::<_, String>(2)?,
                    "title": r.get::<_, String>(3)?,
                    "body": r.get::<_, Option<String>>(4)?,
                    "due_on": r.get::<_, Option<String>>(5)?,
                    "asset_id": r.get::<_, Option<String>>(6)?,
                    "pushed": r.get::<_, i64>(7)? != 0,
                    "created_at": r.get::<_, String>(8)?,
                }))
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn list_assets(&self, limit: usize) -> Result<Vec<serde_json::Value>, String> {
        let lim = limit.clamp(1, 500) as i64;
        let mut stmt = self
            .conn
            .prepare(
                r#"SELECT id, domain, name, kind, location, serial, installed_on, next_service_on,
                          interval_days, notes, meta_json, updated_at
                   FROM assets ORDER BY updated_at DESC LIMIT ?1"#,
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![lim], |r| {
                Ok(serde_json::json!({
                    "id": r.get::<_, String>(0)?,
                    "domain": r.get::<_, String>(1)?,
                    "name": r.get::<_, String>(2)?,
                    "kind": r.get::<_, Option<String>>(3)?,
                    "location": r.get::<_, Option<String>>(4)?,
                    "serial": r.get::<_, Option<String>>(5)?,
                    "installed_on": r.get::<_, Option<String>>(6)?,
                    "next_service_on": r.get::<_, Option<String>>(7)?,
                    "interval_days": r.get::<_, Option<i64>>(8)?,
                    "notes": r.get::<_, Option<String>>(9)?,
                    "meta": serde_json::from_str::<serde_json::Value>(
                        &r.get::<_, Option<String>>(10)?.unwrap_or_else(|| "{}".into())
                    ).unwrap_or(serde_json::json!({})),
                    "updated_at": r.get::<_, String>(11)?,
                }))
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn list_inventory(&self, limit: usize) -> Result<Vec<serde_json::Value>, String> {
        let lim = limit.clamp(1, 500) as i64;
        let mut stmt = self
            .conn
            .prepare(
                r#"SELECT id, domain, sku, name, qty, unit, location, barcode, meta_json, updated_at
                   FROM inventory ORDER BY updated_at DESC LIMIT ?1"#,
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![lim], |r| {
                Ok(serde_json::json!({
                    "id": r.get::<_, String>(0)?,
                    "domain": r.get::<_, String>(1)?,
                    "sku": r.get::<_, Option<String>>(2)?,
                    "name": r.get::<_, String>(3)?,
                    "qty": r.get::<_, f64>(4)?,
                    "unit": r.get::<_, Option<String>>(5)?,
                    "location": r.get::<_, Option<String>>(6)?,
                    "barcode": r.get::<_, Option<String>>(7)?,
                    "meta": serde_json::from_str::<serde_json::Value>(
                        &r.get::<_, Option<String>>(8)?.unwrap_or_else(|| "{}".into())
                    ).unwrap_or(serde_json::json!({})),
                    "updated_at": r.get::<_, String>(9)?,
                }))
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn list_telemetry(&self, limit: usize) -> Result<Vec<serde_json::Value>, String> {
        let lim = limit.clamp(1, 500) as i64;
        let mut stmt = self
            .conn
            .prepare(
                r#"SELECT id, domain, source, metric, value, unit, detail_json, at
                   FROM telemetry ORDER BY id DESC LIMIT ?1"#,
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![lim], |r| {
                Ok(serde_json::json!({
                    "id": r.get::<_, i64>(0)?,
                    "domain": r.get::<_, String>(1)?,
                    "source": r.get::<_, String>(2)?,
                    "metric": r.get::<_, String>(3)?,
                    "value": r.get::<_, Option<f64>>(4)?,
                    "unit": r.get::<_, Option<String>>(5)?,
                    "detail": serde_json::from_str::<serde_json::Value>(
                        &r.get::<_, Option<String>>(6)?.unwrap_or_else(|| "{}".into())
                    ).unwrap_or(serde_json::json!({})),
                    "at": r.get::<_, String>(7)?,
                }))
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn list_documents(&self, limit: usize) -> Result<Vec<serde_json::Value>, String> {
        let lim = limit.clamp(1, 500) as i64;
        let mut stmt = self
            .conn
            .prepare(
                r#"SELECT id, domain, asset_id, kind, title, path, extracted_json, due_on, created_at
                   FROM documents ORDER BY created_at DESC LIMIT ?1"#,
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![lim], |r| {
                Ok(serde_json::json!({
                    "id": r.get::<_, String>(0)?,
                    "domain": r.get::<_, String>(1)?,
                    "asset_id": r.get::<_, Option<String>>(2)?,
                    "kind": r.get::<_, Option<String>>(3)?,
                    "title": r.get::<_, Option<String>>(4)?,
                    "path": r.get::<_, Option<String>>(5)?,
                    "extracted": serde_json::from_str::<serde_json::Value>(
                        &r.get::<_, Option<String>>(6)?.unwrap_or_else(|| "{}".into())
                    ).unwrap_or(serde_json::json!({})),
                    "due_on": r.get::<_, Option<String>>(7)?,
                    "created_at": r.get::<_, String>(8)?,
                }))
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn resolve_alert(&self, id: &str) -> Result<usize, String> {
        self.conn
            .execute("DELETE FROM alerts WHERE id=?1", params![id])
            .map_err(|e| e.to_string())
    }

    pub fn delete_asset(&self, id: &str) -> Result<usize, String> {
        self.conn
            .execute("DELETE FROM assets WHERE id=?1", params![id])
            .map_err(|e| e.to_string())
    }

    pub fn delete_inventory(&self, id: &str) -> Result<usize, String> {
        self.conn
            .execute("DELETE FROM inventory WHERE id=?1", params![id])
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ledger_snapshot_and_mutations_roundtrip() {
        let dir = std::env::temp_dir().join(format!("buttersauce-ledger-{}", uuid::Uuid::new_v4()));
        let db = dir.join("life.sqlite");
        let ledger = LifeLedger::open(&db).expect("open ledger");
        ledger
            .upsert_asset(&AssetUpsert {
                id: "asset-nvme0",
                domain: "home",
                name: "Primary NVMe SSD",
                kind: "storage",
                location: Some("Workstation"),
                serial: Some("S64GNS0R"),
                installed_on: Some("2025-01-10"),
                next_service_on: Some("2027-01-10"),
                interval_days: Some(365),
                notes: Some("SMART monitored"),
                meta: &serde_json::json!({}),
            })
            .expect("upsert asset");
        ledger
            .upsert_inventory(&InventoryUpsert {
                id: "inv-filter-1",
                domain: "home",
                name: "HEPA Intake Filter",
                qty: 2.0,
                location: Some("Closet B"),
                barcode: None,
                meta: &serde_json::json!({"unit": "ea", "min_qty": 3}),
            })
            .expect("upsert inventory");
        ledger
            .record_telemetry(
                "home",
                "nvme0",
                "smart_temp_c",
                Some(41.5),
                Some("C"),
                &serde_json::json!({"wear_pct": 8}),
            )
            .expect("record telemetry");
        ledger
            .insert_document(&DocumentInsert {
                id: "doc-warranty-1",
                domain: "home",
                kind: "warranty",
                title: "Workstation NVMe Invoice",
                path: Some("docs/nvme_invoice.pdf"),
                extracted: &serde_json::json!({"vendor": "LocalTech"}),
                due_on: None,
                asset_id: Some("asset-nvme0"),
            })
            .expect("insert document");
        ledger
            .raise_alert(&AlertRaise {
                id: "alert-disk.nvme0",
                domain: "home",
                severity: "warning",
                title: "NVMe Spare Threshold",
                body: "SMART spare capacity dropped below 92%",
                due_on: None,
                asset_id: Some("asset-nvme0"),
            })
            .expect("raise alert");

        assert_eq!(ledger.list_alerts(20).expect("alerts").len(), 1);
        assert_eq!(ledger.list_assets(20).expect("assets").len(), 1);
        assert_eq!(ledger.list_inventory(20).expect("inventory").len(), 1);
        assert_eq!(ledger.list_telemetry(20).expect("telemetry").len(), 1);
        assert_eq!(ledger.list_documents(20).expect("documents").len(), 1);

        ledger
            .mark_alert_pushed("alert-disk.nvme0")
            .expect("ack alert");
        assert_eq!(
            ledger.list_alerts(20).expect("alerts after ack")[0]["pushed"],
            serde_json::json!(true)
        );
        assert_eq!(
            ledger.resolve_alert("alert-disk.nvme0").expect("resolve"),
            1
        );
        assert!(ledger.list_alerts(20).expect("alerts empty").is_empty());
        assert_eq!(ledger.delete_asset("asset-nvme0").expect("del asset"), 1);
        assert_eq!(
            ledger.delete_inventory("inv-filter-1").expect("del inv"),
            1
        );
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup temp ledger dir failed: {err}");
        }
    }
}
