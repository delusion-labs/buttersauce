//! Lock-free cooldowns, HTTP 429 failover, GPU throttle hooks, and OpenAI-compatible chat/embed.

mod gate;
mod prewarm;
mod transport;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tracing::{info, warn};

use gate::local_inference_gate;
pub(crate) use gate::{
    admit_local_inference, admit_local_inference_blocking, evict_local_models,
    is_local_gpu_throttled, is_local_inference_active, is_recently_local_inference_active,
    ollama_keep_alive_for_world, SELF_INFERENCE_COOLDOWN_MS,
};
pub use gate::{compute_ollama_keep_alive, GpuThrottleReason};
pub use transport::local_warmup_status;
#[cfg(test)]
pub use transport::ModelCallAttempt;
pub use transport::{
    chat_one_public, estimate_cost_usd, ToolChatOutcome, CURRENT_TURN_ID, HEDGE_OVERRIDE,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    FastVoice,
    DeepReasoning,
    Embedding,
    Vision,
}

#[derive(Debug)]
pub struct ProviderEndpoint {
    pub name: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub tier: Tier,
    pub is_local_gpu: bool,
    /// OpenAI-compatible `/v1/chat/completions` (true for all chat endpoints).
    pub openai_compat: bool,
    pub priority: u8,
    pub timeout_ms: u64,
    supports_tools: AtomicBool,
    cooldown_until_epoch: AtomicU64,
    pub total_requests: AtomicU64,
    pub total_failures: AtomicU64,
    ewma_ttft_ms: AtomicU64,
    in_flight: tokio::sync::Semaphore,
    last_req_ms: AtomicU64,
}

pub struct EndpointSpec<'a> {
    pub name: &'a str,
    pub base_url: &'a str,
    pub api_key: Option<String>,
    pub model: &'a str,
    pub tier: Tier,
    pub is_local_gpu: bool,
    pub openai_compat: bool,
    pub priority: u8,
}

pub(super) fn unix_epoch_duration() -> Duration {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d,
        Err(err) => {
            warn!(%err, "system clock precedes UNIX_EPOCH; clamping duration to zero");
            Duration::ZERO
        }
    }
}

pub(super) fn model_supports_tools_by_default(model: &str, tier: Tier) -> bool {
    if tier == Tier::Embedding {
        return false;
    }
    let lower = model.to_ascii_lowercase();
    !lower.contains("deepseek-coder") && !lower.contains("codellama") && !lower.contains("hermes3")
}

impl ProviderEndpoint {
    pub fn from_spec(spec: EndpointSpec<'_>) -> Self {
        let default_timeout = if spec.is_local_gpu { 25_000 } else { 7_500 };
        let supports_tools = model_supports_tools_by_default(spec.model, spec.tier);
        Self {
            name: spec.name.into(),
            base_url: spec.base_url.trim_end_matches('/').into(),
            api_key: spec.api_key,
            model: spec.model.into(),
            tier: spec.tier,
            is_local_gpu: spec.is_local_gpu,
            openai_compat: spec.openai_compat,
            priority: spec.priority,
            timeout_ms: default_timeout,
            supports_tools: AtomicBool::new(supports_tools),
            cooldown_until_epoch: AtomicU64::new(0),
            total_requests: AtomicU64::new(0),
            total_failures: AtomicU64::new(0),
            ewma_ttft_ms: AtomicU64::new(0),
            in_flight: tokio::sync::Semaphore::new(if spec.is_local_gpu { 1 } else { 2 }),
            last_req_ms: AtomicU64::new(0),
        }
    }

    pub fn with_timeout_ms(mut self, timeout_ms: u64) -> Self {
        if timeout_ms > 0 {
            self.timeout_ms = timeout_ms;
        }
        self
    }

    pub fn with_supports_tools(self, supports_tools: bool) -> Self {
        self.supports_tools.store(supports_tools, Ordering::Relaxed);
        self
    }

    pub fn supports_tools(&self) -> bool {
        self.supports_tools.load(Ordering::Relaxed)
    }

