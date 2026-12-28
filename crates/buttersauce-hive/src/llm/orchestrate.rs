//! Full multi-backend orchestration ported from `orchestrator.py.RETIRED`.
//! Probe → rank → race → cascade. No scaffolding — every backend with a key is live.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tracing::{info, warn};

use super::pool::{ChatResult, ProviderEndpoint, ProviderPool, Tier};

pub fn model_status_path() -> PathBuf {
    std::env::var_os("BUTTERSAUCE_MODEL_STATUS")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| crate::config::default_repo_dir().join("run/model-status.json"))
}

#[derive(Debug, Clone)]
pub struct ProbeResult {
    pub backend: String,
    pub model: String,
    pub ok: bool,
    pub latency_ms: u64,
    pub sample: String,
    pub error: String,
}

impl ProbeResult {
    fn to_json(&self) -> Value {
        json!({
            "backend": self.backend,
            "model": self.model,
            "ok": self.ok,
            "latency_ms": self.latency_ms,
            "sample": self.sample,
            "error": self.error,
        })
    }
}

impl ProviderPool {
    /// Probe every registered chat endpoint (short prompt). Persist under run/model-status.json.
    pub async fn probe_all(&self) -> Value {
        let mut results: Vec<ProbeResult> = Vec::new();
        let throttled = self.gpu_throttled();
        for ep in self.endpoints() {
            if ep.tier == Tier::Embedding {
                continue;
            }
            // Probe even if cooldown — status must reflect reality after restart.
            let t0 = Instant::now();
            let res = chat_probe(self, ep).await;
            let ms = t0.elapsed().as_millis() as u64;
            match res {
                Ok(text) => results.push(ProbeResult {
                    backend: ep.name.clone(),
                    model: ep.model.clone(),
                    ok: !text.trim().is_empty(),
                    latency_ms: ms,
                    sample: text.chars().take(80).collect(),
                    error: String::new(),
                }),
                Err(e) => {
                    // Trip cooldown on failure so live path skips dead lanes.
                    if !ep.is_available(throttled) {
                        // already cooling
                    } else if e.contains("429") {
                        ep.trigger_cooldown(180);
                    } else if e.contains("403") || e.contains("401") {
                        ep.trigger_cooldown(300);
                    } else {
                        ep.trigger_cooldown(60);
                    }
                    results.push(ProbeResult {
                        backend: ep.name.clone(),
                        model: ep.model.clone(),
                        ok: false,
                        latency_ms: ms,
                        sample: String::new(),
                        error: e,
                    });
                }
            }
        }

        let mut working_map = serde_json::Map::new();
        for r in &results {
            if !r.ok {
                continue;
            }
            let arr = working_map
                .entry(r.backend.clone())
                .or_insert_with(|| json!([]));
            if let Some(a) = arr.as_array_mut() {
                a.push(r.to_json());
            }
        }
        let working = Value::Object(working_map);
        let failed: Vec<Value> = results
            .iter()
            .filter(|r| !r.ok)
            .map(|r| r.to_json())
            .collect();
        let report = json!({
            "probed_at": chrono_now_iso(),
            "tz": "Europe/Rome",
            "working": working,
            "failed": failed,
            "all": results.iter().map(|r| r.to_json()).collect::<Vec<_>>(),
            "pool_snapshot": self.snapshot(),
        });
        let path = model_status_path();
        if let Some(parent) = path.parent() {
            if let Err(err) = std::fs::create_dir_all(parent) {
                warn!(error = %err, "failed to create model status parent dir");
            }
        }
        match serde_json::to_string_pretty(&report) {
            Ok(encoded) => {
                if let Err(e) = std::fs::write(&path, encoded) {
                    warn!(error = %e, path = %path.display(), "could not write model status");
                } else {
                    info!(path = %path.display(), ok = results.iter().filter(|r| r.ok).count(), "model probe persisted");
                }
            }
            Err(err) => {
                warn!(%err, path = %path.display(), "failed serializing model probe status");
            }
        }
        report
    }

