//! Skill persistence, telemetry GC, consolidator watermarks, and memory health telemetry.

use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde_json::Value;

use super::{GraphError, SemanticWorkspace};

impl SemanticWorkspace {
    pub fn top_skills(&self, limit: usize) -> Result<Vec<Value>, GraphError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let mut statement = conn.prepare(
            "SELECT name, recipe, verified, success_count, failure_count
             FROM skills
             ORDER BY verified DESC, (success_count - failure_count) DESC, id DESC
             LIMIT ?1",
        )?;
        let rows = statement.query_map(params![limit.clamp(1, 1000) as i64], |row| {
            Ok(serde_json::json!({
                "name": row.get::<_, String>(0)?,
                "recipe": row.get::<_, String>(1)?,
                "verified": row.get::<_, i64>(2)? != 0,
                "success_count": row.get::<_, i64>(3)?,
                "failure_count": row.get::<_, i64>(4)?,
            }))
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(GraphError::from)
    }

    pub fn upsert_skill(
        &self,
        name: &str,
        recipe: &str,
        source_node: Option<i64>,
    ) -> Result<(), GraphError> {
        self.upsert_skill_verified(name, recipe, source_node, true)
    }

    pub fn upsert_skill_verified(
        &self,
        name: &str,
        recipe: &str,
        source_node: Option<i64>,
        verified: bool,
    ) -> Result<(), GraphError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let ver_i = i64::from(verified);
        conn.execute(
            "INSERT INTO skills(name, recipe, source_episode, verified) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(name) DO UPDATE SET
               recipe = excluded.recipe,
               source_episode = COALESCE(excluded.source_episode, skills.source_episode),
               verified = MAX(skills.verified, excluded.verified)",
            params![name, recipe, source_node, ver_i],
        )?;
        Ok(())
    }

