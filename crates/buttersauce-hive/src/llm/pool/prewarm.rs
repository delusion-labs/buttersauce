//! Speculative local model pre-warming triggered on speech VAD start.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::json;

use super::{compute_ollama_keep_alive, is_local_inference_active, ProviderPool, Tier};

#[derive(Debug, Clone, serde::Serialize)]
pub struct PrewarmReport {
    pub skipped_reason: Option<String>,
    pub warmed_models: Vec<String>,
    pub elapsed_ms: u64,
}

fn ollama_base_from_url(url: &str) -> String {
    let trimmed = url.trim_end_matches('/');
    trimmed
        .strip_suffix("/v1")
        .or_else(|| trimmed.strip_suffix("/api/embed"))
        .or_else(|| trimmed.strip_suffix("/api/embeddings"))
        .or_else(|| trimmed.strip_suffix("/api"))
        .unwrap_or(trimmed)
        .to_string()
}

impl ProviderPool {
    /// Warm local Ollama embedding and fast-chat residency when speech starts (20s cooldown).
    pub async fn prewarm_on_speech_start(&self) -> PrewarmReport {
        self.prewarm_on_speech_start_with_cooldown(20).await
    }

    pub async fn prewarm_on_speech_start_with_cooldown(&self, cooldown_secs: u64) -> PrewarmReport {
        let now = crate::world::sensors::now_mono_ns();
        let verdict = crate::world::snapshot().can_load_model(0, now);
        let headroom_bytes = if verdict.known {
            verdict.headroom_bytes.map(|h| h.max(0) as u64)
        } else {
            None
        };
        self.prewarm_endpoints_with_headroom(headroom_bytes, cooldown_secs)
            .await
    }

    pub(super) async fn prewarm_endpoints_with_headroom(
        &self,
        headroom_bytes: Option<u64>,
        cooldown_secs: u64,
    ) -> PrewarmReport {
        let t0 = Instant::now();
        if self.gpu_throttled() {
            return PrewarmReport {
                skipped_reason: Some("gpu_throttled".into()),
                warmed_models: Vec::new(),
                elapsed_ms: t0.elapsed().as_millis() as u64,
            };
        }
        if is_local_inference_active() {
            return PrewarmReport {
                skipped_reason: Some("local_inference_active".into()),
                warmed_models: Vec::new(),
                elapsed_ms: t0.elapsed().as_millis() as u64,
            };
        }
        let embed_ka = compute_ollama_keep_alive(false, headroom_bytes, true);
        if embed_ka == json!(0) {
            return PrewarmReport {
                skipped_reason: Some("insufficient_vram_headroom".into()),
                warmed_models: Vec::new(),
                elapsed_ms: t0.elapsed().as_millis() as u64,
            };
        }

        let now_s = super::unix_epoch_duration().as_secs().max(1);
        let mut prev = self.last_prewarm_epoch_s.load(Ordering::Acquire);
        loop {
            if cooldown_secs > 0 && prev != 0 && now_s.saturating_sub(prev) < cooldown_secs {
                return PrewarmReport {
                    skipped_reason: Some("cooldown".into()),
                    warmed_models: Vec::new(),
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                };
            }
            match self.last_prewarm_epoch_s.compare_exchange_weak(
                prev,
                now_s,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => prev = actual,
            }
        }

        let mut warmed_models = Vec::new();
        if let Some(embed_ep) = self
            .endpoints
            .iter()
            .find(|e| e.is_local_gpu && e.tier == Tier::Embedding && e.is_available(false))
        {
            let base = ollama_base_from_url(&embed_ep.base_url);
            let url = format!("{base}/api/embed");
            let body = json!({
                "model": embed_ep.model,
                "input": "",
                "keep_alive": embed_ka,
            });
            if let Ok(resp) = self
                .client
                .post(&url)
                .timeout(Duration::from_secs(2))
                .json(&body)
                .send()
                .await
            {
                if resp.status().is_success() {
                    warmed_models.push(embed_ep.model.clone());
                }
            }
        }

        const FOUR_GIB: u64 = 4096 * 1024 * 1024;
        if headroom_bytes.unwrap_or(0) >= FOUR_GIB {
            let chat_ka = compute_ollama_keep_alive(false, headroom_bytes, false);
            if chat_ka != json!(0) {
                if let Some(chat_ep) = self
                    .endpoints
                    .iter()
                    .filter(|e| {
                        e.is_local_gpu && e.tier == Tier::FastVoice && e.is_available(false)
                    })
                    .min_by_key(|e| e.priority)
                {
                    let base = ollama_base_from_url(&chat_ep.base_url);
                    let url = format!("{base}/api/generate");
                    let body = json!({
                        "model": chat_ep.model,
                        "prompt": "",
                        "stream": false,
                        "keep_alive": chat_ka,
                    });
                    if let Ok(resp) = self
                        .client
                        .post(&url)
                        .timeout(Duration::from_secs(2))
                        .json(&body)
                        .send()
                        .await
                    {
                        if resp.status().is_success() {
                            warmed_models.push(chat_ep.model.clone());
                        }
                    }
                }
            }
        }

        PrewarmReport {
            skipped_reason: None,
            warmed_models,
            elapsed_ms: t0.elapsed().as_millis() as u64,
        }
    }
}