    pub fn disable_tools(&self) {
        self.supports_tools.store(false, Ordering::Relaxed);
    }

    /// Per-provider concurrency and pacing gate to avoid bursting into HTTP 429s.
    pub async fn acquire_rate_slot(&self) -> Option<tokio::sync::SemaphorePermit<'_>> {
        let permit = self.in_flight.acquire().await.ok()?;
        if !self.is_local_gpu {
            let min_spacing_ms = 250u64;
            loop {
                let now_ms = unix_epoch_duration().as_millis() as u64;
                let prev = self.last_req_ms.load(Ordering::Relaxed);
                if now_ms >= prev + min_spacing_ms {
                    if self
                        .last_req_ms
                        .compare_exchange(prev, now_ms, Ordering::AcqRel, Ordering::Relaxed)
                        .is_ok()
                    {
                        break;
                    }
                } else {
                    let wait = (prev + min_spacing_ms).saturating_sub(now_ms).min(500);
                    tokio::time::sleep(Duration::from_millis(wait.max(10))).await;
                }
            }
        }
        Some(permit)
    }

    pub fn is_available(&self, gpu_throttled: bool) -> bool {
        if self.is_local_gpu && gpu_throttled {
            return false;
        }
        let now = unix_epoch_duration().as_secs();
        now >= self.cooldown_until_epoch.load(Ordering::Relaxed)
    }

    pub fn trigger_cooldown(&self, secs: u64) {
        let until = unix_epoch_duration().as_secs() + secs;
        self.cooldown_until_epoch.store(until, Ordering::Relaxed);
        self.total_failures.fetch_add(1, Ordering::Relaxed);
    }

    pub fn trigger_http_cooldown(&self, status: u16) {
        let secs = match status {
            401 | 403 | 404 => 1800,
            400 => 900,
            413 => 90,
            429 => 90,
            500..=599 => 30,
            _ => 20,
        };
        self.trigger_cooldown(secs);
    }

    pub fn record_ttft_ms(&self, ms: u64) {
        let sample = ms.max(1);
        let mut prev = self.ewma_ttft_ms.load(Ordering::Relaxed);
        loop {
            let next = if prev == 0 {
                sample
            } else {
                (prev * 3 + sample) / 4
            };
            match self.ewma_ttft_ms.compare_exchange_weak(
                prev,
                next,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => prev = actual,
            }
        }
    }

    pub fn ewma_ttft_ms(&self) -> u64 {
        self.ewma_ttft_ms.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone)]
pub struct ChatResult {
    pub provider: String,
    pub model: String,
    pub text: String,
    pub ttft_ms: u64,
    pub total_ms: u64,
    pub failovers: Vec<serde_json::Value>,
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub reasoning_tokens: u32,
}

pub struct ProviderPool {
    client: reqwest::Client,
    endpoints: Vec<Arc<ProviderEndpoint>>,
    /// Live role/provider overrides hot-reloaded from `POST /api/hive/settings/models`.
    dynamic_overrides: std::sync::RwLock<Vec<Arc<ProviderEndpoint>>>,
    /// Barge-in: set by `llm_cancel` to abort in-flight SSE token streams.
    stream_cancel: AtomicBool,
    last_prewarm_epoch_s: AtomicU64,
}

fn load_dotenv_file(path: &std::path::Path) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            let v = v.trim().trim_matches('"');
            if std::env::var_os(k).is_none() {
                std::env::set_var(k, v);
            }
        }
    }
}

pub fn default_env_path() -> PathBuf {
    if let Some(u) = directories::UserDirs::new() {
        let buttersauce_env = u.home_dir().join(".config/buttersauce/buttersauce.env");
        if buttersauce_env.exists() {
            return buttersauce_env;
        }
        return u.home_dir().join(".config/desk-voice/env");
    }
    PathBuf::from("/tmp/buttersauce.env")
}

impl ProviderPool {
    pub fn load_env_files() {
        load_dotenv_file(&default_env_path());
        if let Some(home) = directories::UserDirs::new() {
            load_dotenv_file(&home.home_dir().join("buttersauce/.env"));
        }
    }