    pub fn record_skill_outcome(&self, name: &str, succeeded: bool) -> Result<(), GraphError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        if succeeded {
            conn.execute(
                "UPDATE skills SET success_count = success_count + 1 WHERE name = ?1",
                params![name],
            )?;
        } else {
            conn.execute(
                "UPDATE skills SET failure_count = failure_count + 1 WHERE name = ?1",
                params![name],
            )?;
        }
        Ok(())
    }

    pub fn delete_skill(&self, name: &str) -> Result<bool, GraphError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let n = conn.execute("DELETE FROM skills WHERE name = ?1", params![name])?;
        Ok(n > 0)
    }

    /// Retain only the newest `max_per_domain` rows for high-churn telemetry domains and
    /// prune orphaned `semantic_changes` cursors already consumed by all registered readers.
    pub fn prune_telemetry_domains(&self, max_per_domain: usize) -> Result<usize, GraphError> {
        const NOISY_DOMAINS: &[&str] = &[
            "sense_browser",
            "sense_clipboard",
            "planner_roles",
            "gpu_throttle_changed",
            "mesh_scan",
            "mesh_mqtt",
            "home_due",
            "home_disk_health",
            "home_maintenance_card",
            "lab_serial_ports",
            "llm_pool_online",
            "twin_index",
            "dev_fleet_summary",
            "dev_fleet_audit",
            "brain_turn",
            "brain_done",
            "brain_reply",
            "screen_diff",
        ];
        let keep = max_per_domain.max(1) as i64;
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let tx = conn.unchecked_transaction()?;
        let mut deleted = 0usize;
        let vec_ready = self.vector_enabled();
        for domain in NOISY_DOMAINS {
            if vec_ready {
                tx.execute(
                    "DELETE FROM semantic_node_vec WHERE rowid IN (
                       SELECT id FROM semantic_nodes
                       WHERE domain = ?1
                       ORDER BY id DESC
                       LIMIT -1 OFFSET ?2
                     )",
                    params![domain, keep],
                )?;
            }
            deleted += tx.execute(
                "DELETE FROM semantic_nodes
                 WHERE id IN (
                   SELECT id FROM semantic_nodes
                   WHERE domain = ?1
                   ORDER BY id DESC
                   LIMIT -1 OFFSET ?2
                 )",
                params![domain, keep],
            )?;
        }
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|err| GraphError::Msg(format!("system clock precedes UNIX_EPOCH: {err}")))?
            .as_secs() as i64;
        let stale_cutoff = now_secs.saturating_sub(86_400);
        let max_cursor: i64 = tx.query_row(
            "SELECT COALESCE(MAX(cursor), 0) FROM semantic_changes",
            [],
            |r| r.get(0),
        )?;
        let tail_floor = max_cursor.saturating_sub(2_000);
        let active_min: i64 = tx.query_row(
            "SELECT COALESCE(MIN(cursor), ?1)
             FROM semantic_consumer_cursors
             WHERE updated_at >= ?2 AND consumer NOT LIKE '%test%'",
            params![tail_floor, stale_cutoff],
            |r| r.get(0),
        )?;
        let prune_floor = active_min.min(tail_floor);
        tx.execute(
            "UPDATE semantic_consumer_cursors
             SET cursor = ?1, updated_at = ?2
             WHERE cursor < ?1 AND (updated_at < ?3 OR consumer LIKE '%test%')",
            params![prune_floor, now_secs, stale_cutoff],
        )?;
        tx.execute(
            "DELETE FROM semantic_changes
             WHERE record_id NOT IN (SELECT id FROM semantic_nodes)
               AND cursor <= ?1",
            params![prune_floor],
        )?;
        if deleted > 50 {
            tx.execute(
                "INSERT INTO semantic_nodes_fts(semantic_nodes_fts) VALUES('rebuild')",
                [],
            )?;
        }
        tx.commit()?;
        Ok(deleted)
    }

    pub fn consolidator_last_turn_id(&self) -> Result<i64, GraphError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        conn.execute(
            "CREATE TABLE IF NOT EXISTS hive_meta (
               key TEXT PRIMARY KEY,
               value TEXT NOT NULL,
               updated_at INTEGER NOT NULL
             )",
            [],
        )?;
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM hive_meta WHERE key = 'cognitive_consolidator_last_turn_id'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        Ok(raw.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0))
    }

    pub fn set_consolidator_last_turn_id(&self, last_id: i64) -> Result<(), GraphError> {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|err| GraphError::Msg(format!("system clock precedes UNIX_EPOCH: {err}")))?
            .as_secs() as i64;
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        conn.execute(
            "CREATE TABLE IF NOT EXISTS hive_meta (
               key TEXT PRIMARY KEY,
               value TEXT NOT NULL,
               updated_at INTEGER NOT NULL
             )",
            [],
        )?;
        conn.execute(
            "INSERT INTO hive_meta(key, value, updated_at)
             VALUES ('cognitive_consolidator_last_turn_id', ?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![last_id.to_string(), now_secs],
        )?;
        Ok(())
    }

    pub fn recent_turns_after(
        &self,
        after_id: i64,
        limit: usize,
    ) -> Result<Vec<(i64, String, String)>, GraphError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let mut stmt = conn.prepare(
            "SELECT id, title, content
             FROM semantic_nodes
             WHERE domain = 'turn'
               AND id > ?1
               AND TRIM(content) != ''
             ORDER BY id ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![after_id, limit.min(200) as i64], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(GraphError::from)
    }

    pub fn memory_health_stats(&self) -> Result<Value, GraphError> {
        let vec_ready = self.vector_enabled();
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let semantic_nodes_count: i64 =
            tx.query_row("SELECT COUNT(*) FROM semantic_nodes", [], |r| r.get(0))?;
        let durable_nodes_count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM semantic_nodes
             WHERE domain IN ('episode','fact','research','skill','person','pinned','failure','turn')",
            [],
            |r| r.get(0),
        )?;
        let vector_count: i64 = if vec_ready {
            tx.query_row(
                "SELECT COUNT(*)
                 FROM semantic_node_vec_rowids v
                 INNER JOIN semantic_nodes n ON n.id = v.rowid
                 WHERE n.domain IN ('episode','fact','research','skill','person','pinned','failure','turn')",
                [],
                |r| r.get(0),
            )?
        } else {
            0
        };
        let semantic_changes_count: i64 =
            tx.query_row("SELECT COUNT(*) FROM semantic_changes", [], |r| r.get(0))?;
        let entities_count: i64 =
            tx.query_row("SELECT COUNT(*) FROM entities", [], |r| r.get(0))?;
        let edges_count: i64 = tx.query_row("SELECT COUNT(*) FROM edges", [], |r| r.get(0))?;
        let skills_count: i64 = tx.query_row("SELECT COUNT(*) FROM skills", [], |r| r.get(0))?;
        let verified_skills_count: i64 =
            tx.query_row("SELECT COUNT(*) FROM skills WHERE verified = 1", [], |r| {
                r.get(0)
            })?;
        let pinned_count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM semantic_nodes
             WHERE (json_valid(metadata) AND json_extract(metadata, '$.pinned') = 1)
                OR (domain = 'pinned' AND (NOT json_valid(metadata) OR json_extract(metadata, '$.pinned') IS NULL))",
            [],
            |r| r.get(0),
        )?;
        let mut domain_counts = serde_json::Map::new();
        {
            let mut stmt = tx.prepare(
                "SELECT domain, COUNT(*) FROM semantic_nodes
                 WHERE domain IN ('episode','fact','research','skill','person','pinned','failure','turn')
                 GROUP BY domain ORDER BY COUNT(*) DESC",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            for row in rows {
                let (dom, count) = row?;
                domain_counts.insert(dom, serde_json::json!(count));
            }
        }
        tx.finish()?;
        let vector_coverage_pct = if durable_nodes_count == 0 {
            100.0
        } else {
            ((vector_count as f64 / durable_nodes_count as f64) * 100.0).min(100.0)
        };
        let (vector_reason, vector_extension) = match &self.vector_status {
            crate::VectorStatus::Ready { extension } => (None, Some(extension.clone())),
            crate::VectorStatus::Unavailable { extension, reason } => {
                (Some(reason.clone()), extension.clone())
            }
        };
        Ok(serde_json::json!({
            "vector_enabled": vec_ready,
            "vector_reason": vector_reason,
            "vector_extension": vector_extension,
            "semantic_nodes_count": semantic_nodes_count,
            "durable_nodes_count": durable_nodes_count,
            "pinned_count": pinned_count,
            "domain_counts": domain_counts,
            "vector_count": vector_count,
            "vector_coverage_pct": (vector_coverage_pct * 10.0).round() / 10.0,
            "semantic_changes_count": semantic_changes_count,
            "entities_count": entities_count,
            "edges_count": edges_count,
            "skills_count": skills_count,
            "verified_skills_count": verified_skills_count,
        }))
    }

    /// Return durable memories lacking vector embeddings in `sqlite-vec` (newest first).
    pub fn unembedded_durable_nodes(
        &self,
        limit: usize,
    ) -> Result<Vec<(i64, String, String)>, GraphError> {
        if !self.vector_enabled() || limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let mut stmt = conn.prepare(
            "SELECT id, title, content
             FROM semantic_nodes
             WHERE domain IN ('episode','fact','research','skill','person','pinned','failure','turn')
               AND TRIM(content) != ''
               AND id NOT IN (SELECT rowid FROM semantic_node_vec_rowids)
             ORDER BY id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit.min(500) as i64], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(GraphError::from)
    }
}
