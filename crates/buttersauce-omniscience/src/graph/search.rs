//! FTS5 + sqlite-vec vector search, Reciprocal Rank Fusion (RRF), and knowledge graph triples.

use rusqlite::{params, Connection};
use serde_json::Value;

use super::{
    decode_metadata_json, GraphError, SemanticRecord, SemanticSearchHit, SemanticWorkspace, Triple,
    VectorStatus,
};

const RRF_K: f64 = 60.0;

pub(super) fn blend_rrf_hits(
    fts: Vec<SemanticRecord>,
    vectors: Vec<(SemanticRecord, f64)>,
    limit: usize,
) -> Vec<SemanticSearchHit> {
    let mut hits =
        std::collections::HashMap::<i64, (f64, SemanticRecord, Vec<&str>, Option<f64>)>::new();
    for (rank, record) in fts.into_iter().enumerate() {
        let score = 1.0 / (RRF_K + rank as f64 + 1.0);
        hits.insert(record.id, (score, record, vec!["fts5"], None));
    }
    for (rank, (record, distance)) in vectors.into_iter().enumerate() {
        let score = 1.0 / (RRF_K + rank as f64 + 1.0);
        if let Some((existing_score, _, sources, existing_dist)) = hits.get_mut(&record.id) {
            *existing_score += score;
            sources.push("vec0");
            *existing_dist = Some(distance);
        } else {
            hits.insert(record.id, (score, record, vec!["vec0"], Some(distance)));
        }
    }
    let mut out: Vec<_> = hits
        .into_values()
        .map(|(score, record, sources, distance)| SemanticSearchHit {
            record,
            score,
            via: sources.join("+"),
            distance,
        })
        .collect();
    out.sort_by(|left, right| {
        right
            .score
            .partial_cmp(&left.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| right.record.id.cmp(&left.record.id))
    });
    out.truncate(limit.max(1));
    out
}

impl SemanticWorkspace {
    pub fn insert_record_with_triple(
        &self,
        domain: &str,
        title: &str,
        content: &str,
        source: &str,
        metadata: &Value,
        triple: &Triple,
    ) -> Result<SemanticRecord, GraphError> {
        let mut metadata = metadata.clone();
        if !metadata.is_object() {
            metadata = serde_json::json!({"value": metadata});
        }
        let metadata_object = metadata.as_object_mut().ok_or_else(|| {
            GraphError::Msg("semantic metadata must be representable as an object".into())
        })?;
        metadata_object
            .entry("source")
            .or_insert_with(|| source.to_owned().into());
        let metadata_text =
            serde_json::to_string(&metadata).map_err(|error| GraphError::Msg(error.to_string()))?;
        let created_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|error| GraphError::Msg(error.to_string()))?
            .as_secs() as i64;
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let tx = conn.transaction()?;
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
        let from_id = Self::entity_id(&tx, &triple.from_kind, &triple.from_label)?;
        let to_id = Self::entity_id(&tx, &triple.to_kind, &triple.to_label)?;
        tx.execute(
            "INSERT INTO edges(from_id, to_id, relation, source, meta) VALUES (?1,?2,?3,?4,?5)",
            params![
                from_id,
                to_id,
                triple.relation,
                triple.source,
                triple.meta.to_string()
            ],
        )?;
        tx.commit()?;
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

    pub fn store_vector(&self, id: i64, embedding: &[f32]) -> Result<(), GraphError> {
        if embedding.len() != 768 {
            return Err(GraphError::Msg(format!(
                "embedding dimension {} does not match sqlite-vec dimension 768",
                embedding.len()
            )));
        }
        if let VectorStatus::Unavailable { reason, .. } = &self.vector_status {
            return Err(GraphError::Msg(format!(
                "sqlite-vec is unavailable: {reason}"
            )));
        }
        let encoded =
            serde_json::to_string(embedding).map_err(|error| GraphError::Msg(error.to_string()))?;
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        conn.execute(
            "INSERT OR REPLACE INTO semantic_node_vec(rowid, embedding) VALUES (?1, ?2)",
            params![id, encoded],
        )?;
        Ok(())
    }

