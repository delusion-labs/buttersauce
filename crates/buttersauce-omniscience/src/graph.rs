//! Temporal knowledge graph, FTS5 + sqlite-vec hybrid workspace, and cursor log.

mod maintenance;
mod records;
mod schema;
mod search;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::watch;

#[derive(Debug, Error)]
pub enum GraphError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Msg(String),
}

#[derive(Debug, Clone)]
pub struct Triple {
    pub from_kind: String,
    pub from_label: String,
    pub relation: String,
    pub to_kind: String,
    pub to_label: String,
    pub source: String,
    pub meta: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SemanticRecord {
    pub id: i64,
    pub cursor: i64,
    pub domain: String,
    pub title: String,
    pub content: String,
    pub source: String,
    pub metadata: Value,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SemanticChange {
    pub cursor: i64,
    pub record: SemanticRecord,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SemanticSearchHit {
    pub record: SemanticRecord,
    pub score: f64,
    pub via: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum VectorStatus {
    Ready {
        extension: String,
    },
    Unavailable {
        extension: Option<String>,
        reason: String,
    },
}

pub struct SemanticWorkspace {
    path: PathBuf,
    conn: Mutex<Connection>,
    change_tx: watch::Sender<i64>,
    vector_status: VectorStatus,
}

pub type KnowledgeGraph = SemanticWorkspace;

fn decode_metadata_json(raw: &str) -> rusqlite::Result<Value> {
    serde_json::from_str(raw).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(error))
    })
}

impl SemanticWorkspace {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, GraphError> {
        let path = path.as_ref();
        let extension = crate::resolve_vec_extension_path(path);
        Self::open_with_vector_extension(path, Some(extension.as_path()))
    }

    pub fn open_with_vector_extension(
        path: impl AsRef<Path>,
        extension: Option<&Path>,
    ) -> Result<Self, GraphError> {
        let path = path.as_ref().to_path_buf();
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        let conn = Connection::open(&path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS entities (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               kind TEXT NOT NULL,
               label TEXT NOT NULL,
               created_at TEXT NOT NULL DEFAULT (datetime('now')),
               UNIQUE(kind, label)
             );
             CREATE TABLE IF NOT EXISTS edges (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               from_id INTEGER NOT NULL REFERENCES entities(id),
               to_id INTEGER NOT NULL REFERENCES entities(id),
               relation TEXT NOT NULL,
               source TEXT NOT NULL,
               meta TEXT NOT NULL DEFAULT '{}',
               created_at TEXT NOT NULL DEFAULT (datetime('now'))
             );
             CREATE INDEX IF NOT EXISTS idx_edges_from ON edges(from_id);
             CREATE INDEX IF NOT EXISTS idx_edges_to ON edges(to_id);
             CREATE INDEX IF NOT EXISTS idx_edges_rel ON edges(relation);
             CREATE INDEX IF NOT EXISTS idx_edges_created ON edges(created_at);
             CREATE TABLE IF NOT EXISTS semantic_imports (
               source_path TEXT PRIMARY KEY,
               imported_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS skills (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               name TEXT NOT NULL UNIQUE,
               recipe TEXT NOT NULL,
               source_episode INTEGER,
               verified INTEGER NOT NULL DEFAULT 0,
               success_count INTEGER NOT NULL DEFAULT 0,
               failure_count INTEGER NOT NULL DEFAULT 0,
               created_at TEXT NOT NULL DEFAULT (datetime('now'))
             );",
        )?;
        Self::migrate_semantic_schema(&conn)?;

        let vector_status = match extension {
            Some(extension) if extension.is_file() => {
                match Self::load_vector_extension(&conn, extension) {
                    Ok(()) => {
                        conn.execute_batch(
                            "CREATE VIRTUAL TABLE IF NOT EXISTS semantic_node_vec
                             USING vec0(embedding float[768]);",
                        )?;
                        Self::import_legacy_vectors(&conn)?;
                        VectorStatus::Ready {
                            extension: extension.display().to_string(),
                        }
                    }
                    Err(reason) => VectorStatus::Unavailable {
                        extension: Some(extension.display().to_string()),
                        reason,
                    },
                }
            }
            Some(extension) => VectorStatus::Unavailable {
                extension: Some(extension.display().to_string()),
                reason: "sqlite-vec extension file does not exist".into(),
            },
            None => VectorStatus::Unavailable {
                extension: None,
                reason: "no sqlite-vec extension path is configured".into(),
            },
        };
        let cursor = conn.query_row(
            "SELECT COALESCE(MAX(cursor), 0) FROM semantic_changes",
            [],
            |row| row.get::<_, i64>(0),
        )?;
        let (change_tx, _) = watch::channel(cursor);
        Ok(Self {
            path,
            conn: Mutex::new(conn),
            change_tx,
            vector_status,
        })
    }

    fn load_vector_extension(conn: &Connection, extension: &Path) -> Result<(), String> {
        let load_result = unsafe {
            conn.load_extension_enable()
                .map_err(|error| error.to_string())
                .and_then(|()| {
                    conn.load_extension(extension, None::<&str>)
                        .map_err(|e| e.to_string())
                })
        };
        let disable_result = conn.load_extension_disable().map_err(|e| e.to_string());
        match (load_result, disable_result) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(load), Ok(())) => Err(load),
            (Ok(()), Err(disable)) => Err(format!(
                "loaded extension but could not disable loading: {disable}"
            )),
            (Err(load), Err(disable)) => Err(format!(
                "{load}; could not disable extension loading: {disable}"
            )),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn vector_status(&self) -> &VectorStatus {
        &self.vector_status
    }

    pub fn vector_enabled(&self) -> bool {
        matches!(self.vector_status, VectorStatus::Ready { .. })
    }

    pub fn subscribe_cursor(&self) -> watch::Receiver<i64> {
        self.change_tx.subscribe()
    }

    pub fn stats(&self) -> Result<Value, GraphError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let entities: i64 = conn.query_row("SELECT COUNT(*) FROM entities", [], |r| r.get(0))?;
        let edges: i64 = conn.query_row("SELECT COUNT(*) FROM edges", [], |r| r.get(0))?;
        Ok(serde_json::json!({ "entities": entities, "edges": edges }))
    }
}
