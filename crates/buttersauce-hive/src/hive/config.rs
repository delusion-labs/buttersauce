//! Phase H config loader (`models.toml`): zero-code role binding and string ModelFamily.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThresholdsCfg {
    pub fast_path_max_chars: usize,
    pub max_turn_cost_usd: f64,
    pub max_nodes_per_dag: usize,
    pub max_dag_depth: usize,
    pub min_eval_cases_for_ci: usize,
    pub eval_runs_per_case: usize,
    pub eval_temperature: f64,
    pub eval_seed: u64,
    pub max_parallel_cloud: usize,
    pub max_parallel_local: usize,
    pub vram_headroom_for_local_mb: u32,
    pub psi_mem_defer_pct: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleBindings {
    pub planner: String,
    pub worker_fast: String,
    pub worker_alt: String,
    pub worker_strong: String,
    pub critic: String,
    pub executor: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelProfile {
    pub id: String,
    pub provider: String,
    pub model: String,
    /// Open string family (e.g. "nemotron", "qwen", "llama", "my_new_family") — never an enum.
    pub family: String,
    #[serde(default)]
    pub tier: Option<String>,
    #[serde(default)]
    pub priority: Option<u8>,
    #[serde(default)]
    pub local_gpu: bool,
    #[serde(default)]
    pub supports_tools: Option<bool>,
    #[serde(default)]
    pub vram_bytes: u64,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    #[serde(default)]
    pub cost_per_1m_in_usd: f64,
    #[serde(default)]
    pub cost_per_1m_out_usd: f64,
}

fn default_timeout_ms() -> u64 {
    8000
}

fn default_max_tokens() -> u32 {
    512
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelsConfig {
    pub thresholds: ThresholdsCfg,
    pub roles: RoleBindings,
    pub models: Vec<ModelProfile>,
}

impl ModelsConfig {
    pub fn default_path() -> PathBuf {
        if let Ok(explicit) = std::env::var("BUTTERSAUCE_MODELS_TOML") {
            let trimmed = explicit.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
        let root = std::env::var("BUTTERSAUCE_REPO")
            .or_else(|_| std::env::var("BUTTERSAUCE_ROOT"))
            .unwrap_or_else(|_| crate::config::default_repo_dir().display().to_string());
        PathBuf::from(root).join("models.toml")
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let raw =
            std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        Self::parse_toml(&raw)
    }

    pub fn parse_toml(raw: &str) -> Result<Self, String> {
        let cfg: Self = toml::from_str(raw).map_err(|e| format!("parse models.toml: {e}"))?;
        if cfg.models.is_empty() {
            return Err("models.toml must define at least one [[models]] entry".into());
        }
        Ok(cfg)
    }

    pub fn by_id(&self) -> HashMap<&str, &ModelProfile> {
        self.models.iter().map(|m| (m.id.as_str(), m)).collect()
    }

    pub fn role_model(&self, role_id: &str) -> Option<&ModelProfile> {
        let target = match role_id {
            "planner" => &self.roles.planner,
            "worker_fast" => &self.roles.worker_fast,
            "worker_alt" => &self.roles.worker_alt,
            "worker_strong" => &self.roles.worker_strong,
            "critic" => &self.roles.critic,
            "executor" => &self.roles.executor,
            _ => role_id,
        };
        self.models.iter().find(|m| m.id == *target)
    }
}
