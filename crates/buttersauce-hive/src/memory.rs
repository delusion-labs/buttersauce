//! Hybrid episodic memory: SQLite FTS5 + sqlite-vec + nomic-embed-text via Ollama.
//! Stores tasks/commands/diffs; extracts procedural skills with qwen2.5:14b; top-3 recipes.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
use std::sync::Arc;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::ButtersauceEvent;
use buttersauce_omniscience::{SemanticWorkspace, VectorStatus};
use tracing::warn;

const EMBED_MODEL: &str = "nomic-embed-text";
const SKILL_MODEL: &str = "llama3.2:latest";
const EMBED_DIM: usize = 768;

#[derive(Debug, Default, Clone)]
pub struct ConsolidationOutput {
    pub facts: Vec<(String, String)>,
    pub triples: Vec<(String, String, String)>,
}

pub fn parse_consolidation_json(raw: &str) -> ConsolidationOutput {
    let trimmed = raw
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let json_slice = match (trimmed.find('{'), trimmed.rfind('}')) {
        (Some(s), Some(e)) if e > s => &trimmed[s..=e],
        _ => trimmed,
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(json_slice) else {
        return ConsolidationOutput::default();
    };
    let mut out = ConsolidationOutput::default();
    if let Some(arr) = val.get("facts").and_then(|v| v.as_array()) {
        for item in arr.iter().take(5) {
            let title = item
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .chars()
                .take(80)
                .collect::<String>();
            let body = item
                .get("body")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .chars()
                .take(240)
                .collect::<String>();
            if !title.is_empty() && !body.is_empty() {
                out.facts.push((title, body));
            }
        }
    }
    if let Some(arr) = val.get("triples").and_then(|v| v.as_array()) {
        for item in arr.iter().take(6) {
            let from = item
                .get("from")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .chars()
                .take(64)
                .collect::<String>();
            let rel = item
                .get("relation")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .chars()
                .take(48)
                .collect::<String>();
            let to = item
                .get("to")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .chars()
                .take(64)
                .collect::<String>();
            if !from.is_empty() && !rel.is_empty() && !to.is_empty() {
                out.triples.push((from, rel, to));
            }
        }
    }
    out
}

struct EmbedCache {
    order: VecDeque<String>,
    map: HashMap<String, Vec<f32>>,
}

impl EmbedCache {
    fn new() -> Self {
        Self {
            order: VecDeque::with_capacity(512),
            map: HashMap::with_capacity(512),
        }
    }
    fn get(&self, k: &str) -> Option<Vec<f32>> {
        self.map.get(k).cloned()
    }
    fn insert(&mut self, k: String, v: Vec<f32>) {
        if self.map.contains_key(&k) {
            return;
        }
        if self.order.len() >= 512 {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
        self.order.push_back(k.clone());
        self.map.insert(k, v);
    }
}

pub struct MemoryStore {
    workspace: Arc<SemanticWorkspace>,
    ollama: String,
    embed_cache: std::sync::Mutex<EmbedCache>,
    bb: Option<Arc<Blackboard>>,
}

impl MemoryStore {
    #[cfg(test)]
    pub fn open(db_path: impl AsRef<Path>, vec_so: impl AsRef<Path>) -> Result<Self, String> {
        Self::open_with_legacy(db_path, vec_so, None)
    }

    #[cfg(test)]
    pub fn open_with_legacy(
        db_path: impl AsRef<Path>,
        vec_so: impl AsRef<Path>,
        legacy_db: Option<&Path>,
    ) -> Result<Self, String> {
        let db_path = db_path.as_ref().to_path_buf();
        let vec_so = vec_so.as_ref().to_path_buf();
        let extension = (!vec_so.as_os_str().is_empty()).then_some(vec_so.as_path());
        let workspace = Arc::new(
            SemanticWorkspace::open_with_vector_extension(&db_path, extension)
                .map_err(|error| error.to_string())?,
        );
        if let Some(legacy_db) = legacy_db {
            workspace
                .import_legacy_episodes(legacy_db)
                .map_err(|error| error.to_string())?;
        }

        Ok(Self::from_workspace(workspace))
    }

    pub fn from_workspace(workspace: Arc<SemanticWorkspace>) -> Self {
        let ollama =
            std::env::var("OLLAMA_API_BASE").unwrap_or_else(|_| "http://127.0.0.1:11434".into());
        Self {
            workspace,
            ollama,
            embed_cache: std::sync::Mutex::new(EmbedCache::new()),
            bb: None,
        }
    }

    pub fn with_blackboard(mut self, bb: Arc<Blackboard>) -> Self {
        self.bb = Some(bb);
        self
    }

    fn notify_workspace_changed(&self) {
        let Some(bb) = self.bb.as_ref().map(Arc::clone) else {
            return;
        };
        let Ok(cursor) = self.workspace.cursor() else {
            return;
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                bb.emit(ButtersauceEvent::workspace_changed(cursor)).await;
            });
        }
    }

    pub fn vector_enabled(&self) -> bool {
        self.workspace.vector_enabled()
    }

    pub fn vector_status(&self) -> &VectorStatus {
        self.workspace.vector_status()
    }

    pub fn db_path(&self) -> &Path {
        self.workspace.path()
    }

    pub fn workspace(&self) -> Arc<SemanticWorkspace> {
        Arc::clone(&self.workspace)
    }

    pub fn remember(
        &self,
        kind: &str,
        title: &str,
        body: &str,
        meta: serde_json::Value,
    ) -> Result<i64, String> {
        let metadata = if meta.is_object() {
            meta
        } else {
            serde_json::json!({"value": meta})
        };
        let source = metadata
            .get("source")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("memory")
            .to_owned();
        let id = self
            .workspace
            .insert_node_with_title(kind, title, body, &source, &metadata)
            .map(|record| record.id)
            .map_err(|error| error.to_string())?;
        self.notify_workspace_changed();
        Ok(id)
    }

    pub fn remember_with_embed(
        &self,
        kind: &str,
        title: &str,
        body: &str,
        meta: serde_json::Value,
    ) -> Result<i64, String> {
        let id = self.remember(kind, title, body, meta)?;
        if !self.vector_enabled() {
            warn!(
                status = ?self.vector_status(),
                episode_id = id,
                "sqlite-vec unavailable; stored memory without an embedding"
            );
            return Ok(id);
        }
        match self.embed(&format!("{title}\n{body}")) {
            Ok(embedding) => {
                if let Err(error) = self.store_vec(id, &embedding) {
                    warn!(episode_id = id, %error, "could not store episode embedding");
                }
            }
            Err(error) => {
                warn!(episode_id = id, %error, "episode embedding unavailable");
            }
        }
        Ok(id)
    }

    fn store_vec(&self, rowid: i64, emb: &[f32]) -> Result<(), String> {
        if emb.len() != EMBED_DIM {
            return Err(format!("embed dim {} != {EMBED_DIM}", emb.len()));
        }
        self.workspace
            .store_vector(rowid, emb)
            .map_err(|error| error.to_string())
    }
    pub fn embed(&self, text: &str) -> Result<Vec<f32>, String> {
        if let Ok(c) = self.embed_cache.lock() {
            if let Some(hit) = c.get(text) {
                return Ok(hit);
            }
        }
        let url = format!(
            "{}/api/embeddings",
            self.ollama.trim_end_matches("/v1").trim_end_matches('/')
        );
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        let _local_admission =
            crate::llm::pool::admit_local_inference_blocking(&client, &self.ollama, EMBED_MODEL)?;
        let resp: serde_json::Value = client
            .post(&url)
            .json(&serde_json::json!({
                "model": EMBED_MODEL,
                "prompt": text,
                "keep_alive": crate::llm::pool::ollama_keep_alive_for_world(false, true),
            }))
            .send()
            .map_err(|e| e.to_string())?
            .error_for_status()
            .map_err(|e| e.to_string())?
            .json()
            .map_err(|e| e.to_string())?;
        let arr = resp
            .get("embedding")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "no embedding".to_string())?;
        let vec: Vec<f32> = arr
            .iter()
            .filter_map(|v| v.as_f64().map(|f| f as f32))
            .collect();
        if let Ok(mut c) = self.embed_cache.lock() {
            c.insert(text.to_string(), vec.clone());
        }
        Ok(vec)
    }

    pub fn search_fts(&self, query: &str, limit: usize) -> Result<Vec<serde_json::Value>, String> {
        self.workspace
            .search_records(query, limit)
            .map(|records| {
                records
                    .into_iter()
                    .map(|record| Self::record_value(record, "fts5", None, None))
                    .collect()
            })
            .map_err(|error| error.to_string())
    }

    pub fn search_like(&self, query: &str, limit: usize) -> Result<Vec<serde_json::Value>, String> {
        self.search_fts(query, limit)
    }

    pub fn search_hybrid_or_fts(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<serde_json::Value>, String> {
        if self.vector_enabled() && !query.trim().is_empty() {
            match self.search_hybrid(query, limit) {
                Ok(hits) => return Ok(hits),
                Err(error) => {
                    warn!(%error, "hybrid vector search failed; falling back to FTS5");
                }
            }
        }
        self.search_fts(query, limit)
    }

    pub fn related_graph_facts(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<serde_json::Value>, String> {
        self.workspace
            .query_related_graph(query, limit)
            .map_err(|error| error.to_string())
    }

    /// Embed up to `batch_size` unembedded durable memories into `sqlite-vec`.
    pub fn backfill_vectors_batch(&self, batch_size: usize) -> usize {
        if !self.vector_enabled() || batch_size == 0 {
            return 0;
        }
        let nodes = match self.workspace.unembedded_durable_nodes(batch_size) {
            Ok(nodes) => nodes,
            Err(error) => {
                warn!(%error, "could not query unembedded durable nodes");
                return 0;
            }
        };
        let mut embedded = 0usize;
        for (id, title, body) in nodes {
            let text = format!("{title}\n{body}");
            let snippet: String = text.chars().take(1500).collect();
            match self.embed(&snippet) {
                Ok(vec) => {
                    if let Err(error) = self.store_vec(id, &vec) {
                        warn!(episode_id = id, %error, "vector backfill store failed");
                        break;
                    }
                    embedded += 1;
                }
                Err(error) => {
                    tracing::debug!(episode_id = id, %error, "vector backfill deferred");
                    break;
                }
            }
        }
        embedded
    }

    pub fn search_hybrid(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<serde_json::Value>, String> {
        let embedding = if self.vector_enabled() {
            Some(self.embed(query)?)
        } else {
            None
        };
        self.workspace
            .search_hybrid(query, embedding.as_deref(), limit)
            .map(|hits| {
                hits.into_iter()
                    .map(|hit| {
                        Self::record_value(hit.record, &hit.via, Some(hit.score), hit.distance)
                    })
                    .collect()
            })
            .map_err(|error| error.to_string())
    }

    pub fn pin_episode(&self, id: i64, pinned: bool) -> Result<bool, String> {
        let Some(mut record) = self
            .workspace
            .get_node(id)
            .map_err(|error| error.to_string())?
        else {
            return Ok(false);
        };
        let metadata = record
            .metadata
            .as_object_mut()
            .ok_or_else(|| "stored memory metadata is not an object".to_string())?;
        metadata.insert("pinned".into(), serde_json::json!(pinned));
        let updated = self
            .workspace
            .update_metadata(id, &record.metadata)
            .map_err(|error| error.to_string())?;
        if updated {
            self.notify_workspace_changed();
        }
        Ok(updated)
    }

    pub fn delete_episode(&self, id: i64) -> Result<bool, String> {
        let deleted = self
            .workspace
            .delete_node(id)
            .map_err(|error| error.to_string())?;
        if deleted {
            self.notify_workspace_changed();
        }
        Ok(deleted)
    }

    fn record_value(
        record: buttersauce_omniscience::SemanticRecord,
        via: &str,
        score: Option<f64>,
        distance: Option<f64>,
    ) -> serde_json::Value {
        let pinned = record
            .metadata
            .get("pinned")
            .and_then(|v| v.as_bool())
            .unwrap_or(record.domain == "pinned");
        let mut value = serde_json::json!({
            "id": record.id,
            "kind": record.domain,
            "domain": record.domain,
            "title": record.title,
            "body": record.content,
            "source": record.source,
            "created_at": record.created_at,
            "pinned": pinned,
            "meta": record.metadata.to_string(),
            "via": via,
        });
        if let Some(score) = score {
            value["rrf_score"] = serde_json::json!(score);
        }
        if let Some(distance) = distance {
            value["distance"] = serde_json::json!(distance);
        }
        value
    }

    pub fn top_skills(&self, limit: usize) -> Result<Vec<serde_json::Value>, String> {
        self.workspace
            .top_skills(limit)
            .map_err(|error| error.to_string())
    }

    pub fn upsert_skill(
        &self,
        name: &str,
        recipe: &str,
        source: Option<i64>,
    ) -> Result<(), String> {
        self.upsert_skill_verified(name, recipe, source, true)
    }

    pub fn upsert_skill_verified(
        &self,
        name: &str,
        recipe: &str,
        source: Option<i64>,
        verified: bool,
    ) -> Result<(), String> {
        self.workspace
            .upsert_skill_verified(name, recipe, source, verified)
            .map_err(|error| error.to_string())?;
        self.notify_workspace_changed();
        Ok(())
    }

    pub fn record_skill_outcome(&self, name: &str, succeeded: bool) -> Result<(), String> {
        self.workspace
            .record_skill_outcome(name, succeeded)
            .map_err(|error| error.to_string())
    }

    pub fn delete_skill(&self, name: &str) -> Result<bool, String> {
        self.workspace
            .delete_skill(name)
            .map_err(|error| error.to_string())
    }

    pub fn upsert_person(
        &self,
        name: &str,
        relationship: &str,
        language: &str,
        appearance: &str,
        notes: &str,
    ) -> Result<i64, String> {
        let id = self
            .workspace
            .upsert_person(name, relationship, language, appearance, notes)
            .map(|record| record.id)
            .map_err(|error| error.to_string())?;
        self.notify_workspace_changed();
        Ok(id)
    }

    pub fn list_people(&self, limit: usize) -> Result<Vec<serde_json::Value>, String> {
        self.workspace
            .list_domain("person", limit)
            .map(|records| {
                records
                    .into_iter()
                    .map(|record| Self::record_value(record, "person", None, None))
                    .collect()
            })
            .map_err(|error| error.to_string())
    }

    /// Background skill extraction via Ollama qwen2.5:14b (best-effort).
    pub fn extract_skill_blocking(&self, episode_id: i64, body: &str) -> Result<String, String> {
        let url = format!(
            "{}/api/generate",
            self.ollama.trim_end_matches("/v1").trim_end_matches('/')
        );
        let prompt = format!(
            "Extract one short procedural skill recipe (name + 3-6 steps) from this task log. Reply as JSON {{\"name\":\"...\",\"recipe\":\"...\"}} only.\n\n{body}"
        );
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .map_err(|e| e.to_string())?;
        let local_admission =
            crate::llm::pool::admit_local_inference_blocking(&client, &self.ollama, SKILL_MODEL)?;
        let resp: serde_json::Value = client
            .post(&url)
            .json(&serde_json::json!({
                "model": SKILL_MODEL,
                "prompt": prompt,
                "stream": false,
                "keep_alive": crate::llm::pool::ollama_keep_alive_for_world(false, false),
                "options": {"temperature": 0.2, "num_gpu": 99, "num_ctx": 4096}
            }))
            .send()
            .map_err(|e| e.to_string())?
            .error_for_status()
            .map_err(|e| e.to_string())?
            .json()
            .map_err(|e| e.to_string())?;
        drop(local_admission);
        let text = resp
            .get("response")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
            let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("skill");
            let recipe = v.get("recipe").and_then(|x| x.as_str()).unwrap_or(&text);
            self.upsert_skill(name, recipe, Some(episode_id))?;
            return Ok(format!("{name}: {recipe}"));
        }
        // fallback store raw
        let name = format!("skill-{episode_id}");
        self.upsert_skill(&name, &text, Some(episode_id))?;
        Ok(text)
    }

    pub fn apply_consolidation_output(&self, out: &ConsolidationOutput) -> (usize, usize) {
        let mut facts_added = 0usize;
        for (title, body) in &out.facts {
            let matching_facts: Vec<serde_json::Value> = match self.search_fts(title, 5) {
                Ok(hits) => hits
                    .into_iter()
                    .filter(|h| {
                        h.get("kind").and_then(|v| v.as_str()) == Some("fact")
                            && h.get("title")
                                .and_then(|v| v.as_str())
                                .is_some_and(|t| t.eq_ignore_ascii_case(title))
                    })
                    .collect(),
                Err(err) => {
                    warn!(%err, %title, "FTS dedup check failed during consolidation");
                    Vec::new()
                }
            };
            let exact_duplicate = matching_facts.iter().any(|h| {
                h.get("body")
                    .and_then(|v| v.as_str())
                    .is_some_and(|b| b.trim().eq_ignore_ascii_case(body.trim()))
            });
            if exact_duplicate {
                continue;
            }
            let meta = if matching_facts.is_empty() {
                serde_json::json!({ "source": "cognitive_consolidator" })
            } else {
                serde_json::json!({
                    "source": "cognitive_consolidator",
                    "supersedes_title": title,
                })
            };
            if self.remember_with_embed("fact", title, body, meta).is_ok() {
                facts_added += 1;
            }
        }

        let mut triples_added = 0usize;
        for (from, rel, to) in &out.triples {
            let triple = buttersauce_omniscience::graph::Triple {
                from_kind: "entity".into(),
                from_label: from.clone(),
                relation: rel.clone(),
                to_kind: "entity".into(),
                to_label: to.clone(),
                source: "cognitive_consolidator".into(),
                meta: serde_json::json!({}),
            };
            if self.workspace.upsert_triple(&triple).is_ok() {
                triples_added += 1;
            }
        }
        (facts_added, triples_added)
    }

    /// Distill recent un-consolidated turns into durable facts and knowledge-graph triples.
    pub fn consolidate_recent_turns_blocking(&self, max_turns: usize) -> (usize, usize, usize) {
        let last_id = self.workspace.consolidator_last_turn_id().unwrap_or(0);
        let turns = match self.workspace.recent_turns_after(last_id, max_turns) {
            Ok(rows) => rows,
            Err(error) => {
                warn!(%error, "could not query turns for consolidation");
                return (0, 0, 0);
            }
        };
        if turns.len() < 3 {
            return (0, 0, 0);
        }
        let max_seen_id = turns.iter().map(|(id, _, _)| *id).max().unwrap_or(last_id);
        let mut digest = String::new();
        for (id, title, content) in &turns {
            let line = format!(
                "[{id}] {}: {}\n",
                title.chars().take(80).collect::<String>(),
                content.chars().take(320).collect::<String>()
            );
            if digest.len() + line.len() > 3000 {
                break;
            }
            digest.push_str(&line);
        }
        let Ok(client) = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(60))
            .build()
        else {
            return (0, 0, 0);
        };
        let Ok(local_admission) =
            crate::llm::pool::admit_local_inference_blocking(&client, &self.ollama, SKILL_MODEL)
        else {
            return (0, 0, 0);
        };
        let url = format!(
            "{}/api/generate",
            self.ollama.trim_end_matches("/v1").trim_end_matches('/')
        );
        let prompt = format!(
            "Distill ONLY durable personal/project/system facts and entity-relation triples from these recent BUTTERSAUCE conversation turns. Ignore transient chitchat. Reply ONLY valid JSON matching {{\"facts\":[{{\"title\":\"...\",\"body\":\"...\"}}],\"triples\":[{{\"from\":\"...\",\"relation\":\"...\",\"to\":\"...\"}}]}}.\n\n{digest}"
        );
        let Ok(resp) = client
            .post(&url)
            .json(&serde_json::json!({
                "model": SKILL_MODEL,
                "prompt": prompt,
                "stream": false,
                "format": "json",
                "keep_alive": crate::llm::pool::ollama_keep_alive_for_world(false, false),
                "options": { "temperature": 0.1, "num_gpu": 99, "num_ctx": 4096 }
            }))
            .send()
        else {
            return (0, 0, 0);
        };
        if !resp.status().is_success() {
            return (0, 0, 0);
        }
        let Ok(body) = resp.json::<serde_json::Value>() else {
            return (0, 0, 0);
        };
        // Release the SKILL_MODEL single-permit gate before calling remember_with_embed(EMBED_MODEL).
        drop(local_admission);
        let raw = body.get("response").and_then(|v| v.as_str()).unwrap_or("");
        let parsed = parse_consolidation_json(raw);
        let (facts_added, triples_added) = self.apply_consolidation_output(&parsed);
        if let Err(error) = self.workspace.set_consolidator_last_turn_id(max_seen_id) {
            warn!(%error, "could not persist consolidator cursor");
        }
        (turns.len(), facts_added, triples_added)
    }
}

