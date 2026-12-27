//! Durable semantic node CRUD, intents, consumer cursors, and change streaming.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use buttersauce_blackboard::Blackboard;
use buttersauce_events::ButtersauceEvent;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde_json::Value;

use super::{decode_metadata_json, GraphError, SemanticChange, SemanticRecord, SemanticWorkspace};

impl SemanticWorkspace {
    pub fn cursor(&self) -> Result<i64, GraphError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        Ok(conn.query_row(
            "SELECT COALESCE(MAX(cursor), 0) FROM semantic_changes",
            [],
            |row| row.get(0),
        )?)
    }

    pub fn get_node(&self, id: i64) -> Result<Option<SemanticRecord>, GraphError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let row = conn
            .query_row(
                "SELECT n.id, COALESCE((SELECT MAX(cursor) FROM semantic_changes WHERE record_id = n.id), 0),
                        n.domain, n.title, n.content, n.source,
                        n.metadata, n.created_at
                 FROM semantic_nodes n
                 WHERE n.id = ?1
                 LIMIT 1",
                [id],
                |row| {
                    let metadata_raw: String = row.get(6)?;
                    Ok(SemanticRecord {
                        id: row.get(0)?,
                        cursor: row.get(1)?,
                        domain: row.get(2)?,
                        title: row.get(3)?,
                        content: row.get(4)?,
                        source: row.get(5)?,
                        metadata: decode_metadata_json(&metadata_raw)?,
                        created_at: row.get(7)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn consumer_cursor(&self, consumer: &str) -> Result<i64, GraphError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        Ok(conn
            .query_row(
                "SELECT cursor FROM semantic_consumer_cursors WHERE consumer = ?1",
                [consumer],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(0))
    }

    pub fn pending_changes(
        &self,
        consumer: &str,
        limit: usize,
    ) -> Result<Vec<SemanticChange>, GraphError> {
        self.changes_since(self.consumer_cursor(consumer)?, limit)
    }

    pub fn advance_consumer_cursor(&self, consumer: &str, cursor: i64) -> Result<(), GraphError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| GraphError::Msg(error.to_string()))?
            .as_secs() as i64;
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: i64 = tx
            .query_row(
                "SELECT cursor FROM semantic_consumer_cursors WHERE consumer = ?1",
                [consumer],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(0);
        let latest: i64 = tx.query_row(
            "SELECT COALESCE(MAX(cursor), 0) FROM semantic_changes",
            [],
            |row| row.get(0),
        )?;
        if cursor < current {
            return Err(GraphError::Msg(format!(
                "consumer cursor cannot move backwards ({current} -> {cursor})"
            )));
        }
        if cursor > latest {
            return Err(GraphError::Msg(format!(
                "consumer cursor {cursor} exceeds latest durable cursor {latest}"
            )));
        }
        tx.execute(
            "INSERT INTO semantic_consumer_cursors(consumer, cursor, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(consumer) DO UPDATE SET cursor = excluded.cursor,
               updated_at = excluded.updated_at",
            params![consumer, cursor, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub async fn wait_for_consumer_changes(
        &self,
        consumer: &str,
        limit: usize,
        poll_interval: Duration,
    ) -> Result<Vec<SemanticChange>, GraphError> {
        let mut wake = self.subscribe_cursor();
        loop {
            let changes = self.pending_changes(consumer, limit)?;
            if !changes.is_empty() {
                return Ok(changes);
            }
            tokio::select! {
                changed = wake.changed() => {
                    if changed.is_err() {
                        tokio::time::sleep(poll_interval).await;
                    }
                }
                _ = tokio::time::sleep(poll_interval) => {}
            }
        }
    }

    pub fn insert_record(
        &self,
        domain: &str,
        content: &str,
        source: &str,
        metadata: &Value,
    ) -> Result<SemanticRecord, GraphError> {
        let title: String = metadata
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| content.chars().take(96).collect());
        self.insert_node_with_title(domain, &title, content, source, metadata)
    }

    pub fn insert_node_with_title(
        &self,
        domain: &str,
        title: &str,
        content: &str,
        source: &str,
        metadata: &Value,
    ) -> Result<SemanticRecord, GraphError> {
        let created_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| GraphError::Msg(error.to_string()))?
            .as_secs() as i64;
        let mut metadata = metadata.clone();
        if !metadata.is_object() {
            metadata = serde_json::json!({"value": metadata});
        }
        let metadata_object = metadata.as_object_mut().ok_or_else(|| {
            GraphError::Msg("semantic metadata must be representable as an object".into())
        })?;
        metadata_object
            .entry("source")
            .or_insert_with(|| Value::String(source.to_owned()));
        let metadata_text =
            serde_json::to_string(&metadata).map_err(|error| GraphError::Msg(error.to_string()))?;
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO semantic_nodes(domain, title, content, source, metadata, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![domain, title, content, source, metadata_text, created_at],
        )?;
        let id = tx.last_insert_rowid();
        let cursor: i64 = tx.query_row(
            "SELECT cursor FROM semantic_changes WHERE record_id = ?1 ORDER BY cursor DESC LIMIT 1",
            [id],
            |row| row.get(0),
        )?;
        tx.commit()?;
        self.change_tx.send_replace(cursor);
        Ok(SemanticRecord {
            id,
            cursor,
            domain: domain.to_owned(),
            title: title.to_owned(),
            content: content.to_owned(),
            source: source.to_owned(),
            metadata,
            created_at,
        })
    }

    pub fn insert_node(
        &self,
        domain: &str,
        content: &str,
        metadata: &Value,
    ) -> Result<SemanticRecord, GraphError> {
        let source = metadata
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        self.insert_record(domain, content, source, metadata)
    }

    pub fn record_intent(
        &self,
        domain: &str,
        payload: &Value,
        source: &str,
    ) -> Result<SemanticRecord, GraphError> {
        let content = match payload
            .get("text")
            .or_else(|| payload.get("prompt"))
            .or_else(|| payload.get("query"))
            .or_else(|| payload.get("title"))
            .and_then(Value::as_str)
        {
            Some(content) => content.to_owned(),
            None => serde_json::to_string(payload)
                .map_err(|error| GraphError::Msg(format!("serialize semantic intent: {error}")))?,
        };
        let intent_domain = if domain.starts_with("intent/") {
            domain.to_owned()
        } else {
            format!("intent/{domain}")
        };
        let mut metadata = payload.clone();
        if !metadata.is_object() {
            metadata = serde_json::json!({"value": metadata});
        }
        if let Some(object) = metadata.as_object_mut() {
            object.insert(
                "intent_kind".into(),
                Value::String(domain.trim_start_matches("intent/").to_owned()),
            );
        }
        self.insert_record(&intent_domain, &content, source, &metadata)
    }

    pub async fn record_intent_and_notify(
        &self,
        blackboard: &Blackboard,
        domain: &str,
        payload: &Value,
        source: &str,
    ) -> Result<SemanticRecord, GraphError> {
        let record = self.record_intent(domain, payload, source)?;
        blackboard
            .emit(ButtersauceEvent::workspace_changed(record.cursor))
            .await;
        Ok(record)
    }

    pub fn claim_change(
        &self,
        consumer: &str,
        input_cursor: i64,
        domain: &str,
        content: &str,
        source: &str,
        metadata: &Value,
    ) -> Result<SemanticRecord, GraphError> {
        let created_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| GraphError::Msg(error.to_string()))?
            .as_secs() as i64;
        let mut metadata = metadata.clone();
        if !metadata.is_object() {
            metadata = serde_json::json!({"value": metadata});
        }
        let object = metadata.as_object_mut().ok_or_else(|| {
            GraphError::Msg("semantic metadata must be representable as an object".into())
        })?;
        object
            .entry("source")
            .or_insert_with(|| Value::String(source.to_owned()));
        let title = metadata
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| content.chars().take(96).collect());
        let metadata_text =
            serde_json::to_string(&metadata).map_err(|error| GraphError::Msg(error.to_string()))?;
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: i64 = tx
            .query_row(
                "SELECT cursor FROM semantic_consumer_cursors WHERE consumer = ?1",
                [consumer],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(0);
        let latest: i64 = tx.query_row(
            "SELECT COALESCE(MAX(cursor), 0) FROM semantic_changes",
            [],
            |row| row.get(0),
        )?;
        if input_cursor <= current || input_cursor > latest {
            return Err(GraphError::Msg(format!(
                "cannot claim semantic cursor {input_cursor} for `{consumer}` (current={current}, latest={latest})"
            )));
        }
        tx.execute(
            "INSERT INTO semantic_nodes(domain, title, content, source, metadata, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![domain, title, content, source, metadata_text, created_at],
        )?;
        let id = tx.last_insert_rowid();
        let status_cursor: i64 = tx.query_row(
            "SELECT cursor FROM semantic_changes WHERE record_id = ?1 ORDER BY cursor DESC LIMIT 1",
            [id],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO semantic_consumer_cursors(consumer, cursor, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(consumer) DO UPDATE SET cursor = excluded.cursor,
               updated_at = excluded.updated_at",
            params![consumer, input_cursor, created_at],
        )?;
        tx.commit()?;
        self.change_tx.send_replace(status_cursor);
        drop(conn);
        Ok(SemanticRecord {
            id,
            cursor: status_cursor,
            domain: domain.to_owned(),
            title,
            content: content.to_owned(),
            source: source.to_owned(),
            metadata,
            created_at,
        })
    }

    pub fn update_metadata(&self, id: i64, metadata: &Value) -> Result<bool, GraphError> {
        let encoded =
            serde_json::to_string(metadata).map_err(|error| GraphError::Msg(error.to_string()))?;
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated = tx.execute(
            "UPDATE semantic_nodes SET metadata = ?1 WHERE id = ?2",
            params![encoded, id],
        )?;
        if updated == 0 {
            return Ok(false);
        }
        let cursor = tx.query_row(
            "SELECT MAX(cursor) FROM semantic_changes WHERE record_id = ?1",
            [id],
            |row| row.get::<_, Option<i64>>(0),
        )?;
        tx.commit()?;
        if let Some(cursor) = cursor {
            self.change_tx.send_replace(cursor);
        }
        Ok(true)
    }

    pub fn delete_node(&self, id: i64) -> Result<bool, GraphError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        if self.vector_enabled() {
            conn.execute("DELETE FROM semantic_node_vec WHERE rowid = ?1", [id])?;
        }
        Ok(conn.execute("DELETE FROM semantic_nodes WHERE id = ?1", [id])? > 0)
    }

    pub async fn insert_record_and_notify(
        &self,
        blackboard: &Blackboard,
        domain: &str,
        content: &str,
        source: &str,
        metadata: &Value,
    ) -> Result<SemanticRecord, GraphError> {
        let record = self.insert_record(domain, content, source, metadata)?;
        blackboard
            .emit(ButtersauceEvent::workspace_changed(record.cursor))
            .await;
        Ok(record)
    }

    pub fn changes_since(
        &self,
        cursor: i64,
        limit: usize,
    ) -> Result<Vec<SemanticChange>, GraphError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let mut stmt = conn.prepare(
            "SELECT c.cursor, r.id, r.domain, r.title, r.content, r.source, r.metadata, r.created_at
             FROM semantic_changes c
             JOIN semantic_nodes r ON r.id = c.record_id
             WHERE c.cursor > ?1
             ORDER BY c.cursor ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![cursor, limit.clamp(1, 1000) as i64], |row| {
            let metadata_raw: String = row.get(6)?;
            Ok(SemanticChange {
                cursor: row.get(0)?,
                record: SemanticRecord {
                    id: row.get(1)?,
                    cursor: row.get(0)?,
                    domain: row.get(2)?,
                    title: row.get(3)?,
                    content: row.get(4)?,
                    source: row.get(5)?,
                    metadata: decode_metadata_json(&metadata_raw)?,
                    created_at: row.get(7)?,
                },
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(GraphError::from)
    }

    pub fn list_domain(
        &self,
        domain: &str,
        limit: usize,
    ) -> Result<Vec<SemanticRecord>, GraphError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let mut stmt = conn.prepare(
            "SELECT r.id,
                    COALESCE((SELECT MAX(cursor) FROM semantic_changes WHERE record_id = r.id), 0),
                    r.domain, r.title, r.content, r.source, r.metadata, r.created_at
             FROM semantic_nodes r
             WHERE r.domain = ?1
             ORDER BY r.id DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![domain, limit.clamp(1, 500) as i64], |row| {
            let metadata_raw: String = row.get(6)?;
            Ok(SemanticRecord {
                id: row.get(0)?,
                cursor: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                domain: row.get(2)?,
                title: row.get(3)?,
                content: row.get(4)?,
                source: row.get(5)?,
                metadata: decode_metadata_json(&metadata_raw)?,
                created_at: row.get(7)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(GraphError::from)
    }

    pub fn upsert_person(
        &self,
        name: &str,
        relationship: &str,
        language: &str,
        appearance: &str,
        notes: &str,
    ) -> Result<SemanticRecord, GraphError> {
        let clean_name = name.trim();
        if clean_name.is_empty() {
            return Err(GraphError::Msg("person name cannot be empty".into()));
        }
        let now = jiff::Timestamp::now().to_string();
        let content = format!(
            "{clean_name} | relation: {relationship} | language: {language} | appearance: {appearance} | notes: {notes}"
        );
        let metadata = serde_json::json!({
            "name": clean_name,
            "relationship": relationship.trim(),
            "language": language.trim(),
            "appearance": appearance.trim(),
            "notes": notes.trim(),
            "last_seen": now,
        });
        let metadata_text =
            serde_json::to_string(&metadata).map_err(|e| GraphError::Msg(e.to_string()))?;

        let existing_id: Option<i64> = {
            let conn = self
                .conn
                .lock()
                .map_err(|_| GraphError::Msg("lock".into()))?;
            conn.query_row(
                "SELECT id FROM semantic_nodes WHERE domain = 'person' AND LOWER(title) = LOWER(?1) ORDER BY id DESC LIMIT 1",
                [clean_name],
                |row| row.get(0),
            )
            .optional()?
        };

        if let Some(id) = existing_id {
            let mut conn = self
                .conn
                .lock()
                .map_err(|_| GraphError::Msg("lock".into()))?;
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "UPDATE semantic_nodes SET content = ?1, metadata = ?2 WHERE id = ?3",
                params![content, metadata_text, id],
            )?;
            let cursor: i64 = tx.query_row(
                "SELECT COALESCE(MAX(cursor), 0) FROM semantic_changes WHERE record_id = ?1",
                [id],
                |row| row.get(0),
            )?;
            let created_at: i64 = tx.query_row(
                "SELECT created_at FROM semantic_nodes WHERE id = ?1",
                [id],
                |row| row.get(0),
            )?;
            tx.commit()?;
            return Ok(SemanticRecord {
                id,
                cursor,
                domain: "person".into(),
                title: clean_name.to_string(),
                content,
                source: "person_memory".into(),
                metadata,
                created_at,
            });
        }

        self.insert_node_with_title("person", clean_name, &content, "person_memory", &metadata)
    }

    pub async fn wait_for_changes(
        &self,
        cursor: i64,
        poll_interval: Duration,
    ) -> Result<Vec<SemanticChange>, GraphError> {
        let mut wake = self.subscribe_cursor();
        loop {
            let changes = self.changes_since(cursor, 100)?;
            if !changes.is_empty() {
                return Ok(changes);
            }
            tokio::select! {
                changed = wake.changed() => {
                    changed.map_err(|error| GraphError::Msg(error.to_string()))?;
                }
                _ = tokio::time::sleep(poll_interval) => {}
            }
        }
    }
}
