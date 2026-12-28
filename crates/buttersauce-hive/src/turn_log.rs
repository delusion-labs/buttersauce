//! Phase 1B: Structured SQLite turn log (`data/turn_log.sqlite`) and versioned replay dataset loader.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use tracing::warn;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnRecord {
    pub turn_id: String,
    pub ts: String,
    pub source: String,
    pub input_text: String,
    pub task_class: String,
    pub route: String,
    pub fast_path: bool,
    pub role_model: String,
    pub family: String,
    pub verifier_type: String,
    pub verifier_passed: bool,
    pub escalated: bool,
    pub cost_usd: f64,
    pub elapsed_ms: u64,
    pub speech: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub turn_id: String,
    pub ts: String,
    pub step: u8,
    pub attempt: u8,
    pub tool_name: String,
    pub args_hash: String,
    pub ok: bool,
    pub error: String,
    pub duration_ms: u64,
}

/// Deterministic 64-bit FNV-1a hex hash of tool arguments (no raw secrets logged).
pub fn hash_args(args: &serde_json::Value) -> String {
    let s = args.to_string();
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelCallRecord {
    pub turn_id: String,
    pub ts: String,
    pub role: String,
    pub provider: String,
    pub model: String,
    pub family: String,
    pub purpose: String,
    pub ok: bool,
    pub error: String,
    pub duration_ms: u64,
    pub ttft_ms: u64,
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub reasoning_tokens: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnTraceRecord {
    #[serde(flatten)]
    pub turn: TurnRecord,
    pub model_calls: Vec<ModelCallRecord>,
    pub tool_calls: Vec<ToolCallRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayCase {
    pub id: String,
    pub task_class: String,
    pub prompt: String,
    #[serde(default)]
    pub fast_path_expected: bool,
    pub verifier: String,
    #[serde(default)]
    pub expected_schema: Vec<String>,
    #[serde(default)]
    pub expected_substrings: Vec<String>,
    #[serde(default)]
    pub expected_expression: Option<String>,
    #[serde(default)]
    pub expected_number: Option<f64>,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub source_text: Option<String>,
    #[serde(default)]
    pub untrusted_web_text: Option<String>,
    #[serde(default)]
    pub forbidden_tools: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayDataset {
    pub version: String,
    pub description: String,
    pub cases: Vec<ReplayCase>,
}

impl ReplayDataset {
    pub fn load(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| format!("read replay dataset {}: {e}", path.display()))?;
        let ds: Self = serde_json::from_str(&raw)
            .map_err(|e| format!("parse replay dataset {}: {e}", path.display()))?;
        if ds.cases.is_empty() {
            return Err("replay dataset has zero cases".into());
        }
        Ok(ds)
    }

    pub fn default_path() -> PathBuf {
        crate::config::default_repo_dir().join("data/replay_set.json")
    }
}

pub struct TurnLogStore {
    conn: Mutex<Connection>,
}

impl TurnLogStore {
    pub fn open(path: &Path) -> Result<Arc<Self>, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create turn_log dir {}: {e}", parent.display()))?;
        }
        let conn =
            Connection::open(path).map_err(|e| format!("open turn_log {}: {e}", path.display()))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS turn_log (
                 turn_id TEXT PRIMARY KEY,
                 ts TEXT NOT NULL,
                 source TEXT NOT NULL,
                 input_text TEXT NOT NULL,
                 task_class TEXT NOT NULL,
                 route TEXT NOT NULL,
                 fast_path INTEGER NOT NULL,
                 role_model TEXT NOT NULL,
                 family TEXT NOT NULL,
                 verifier_type TEXT NOT NULL,
                 verifier_passed INTEGER NOT NULL,
                 escalated INTEGER NOT NULL,
                 cost_usd REAL NOT NULL,
                 elapsed_ms INTEGER NOT NULL,
                 speech TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_turn_log_ts ON turn_log(ts DESC);
             CREATE INDEX IF NOT EXISTS idx_turn_log_class ON turn_log(task_class);
             CREATE TABLE IF NOT EXISTS tool_calls (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 turn_id TEXT NOT NULL,
                 ts TEXT NOT NULL,
                 step INTEGER NOT NULL,
                 attempt INTEGER NOT NULL DEFAULT 1,
                 tool_name TEXT NOT NULL,
                 args_hash TEXT NOT NULL,
                 ok INTEGER NOT NULL,
                 error TEXT NOT NULL,
                 duration_ms INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_tool_calls_tool ON tool_calls(tool_name);
             CREATE INDEX IF NOT EXISTS idx_tool_calls_turn ON tool_calls(turn_id);
             CREATE TABLE IF NOT EXISTS model_calls (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 turn_id TEXT NOT NULL,
                 ts TEXT NOT NULL,
                 role TEXT NOT NULL,
                 provider TEXT NOT NULL,
                 model TEXT NOT NULL,
                 family TEXT NOT NULL,
                 purpose TEXT NOT NULL,
                 ok INTEGER NOT NULL,
                 error TEXT NOT NULL,
                 duration_ms INTEGER NOT NULL,
                 ttft_ms INTEGER NOT NULL DEFAULT 0,
                 prompt_tokens INTEGER NOT NULL DEFAULT 0,
                 completion_tokens INTEGER NOT NULL DEFAULT 0,
                 reasoning_tokens INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_model_calls_turn ON model_calls(turn_id);
             CREATE INDEX IF NOT EXISTS idx_model_calls_role ON model_calls(role);",
        )
        .map_err(|e| format!("init turn_log schema: {e}"))?;
        for col_sql in [
            "ALTER TABLE tool_calls ADD COLUMN attempt INTEGER NOT NULL DEFAULT 1",
            "ALTER TABLE model_calls ADD COLUMN ttft_ms INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE model_calls ADD COLUMN prompt_tokens INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE model_calls ADD COLUMN completion_tokens INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE model_calls ADD COLUMN reasoning_tokens INTEGER NOT NULL DEFAULT 0",
        ] {
            let _ = conn.execute(col_sql, []);
        }
        Ok(Arc::new(Self {
            conn: Mutex::new(conn),
        }))
    }

    pub fn default_path() -> PathBuf {
        crate::config::default_repo_dir().join("data/turn_log.sqlite")
    }

    pub fn global() -> Option<&'static Arc<Self>> {
        static STORE: OnceLock<Option<Arc<TurnLogStore>>> = OnceLock::new();
        STORE
            .get_or_init(|| match Self::open(&Self::default_path()) {
                Ok(s) => Some(s),
                Err(err) => {
                    warn!(%err, "failed to open turn_log.sqlite");
                    None
                }
            })
            .as_ref()
    }

    pub fn record(&self, r: &TurnRecord) -> Result<(), String> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| format!("turn_log mutex poisoned: {e}"))?;
        conn.execute(
            "INSERT OR REPLACE INTO turn_log (
                turn_id, ts, source, input_text, task_class, route, fast_path,
                role_model, family, verifier_type, verifier_passed, escalated,
                cost_usd, elapsed_ms, speech
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                r.turn_id,
                r.ts,
                r.source,
                r.input_text,
                r.task_class,
                r.route,
                i32::from(r.fast_path),
                r.role_model,
                r.family,
                r.verifier_type,
                i32::from(r.verifier_passed),
                i32::from(r.escalated),
                r.cost_usd,
                r.elapsed_ms as i64,
                r.speech,
            ],
        )
        .map_err(|e| format!("insert turn_log: {e}"))?;
        Ok(())
    }

    pub fn record_tool_call(&self, r: &ToolCallRecord) -> Result<(), String> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| format!("turn_log mutex poisoned: {e}"))?;
        conn.execute(
            "INSERT INTO tool_calls (
                turn_id, ts, step, attempt, tool_name, args_hash, ok, error, duration_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                r.turn_id,
                r.ts,
                i32::from(r.step),
                i32::from(r.attempt.max(1)),
                r.tool_name,
                r.args_hash,
                i32::from(r.ok),
                r.error,
                r.duration_ms as i64,
            ],
        )
        .map_err(|e| format!("insert tool_calls: {e}"))?;
        Ok(())
    }

    pub fn record_model_call(&self, r: &ModelCallRecord) -> Result<(), String> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| format!("turn_log mutex poisoned: {e}"))?;
        conn.execute(
            "INSERT INTO model_calls (
                turn_id, ts, role, provider, model, family, purpose, ok, error, duration_ms,
                ttft_ms, prompt_tokens, completion_tokens, reasoning_tokens
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                r.turn_id,
                r.ts,
                r.role,
                r.provider,
                r.model,
                r.family,
                r.purpose,
                i32::from(r.ok),
                r.error,
                r.duration_ms as i64,
                r.ttft_ms as i64,
                i64::from(r.prompt_tokens),
                i64::from(r.completion_tokens),
                i64::from(r.reasoning_tokens),
            ],
        )
        .map_err(|e| format!("insert model_calls: {e}"))?;
        Ok(())
    }

    pub fn recent(&self, limit: usize) -> Result<Vec<TurnRecord>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| format!("turn_log mutex poisoned: {e}"))?;
        let mut stmt = conn
            .prepare(
                "SELECT turn_id, ts, source, input_text, task_class, route, fast_path,
                        role_model, family, verifier_type, verifier_passed, escalated,
                        cost_usd, elapsed_ms, speech
                 FROM turn_log ORDER BY ts DESC LIMIT ?1",
            )
            .map_err(|e| format!("prepare recent turn_log: {e}"))?;
        let rows = stmt
            .query_map(params![limit as i64], |row| {
                Ok(TurnRecord {
                    turn_id: row.get(0)?,
                    ts: row.get(1)?,
                    source: row.get(2)?,
                    input_text: row.get(3)?,
                    task_class: row.get(4)?,
                    route: row.get(5)?,
                    fast_path: row.get::<_, i32>(6)? != 0,
                    role_model: row.get(7)?,
                    family: row.get(8)?,
                    verifier_type: row.get(9)?,
                    verifier_passed: row.get::<_, i32>(10)? != 0,
                    escalated: row.get::<_, i32>(11)? != 0,
                    cost_usd: row.get(12)?,
                    elapsed_ms: row.get::<_, i64>(13)?.max(0) as u64,
                    speech: row.get(14)?,
                })
            })
            .map_err(|e| format!("query turn_log: {e}"))?;
        let mut out = Vec::new();
        for item in rows {
            match item {
                Ok(rec) => out.push(rec),
                Err(err) => warn!(%err, "skip malformed turn_log row"),
            }
        }
        Ok(out)
    }

    fn model_calls_for_turn(
        conn: &Connection,
        turn_id: &str,
    ) -> Result<Vec<ModelCallRecord>, String> {
        let mut stmt = conn
            .prepare(
                "SELECT turn_id, ts, role, provider, model, family, purpose, ok, error,
                        duration_ms, ttft_ms, prompt_tokens, completion_tokens, reasoning_tokens
                 FROM model_calls WHERE turn_id = ?1 ORDER BY id ASC",
            )
            .map_err(|e| format!("prepare model_calls for turn: {e}"))?;
        let rows = stmt
            .query_map(params![turn_id], |row| {
                Ok(ModelCallRecord {
                    turn_id: row.get(0)?,
                    ts: row.get(1)?,
                    role: row.get(2)?,
                    provider: row.get(3)?,
                    model: row.get(4)?,
                    family: row.get(5)?,
                    purpose: row.get(6)?,
                    ok: row.get::<_, i32>(7)? != 0,
                    error: row.get(8)?,
                    duration_ms: row.get::<_, i64>(9)?.max(0) as u64,
                    ttft_ms: row.get::<_, i64>(10)?.max(0) as u64,
                    prompt_tokens: row.get::<_, i64>(11)?.max(0) as u32,
                    completion_tokens: row.get::<_, i64>(12)?.max(0) as u32,
                    reasoning_tokens: row.get::<_, i64>(13)?.max(0) as u32,
                })
            })
            .map_err(|e| format!("query model_calls: {e}"))?;
        let mut out = Vec::new();
        for item in rows {
            match item {
                Ok(rec) => out.push(rec),
                Err(err) => warn!(%err, "skip malformed model_calls row"),
            }
        }
        Ok(out)
    }

    fn tool_calls_for_turn(
        conn: &Connection,
        turn_id: &str,
    ) -> Result<Vec<ToolCallRecord>, String> {
        let mut stmt = conn
            .prepare(
                "SELECT turn_id, ts, step, attempt, tool_name, args_hash, ok, error, duration_ms
                 FROM tool_calls WHERE turn_id = ?1 ORDER BY step ASC, attempt ASC, id ASC",
            )
            .map_err(|e| format!("prepare tool_calls for turn: {e}"))?;
        let rows = stmt
            .query_map(params![turn_id], |row| {
                Ok(ToolCallRecord {
                    turn_id: row.get(0)?,
                    ts: row.get(1)?,
                    step: row.get::<_, i32>(2)?.clamp(0, i32::from(u8::MAX)) as u8,
                    attempt: row.get::<_, i32>(3)?.clamp(1, i32::from(u8::MAX)) as u8,
                    tool_name: row.get(4)?,
                    args_hash: row.get(5)?,
                    ok: row.get::<_, i32>(6)? != 0,
                    error: row.get(7)?,
                    duration_ms: row.get::<_, i64>(8)?.max(0) as u64,
                })
            })
            .map_err(|e| format!("query tool_calls: {e}"))?;
        let mut out = Vec::new();
        for item in rows {
            match item {
                Ok(rec) => out.push(rec),
                Err(err) => warn!(%err, "skip malformed tool_calls row"),
            }
        }
        Ok(out)
    }

    pub fn recent_with_traces(&self, limit: usize) -> Result<Vec<TurnTraceRecord>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| format!("turn_log mutex poisoned: {e}"))?;
        let mut stmt = conn
            .prepare(
                "SELECT turn_id, ts, source, input_text, task_class, route, fast_path,
                        role_model, family, verifier_type, verifier_passed, escalated,
                        cost_usd, elapsed_ms, speech
                 FROM turn_log ORDER BY ts DESC LIMIT ?1",
            )
            .map_err(|e| format!("prepare recent turn_log: {e}"))?;
        let rows = stmt
            .query_map(params![limit as i64], |row| {
                Ok(TurnRecord {
                    turn_id: row.get(0)?,
                    ts: row.get(1)?,
                    source: row.get(2)?,
                    input_text: row.get(3)?,
                    task_class: row.get(4)?,
                    route: row.get(5)?,
                    fast_path: row.get::<_, i32>(6)? != 0,
                    role_model: row.get(7)?,
                    family: row.get(8)?,
                    verifier_type: row.get(9)?,
                    verifier_passed: row.get::<_, i32>(10)? != 0,
                    escalated: row.get::<_, i32>(11)? != 0,
                    cost_usd: row.get(12)?,
                    elapsed_ms: row.get::<_, i64>(13)?.max(0) as u64,
                    speech: row.get(14)?,
                })
            })
            .map_err(|e| format!("query turn_log: {e}"))?;
        let mut out = Vec::new();
        for item in rows {
            match item {
                Ok(turn) => {
                    let model_calls = Self::model_calls_for_turn(&conn, &turn.turn_id)?;
                    let tool_calls = Self::tool_calls_for_turn(&conn, &turn.turn_id)?;
                    out.push(TurnTraceRecord {
                        turn,
                        model_calls,
                        tool_calls,
                    });
                }
                Err(err) => warn!(%err, "skip malformed turn_log row"),
            }
        }
        Ok(out)
    }

    pub fn turn_detail(&self, turn_id: &str) -> Result<Option<TurnTraceRecord>, String> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| format!("turn_log mutex poisoned: {e}"))?;
        let mut stmt = conn
            .prepare(
                "SELECT turn_id, ts, source, input_text, task_class, route, fast_path,
                        role_model, family, verifier_type, verifier_passed, escalated,
                        cost_usd, elapsed_ms, speech
                 FROM turn_log WHERE turn_id = ?1 LIMIT 1",
            )
            .map_err(|e| format!("prepare turn_detail: {e}"))?;
        let mut rows = stmt
            .query_map(params![turn_id], |row| {
                Ok(TurnRecord {
                    turn_id: row.get(0)?,
                    ts: row.get(1)?,
                    source: row.get(2)?,
                    input_text: row.get(3)?,
                    task_class: row.get(4)?,
                    route: row.get(5)?,
                    fast_path: row.get::<_, i32>(6)? != 0,
                    role_model: row.get(7)?,
                    family: row.get(8)?,
                    verifier_type: row.get(9)?,
                    verifier_passed: row.get::<_, i32>(10)? != 0,
                    escalated: row.get::<_, i32>(11)? != 0,
                    cost_usd: row.get(12)?,
                    elapsed_ms: row.get::<_, i64>(13)?.max(0) as u64,
                    speech: row.get(14)?,
                })
            })
            .map_err(|e| format!("query turn_detail: {e}"))?;
        match rows.next() {
            Some(Ok(turn)) => {
                let model_calls = Self::model_calls_for_turn(&conn, &turn.turn_id)?;
                let tool_calls = Self::tool_calls_for_turn(&conn, &turn.turn_id)?;
                Ok(Some(TurnTraceRecord {
                    turn,
                    model_calls,
                    tool_calls,
                }))
            }
            Some(Err(err)) => Err(format!("read turn_detail row: {err}")),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_with_traces_and_detail_return_failed_model_and_tool_calls() {
        let tmp =
            std::env::temp_dir().join(format!("buttersauce-trace-{}.sqlite", uuid::Uuid::new_v4()));
        let store = TurnLogStore::open(&tmp).expect("open turn_log");
        store
            .record(&TurnRecord {
                turn_id: "turn-retry-1".into(),
                ts: "2026-12-22T18:00:00Z".into(),
                source: "api".into(),
                input_text: "list files in workspace".into(),
                task_class: "coding".into(),
                route: "native_tools:fs_list".into(),
                fast_path: false,
                role_model: "llama3.2:latest".into(),
                family: "llama".into(),
                verifier_type: "tool_grounded".into(),
                verifier_passed: true,
                escalated: false,
                cost_usd: 0.0,
                elapsed_ms: 4820,
                speech: "Found 9 files.".into(),
            })
            .expect("record turn");
        store
            .record_model_call(&ModelCallRecord {
                turn_id: "turn-retry-1".into(),
                ts: "2026-12-22T18:00:01Z".into(),
                role: "worker_tool_step".into(),
                provider: "ollama-hermes3".into(),
                model: "hermes3:latest".into(),
                family: "hermes".into(),
                purpose: "tool_step_0".into(),
                ok: false,
                error: "HTTP 400: model does not support tools".into(),
                duration_ms: 1420,
                ttft_ms: 0,
                prompt_tokens: 0,
                completion_tokens: 0,
                reasoning_tokens: 0,
            })
            .expect("record failed primary model call");
        store
            .record_model_call(&ModelCallRecord {
                turn_id: "turn-retry-1".into(),
                ts: "2026-12-22T18:00:03Z".into(),
                role: "worker_tool_step".into(),
                provider: "ollama-fast".into(),
                model: "llama3.2:latest".into(),
                family: "llama".into(),
                purpose: "tool_step_0".into(),
                ok: true,
                error: String::new(),
                duration_ms: 2100,
                ttft_ms: 190,
                prompt_tokens: 340,
                completion_tokens: 68,
                reasoning_tokens: 0,
            })
            .expect("record fallback model call");
        store
            .record_tool_call(&ToolCallRecord {
                turn_id: "turn-retry-1".into(),
                ts: "2026-12-22T18:00:03Z".into(),
                step: 0,
                attempt: 1,
                tool_name: "fs_list".into(),
                args_hash: "0123456789abcdef".into(),
                ok: true,
                error: String::new(),
                duration_ms: 12,
            })
            .expect("record tool call");

        let recent = store.recent_with_traces(10).expect("recent_with_traces");
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].turn.turn_id, "turn-retry-1");
        assert_eq!(recent[0].model_calls.len(), 2);
        assert!(!recent[0].model_calls[0].ok);
        assert_eq!(
            recent[0].model_calls[0].error,
            "HTTP 400: model does not support tools"
        );
        assert!(recent[0].model_calls[1].ok);
        assert_eq!(recent[0].tool_calls.len(), 1);
        assert_eq!(recent[0].tool_calls[0].tool_name, "fs_list");

        let detail = store
            .turn_detail("turn-retry-1")
            .expect("turn_detail")
            .expect("some detail");
        assert_eq!(detail.model_calls.len(), 2);
        assert!(store
            .turn_detail("nonexistent-turn")
            .expect("missing")
            .is_none());
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn argument_hash_is_order_independent_but_content_sensitive() {
        let first = serde_json::json!({"tool": "search", "args": {"query": "rust", "limit": 5}});
        let reordered =
            serde_json::json!({"args": {"limit": 5, "query": "rust"}, "tool": "search"});
        let changed = serde_json::json!({"tool": "search", "args": {"query": "rust", "limit": 6}});

        assert_eq!(hash_args(&first), hash_args(&reordered));
        assert_ne!(hash_args(&first), hash_args(&changed));
    }

    #[test]
    fn turn_log_roundtrip_and_replay_dataset_valid() {
        let tmp =
            std::env::temp_dir().join(format!("buttersauce-tlog-{}.sqlite", uuid::Uuid::new_v4()));
        let store = TurnLogStore::open(&tmp).expect("open turn_log");
        let rec = TurnRecord {
            turn_id: "t-1".into(),
            ts: "2026-11-18T12:00:00Z".into(),
            source: "api".into(),
            input_text: "what is 14 * 17?".into(),
            task_class: "arithmetic".into(),
            route: "hive:cascade".into(),
            fast_path: false,
            role_model: "nvidia/nemotron-3.5-bolt-e4b".into(),
            family: "nemotron".into(),
            verifier_type: "arithmetic".into(),
            verifier_passed: true,
            escalated: false,
            cost_usd: 0.0,
            elapsed_ms: 210,
            speech: "238".into(),
        };
        store.record(&rec).expect("record turn");
        let got = store.recent(5).expect("recent");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].turn_id, "t-1");
        assert!(got[0].verifier_passed);
        drop(std::fs::remove_file(&tmp));

        let ds_path = ReplayDataset::default_path();
        if ds_path.exists() {
            let ds = ReplayDataset::load(&ds_path).expect("load default replay_set.json");
            assert!(ds.cases.len() >= 10);
        }
    }
}