/// Durable semantic-change consumer for memory recording and recall.
pub async fn run_memory_curator(bb: Arc<Blackboard>, store: Arc<MemoryStore>) {
    let workspace = store.workspace();
    let consumer = "memory-curator";
    bb.emit(ButtersauceEvent::heartbeat("memory", true)).await;

    let startup_ws = Arc::clone(&workspace);
    match tokio::task::spawn_blocking(move || startup_ws.prune_telemetry_domains(100)).await {
        Ok(Ok(pruned)) if pruned > 0 => {
            tracing::info!(pruned, "memory curator startup telemetry pruning complete");
        }
        Ok(Err(error)) => warn!(%error, "memory curator startup telemetry prune failed"),
        _ => {}
    }

    let maint_store = Arc::clone(&store);
    tokio::spawn(async move {
        let mut vec_tick = tokio::time::interval(std::time::Duration::from_secs(20));
        let mut consolidate_tick = tokio::time::interval(std::time::Duration::from_secs(600));
        let mut prune_tick = tokio::time::interval(std::time::Duration::from_secs(3600));
        consolidate_tick.tick().await;
        prune_tick.tick().await;
        loop {
            tokio::select! {
                _ = vec_tick.tick() => {
                    if !crate::llm::pool::is_local_gpu_throttled() {
                        let s = Arc::clone(&maint_store);
                        if let Err(err) = tokio::task::spawn_blocking(move || s.backfill_vectors_batch(8)).await {
                            warn!(%err, "vector backfill background task panicked");
                        }
                    }
                }
                _ = consolidate_tick.tick() => {
                    if !crate::llm::pool::is_local_gpu_throttled() {
                        let s = Arc::clone(&maint_store);
                        if let Ok((turns, facts, triples)) =
                            tokio::task::spawn_blocking(move || s.consolidate_recent_turns_blocking(8)).await
                        {
                            if facts > 0 || triples > 0 {
                                tracing::info!(turns, facts, triples, "cognitive consolidation pass complete");
                            }
                        }
                    }
                }
                _ = prune_tick.tick() => {
                    let ws = maint_store.workspace();
                    match tokio::task::spawn_blocking(move || ws.prune_telemetry_domains(100)).await {
                        Ok(Ok(pruned)) if pruned > 0 => {
                            tracing::info!(pruned, "periodic telemetry domain prune complete");
                        }
                        Ok(Err(error)) => warn!(%error, "periodic telemetry prune failed"),
                        _ => {}
                    }
                }
            }
        }
    });

    loop {
        let changes = match workspace
            .wait_for_consumer_changes(consumer, 100, std::time::Duration::from_millis(250))
            .await
        {
            Ok(changes) => changes,
            Err(error) => {
                warn!(%error, "memory consumer could not read semantic changes");
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                continue;
            }
        };
        for change in changes {
            let domain = change.record.domain.as_str();
            let payload = change.record.metadata.clone();
            let result = match domain {
                "intent/memory_store" | "intent/heavy_task_done" | "intent/command" => {
                    let kind = domain.trim_start_matches("intent/").to_owned();
                    let title = payload
                        .get("title")
                        .or_else(|| payload.get("task_id"))
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or(&kind)
                        .to_owned();
                    let body = payload
                        .get("body")
                        .or_else(|| payload.get("diff"))
                        .or_else(|| payload.get("text"))
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or(&change.record.content)
                        .to_owned();
                    let store = Arc::clone(&store);
                    tokio::task::spawn_blocking(move || {
                        let id = store.remember_with_embed(&kind, &title, &body, payload)?;
                        if std::env::var("BUTTERSAUCE_MEMORY_SKILLS").ok().as_deref() == Some("1") {
                            if let Err(error) = store.extract_skill_blocking(id, &body) {
                                warn!(episode_id = id, %error, "optional skill extraction failed");
                            }
                        }
                        Ok::<(), String>(())
                    })
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|result| result)
                }
                "intent/memory_query" => {
                    let query = payload
                        .get("query")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or(&change.record.content)
                        .to_owned();
                    let store = Arc::clone(&store);
                    let search = tokio::task::spawn_blocking(move || {
                        let hits = store.search_hybrid(&query, 5)?;
                        let skills = store.top_skills(3)?;
                        Ok::<_, String>((query, hits, skills))
                    })
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|result| result);
                    match search {
                        Ok((query, hits, skills)) => {
                            let hits = serde_json::json!({
                                "hits": hits,
                                "skills_top3": skills
                            });
                            match workspace.insert_record(
                                "memory_result",
                                &query,
                                "memory-curator",
                                &serde_json::json!({
                                    "query": query.clone(),
                                    "hits": hits.clone(),
                                    "request_cursor": change.cursor
                                }),
                            ) {
                                Ok(_) => {
                                    bb.emit(ButtersauceEvent::MemoryHit {
                                        ts: jiff::Timestamp::now(),
                                        query,
                                        hits,
                                    })
                                    .await;
                                    Ok(())
                                }
                                Err(error) => Err(error.to_string()),
                            }
                        }
                        Err(error) => Err(error),
                    }
                }
                _ => Ok(()),
            };
            if let Err(error) = result {
                warn!(
                    cursor = change.cursor,
                    domain,
                    %error,
                    "memory consumer left semantic change pending for retry"
                );
                break;
            }
            if let Err(error) = workspace.advance_consumer_cursor(consumer, change.cursor) {
                warn!(
                    cursor = change.cursor,
                    %error,
                    "memory consumer could not advance its durable cursor"
                );
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "buttersauce-memory-import-{}",
                uuid::Uuid::new_v4()
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            for name in [
                "episodes.sqlite",
                "buttersauce_semantic.db",
                "buttersauce_semantic.db-wal",
                "buttersauce_semantic.db-shm",
                "consolidate.db",
                "consolidate.db-wal",
                "consolidate.db-shm",
            ] {
                if let Err(err) = std::fs::remove_file(self.0.join(name)) {
                    if err.kind() != std::io::ErrorKind::NotFound {
                        eprintln!("TestDir remove_file({name}) warning: {err}");
                    }
                }
            }
            if let Err(err) = std::fs::remove_dir(&self.0) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("TestDir remove_dir warning: {err}");
                }
            }
        }
    }

    #[test]
    fn legacy_episode_import_is_idempotent() {
        let dir = TestDir::new();
        let legacy = dir.path().join("episodes.sqlite");
        let target = dir.path().join("buttersauce_semantic.db");
        {
            let conn = Connection::open(&legacy).unwrap();
            conn.execute_batch(
                "CREATE TABLE episodes (
                   id INTEGER PRIMARY KEY AUTOINCREMENT,
                   kind TEXT NOT NULL,
                   title TEXT NOT NULL,
                   body TEXT NOT NULL,
                   meta TEXT NOT NULL DEFAULT '{}',
                   created_at TEXT NOT NULL DEFAULT (datetime('now'))
                 );
                 INSERT INTO episodes(kind, title, body, meta)
                 VALUES ('task', 'repair pump', 'replaced the impeller', '{\"room\":\"shop\"}');",
            )
            .unwrap();
        }

        for _ in 0..2 {
            let store = MemoryStore::open_with_legacy(&target, "", Some(&legacy)).unwrap();
            let hits = store.search_like("impeller", 10).unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0]["title"], "repair pump");
        }
        let workspace = buttersauce_omniscience::SemanticWorkspace::open(&target).unwrap();
        let changes = workspace.changes_since(0, 10).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].record.content, "replaced the impeller");
    }

    #[test]
    fn legacy_episode_import_preserves_rows_when_ids_conflict() {
        let dir = TestDir::new();
        let legacy = dir.path().join("episodes.sqlite");
        let target = dir.path().join("buttersauce_semantic.db");
        {
            let conn = Connection::open(&legacy).unwrap();
            conn.execute_batch(
                "CREATE TABLE episodes (
                   id INTEGER PRIMARY KEY,
                   kind TEXT NOT NULL,
                   title TEXT NOT NULL,
                   body TEXT NOT NULL,
                   meta TEXT NOT NULL DEFAULT '{}',
                   created_at TEXT NOT NULL DEFAULT (datetime('now'))
                 );
                 INSERT INTO episodes(id, kind, title, body, meta, created_at)
                 VALUES (1, 'task', 'legacy', 'legacy impeller repair', '{}', '2025-01-01 00:00:00');",
            )
            .unwrap();
        }
        {
            let store = MemoryStore::open(&target, "").unwrap();
            let id = store
                .remember(
                    "task",
                    "target",
                    "unrelated existing row",
                    serde_json::json!({}),
                )
                .unwrap();
            assert_eq!(id, 1);
        }

        let store = MemoryStore::open_with_legacy(&target, "", Some(&legacy)).unwrap();
        let imported = store.search_like("legacy impeller", 10).unwrap();
        assert_eq!(imported.len(), 1);
        assert_ne!(imported[0]["id"], 1);
        let existing = store.search_like("unrelated existing", 10).unwrap();
        assert_eq!(existing.len(), 1);
        assert_eq!(existing[0]["id"], 1);
    }

    #[test]
    fn vector_import_without_extension_leaves_target_episodes_unchanged() {
        let dir = TestDir::new();
        let legacy = dir.path().join("episodes.sqlite");
        let target = dir.path().join("buttersauce_semantic.db");
        {
            let conn = Connection::open(&legacy).unwrap();
            conn.execute_batch(
                "CREATE TABLE episodes (
                   id INTEGER PRIMARY KEY,
                   kind TEXT NOT NULL,
                   title TEXT NOT NULL,
                   body TEXT NOT NULL,
                   meta TEXT NOT NULL DEFAULT '{}',
                   created_at TEXT NOT NULL DEFAULT (datetime('now'))
                 );
                 INSERT INTO episodes(id, kind, title, body)
                 VALUES (1, 'task', 'legacy', 'must not partially import');
                 CREATE TABLE episode_vec (rowid INTEGER, embedding BLOB);",
            )
            .unwrap();
        }

        let error = match MemoryStore::open_with_legacy(&target, "", Some(&legacy)) {
            Ok(_) => panic!("vector import should fail when sqlite-vec is unavailable"),
            Err(error) => error,
        };
        assert!(error.contains("sqlite-vec is unavailable"));
        let conn = Connection::open(&target).unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM semantic_nodes", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[tokio::test]
    async fn remember_emits_workspace_changed_when_blackboard_attached() {
        let dir = TestDir::new();
        let db = dir.path().join("buttersauce_semantic.db");
        let sock = dir.path().join("bb.sock");
        let bb = Arc::new(Blackboard::new(sock));
        let mut rx = bb.subscribe();
        let Ok(ws) = SemanticWorkspace::open(&db) else {
            panic!("failed to open SemanticWorkspace");
        };
        let workspace = Arc::new(ws);
        let store = MemoryStore::from_workspace(workspace).with_blackboard(Arc::clone(&bb));

        let Ok(id) = store.remember(
            "episode",
            "bus wake check",
            "verify workspace changed emission",
            serde_json::json!({}),
        ) else {
            panic!("store.remember failed");
        };
        assert!(id > 0);

        let Ok(Ok(ev)) = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv()).await
        else {
            panic!("expected WorkspaceChanged event");
        };
        assert!(matches!(
            ev,
            ButtersauceEvent::WorkspaceChanged { cursor, .. } if cursor >= 1
        ));
    }

    #[test]
    fn parse_consolidation_json_extracts_and_validates_facts_and_triples() {
        let raw = r#"```json
        {
          "facts": [
            { "title": "Operator GPU", "body": "Workstation runs an NVIDIA RTX 3060 12GB." },
            { "title": "", "body": "ignored empty title" }
          ],
          "triples": [
            { "from": "buttersauce-hive", "relation": "runs_on", "to": "RTX 3060" },
            { "from": "broken", "relation": "", "to": "target" }
          ]
        }
        ```"#;
        let out = parse_consolidation_json(raw);
        assert_eq!(out.facts.len(), 1);
        assert_eq!(out.facts[0].0, "Operator GPU");
        assert_eq!(out.triples.len(), 1);
        assert_eq!(
            out.triples[0],
            (
                "buttersauce-hive".into(),
                "runs_on".into(),
                "RTX 3060".into()
            )
        );
    }

    #[test]
    fn apply_consolidation_output_persists_facts_and_graph_triples() {
        let dir = TestDir::new();
        let db = dir.path().join("consolidate.db");
        let Ok(ws) = SemanticWorkspace::open(&db) else {
            panic!("failed to open SemanticWorkspace");
        };
        let store = MemoryStore::from_workspace(Arc::new(ws));
        let parsed = ConsolidationOutput {
            facts: vec![(
                "Primary City".into(),
                "Operator resides in Benevento, Italy.".into(),
            )],
            triples: vec![("Frederico".into(), "lives_in".into(), "Benevento".into())],
        };
        let (f1, t1) = store.apply_consolidation_output(&parsed);
        assert_eq!((f1, t1), (1, 1));
        let (f2, t2) = store.apply_consolidation_output(&parsed);
        assert_eq!(f2, 0, "duplicate fact title+body must be skipped");
        assert_eq!(t2, 1);

        let updated = ConsolidationOutput {
            facts: vec![(
                "Primary City".into(),
                "Operator moved to Rome, Italy.".into(),
            )],
            triples: Vec::new(),
        };
        let (f3, _) = store.apply_consolidation_output(&updated);
        assert_eq!(f3, 1, "changed fact body for same title should supersede");

        let hits = match store.search_fts("Benevento", 5) {
            Ok(h) => h,
            Err(err) => panic!("search_fts failed: {err}"),
        };
        assert!(!hits.is_empty());
        let graph_hits = match store.related_graph_facts("Where does Frederico live?", 5) {
            Ok(g) => g,
            Err(err) => panic!("related_graph_facts failed: {err}"),
        };
        assert_eq!(graph_hits.len(), 1);
        assert_eq!(graph_hits[0]["to_label"], "Benevento");
    }
}