    pub fn endpoints(&self) -> &[Arc<ProviderEndpoint>] {
        &self.endpoints
    }

    pub(super) fn all_endpoints(&self) -> Vec<Arc<ProviderEndpoint>> {
        let mut combined = match self.dynamic_overrides.read() {
            Ok(g) => g.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        combined.extend(self.endpoints.iter().cloned());
        combined
    }

    /// Hot-reload per-role model routes persisted by `POST /api/hive/settings/models`
    /// without restarting `buttersauce-hive`.
    pub async fn reload_from_settings(&self, cfg: &crate::settings_api::ModelsSettingsFile) {
        let role_pairs: [(&str, Tier, &str); 4] = [
            ("worker", Tier::DeepReasoning, cfg.roles.worker.as_str()),
            (
                "planner_critic",
                Tier::DeepReasoning,
                cfg.roles.planner_critic.as_str(),
            ),
            ("fast_voice", Tier::FastVoice, cfg.roles.fast_voice.as_str()),
            ("vision", Tier::Vision, cfg.roles.vision.as_str()),
        ];

        let mut next: Vec<Arc<ProviderEndpoint>> = Vec::new();
        for (idx, (role_name, tier, route_spec)) in role_pairs.iter().enumerate() {
            let trimmed = route_spec.trim();
            if trimmed.is_empty() {
                continue;
            }
            let (prov_id, model_id) = match trimmed.split_once(':') {
                Some((p, m)) if !p.trim().is_empty() && !m.trim().is_empty() => {
                    (p.trim(), m.trim())
                }
                _ => continue,
            };
            let Some(prov) = cfg.providers.iter().find(|p| p.id == prov_id && p.enabled) else {
                continue;
            };
            let raw_base = prov.base_url.trim().trim_end_matches('/');
            if raw_base.is_empty() {
                continue;
            }
            let base_v1 = if raw_base.ends_with("/v1") {
                raw_base.to_string()
            } else {
                format!("{raw_base}/v1")
            };
            let is_local_gpu = prov.kind.eq_ignore_ascii_case("ollama");
            let api_key = crate::vault::get_secret(prov_id).await;
            let ep_name = format!("settings-{role_name}-{prov_id}");
            let ep = ProviderEndpoint::from_spec(EndpointSpec {
                name: &ep_name,
                base_url: &base_v1,
                api_key,
                model: model_id,
                tier: *tier,
                is_local_gpu,
                openai_compat: true,
                priority: idx as u8,
            });
            next.push(Arc::new(ep));
        }

        let count = next.len();
        match self.dynamic_overrides.write() {
            Ok(mut guard) => *guard = next,
            Err(poisoned) => *poisoned.into_inner() = next,
        }
        info!(
            count,
            "ProviderPool hot-reloaded dynamic role overrides from settings"
        );
    }

    pub fn client_ref(&self) -> &reqwest::Client {
        &self.client
    }

    pub async fn ollama_unload(&self, model: &str) -> bool {
        let Ok(_permit) = local_inference_gate().permits.acquire().await else {
            return false;
        };
        self.ollama_unload_locked(model).await
    }

    async fn ollama_loaded_models(&self) -> Vec<String> {
        let ollama =
            std::env::var("OLLAMA_API_BASE").unwrap_or_else(|_| "http://127.0.0.1:11434".into());
        let url = format!(
            "{}/api/ps",
            ollama.trim_end_matches("/v1").trim_end_matches('/')
        );
        let Ok(resp) = self
            .client
            .get(url)
            .timeout(Duration::from_secs(3))
            .send()
            .await
        else {
            return Vec::new();
        };
        if !resp.status().is_success() {
            return Vec::new();
        }
        let Ok(val) = resp.json::<Value>().await else {
            return Vec::new();
        };
        let Some(arr) = val.get("models").and_then(|v| v.as_array()) else {
            return Vec::new();
        };
        arr.iter()
            .filter_map(|m| m.get("name").and_then(|n| n.as_str()).map(str::to_string))
            .collect()
    }

    async fn ollama_unload_locked(&self, model: &str) -> bool {
        let ollama =
            std::env::var("OLLAMA_API_BASE").unwrap_or_else(|_| "http://127.0.0.1:11434".into());
        let body = json!({"model": model, "prompt": "", "keep_alive": 0, "stream": false});
        match self
            .client
            .post(format!(
                "{}/api/generate",
                ollama.trim_end_matches("/v1").trim_end_matches('/')
            ))
            .timeout(Duration::from_secs(10))
            .json(&body)
            .send()
            .await
        {
            Ok(r) => r.status().is_success(),
            Err(_) => false,
        }
    }

    pub fn from_env() -> Arc<Self> {
        Self::load_env_files();
        let cfg = crate::hive::config::ModelsConfig::load(
            &crate::hive::config::ModelsConfig::default_path(),
        )
        .ok();
        match cfg {
            Some(ref parsed) => Self::from_models_config(parsed),
            None => {
                warn!("models.toml unavailable; using minimal local Ollama fallback endpoints");
                let client = reqwest::Client::builder()
                    .pool_max_idle_per_host(8)
                    .tcp_keepalive(Duration::from_secs(30))
                    .connect_timeout(Duration::from_millis(1500))
                    .build()
                    .unwrap_or_else(|_| reqwest::Client::new());
                let ollama = std::env::var("OLLAMA_API_BASE")
                    .unwrap_or_else(|_| "http://127.0.0.1:11434".into())
                    .trim_end_matches('/')
                    .to_string();
                let endpoints = vec![
                    Arc::new(
                        ProviderEndpoint::from_spec(EndpointSpec {
                            name: "ollama-deep-local",
                            base_url: &format!("{ollama}/v1"),
                            api_key: None,
                            model: "llama3.2:latest",
                            tier: Tier::DeepReasoning,
                            is_local_gpu: true,
                            openai_compat: true,
                            priority: 1,
                        })
                        .with_supports_tools(true),
                    ),
                    Arc::new(
                        ProviderEndpoint::from_spec(EndpointSpec {
                            name: "ollama-fast",
                            base_url: &format!("{ollama}/v1"),
                            api_key: None,
                            model: "llama3.2:latest",
                            tier: Tier::FastVoice,
                            is_local_gpu: true,
                            openai_compat: true,
                            priority: 1,
                        })
                        .with_supports_tools(true),
                    ),
                    Arc::new(
                        ProviderEndpoint::from_spec(EndpointSpec {
                            name: "ollama-qwen14b",
                            base_url: &format!("{ollama}/v1"),
                            api_key: None,
                            model: "qwen2.5:14b",
                            tier: Tier::DeepReasoning,
                            is_local_gpu: true,
                            openai_compat: true,
                            priority: 9,
                        })
                        .with_supports_tools(true),
                    ),
                    Arc::new(
                        ProviderEndpoint::from_spec(EndpointSpec {
                            name: "ollama-hermes3",
                            base_url: &format!("{ollama}/v1"),
                            api_key: None,
                            model: "hermes3:latest",
                            tier: Tier::FastVoice,
                            is_local_gpu: true,
                            openai_compat: true,
                            priority: 4,
                        })
                        .with_supports_tools(false),
                    ),
                    Arc::new(ProviderEndpoint::from_spec(EndpointSpec {
                        name: "ollama-vision",
                        base_url: &format!("{ollama}/v1"),
                        api_key: None,
                        model: "qwen2.5vl:3b",
                        tier: Tier::Vision,
                        is_local_gpu: true,
                        openai_compat: true,
                        priority: 1,
                    })),
                    Arc::new(ProviderEndpoint::from_spec(EndpointSpec {
                        name: "ollama-embed",
                        base_url: &ollama,
                        api_key: None,
                        model: "nomic-embed-text",
                        tier: Tier::Embedding,
                        is_local_gpu: true,
                        openai_compat: false,
                        priority: 1,
                    })),
                ];
                Arc::new(Self {
                    client,
                    endpoints,
                    dynamic_overrides: std::sync::RwLock::new(Vec::new()),
                    stream_cancel: AtomicBool::new(false),
                    last_prewarm_epoch_s: AtomicU64::new(0),
                })
            }
        }
    }

    pub fn from_models_config(cfg: &crate::hive::config::ModelsConfig) -> Arc<Self> {
        let client = reqwest::Client::builder()
            .pool_max_idle_per_host(8)
            .tcp_keepalive(Duration::from_secs(30))
            .connect_timeout(Duration::from_millis(1500))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        let ollama_base = std::env::var("OLLAMA_API_BASE")
            .unwrap_or_else(|_| "http://127.0.0.1:11434".into())
            .trim_end_matches('/')
            .to_string();
        let groq_base = std::env::var("BUTTERSAUCE_GROQ_BASE")
            .unwrap_or_else(|_| "https://api.groq.com/openai/v1".into());
        let nvidia_base = std::env::var("NVIDIA_NIM_BASE")
            .unwrap_or_else(|_| "https://integrate.api.nvidia.com/v1".into())
            .trim_end_matches('/')
            .to_string();
        let openrouter_base = std::env::var("OPENROUTER_API_BASE")
            .unwrap_or_else(|_| "https://openrouter.ai/api/v1".into());
        let gemini_base = "https://generativelanguage.googleapis.com/v1beta/openai";

        let groq_key = std::env::var("GROQ_API_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let nvidia_key = std::env::var("NVIDIA_NIM_API_KEY")
            .or_else(|_| std::env::var("NVIDIA_API_KEY"))
            .ok()
            .filter(|s| !s.trim().is_empty());
        let openrouter_key = std::env::var("OPENROUTER_API_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let gemini_key = std::env::var("GEMINI_API_KEY")
            .or_else(|_| std::env::var("GOOGLE_API_KEY"))
            .ok()
            .filter(|s| !s.trim().is_empty());

        let local_only = matches!(
            std::env::var("BUTTERSAUCE_LOCAL_ONLY").ok().as_deref(),
            Some("1") | Some("true") | Some("yes")
        ) || crate::profile::load_profile().local_only;
        let bench_mode = matches!(
            std::env::var("BUTTERSAUCE_BENCH_MODE").ok().as_deref(),
            Some("1") | Some("true") | Some("yes")
        );
        let bench_local_target = if local_only && bench_mode {
            cfg.models
                .iter()
                .filter(|m| {
                    m.local_gpu
                        && matches!(m.tier.as_deref(), Some("deep") | Some("deep_reasoning"))
                })
                .min_by_key(|m| m.priority.unwrap_or(5))
                .map(|m| m.provider.clone())
        } else {
            None
        };
        let local_first = matches!(
            std::env::var("BUTTERSAUCE_LOCAL_FIRST").ok().as_deref(),
            Some("1") | Some("true") | Some("yes")
        );

        let local_deep_override = std::env::var("BUTTERSAUCE_OLLAMA_DEEP_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let local_fast_override = std::env::var("BUTTERSAUCE_OLLAMA_FAST_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let local_vision_override = std::env::var("BUTTERSAUCE_OLLAMA_VISION_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let nvidia_fast_override = std::env::var("BUTTERSAUCE_NVIDIA_FAST_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let nvidia_deep_override = std::env::var("BUTTERSAUCE_NVIDIA_DEEP_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let gemini_override = std::env::var("DESK_VOICE_RESEARCH_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty());

        let mut endpoints = Vec::new();
        for prof in &cfg.models {
            let tier = match prof
                .tier
                .as_deref()
                .unwrap_or("fast_voice")
                .trim()
                .to_ascii_lowercase()
                .as_str()
            {
                "deep" | "deep_reasoning" => Tier::DeepReasoning,
                "vision" => Tier::Vision,
                "embedding" | "embed" => Tier::Embedding,
                _ => Tier::FastVoice,
            };
            let openai_compat = tier != Tier::Embedding;
            let mut priority = prof.priority.unwrap_or(5);
            if prof.local_gpu
                && (local_first || local_only)
                && matches!(
                    prof.provider.as_str(),
                    "ollama-deep-local" | "ollama-hermes3" | "ollama-vision"
                )
            {
                priority = 1;
            }

            let prov = prof.provider.as_str();
            if let Some(target) = bench_local_target.as_deref() {
                if prov != target {
                    continue;
                }
            }
            if prof.local_gpu || prov.starts_with("ollama") {
                let model = match prov {
                    "ollama-deep-local" | "ollama-qwen14b" => {
                        local_deep_override.as_deref().unwrap_or(&prof.model)
                    }
                    "ollama-hermes3" => local_fast_override.as_deref().unwrap_or(&prof.model),
                    "ollama-vision" => local_vision_override.as_deref().unwrap_or(&prof.model),
                    _ => prof.model.as_str(),
                };
                let url = if openai_compat {
                    format!("{ollama_base}/v1")
                } else {
                    ollama_base.clone()
                };
                let mut ep = ProviderEndpoint::from_spec(EndpointSpec {
                    name: &prof.provider,
                    base_url: &url,
                    api_key: None,
                    model,
                    tier,
                    is_local_gpu: true,
                    openai_compat,
                    priority,
                })
                .with_timeout_ms(prof.timeout_ms);
                if let Some(st) = prof.supports_tools {
                    ep = ep.with_supports_tools(st);
                }
                endpoints.push(Arc::new(ep));
                continue;
            }

            if local_only {
                continue;
            }

            if prov.starts_with("groq") {
                if let Some(ref key) = groq_key {
                    let mut ep = ProviderEndpoint::from_spec(EndpointSpec {
                        name: &prof.provider,
                        base_url: &groq_base,
                        api_key: Some(key.clone()),
                        model: &prof.model,
                        tier,
                        is_local_gpu: false,
                        openai_compat,
                        priority,
                    })
                    .with_timeout_ms(prof.timeout_ms);
                    if let Some(st) = prof.supports_tools {
                        ep = ep.with_supports_tools(st);
                    }
                    endpoints.push(Arc::new(ep));
                }
            } else if prov.starts_with("nvidia") {
                if let Some(ref key) = nvidia_key {
                    let model = match prov {
                        "nvidia-nemotron-fast" => {
                            nvidia_fast_override.as_deref().unwrap_or(&prof.model)
                        }
                        "nvidia-nemotron-ultra" => {
                            nvidia_deep_override.as_deref().unwrap_or(&prof.model)
                        }
                        _ => prof.model.as_str(),
                    };
                    let mut ep = ProviderEndpoint::from_spec(EndpointSpec {
                        name: &prof.provider,
                        base_url: &nvidia_base,
                        api_key: Some(key.clone()),
                        model,
                        tier,
                        is_local_gpu: false,
                        openai_compat,
                        priority,
                    })
                    .with_timeout_ms(prof.timeout_ms);
                    if let Some(st) = prof.supports_tools {
                        ep = ep.with_supports_tools(st);
                    }
                    endpoints.push(Arc::new(ep));
                }
            } else if prov.starts_with("openrouter") {
                if let Some(ref key) = openrouter_key {
                    let mut ep = ProviderEndpoint::from_spec(EndpointSpec {
                        name: &prof.provider,
                        base_url: &openrouter_base,
                        api_key: Some(key.clone()),
                        model: &prof.model,
                        tier,
                        is_local_gpu: false,
                        openai_compat,
                        priority,
                    })
                    .with_timeout_ms(prof.timeout_ms);
                    if let Some(st) = prof.supports_tools {
                        ep = ep.with_supports_tools(st);
                    }
                    endpoints.push(Arc::new(ep));
                }
            } else if prov.starts_with("gemini") {
                if let Some(ref key) = gemini_key {
                    let model = gemini_override.as_deref().unwrap_or(&prof.model);
                    let mut ep = ProviderEndpoint::from_spec(EndpointSpec {
                        name: &prof.provider,
                        base_url: gemini_base,
                        api_key: Some(key.clone()),
                        model,
                        tier,
                        is_local_gpu: false,
                        openai_compat,
                        priority,
                    })
                    .with_timeout_ms(prof.timeout_ms);
                    if let Some(st) = prof.supports_tools {
                        ep = ep.with_supports_tools(st);
                    }
                    endpoints.push(Arc::new(ep));
                }
            }
        }

        endpoints.sort_by_key(|e| e.priority);
        info!(
            n = endpoints.len(),
            "ProviderPool ready (unified models.toml)"
        );

        Arc::new(Self {
            client,
            endpoints,
            dynamic_overrides: std::sync::RwLock::new(Vec::new()),
            stream_cancel: AtomicBool::new(false),
            last_prewarm_epoch_s: AtomicU64::new(0),
        })
    }

    pub fn gpu_throttled(&self) -> bool {
        local_inference_gate().is_throttled()
    }

    /// Probe every configured endpoint at startup with a 1-token tool-schema completion (or /api/tags for embeddings).
    pub async fn startup_health_check(&self) {
        let mut results = Vec::with_capacity(self.endpoints.len());
        let probe_tools = json!([{
            "type": "function",
            "function": {
                "name": "ping",
                "description": "health probe",
                "parameters": { "type": "object", "properties": {} }
            }
        }]);
        for ep in &self.endpoints {
            if !ep.openai_compat || ep.tier == Tier::Embedding {
                let url = format!(
                    "{}/api/tags",
                    ep.base_url.trim_end_matches("/v1").trim_end_matches('/')
                );
                let status = match self
                    .client
                    .get(&url)
                    .timeout(Duration::from_secs(4))
                    .send()
                    .await
                {
                    Ok(r) if r.status().is_success() => "ok".to_string(),
                    Ok(r) => format!("http_{}", r.status().as_u16()),
                    Err(e) => format!("err:{e}"),
                };
                info!(
                    provider = %ep.name,
                    model = %ep.model,
                    tier = ?ep.tier,
                    tool_support = false,
                    status = %status,
                    "startup_health_check endpoint"
                );
                results.push((ep.name.clone(), status));
                continue;
            }
            if ep.is_local_gpu {
                // Avoid loading every multi-GB Ollama chat model into VRAM simultaneously at startup;
                // verify Ollama daemon + model presence via /api/tags.
                let url = format!(
                    "{}/api/tags",
                    ep.base_url.trim_end_matches("/v1").trim_end_matches('/')
                );
                let status = match self
                    .client
                    .get(&url)
                    .timeout(Duration::from_secs(4))
                    .send()
                    .await
                {
                    Ok(r) if r.status().is_success() => "ok".to_string(),
                    Ok(r) => format!("http_{}", r.status().as_u16()),
                    Err(e) => format!("err:{e}"),
                };
                info!(
                    provider = %ep.name,
                    model = %ep.model,
                    tier = ?ep.tier,
                    tool_support = ep.supports_tools(),
                    status = %status,
                    "startup_health_check endpoint"
                );
                results.push((ep.name.clone(), status));
                continue;
            }
            let url = format!("{}/chat/completions", ep.base_url.trim_end_matches('/'));
            let body = json!({
                "model": ep.model,
                "messages": [{"role": "user", "content": "hi"}],
                "tools": probe_tools,
                "tool_choice": "auto",
                "max_tokens": 1,
                "temperature": 0.0,
                "stream": false,
            });
            let mut req = self
                .client
                .post(&url)
                .timeout(Duration::from_secs(6))
                .json(&body);
            if ep.name.starts_with("openrouter") {
                req = req
                    .header("HTTP-Referer", "https://localhost/buttersauce")
                    .header("X-Title", "BUTTERSAUCE");
            }
            if let Some(key) = &ep.api_key {
                req = req.bearer_auth(key);
            }
            let (status, tool_support) = match req.send().await {
                Ok(r) if r.status().is_success() => ("ok".to_string(), true),
                Ok(r) => {
                    let st = r.status().as_u16();
                    if matches!(st, 400 | 401 | 402 | 404) {
                        ep.trigger_http_cooldown(st);
                    }
                    (format!("http_{st}"), false)
                }
                Err(e) => (format!("err:{e}"), false),
            };
            info!(
                provider = %ep.name,
                model = %ep.model,
                tier = ?ep.tier,
                tool_support,
                status = %status,
                "startup_health_check endpoint"
            );
            results.push((ep.name.clone(), status));
        }
        let ok_cnt = results.iter().filter(|(_, s)| s == "ok").count();
        info!(
            total = results.len(),
            healthy = ok_cnt,
            "startup_health_check complete"
        );
    }

    fn local_model_names(&self) -> Vec<String> {
        let mut models: Vec<String> = self
            .endpoints
            .iter()
            .filter(|endpoint| endpoint.is_local_gpu)
            .map(|endpoint| endpoint.model.clone())
            .collect();
        models.extend([
            "llama3.2:latest".into(),
            "nomic-embed-text".into(),
            "qwen2.5:14b".into(),
            "hermes3:latest".into(),
        ]);
        models.sort_unstable();
        models.dedup();
        models
    }

    pub async fn evict_loaded_local_models(&self) -> Value {
        let models = self.local_model_names();
        let references: Vec<&str> = models.iter().map(String::as_str).collect();
        evict_local_models(&references).await
    }

    pub fn request_stream_cancel(&self) {
        self.stream_cancel.store(true, Ordering::SeqCst);
    }

    pub fn clear_stream_cancel(&self) {
        self.stream_cancel.store(false, Ordering::SeqCst);
    }

    pub fn stream_cancelled(&self) -> bool {
        self.stream_cancel.load(Ordering::SeqCst)
    }

    pub async fn set_gpu_throttled(&self, throttled: bool) -> Value {
        self.set_gpu_throttle_reason(GpuThrottleReason::External, throttled)
            .await
    }

    pub async fn set_gpu_throttle_reason(
        &self,
        reason: GpuThrottleReason,
        throttled: bool,
    ) -> Value {
        let gate = local_inference_gate();
        let _transition = gate.transitions.lock().await;
        if throttled {
            let (prev, current) = gate.update_reason(reason, true);
            if current && !prev {
                let _permit = match gate.acquire_transition().await {
                    Ok(permit) => permit,
                    Err(_) => {
                        return json!({
                            "prev": prev,
                            "throttled": current,
                            "eviction_error": "local inference gate closed"
                        });
                    }
                };
                let loaded = self.ollama_loaded_models().await;
                let mut unloaded = vec![];
                for model in loaded {
                    unloaded.push(json!({
                        "model": model,
                        "unloaded": self.ollama_unload_locked(&model).await,
                    }));
                }
                if !unloaded.is_empty() {
                    info!(?unloaded, "GPU throttle — Ollama keep_alive=0 eviction");
                }
                return json!({
                    "prev": prev,
                    "throttled": current,
                    "reason": format!("{reason:?}"),
                    "vram_evict": unloaded
                });
            }
            json!({
                "prev": prev,
                "throttled": current,
                "reason": format!("{reason:?}"),
            })
        } else {
            let (prev, current) = gate.update_reason(reason, false);
            json!({
                "prev": prev,
                "throttled": current,
                "reason": format!("{reason:?}"),
            })
        }
    }

    pub fn snapshot(&self) -> Value {
        let throttled = self.gpu_throttled();
        let eps: Vec<_> = self
            .endpoints
            .iter()
            .map(|e| {
                json!({
                    "name": e.name,
                    "model": e.model,
                    "tier": format!("{:?}", e.tier),
                    "priority": e.priority,
                    "available": e.is_available(throttled),
                    "local_gpu": e.is_local_gpu,
                    "requests": e.total_requests.load(Ordering::Relaxed),
                    "failures": e.total_failures.load(Ordering::Relaxed),
                    "ewma_ttft_ms": e.ewma_ttft_ms(),
                })
            })
            .collect();
        json!({"gpu_throttled": throttled, "endpoints": eps})
    }
}