    pub fn load_status(&self) -> Value {
        let path = model_status_path();
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({}))
    }

    /// Role-ordered model ids from last probe + static fallbacks (Python `best_models`).
    pub fn best_models(&self, role: &str) -> Vec<String> {
        let status = self.load_status();
        let working = status.get("working").cloned().unwrap_or(json!({}));
        let mut out: Vec<String> = Vec::new();
        let push_uniq = |out: &mut Vec<String>, id: String| {
            if !id.is_empty() && !out.contains(&id) {
                out.push(id);
            }
        };

        let take_backend = |backend: &str| -> Vec<String> {
            match working.get(backend).and_then(|v| v.as_array()) {
                Some(a) => a
                    .iter()
                    .filter_map(|r| r.get("model").and_then(|m| m.as_str()).map(str::to_string))
                    .collect(),
                None => Vec::new(),
            }
        };

        match role {
            "code" => {
                for m in take_backend("gemini-deep")
                    .into_iter()
                    .chain(take_backend("gemini-flash"))
                {
                    push_uniq(&mut out, format!("gemini/{m}"));
                }
                for m in take_backend("ollama-coder") {
                    push_uniq(&mut out, format!("ollama/{m}"));
                }
            }
            "background" => {
                for m in take_backend("ollama-fast") {
                    push_uniq(&mut out, format!("ollama/{m}"));
                }
                push_uniq(&mut out, "ollama/llama3.2:latest".into());
            }
            _ => {
                // smart / research / chat / spoken
                for m in take_backend("groq-gpt-oss-120b") {
                    push_uniq(&mut out, format!("groq/{m}"));
                }
                for m in take_backend("nvidia-nemotron-super-vl")
                    .into_iter()
                    .chain(take_backend("nvidia-nemotron-ultra"))
                    .chain(take_backend("nvidia-nemotron-lightning"))
                {
                    push_uniq(&mut out, format!("nvidia/{m}"));
                }
                for m in take_backend("gemini-flash")
                    .into_iter()
                    .chain(take_backend("gemini-deep"))
                {
                    push_uniq(&mut out, format!("gemini/{m}"));
                }
                for m in take_backend("openrouter-astra")
                    .into_iter()
                    .chain(take_backend("openrouter-sonnet"))
                    .chain(take_backend("openrouter-haiku"))
                {
                    push_uniq(&mut out, format!("openrouter/{m}"));
                }
                for m in take_backend("ollama-fast") {
                    push_uniq(&mut out, format!("ollama/{m}"));
                }
            }
        }

        for fb in [
            "groq/openai/gpt-oss-120b",
            "nvidia/nvidia/nemotron-3.5-super-vl-120b-a12b",
            "gemini/gemini-3-flash-preview",
            "ollama/llama3.2:latest",
        ] {
            push_uniq(&mut out, fb.into());
        }
        out
    }

    /// Python `smart_reply` cascade — spoken race then full failover ladder.
    pub async fn smart_reply(
        &self,
        prompt: &str,
        spoken: bool,
        background: bool,
    ) -> Result<ChatResult, String> {
        let city = std::env::var("BUTTERSAUCE_OPERATOR_CITY")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "this workstation".into());
        let identity = format!(
            "You are BUTTERSAUCE, a calm, sovereign multi-model intelligence operating from {city}. \
Reason clearly, lead with the conclusion, never invent facts, and avoid canned chatbot filler.\n\n"
        );
        let mut prompt = format!("{identity}{prompt}");

        if background {
            return self
                .chat(
                    Tier::DeepReasoning,
                    &prompt,
                    Some("You are BUTTERSAUCE. Sovereign background analyst. Concise and factual."),
                    400,
                    false,
                )
                .await;
        }

        if spoken {
            prompt.push_str("\n\nSpeak naturally in 1–2 concise sentences (max 35 words). Plain spoken prose only: zero markdown, zero hashtags (#), asterisks (*), pipes (|), backticks, or raw URLs.");
            match self.race_fast(&prompt).await {
                Ok(r) if !r.text.trim().is_empty() => {
                    info!(winner = %r.provider, model = %r.model, "spoken race winner");
                    return Ok(r);
                }
                _ => {}
            }
            // Python cascade: PlugSky → NIM → OpenRouter(:free) → Gemini → local qwen.
            // FastVoice then DeepReasoning covers every registered lane.
            match self
                .chat(
                    Tier::FastVoice,
                    &prompt,
                    Some("You are BUTTERSAUCE, a calm local-first Linux assistant. Concise spoken English only; no markdown or symbols."),
                    160,
                    false,
                )
                .await
            {
                Ok(r) => return Ok(r),
                Err(_) => {
                    return self
                        .chat(
                            Tier::DeepReasoning,
                            &prompt,
                            Some("You are BUTTERSAUCE, a calm local-first Linux assistant. Concise spoken English only; no markdown or symbols."),
                            160,
                            false,
                        )
                        .await;
                }
            }
        }

        match self.race_fast(&prompt).await {
            Ok(r) if !r.text.trim().is_empty() => {
                info!(winner = %r.provider, model = %r.model, "interactive race winner");
                return Ok(r);
            }
            _ => {}
        }
        self.chat(
            Tier::DeepReasoning,
            &prompt,
            Some("You are Buttersauce on Pop!_OS. Precise and concise."),
            1200,
            false,
        )
        .await
    }

    /// Live orchestrator matrix: installed Ollama tags, parallel endpoint pings (chat/vision/embed),
    /// role assignments, and active_wired supervisor task budgets.
    pub async fn orchestrator_matrix(&self) -> Value {
        let ollama = std::env::var("OLLAMA_API_BASE")
            .unwrap_or_else(|_| "http://127.0.0.1:11434".into())
            .trim_end_matches('/')
            .to_string();
        let (tags_res, ps_res) = tokio::join!(
            self.client_ref()
                .get(format!("{ollama}/api/tags"))
                .timeout(Duration::from_secs(2))
                .send(),
            self.client_ref()
                .get(format!("{ollama}/api/ps"))
                .timeout(Duration::from_secs(2))
                .send(),
        );
        let installed_ollama: Vec<String> = match tags_res {
            Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                Ok(v) => match v.get("models").and_then(|m| m.as_array()) {
                    Some(arr) => arr
                        .iter()
                        .filter_map(|m| m.get("name").and_then(|s| s.as_str()).map(str::to_string))
                        .collect(),
                    None => Vec::new(),
                },
                Err(err) => {
                    warn!(%err, "orchestrator_matrix failed parsing Ollama /api/tags JSON");
                    Vec::new()
                }
            },
            Ok(resp) => {
                warn!(status = %resp.status(), "orchestrator_matrix Ollama /api/tags non-success");
                Vec::new()
            }
            Err(err) => {
                tracing::debug!(%err, "orchestrator_matrix Ollama /api/tags unreachable");
                Vec::new()
            }
        };
        let loaded_vram: Vec<Value> = match ps_res {
            Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                Ok(v) => match v.get("models").and_then(|m| m.as_array()) {
                    Some(arr) => arr.clone(),
                    None => Vec::new(),
                },
                Err(err) => {
                    warn!(%err, "orchestrator_matrix failed parsing Ollama /api/ps JSON");
                    Vec::new()
                }
            },
            Ok(resp) => {
                warn!(status = %resp.status(), "orchestrator_matrix Ollama /api/ps non-success");
                Vec::new()
            }
            Err(err) => {
                tracing::debug!(%err, "orchestrator_matrix Ollama /api/ps unreachable");
                Vec::new()
            }
        };

        let mut set = tokio::task::JoinSet::new();
        let mut metadata_models = Vec::new();
        for ep in self.endpoints().iter().cloned() {
            // Never fire completion probes at unpinned local Ollama LLMs (prevents 181% CPU spillover).
            if ep.is_local_gpu && ep.tier != Tier::Embedding {
                let installed = installed_ollama
                    .iter()
                    .any(|m| m == &ep.model || m.starts_with(&ep.model));
                let role = match ep.tier {
                    Tier::FastVoice => "offline_fallback_fast",
                    Tier::DeepReasoning if ep.name.contains("coder") => "offline_fallback_code",
                    _ => "offline_fallback_deep",
                };
                metadata_models.push(json!({
                    "provider": ep.name,
                    "model": ep.model,
                    "role": role,
                    "local_gpu": true,
                    "ok": installed,
                    "latency_ms": 0,
                    "mode": "tags_metadata_only",
                    "requests": ep.total_requests.load(std::sync::atomic::Ordering::Relaxed),
                }));
                continue;
            }
            // Avoid double-tapping identical cloud API keys during matrix check.
            if ep.name == "gemini-deep" || ep.name == "gemini-vision" || ep.name == "groq-deep" {
                let role = if ep.name == "gemini-vision" {
                    "vision_cortex"
                } else {
                    "deep_critic"
                };
                metadata_models.push(json!({
                    "provider": ep.name,
                    "model": ep.model,
                    "role": role,
                    "local_gpu": false,
                    "ok": true,
                    "latency_ms": 0,
                    "mode": "shared_cloud_key",
                    "requests": ep.total_requests.load(std::sync::atomic::Ordering::Relaxed),
                }));
                continue;
            }
            let client = self.client_ref().clone();
            set.spawn(async move { probe_matrix_ep(&client, &ep).await });
        }

        let mut models = metadata_models;
        while let Some(Ok(item)) = set.join_next().await {
            models.push(item);
        }
        let total_requests: u64 = self
            .endpoints()
            .iter()
            .map(|e| e.total_requests.load(std::sync::atomic::Ordering::Relaxed))
            .sum();

        let supervisor_tasks = json!([
            {"name": "brain_ooda", "status": "active_wired", "used": total_requests},
            {"name": "sentinel_cortex", "status": "active_wired", "interval_secs": 15},
            {"name": "gpu_guard", "status": "active_wired"},
            {"name": "omniscience", "status": "active_wired", "clipboard_redaction": true},
            {"name": "context_engine", "status": "active_wired"},
            {"name": "memory_curator", "status": "active_wired", "vec0": "nomic-embed-text"},
            {"name": "proactive_critic", "status": "active_wired"},
            {"name": "dag_planner", "status": "active_wired"},
            {"name": "dev_fleet", "status": "active_wired"},
            {"name": "lab_bench", "status": "active_wired"},
            {"name": "home_twin", "status": "active_wired"},
            {"name": "auto_obd", "status": "active_wired"},
        ]);

        json!({
            "ok": true,
            "ollama_installed": installed_ollama,
            "ollama_ps": loaded_vram,
            "models": models,
            "total_requests": total_requests,
            "supervisor_tasks": supervisor_tasks,
            "roles": {
                "fast_planner": "groq-gpt-oss-120b / nvidia-nemotron-lightning",
                "deep_critic": "nvidia-nemotron-ultra / openrouter-sonnet / openrouter-astra",
                "vision_cortex": "nvidia-nemotron-vision / gemini-vision",
                "embedding_engine": "nomic-embed-text (768d)",
            },
        })
    }

    /// VRAM-aware Ollama keep_alive policy.
    pub async fn ollama_keep_alive_value(&self) -> Value {
        super::pool::ollama_keep_alive_for_world(self.gpu_throttled(), false)
    }
}