    pub fn search_vectors(
        &self,
        embedding: &[f32],
        limit: usize,
    ) -> Result<Vec<(SemanticRecord, f64)>, GraphError> {
        if embedding.len() != 768 {
            return Err(GraphError::Msg(format!(
                "embedding dimension {} does not match sqlite-vec dimension 768",
                embedding.len()
            )));
        }
        if let VectorStatus::Unavailable { reason, .. } = &self.vector_status {
            return Err(GraphError::Msg(format!(
                "sqlite-vec is unavailable: {reason}"
            )));
        }
        let encoded =
            serde_json::to_string(embedding).map_err(|error| GraphError::Msg(error.to_string()))?;
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let mut stmt = conn.prepare(
            "SELECT n.id,
                    COALESCE((SELECT MAX(cursor) FROM semantic_changes WHERE record_id = n.id), 0),
                    n.domain, n.title, n.content, n.source, n.metadata, n.created_at, v.distance
             FROM semantic_node_vec v
             JOIN semantic_nodes n ON n.id = v.rowid
             WHERE v.embedding MATCH ?1 AND k = ?2
             ORDER BY v.distance",
        )?;
        let rows = stmt.query_map(params![encoded, limit.clamp(1, 1000) as i64], |row| {
            let metadata_raw: String = row.get(6)?;
            Ok((
                SemanticRecord {
                    id: row.get(0)?,
                    cursor: row.get(1)?,
                    domain: row.get(2)?,
                    title: row.get(3)?,
                    content: row.get(4)?,
                    source: row.get(5)?,
                    metadata: decode_metadata_json(&metadata_raw)?,
                    created_at: row.get(7)?,
                },
                row.get(8)?,
            ))
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(GraphError::from)
    }

    pub fn search_hybrid(
        &self,
        query: &str,
        embedding: Option<&[f32]>,
        limit: usize,
    ) -> Result<Vec<SemanticSearchHit>, GraphError> {
        let candidate_limit = limit.clamp(1, 1000).saturating_mul(2).max(6);
        let fts = self.search_records(query, candidate_limit)?;
        let vectors = match embedding {
            Some(embedding) => self.search_vectors(embedding, candidate_limit)?,
            None => Vec::new(),
        };
        Ok(blend_rrf_hits(fts, vectors, limit))
    }

    pub fn search_records(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SemanticRecord>, GraphError> {
        const STOPWORDS: &[&str] = &[
            "the", "and", "for", "with", "that", "this", "from", "what", "which", "when", "where",
            "who", "how", "why", "are", "was", "were", "have", "has", "had", "does", "did", "can",
            "could", "would", "should", "will", "use", "using", "you", "your", "my", "me", "do",
            "is", "in", "on", "at", "to", "of", "or", "an", "it",
        ];
        let raw_tokens: Vec<String> = query
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
            .map(str::trim)
            .filter(|t| t.chars().count() >= 2)
            .map(|t| t.replace('"', ""))
            .collect();
        let filtered_tokens: Vec<String> = raw_tokens
            .iter()
            .filter(|t| !STOPWORDS.contains(&t.to_ascii_lowercase().as_str()))
            .cloned()
            .collect();
        let chosen = if filtered_tokens.is_empty() {
            raw_tokens
        } else {
            filtered_tokens
        };
        let terms = chosen
            .into_iter()
            .map(|term| format!("\"{term}\""))
            .collect::<Vec<_>>()
            .join(" OR ");
        if terms.is_empty() {
            let conn = self
                .conn
                .lock()
                .map_err(|_| GraphError::Msg("lock".into()))?;
            let mut stmt = conn.prepare(
                "SELECT r.id,
                        COALESCE((SELECT MAX(cursor) FROM semantic_changes WHERE record_id = r.id), 0),
                        r.domain, r.title, r.content, r.source, r.metadata, r.created_at
                 FROM semantic_nodes r
                 WHERE r.domain IN ('episode', 'fact', 'person', 'pinned', 'skill', 'failure', 'research')
                 ORDER BY r.id DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit.clamp(1, 200) as i64], |row| {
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
            return rows
                .collect::<Result<Vec<_>, _>>()
                .map_err(GraphError::from);
        }
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let mut stmt = conn.prepare(
            "SELECT r.id,
                    COALESCE((SELECT MAX(cursor) FROM semantic_changes WHERE record_id = r.id), 0),
                    r.domain, r.title, r.content, r.source, r.metadata, r.created_at
             FROM semantic_nodes_fts f
             JOIN semantic_nodes r ON r.id = f.rowid
             WHERE semantic_nodes_fts MATCH ?1
               AND r.domain NOT IN ('turn', 'brain_observe', 'brain_done', 'brain_turn', 'brain_reply', 'sense_clipboard', 'sense_browser', 'sense_app', 'sense_window', 'telemetry', 'scene', 'skill_distill_candidate', 'skill_distilled')
             ORDER BY (CASE r.domain WHEN 'fact' THEN 0 WHEN 'pinned' THEN 0 WHEN 'person' THEN 1 WHEN 'skill' THEN 1 ELSE 2 END), bm25(semantic_nodes_fts)
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![terms, limit.clamp(1, 1000) as i64], |row| {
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

    fn entity_id(conn: &Connection, kind: &str, label: &str) -> Result<i64, GraphError> {
        conn.execute(
            "INSERT OR IGNORE INTO entities(kind, label) VALUES (?1, ?2)",
            params![kind, label],
        )?;
        let id: i64 = conn.query_row(
            "SELECT id FROM entities WHERE kind=?1 AND label=?2",
            params![kind, label],
            |r| r.get(0),
        )?;
        Ok(id)
    }

    pub fn upsert_triple(&self, t: &Triple) -> Result<i64, GraphError> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let tx = conn.transaction()?;
        let from_id = Self::entity_id(&tx, &t.from_kind, &t.from_label)?;
        let to_id = Self::entity_id(&tx, &t.to_kind, &t.to_label)?;
        tx.execute(
            "INSERT INTO edges(from_id, to_id, relation, source, meta) VALUES (?1,?2,?3,?4,?5)",
            params![from_id, to_id, t.relation, t.source, t.meta.to_string()],
        )?;
        let edge_id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(edge_id)
    }

    pub fn neighbors(
        &self,
        label: &str,
        relation: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Value>, GraphError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let sql = if relation.is_some() {
            "SELECT e2.kind, e2.label, ed.relation, ed.source, ed.created_at, ed.meta
             FROM entities e1
             JOIN edges ed ON ed.from_id = e1.id
             JOIN entities e2 ON ed.to_id = e2.id
             WHERE e1.label LIKE ?1 AND ed.relation = ?2
             ORDER BY ed.created_at DESC LIMIT ?3"
        } else {
            "SELECT e2.kind, e2.label, ed.relation, ed.source, ed.created_at, ed.meta
             FROM entities e1
             JOIN edges ed ON ed.from_id = e1.id
             JOIN entities e2 ON ed.to_id = e2.id
             WHERE e1.label LIKE ?1
             ORDER BY ed.created_at DESC LIMIT ?2"
        };
        let mut out = Vec::new();
        if let Some(rel) = relation {
            let mut stmt = conn.prepare(sql)?;
            let pattern = format!("%{label}%");
            let rows = stmt.query_map(params![pattern, rel, limit as i64], |row| {
                Ok(serde_json::json!({
                    "to_kind": row.get::<_, String>(0)?,
                    "to_label": row.get::<_, String>(1)?,
                    "relation": row.get::<_, String>(2)?,
                    "source": row.get::<_, String>(3)?,
                    "at": row.get::<_, String>(4)?,
                    "meta": row.get::<_, String>(5)?,
                }))
            })?;
            for r in rows {
                out.push(r?);
            }
        } else {
            let mut stmt = conn.prepare(sql)?;
            let pattern = format!("%{label}%");
            let rows = stmt.query_map(params![pattern, limit as i64], |row| {
                Ok(serde_json::json!({
                    "to_kind": row.get::<_, String>(0)?,
                    "to_label": row.get::<_, String>(1)?,
                    "relation": row.get::<_, String>(2)?,
                    "source": row.get::<_, String>(3)?,
                    "at": row.get::<_, String>(4)?,
                    "meta": row.get::<_, String>(5)?,
                }))
            })?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    /// Query entities & edges matching keywords in `query` for turn context grounding.
    pub fn query_related_graph(&self, query: &str, limit: usize) -> Result<Vec<Value>, GraphError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        const STOPWORDS: &[&str] = &[
            "the", "and", "for", "with", "that", "this", "from", "what", "which", "when", "where",
            "about", "into", "your", "have", "will", "would", "could", "should", "buttersauce",
        ];
        let mut keywords: Vec<String> = Vec::new();
        for tok in query
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
            .map(|t| t.trim().to_ascii_lowercase())
        {
            if tok.len() >= 4
                && !STOPWORDS.contains(&tok.as_str())
                && !keywords.iter().any(|k| k == &tok)
            {
                keywords.push(tok);
                if keywords.len() >= 6 {
                    break;
                }
            }
        }
        if keywords.is_empty() {
            return Ok(Vec::new());
        }

        let conn = self
            .conn
            .lock()
            .map_err(|_| GraphError::Msg("lock".into()))?;
        let mut stmt = conn.prepare(
            "SELECT e1.kind, e1.label, ed.relation, e2.kind, e2.label, ed.source
             FROM edges ed
             JOIN entities e1 ON ed.from_id = e1.id
             JOIN entities e2 ON ed.to_id = e2.id
             WHERE LOWER(e1.label) LIKE ?1
                OR LOWER(e2.label) LIKE ?1
                OR LOWER(ed.relation) LIKE ?1
             ORDER BY ed.created_at DESC
             LIMIT ?2",
        )?;
        let mut seen = std::collections::HashSet::<(String, String, String)>::new();
        let mut out = Vec::new();
        for kw in keywords {
            let pattern = format!("%{kw}%");
            let rows = stmt.query_map(params![pattern, (limit * 2).min(40) as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })?;
            for row in rows {
                let (fk, fl, rel, tk, tl, src) = row?;
                if seen.insert((fl.clone(), rel.clone(), tl.clone())) {
                    out.push(serde_json::json!({
                        "from_kind": fk,
                        "from_label": fl,
                        "relation": rel,
                        "to_kind": tk,
                        "to_label": tl,
                        "source": src,
                    }));
                    if out.len() >= limit {
                        return Ok(out);
                    }
                }
            }
        }
        Ok(out)
    }
}
