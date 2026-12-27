//! Validated `buttersauce.toml` — single source of truth with notify hot-reload.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ButtersauceConfig {
    pub sock: SockCfg,
    pub paths: PathsCfg,
    pub llm: LlmCfg,
    pub voice: VoiceCfg,
    pub gpu: GpuCfg,
    pub planner: PlannerCfg,
    pub workers: WorkersCfg,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SockCfg {
    pub path: PathBuf,
    pub sse_bind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PathsCfg {
    pub repo: PathBuf,
    pub agy_bin: PathBuf,
    pub memory_db: PathBuf,
    pub vec_so: PathBuf,
    pub worktree_root: PathBuf,
    pub watch: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmCfg {
    pub ollama_base: String,
    pub fast_model: String,
    pub critic_model: String,
    pub embed_model: String,
    pub embed_dims: usize,
    pub local_cold_budget_ms: u64,
    pub spoken_max_tokens: u32,
    pub chat_max_tokens: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceCfg {
    pub ttfa_target_ms: u64,
    pub barge_abort_ms: u64,
    pub vad_threshold: f32,
    pub audio_device: String,
    pub sentence_min_chars: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuCfg {
    pub util_thresh: u32,
    pub vram_free_min_mb: u32,
    pub poll_secs: u64,
    pub evict_models: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannerCfg {
    pub max_retries: u32,
    pub max_parallel: usize,
    pub verify_cmd: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkersCfg {
    pub max_concurrent: usize,
    pub timeout_secs: u64,
}

pub fn default_home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .or_else(|| directories::UserDirs::new().map(|u| u.home_dir().to_path_buf()))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

pub fn default_repo_dir() -> PathBuf {
    if let Ok(r) = std::env::var("BUTTERSAUCE_ROOT").or_else(|_| std::env::var("BUTTERSAUCE_REPO")) {
        let t = r.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(root) = exe.parent().and_then(|p| p.parent()) {
            if root.join("models.toml").is_file() || root.join("buttersauce.toml").is_file() {
                return root.to_path_buf();
            }
        }
    }
    let xdg_root = default_home_dir().join(".local/share/buttersauce");
    if xdg_root.join("models.toml").is_file() || xdg_root.join("buttersauce.toml").is_file() {
        return xdg_root;
    }
    let manifest_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    if manifest_root.join("Cargo.toml").is_file() {
        if let Ok(canon) = std::fs::canonicalize(&manifest_root) {
            return canon;
        }
    }
    default_home_dir().join("buttersauce")
}

impl Default for ButtersauceConfig {
    fn default() -> Self {
        let home = default_home_dir();
        let repo = default_repo_dir();
        Self {
            sock: SockCfg {
                path: repo.join("run/buttersauce.sock"),
                sse_bind: "127.0.0.1:7855".into(),
            },
            paths: PathsCfg {
                repo: repo.clone(),
                agy_bin: home.join(".local/bin/agy"),
                memory_db: buttersauce_omniscience::semantic_db_path(),
                vec_so: buttersauce_omniscience::semantic_vec_extension_path(),
                worktree_root: std::env::temp_dir(),
                watch: vec![repo],
            },
            llm: LlmCfg {
                ollama_base: "http://127.0.0.1:11434".into(),
                fast_model: "llama3.2:latest".into(),
                critic_model: "deepseek-coder:6.7b".into(),
                embed_model: "nomic-embed-text".into(),
                embed_dims: 768,
                local_cold_budget_ms: 600,
                spoken_max_tokens: 1024,
                chat_max_tokens: 1024,
            },
            voice: VoiceCfg {
                ttfa_target_ms: 350,
                barge_abort_ms: 50,
                vad_threshold: 0.45,
                audio_device: "buttersauce_loop.monitor".into(),
                sentence_min_chars: 24,
            },
            gpu: GpuCfg {
                util_thresh: 45,
                vram_free_min_mb: 1536,
                poll_secs: 2,
                evict_models: vec![
                    "qwen2.5:14b".into(),
                    "nomic-embed-text".into(),
                    "hermes3:latest".into(),
                    "deepseek-coder:6.7b".into(),
                ],
            },
            planner: PlannerCfg {
                max_retries: 3,
                max_parallel: 2,
                verify_cmd: "cargo check --quiet".into(),
            },
            workers: WorkersCfg {
                max_concurrent: 2,
                timeout_secs: 120,
            },
        }
    }
}

fn resolve_cfg_path(p: &Path, repo: &Path, home: &Path) -> PathBuf {
    let raw = p.to_string_lossy();
    if let Some(rest) = raw.strip_prefix("~/") {
        return home.join(rest);
    }
    if p.is_relative() {
        if raw == "." {
            return repo.to_path_buf();
        }
        return repo.join(p);
    }
    p.to_path_buf()
}

impl ButtersauceConfig {
    pub fn load_path(path: &Path) -> Result<Self, String> {
        let text =
            std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let mut cfg: Self =
            toml::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))?;
        let home = default_home_dir();
        let repo_fallback = default_repo_dir();
        cfg.paths.repo = resolve_cfg_path(&cfg.paths.repo, &repo_fallback, &home);
        let base_repo = if cfg.paths.repo.exists() {
            cfg.paths.repo.clone()
        } else {
            repo_fallback
        };
        cfg.sock.path = resolve_cfg_path(&cfg.sock.path, &base_repo, &home);
        cfg.paths.agy_bin = resolve_cfg_path(&cfg.paths.agy_bin, &base_repo, &home);
        cfg.paths.memory_db = resolve_cfg_path(&cfg.paths.memory_db, &base_repo, &home);
        cfg.paths.vec_so = resolve_cfg_path(&cfg.paths.vec_so, &base_repo, &home);
        cfg.paths.watch = cfg
            .paths
            .watch
            .into_iter()
            .map(|w| resolve_cfg_path(&w, &base_repo, &home))
            .collect();
        Ok(cfg)
    }

    pub fn discover() -> PathBuf {
        if let Ok(p) = std::env::var("BUTTERSAUCE_CONFIG") {
            return PathBuf::from(p);
        }
        let repo_cfg = default_repo_dir().join("buttersauce.toml");
        if repo_cfg.is_file() {
            return repo_cfg;
        }
        default_home_dir().join("buttersauce/buttersauce.toml")
    }

    pub fn load_or_default() -> Self {
        let path = Self::discover();
        match Self::load_path(&path) {
            Ok(c) => {
                info!(path = %path.display(), "buttersauce.toml loaded");
                c
            }
            Err(e) => {
                warn!(error = %e, "buttersauce.toml missing/invalid — defaults");
                Self::default()
            }
        }
    }
}

pub type SharedConfig = Arc<RwLock<ButtersauceConfig>>;

pub fn shared(cfg: ButtersauceConfig) -> SharedConfig {
    Arc::new(RwLock::new(cfg))
}

/// Watch config file; on change, reload into SharedConfig and emit bus publish.
pub async fn run_config_watcher(
    bb: Arc<buttersauce_blackboard::Blackboard>,
    cfg: SharedConfig,
    path: PathBuf,
) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let watch_path = path.clone();
    let watch_name = watch_path.file_name().map(std::ffi::OsStr::to_os_string);
    std::thread::spawn(move || {
        let mut watcher = match RecommendedWatcher::new(
            move |res: Result<notify::Event, notify::Error>| {
                if let Ok(ev) = res {
                    let touches_target = match &watch_name {
                        Some(name) => ev
                            .paths
                            .iter()
                            .any(|p| p.file_name() == Some(name.as_os_str())),
                        None => true,
                    };
                    if touches_target
                        && matches!(
                            ev.kind,
                            notify::EventKind::Modify(_) | notify::EventKind::Create(_)
                        )
                    {
                        // Receiver closes only on process shutdown; ignore closed channel.
                        if tx.send(()).is_err() {
                            tracing::debug!("config watcher receiver closed");
                        }
                    }
                }
            },
            notify::Config::default(),
        ) {
            Ok(w) => w,
            Err(e) => {
                warn!(error = %e, "config watcher init failed");
                return;
            }
        };
        let dir = watch_path.parent().unwrap_or(Path::new("."));
        if let Err(err) = watcher.watch(dir, RecursiveMode::NonRecursive) {
            warn!(%err, dir = %dir.display(), "config watcher failed to watch directory");
            return;
        }
        loop {
            std::thread::park();
        }
    });

    while rx.recv().await.is_some() {
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        match ButtersauceConfig::load_path(&path) {
            Ok(new_cfg) => {
                *cfg.write() = new_cfg.clone();
                info!(path = %path.display(), "buttersauce.toml hot-reloaded");
                bb.emit(buttersauce_events::ButtersauceEvent::publish_topic(
                    buttersauce_events::BusTopic::ConfigReloaded,
                    serde_json::json!({"path": path.display().to_string()}),
                    Some("config".into()),
                ))
                .await;
            }
            Err(e) => warn!(error = %e, "config reload failed"),
        }
    }
}