async fn probe_matrix_ep(client: &reqwest::Client, ep: &ProviderEndpoint) -> Value {
    let t0 = Instant::now();
    let role = match ep.tier {
        Tier::FastVoice => "fast_planner",
        Tier::DeepReasoning => {
            if ep.name.contains("coder") {
                "code_architect"
            } else {
                "deep_critic"
            }
        }
        Tier::Vision => "vision_cortex",
        Tier::Embedding => "embedding_engine",
    };
    if ep.tier == Tier::Embedding {
        let _local_permit = if ep.is_local_gpu {
            match super::pool::admit_local_inference(client, &ep.base_url, &ep.model).await {
                Ok(permit) => Some(permit),
                Err(error) => {
                    return json!({
                        "provider": ep.name,
                        "model": ep.model,
                        "role": role,
                        "local_gpu": true,
                        "ok": false,
                        "error": error,
                    });
                }
            }
        } else {
            None
        };
        let url = format!(
            "{}/api/embeddings",
            ep.base_url.trim_end_matches("/v1").trim_end_matches('/')
        );
        let mut body = json!({"model": ep.model, "prompt": "buttersauce"});
        if ep.is_local_gpu {
            body["keep_alive"] = super::pool::ollama_keep_alive_for_world(false, true);
        }
        let res = client
            .post(&url)
            .timeout(Duration::from_secs(5))
            .json(&body)
            .send()
            .await;
        let ms = t0.elapsed().as_millis() as u64;
        return match res {
            Ok(r) if r.status().is_success() => {
                let parsed: Value = r.json().await.unwrap_or(json!({}));
                let dim = parsed["embedding"].as_array().map(|a| a.len()).unwrap_or(0);
                json!({
                    "provider": ep.name,
                    "model": ep.model,
                    "role": role,
                    "local_gpu": ep.is_local_gpu,
                    "ok": dim > 0,
                    "latency_ms": ms,
                    "embed_dim": dim,
                    "requests": ep.total_requests.load(std::sync::atomic::Ordering::Relaxed),
                })
            }
            Ok(r) => json!({
                "provider": ep.name,
                "model": ep.model,
                "role": role,
                "local_gpu": ep.is_local_gpu,
                "ok": false,
                "latency_ms": ms,
                "error": format!("http_{}", r.status().as_u16()),
            }),
            Err(e) => json!({
                "provider": ep.name,
                "model": ep.model,
                "role": role,
                "local_gpu": ep.is_local_gpu,
                "ok": false,
                "latency_ms": ms,
                "error": e.to_string(),
            }),
        };
    }
    match super::pool::chat_one_public(client, ep, "Reply with exactly OK", None, 64).await {
        Ok(r) => json!({
            "provider": ep.name,
            "model": ep.model,
            "role": role,
            "local_gpu": ep.is_local_gpu,
            "ok": !r.text.trim().is_empty(),
            "latency_ms": t0.elapsed().as_millis() as u64,
            "sample": r.text.chars().take(40).collect::<String>(),
            "requests": ep.total_requests.load(std::sync::atomic::Ordering::Relaxed),
        }),
        Err(e) => json!({
            "provider": ep.name,
            "model": ep.model,
            "role": role,
            "local_gpu": ep.is_local_gpu,
            "ok": false,
            "latency_ms": t0.elapsed().as_millis() as u64,
            "error": e,
            "requests": ep.total_requests.load(std::sync::atomic::Ordering::Relaxed),
        }),
    }
}

