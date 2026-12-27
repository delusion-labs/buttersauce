//! SQLite schema migrations, sqlite-vec loading, and legacy database importers.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use super::{GraphError, SemanticWorkspace};

pub(super) const SCHEMA_VERSION: i64 = 2;

impl SemanticWorkspace {
    fn table_exists(conn: &Connection, name: &str) -> Result<bool, GraphError> {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            [name],
            |row| row.get(0),
        )?)
    }

    pub(super) fn migrate_semantic_schema(conn: &Connection) -> Result<(), GraphError> {
        let had_nodes = Self::table_exists(conn, "semantic_nodes")?;
        let had_episodes = Self::table_exists(conn, "episodes")?;
        let had_changes = Self::table_exists(conn, "semantic_changes")?;
        let had_fts = Self::table_exists(conn, "semantic_nodes_fts")?;
        let rebuild_changes = had_changes && Self::semantic_changes_references_episodes(conn)?;
        conn.execute_batch(
            "BEGIN IMMEDIATE;
             CREATE TABLE IF NOT EXISTS semantic_nodes (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               domain TEXT NOT NULL,
               title TEXT NOT NULL,
               content TEXT NOT NULL,
               source TEXT NOT NULL DEFAULT 'unknown',
               metadata TEXT NOT NULL DEFAULT '{}',
               created_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS semantic_consumer_cursors (
               consumer TEXT PRIMARY KEY,
               cursor INTEGER NOT NULL DEFAULT 0,
               updated_at INTEGER NOT NULL
             );
             DROP TRIGGER IF EXISTS episodes_ai;
             DROP TRIGGER IF EXISTS episodes_change_ai;
             DROP TRIGGER IF EXISTS semantic_nodes_change_ai;
             CREATE VIRTUAL TABLE IF NOT EXISTS semantic_nodes_fts USING fts5(
               title, content, metadata, content='semantic_nodes', content_rowid='id'
             );",
        )?;

        if had_episodes && !had_nodes {
            conn.execute(
                "INSERT OR IGNORE INTO semantic_nodes(id, domain, title, content, source, metadata, created_at)
                 SELECT id, kind, title, body, 'legacy', meta,
                        COALESCE(CAST(strftime('%s', created_at) AS INTEGER), 0)
                 FROM episodes",
                [],
            )?;
        }

        if rebuild_changes {
            conn.execute_batch(
                "ALTER TABLE semantic_changes RENAME TO semantic_changes_legacy_v1;
                 CREATE TABLE semantic_changes (
                   cursor INTEGER PRIMARY KEY AUTOINCREMENT,
                   record_id INTEGER NOT NULL,
                   created_at INTEGER NOT NULL
                 );
                 INSERT INTO semantic_changes(cursor, record_id, created_at)
                   SELECT cursor, record_id, created_at FROM semantic_changes_legacy_v1;
                 DROP TABLE semantic_changes_legacy_v1;",
            )?;
        } else if !had_changes {
            conn.execute_batch(
                "CREATE TABLE semantic_changes (
                   cursor INTEGER PRIMARY KEY AUTOINCREMENT,
                   record_id INTEGER NOT NULL,
                   created_at INTEGER NOT NULL
                 );",
            )?;
        }

        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_semantic_nodes_domain_created
               ON semantic_nodes(domain, created_at DESC);
             CREATE INDEX IF NOT EXISTS idx_semantic_nodes_domain_created_id
               ON semantic_nodes(domain, created_at DESC, id DESC);
             CREATE TRIGGER IF NOT EXISTS semantic_nodes_ai AFTER INSERT ON semantic_nodes BEGIN
               INSERT INTO semantic_nodes_fts(rowid, title, content, metadata)
               VALUES (new.id, new.title, new.content, new.metadata);
             END;
             CREATE TRIGGER IF NOT EXISTS semantic_nodes_ad AFTER DELETE ON semantic_nodes BEGIN
               INSERT INTO semantic_nodes_fts(semantic_nodes_fts, rowid, title, content, metadata)
               VALUES ('delete', old.id, old.title, old.content, old.metadata);
             END;
             CREATE TRIGGER IF NOT EXISTS semantic_nodes_au AFTER UPDATE ON semantic_nodes BEGIN
               INSERT INTO semantic_nodes_fts(semantic_nodes_fts, rowid, title, content, metadata)
               VALUES ('delete', old.id, old.title, old.content, old.metadata);
               INSERT INTO semantic_nodes_fts(rowid, title, content, metadata)
               VALUES (new.id, new.title, new.content, new.metadata);
             END;
             CREATE TRIGGER IF NOT EXISTS semantic_nodes_change_ai
             AFTER INSERT ON semantic_nodes BEGIN
               INSERT INTO semantic_changes(record_id, created_at)
               VALUES (new.id, new.created_at);
             END;
             CREATE TRIGGER IF NOT EXISTS semantic_nodes_change_au
             AFTER UPDATE ON semantic_nodes BEGIN
               INSERT INTO semantic_changes(record_id, created_at)
               VALUES (new.id, new.created_at);
             END;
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
             );
             CREATE INDEX IF NOT EXISTS idx_semantic_changes_record
               ON semantic_changes(record_id);
             CREATE INDEX IF NOT EXISTS idx_semantic_changes_record_cursor
               ON semantic_changes(record_id, cursor);",
        )?;
        Self::migrate_skills_columns(conn)?;
        if !had_nodes || !had_changes || rebuild_changes {
            conn.execute(
                "INSERT INTO semantic_changes(record_id, created_at)
                 SELECT n.id, n.created_at FROM semantic_nodes n
                 WHERE NOT EXISTS (
                   SELECT 1 FROM semantic_changes c WHERE c.record_id = n.id
                 )",
                [],
            )?;
        }
        if !had_fts {
            conn.execute(
                "INSERT INTO semantic_nodes_fts(semantic_nodes_fts) VALUES ('rebuild')",
                [],
            )?;
        }
        conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"))?;
        Ok(())
    }

    fn migrate_skills_columns(conn: &Connection) -> Result<(), GraphError> {
        let mut stmt = conn.prepare("PRAGMA table_info(skills)")?;
        let cols: std::collections::HashSet<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<Result<_, _>>()?;
        for (col, ddl) in [
            (
                "verified",
                "ALTER TABLE skills ADD COLUMN verified INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "success_count",
                "ALTER TABLE skills ADD COLUMN success_count INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "failure_count",
                "ALTER TABLE skills ADD COLUMN failure_count INTEGER NOT NULL DEFAULT 0",
            ),
        ] {
            if !cols.contains(col) {
                conn.execute_batch(ddl)?;
            }
        }
        Ok(())
    }

    fn semantic_changes_references_episodes(conn: &Connection) -> Result<bool, GraphError> {
        let mut statement = conn.prepare("PRAGMA foreign_key_list(semantic_changes)")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(2))?;
        Ok(rows
            .collect::<Result<Vec<_>, _>>()?
            .iter()
            .any(|table| table == "episodes"))
    }

    pub(super) fn import_legacy_vectors(conn: &Connection) -> Result<(), GraphError> {
        let imported: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM semantic_imports WHERE source_path = 'internal:episode_vec-v1')",
            [],
            |row| row.get(0),
        )?;
        if imported || !Self::table_exists(conn, "episode_vec")? {
            return Ok(());
        }
        let tx = conn.unchecked_transaction()?;
        {
            let mut statement = tx.prepare("SELECT rowid, embedding FROM episode_vec")?;
            let rows = statement.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, rusqlite::types::Value>(1)?,
                ))
            })?;
            for row in rows {
                let (id, embedding) = row?;
                tx.execute(
                    "INSERT OR IGNORE INTO semantic_node_vec(rowid, embedding) VALUES (?1, ?2)",
                    params![id, embedding],
                )?;
            }
        }
        tx.execute(
            "INSERT INTO semantic_imports(source_path, imported_at)
             VALUES ('internal:episode_vec-v1', ?1)",
            [SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|error| GraphError::Msg(error.to_string()))?
                .as_secs() as i64],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn import_legacy_graph(&self, source: impl AsRef<Path>) -> Result<bool, GraphError> {
        let source = source.as_ref();
        if !source.is_file() || source == self.path {
            return Ok(false);
        }
        let source_path = source.to_string_lossy().into_owned();
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        conn.execute("ATTACH DATABASE ?1 AS legacy_graph", [&source_path])?;
        let import_result = (|| {
            let has_entities: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM legacy_graph.sqlite_master
                 WHERE type = 'table' AND name = 'entities')",
                [],
                |row| row.get(0),
            )?;
            let has_edges: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM legacy_graph.sqlite_master
                 WHERE type = 'table' AND name = 'edges')",
                [],
                |row| row.get(0),
            )?;
            if !has_entities || !has_edges {
                return Err(GraphError::Msg(format!(
                    "legacy graph database has an unexpected schema: {}",
                    source.display()
                )));
            }
            let imported: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM semantic_imports WHERE source_path = ?1)",
                [&source_path],
                |row| row.get(0),
            )?;
            if imported {
                return Ok(false);
            }
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "INSERT OR IGNORE INTO entities(kind, label, created_at)
                 SELECT kind, label, created_at FROM legacy_graph.entities",
                [],
            )?;
            tx.execute(
                "INSERT INTO edges(from_id, to_id, relation, source, meta, created_at)
                 SELECT src.id, dst.id, legacy_edges.relation, legacy_edges.source,
                        legacy_edges.meta, legacy_edges.created_at
                 FROM legacy_graph.edges AS legacy_edges
                 JOIN legacy_graph.entities AS legacy_src ON legacy_src.id = legacy_edges.from_id
                 JOIN entities AS src
                   ON src.kind = legacy_src.kind AND src.label = legacy_src.label
                 JOIN legacy_graph.entities AS legacy_dst ON legacy_dst.id = legacy_edges.to_id
                 JOIN entities AS dst
                   ON dst.kind = legacy_dst.kind AND dst.label = legacy_dst.label",
                [],
            )?;
            let imported_at = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|error| GraphError::Msg(error.to_string()))?
                .as_secs() as i64;
            tx.execute(
                "INSERT INTO semantic_imports(source_path, imported_at) VALUES (?1, ?2)",
                params![source_path, imported_at],
            )?;
            tx.commit()?;
            Ok(true)
        })();
        let detach_result = conn.execute_batch("DETACH DATABASE legacy_graph");
        match (import_result, detach_result) {
            (Ok(imported), Ok(())) => Ok(imported),
            (Err(error), _) => Err(error),
            (Ok(_), Err(error)) => Err(GraphError::from(error)),
        }
    }

    pub fn import_legacy_episodes(&self, source: impl AsRef<Path>) -> Result<bool, GraphError> {
        let source = source.as_ref();
        if !source.is_file() || source == self.path {
            return Ok(false);
        }
        let source_path = source
            .to_str()
            .ok_or_else(|| {
                GraphError::Msg(format!("legacy path is not UTF-8: {}", source.display()))
            })?
            .to_owned();
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        conn.execute("ATTACH DATABASE ?1 AS legacy_episodes", [&source_path])?;
        let import_result = (|| {
            let has_episodes: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM legacy_episodes.sqlite_master
                 WHERE type = 'table' AND name = 'episodes')",
                [],
                |row| row.get(0),
            )?;
            if !has_episodes {
                return Err(GraphError::Msg(format!(
                    "legacy memory database has no episodes table: {}",
                    source.display()
                )));
            }
            let imported: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM semantic_imports WHERE source_path = ?1)",
                [&source_path],
                |row| row.get(0),
            )?;
            if imported {
                return Ok(false);
            }
            let has_vectors: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM legacy_episodes.sqlite_master
                 WHERE type = 'table' AND name = 'episode_vec')",
                [],
                |row| row.get(0),
            )?;
            if has_vectors && !self.vector_enabled() {
                return Err(GraphError::Msg(format!(
                    "legacy episode vectors exist but sqlite-vec is unavailable: {}",
                    source.display()
                )));
            }

            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let episodes = {
                let mut statement = tx.prepare(
                    "SELECT id, kind, title, body, meta, created_at
                     FROM legacy_episodes.episodes ORDER BY id",
                )?;
                let rows = statement.query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                })?;
                rows.collect::<Result<Vec<_>, _>>()?
            };
            let mut id_map = std::collections::HashMap::with_capacity(episodes.len());
            for (legacy_id, domain, title, content, metadata, created_at) in episodes {
                let created_at = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S", &created_at)
                    .and_then(|dt| dt.to_zoned(jiff::tz::TimeZone::UTC))
                    .map(|z| z.timestamp().as_second())
                    .or_else(|_| {
                        created_at
                            .parse::<jiff::Timestamp>()
                            .map(|ts| ts.as_second())
                    })
                    .map_err(|error| {
                        GraphError::Msg(format!(
                            "invalid legacy episode timestamp for id {legacy_id}: {error}"
                        ))
                    })?;
                let existing = tx
                    .query_row(
                        "SELECT domain, title, content, metadata, created_at
                         FROM semantic_nodes WHERE id = ?1",
                        [legacy_id],
                        |row| {
                            Ok((
                                row.get::<_, String>(0)?,
                                row.get::<_, String>(1)?,
                                row.get::<_, String>(2)?,
                                row.get::<_, String>(3)?,
                                row.get::<_, i64>(4)?,
                            ))
                        },
                    )
                    .optional()?;
                let target_id = match existing {
                    Some(existing)
                        if existing
                            == (
                                domain.clone(),
                                title.clone(),
                                content.clone(),
                                metadata.clone(),
                                created_at,
                            ) =>
                    {
                        legacy_id
                    }
                    Some(_) => {
                        tx.execute(
                            "INSERT INTO semantic_nodes(domain, title, content, source, metadata, created_at)
                             VALUES (?1, ?2, ?3, 'legacy', ?4, ?5)",
                            params![domain, title, content, metadata, created_at],
                        )?;
                        tx.last_insert_rowid()
                    }
                    None => {
                        tx.execute(
                            "INSERT INTO semantic_nodes(id, domain, title, content, source, metadata, created_at)
                             VALUES (?1, ?2, ?3, ?4, 'legacy', ?5, ?6)",
                            params![legacy_id, domain, title, content, metadata, created_at],
                        )?;
                        legacy_id
                    }
                };
                id_map.insert(legacy_id, target_id);
            }

            if has_vectors {
                let vectors = {
                    let mut statement =
                        tx.prepare("SELECT rowid, embedding FROM legacy_episodes.episode_vec")?;
                    let rows = statement.query_map([], |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, rusqlite::types::Value>(1)?,
                        ))
                    })?;
                    rows.collect::<Result<Vec<_>, _>>()?
                };
                for (legacy_id, embedding) in vectors {
                    let Some(target_id) = id_map.get(&legacy_id) else {
                        continue;
                    };
                    tx.execute(
                        "INSERT OR REPLACE INTO semantic_node_vec(rowid, embedding)
                         VALUES (?1, ?2)",
                        params![target_id, embedding],
                    )?;
                }
            }
            let imported_at = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|error| GraphError::Msg(error.to_string()))?
                .as_secs() as i64;
            tx.execute(
                "INSERT INTO semantic_imports(source_path, imported_at) VALUES (?1, ?2)",
                params![source_path, imported_at],
            )?;
            tx.commit()?;
            Ok(true)
        })();
        let detach_result = conn.execute_batch("DETACH DATABASE legacy_episodes");
        match (import_result, detach_result) {
            (Ok(imported), Ok(())) => Ok(imported),
            (Err(error), _) => Err(error),
            (Ok(_), Err(error)) => Err(GraphError::from(error)),
        }
    }
}