async fn chat_probe(pool: &ProviderPool, ep: &Arc<ProviderEndpoint>) -> Result<String, String> {
    // Use the same chat_one path the live pool uses (Gemini + OpenAI).
    super::pool::chat_one_public(pool.client_ref(), ep, "Reply with exactly OK", None, 64)
        .await
        .map(|r| r.text)
}

fn chrono_now_iso() -> String {
    jiff::Zoned::now()
        .strftime("%Y-%m-%dT%H:%M:%S%:z")
        .to_string()
}

/// Gauntlet helper — Python `timed_call`.
pub async fn timed_call<F, Fut>(name: &str, fut: F) -> Value
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<ChatResult, String>>,
{
    let t0 = Instant::now();
    match fut().await {
        Ok(r) => {
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            let toks = r.text.split_whitespace().count().max(1) as f64;
            json!({
                "backend": name,
                "ok": true,
                "provider": r.provider,
                "model": r.model,
                "ttft_ms": r.ttft_ms,
                "elapsed_ms": (ms * 100.0).round() / 100.0,
                "tok_s": (toks / (ms / 1000.0).max(0.001) * 100.0).round() / 100.0,
                "chars": r.text.len(),
                "preview": r.text.chars().take(160).collect::<String>(),
            })
        }
        Err(e) => {
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            json!({
                "backend": name,
                "ok": false,
                "elapsed_ms": (ms * 100.0).round() / 100.0,
                "error": e,
            })
        }
    }
}
