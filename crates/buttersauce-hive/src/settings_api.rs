//! BYOM Providers, Per-Role Model Routing, MCP 2026-07-28 + Legacy Probe, and SSRF/Local-Only Guards (R-02.7).

use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderPresetConfig {
    pub id: String,
    pub label: String,
    pub kind: String, // ollama | openai_compat | openai | anthropic | gemini | openrouter | custom
    pub base_url: String,
    pub anthropic_version: Option<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleRoutingConfig {
    pub worker: String,
    pub planner_critic: String,
    pub fast_voice: String,
    pub vision: String,
    pub embeddings: String,
}

impl Default for RoleRoutingConfig {
    fn default() -> Self {
        Self {
            worker: "ollama:llama3.2:latest".into(),
            planner_critic: "ollama:qwen2.5:14b".into(),
            fast_voice: "ollama:llama3.2:latest".into(),
            vision: "ollama:qwen2.5vl:3b".into(),
            embeddings: "ollama:nomic-embed-text".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelsSettingsFile {
    pub providers: Vec<ProviderPresetConfig>,
    pub roles: RoleRoutingConfig,
    pub onboarded_models: bool,
}

impl Default for ModelsSettingsFile {
    fn default() -> Self {
        let ollama_base =
            std::env::var("OLLAMA_API_BASE").unwrap_or_else(|_| "http://127.0.0.1:11434".into());
        Self {
            providers: vec![
                ProviderPresetConfig {
                    id: "ollama".into(),
                    label: "Ollama (Local)".into(),
                    kind: "ollama".into(),
                    base_url: ollama_base,
                    anthropic_version: None,
                    enabled: true,
                },
                ProviderPresetConfig {
                    id: "lmstudio".into(),
                    label: "LM Studio / llama.cpp / vLLM".into(),
                    kind: "openai_compat".into(),
                    base_url: "http://127.0.0.1:1234".into(),
                    anthropic_version: None,
                    enabled: false,
                },
                ProviderPresetConfig {
                    id: "openai".into(),
                    label: "OpenAI".into(),
                    kind: "openai".into(),
                    base_url: "https://api.openai.com".into(),
                    anthropic_version: None,
                    enabled: false,
                },
                ProviderPresetConfig {
                    id: "anthropic".into(),
                    label: "Anthropic".into(),
                    kind: "anthropic".into(),
                    base_url: "https://api.anthropic.com".into(),
                    anthropic_version: Some("2026-10-21".into()),
                    enabled: false,
                },
                ProviderPresetConfig {
                    id: "gemini".into(),
                    label: "Google Gemini".into(),
                    kind: "gemini".into(),
                    base_url: "https://generativelanguage.googleapis.com".into(),
                    anthropic_version: None,
                    enabled: false,
                },
                ProviderPresetConfig {
                    id: "openrouter".into(),
                    label: "OpenRouter".into(),
                    kind: "openrouter".into(),
                    base_url: "https://openrouter.ai/api".into(),
                    anthropic_version: None,
                    enabled: false,
                },
            ],
            roles: RoleRoutingConfig::default(),
            onboarded_models: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpConnectorEntry {
    pub name: String,
    pub transport: String, // "stdio" | "http"
    pub enabled: bool,
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    pub url: Option<String>,
    pub auth_type: String, // "none" | "bearer" | "api_key_header"
    pub auth_header_name: Option<String>,
    pub vault_key_id: Option<String>,
    #[serde(default)]
    pub allow_lan_http: bool,
    #[serde(default)]
    pub tool_policies: BTreeMap<String, String>, // tool_name -> "read_only" | "ask_before_write"
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct McpSettingsFile {
    connectors: Vec<McpConnectorEntry>,
}

fn data_dir() -> PathBuf {
    std::env::var("BUTTERSAUCE_DATA_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::config::default_repo_dir().join("data"))
}

fn models_settings_path() -> PathBuf {
    data_dir().join("settings_models.json")
}

fn mcp_settings_path() -> PathBuf {
    data_dir().join("settings_mcp.json")
}

fn workstation_settings_path() -> PathBuf {
    data_dir().join("settings_workstation.json")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkstationSettingsFile {
    pub profile: String, // "core" | "full"
    #[serde(default)]
    pub enabled_modules: Vec<String>,
    #[serde(default)]
    pub default_serial_port: String,
    #[serde(default = "default_serial_baud")]
    pub default_serial_baud: u32,
    #[serde(default)]
    pub default_audio_input: String,
}

fn default_serial_baud() -> u32 {
    115_200
}

impl Default for WorkstationSettingsFile {
    fn default() -> Self {
        let env_profile = std::env::var("BUTTERSAUCE_PROFILE")
            .ok()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| s == "core" || s == "full")
            .unwrap_or_else(|| "core".into());
        let enabled_modules = if env_profile == "full" {
            vec![
                "sky_hub".into(),
                "geo_map".into(),
                "vision_cam".into(),
                "life_ops".into(),
                "lab_bench".into(),
            ]
        } else {
            Vec::new()
        };
        Self {
            profile: env_profile,
            enabled_modules,
            default_serial_port: String::new(),
            default_serial_baud: 115_200,
            default_audio_input: String::new(),
        }
    }
}

pub fn load_workstation_settings() -> WorkstationSettingsFile {
    let path = workstation_settings_path();
    let mut cfg: WorkstationSettingsFile = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    if cfg.profile != "core" && cfg.profile != "full" {
        cfg.profile = "core".into();
    }
    if cfg.default_serial_baud == 0 {
        cfg.default_serial_baud = 115_200;
    }
    cfg
}

pub fn save_workstation_settings(cfg: &WorkstationSettingsFile) -> Result<(), String> {
    let path = workstation_settings_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create_dir_all: {e}"))?;
    }
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    let body = serde_json::to_string_pretty(cfg).map_err(|e| format!("serialize: {e}"))?;
    std::fs::write(&tmp, body).map_err(|e| format!("write: {e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("rename: {e}"))?;
    Ok(())
}

pub async fn workstation_get() -> impl IntoResponse {
    let cfg = load_workstation_settings();
    let exists = workstation_settings_path().exists();
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "persisted": exists,
            "profile": cfg.profile,
            "enabled_modules": cfg.enabled_modules,
            "default_serial_port": cfg.default_serial_port,
            "default_serial_baud": cfg.default_serial_baud,
            "default_audio_input": cfg.default_audio_input,
        })),
    )
}

#[derive(Debug, Deserialize)]
pub struct WorkstationPostRequest {
    pub profile: Option<String>,
    pub enabled_modules: Option<Vec<String>>,
    pub default_serial_port: Option<String>,
    pub default_serial_baud: Option<u32>,
    pub default_audio_input: Option<String>,
}

pub async fn workstation_post(Json(req): Json<WorkstationPostRequest>) -> impl IntoResponse {
    const ALLOWED_MODULES: &[&str] = &["sky_hub", "geo_map", "vision_cam", "life_ops", "lab_bench"];
    let mut cfg = load_workstation_settings();
    if let Some(profile) = req.profile {
        let p = profile.trim().to_ascii_lowercase();
        if p != "core" && p != "full" {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": "profile must be 'core' or 'full'" })),
            );
        }
        cfg.profile = p;
    }
    if let Some(mods) = req.enabled_modules {
        let mut clean = Vec::new();
        for m in mods {
            let norm = m.trim().to_ascii_lowercase();
            if ALLOWED_MODULES.contains(&norm.as_str()) && !clean.contains(&norm) {
                clean.push(norm);
            }
        }
        cfg.enabled_modules = clean;
    } else if cfg.profile == "full" {
        cfg.enabled_modules = ALLOWED_MODULES.iter().map(|s| (*s).to_string()).collect();
    }
    if let Some(port) = req.default_serial_port {
        cfg.default_serial_port = port.trim().to_string();
    }
    if let Some(baud) = req.default_serial_baud {
        if !(300..=4_000_000).contains(&baud) {
            return (
                StatusCode::BAD_REQUEST,
                Json(
                    json!({ "ok": false, "error": "baud rate out of supported range (300..4000000)" }),
                ),
            );
        }
        cfg.default_serial_baud = baud;
    }
    if let Some(audio) = req.default_audio_input {
        cfg.default_audio_input = audio.trim().to_string();
    }
    match save_workstation_settings(&cfg) {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "persisted": true,
                "profile": cfg.profile,
                "enabled_modules": cfg.enabled_modules,
                "default_serial_port": cfg.default_serial_port,
                "default_serial_baud": cfg.default_serial_baud,
                "default_audio_input": cfg.default_audio_input,
            })),
        ),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err })),
        ),
    }
}

pub fn is_local_only_active() -> bool {
    matches!(
        std::env::var("BUTTERSAUCE_LOCAL_ONLY").ok().as_deref(),
        Some("1") | Some("true") | Some("yes")
    ) || crate::profile::load_profile().local_only
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlValidation {
    pub is_loopback: bool,
    pub warning: Option<String>,
}

/// Strict URL & SSRF validator for BYOM providers and remote MCP endpoints.
pub fn validate_endpoint_url(
    raw: &str,
    local_only: bool,
    require_https_remote: bool,
    allow_lan_http: bool,
) -> Result<UrlValidation, (StatusCode, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "endpoint URL is required".into()));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("invalid URL: {e}")))?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("unsupported URL scheme '{scheme}' (only http/https allowed)"),
        ));
    }
    let Some(host) = parsed.host_str() else {
        return Err((StatusCode::BAD_REQUEST, "URL missing host".into()));
    };
    let host_low = host
        .trim_matches(|c| c == '[' || c == ']')
        .to_ascii_lowercase();

    // Hard-block cloud metadata link-local IPs (SSRF protection)
    if host_low == "169.254.169.254"
        || host_low.starts_with("169.254.")
        || host_low == "fd00:ec2::254"
        || host_low == "metadata.google.internal"
    {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("blocked metadata/link-local target '{host_low}'"),
        ));
    }

    let is_loopback = host_low == "localhost"
        || host_low == "127.0.0.1"
        || host_low == "::1"
        || host_low
            .parse::<IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false);

    if local_only && !is_loopback {
        return Err((
            StatusCode::FORBIDDEN,
            "Blocked by Local-Only Privacy Lock (BUTTERSAUCE_LOCAL_ONLY=1): outbound non-loopback requests are disabled.".into(),
        ));
    }

    let mut warning = None;
    if !is_loopback && scheme == "http" {
        if require_https_remote && !allow_lan_http {
            return Err((
                StatusCode::BAD_REQUEST,
                "HTTPS is required for non-loopback remote MCP endpoints (enable 'Allow plaintext LAN HTTP' explicitly if intended).".into(),
            ));
        }
        warning = Some(
            "Warning: non-loopback plaintext HTTP URL transmits credentials and prompts unencrypted (and local Ollama port 11434 has no auth by default)."
                .into(),
        );
    }

    Ok(UrlValidation {
        is_loopback,
        warning,
    })
}

fn load_models_settings() -> ModelsSettingsFile {
    match std::fs::read_to_string(models_settings_path()) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        Err(_) => ModelsSettingsFile::default(),
    }
}

fn save_models_settings(cfg: &ModelsSettingsFile) -> Result<(), String> {
    let path = models_settings_path();
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("create settings dir: {e}"))?;
    }
    let body = serde_json::to_string_pretty(cfg).map_err(|e| format!("serialize settings: {e}"))?;
    std::fs::write(&path, body).map_err(|e| format!("write settings_models.json: {e}"))
}

fn load_mcp_settings() -> McpSettingsFile {
    match std::fs::read_to_string(mcp_settings_path()) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        Err(_) => McpSettingsFile::default(),
    }
}

fn save_mcp_settings(cfg: &McpSettingsFile) -> Result<(), String> {
    let path = mcp_settings_path();
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("create mcp settings dir: {e}"))?;
    }
    let body =
        serde_json::to_string_pretty(cfg).map_err(|e| format!("serialize mcp settings: {e}"))?;
    std::fs::write(&path, body).map_err(|e| format!("write settings_mcp.json: {e}"))
}

// ============================================================================
// HTTP Handlers: Key Vault (/api/hive/settings/keys)
// ============================================================================

pub async fn keys_get() -> impl IntoResponse {
    (StatusCode::OK, Json(crate::vault::list_keys_masked().await))
}

pub async fn vault_broker_get() -> impl IntoResponse {
    (StatusCode::OK, Json(crate::vault::probe_bsv_broker().await))
}

pub async fn vault_broker_drill_post() -> impl IntoResponse {
    let res = crate::vault::run_bsv_drill().await;
    let code = if res.get("installed").and_then(Value::as_bool) == Some(false) {
        StatusCode::NOT_FOUND
    } else if res.get("ok").and_then(Value::as_bool) == Some(true) {
        StatusCode::OK
    } else {
        StatusCode::BAD_GATEWAY
    };
    (code, Json(res))
}

pub async fn keys_post(Json(body): Json<Value>) -> impl IntoResponse {
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("set")
        .trim()
        .to_ascii_lowercase();
    let provider = body.get("provider").and_then(Value::as_str).unwrap_or("");
    match action.as_str() {
        "set" | "rotate" => {
            let key = body
                .get("api_key")
                .or_else(|| body.get("secret"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match crate::vault::set_key(provider, key).await {
                Ok(val) => (StatusCode::OK, Json(val)),
                Err(e) => (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"ok": false, "error": e})),
                ),
            }
        }
        "revoke" | "delete" => match crate::vault::revoke_key(provider).await {
            Ok(val) => (StatusCode::OK, Json(val)),
            Err(e) => (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": e})),
            ),
        },
        other => (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": format!("unsupported key action '{other}'")})),
        ),
    }
}

// ============================================================================
// HTTP Handlers: Models & Providers (/api/hive/settings/models)
// ============================================================================

pub async fn models_get() -> impl IntoResponse {
    let cfg = load_models_settings();
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "local_only": is_local_only_active(),
            "providers": cfg.providers,
            "roles": cfg.roles,
            "onboarded_models": cfg.onboarded_models,
        })),
    )
}

pub async fn models_post(
    axum::extract::State(state): axum::extract::State<crate::mobile::MobileState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let mut cfg = load_models_settings();
    if let Some(action) = body.get("action").and_then(Value::as_str) {
        match action {
            "upsert_provider" => {
                if let Some(p) = body.get("provider") {
                    let id = p.get("id").and_then(Value::as_str).unwrap_or("").trim();
                    if id.is_empty() {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"ok": false, "error": "provider id is required"})),
                        );
                    }
                    let label = p
                        .get("label")
                        .or_else(|| p.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .to_string();
                    let kind = p
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("openai_compat")
                        .to_string();
                    let base_url = p
                        .get("base_url")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let anthropic_version = p
                        .get("anthropic_version")
                        .and_then(Value::as_str)
                        .map(String::from);
                    let enabled = p.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                    let item = ProviderPresetConfig {
                        id: id.to_string(),
                        label,
                        kind,
                        base_url,
                        anthropic_version,
                        enabled,
                    };
                    if let Some(existing) = cfg.providers.iter_mut().find(|x| x.id == item.id) {
                        *existing = item;
                    } else {
                        cfg.providers.push(item);
                    }
                    cfg.onboarded_models = true;
                }
            }
            "set_roles" => {
                if let Some(roles_obj) = body.get("roles").and_then(Value::as_object) {
                    let fmt_role = |v: &Value| -> Option<String> {
                        if let Some(s) = v.as_str() {
                            return Some(s.to_string());
                        }
                        let pid = v
                            .get("provider_id")
                            .and_then(Value::as_str)
                            .unwrap_or("ollama");
                        let m = v.get("model").and_then(Value::as_str).unwrap_or("").trim();
                        if m.is_empty() {
                            None
                        } else {
                            Some(format!("{pid}:{m}"))
                        }
                    };
                    if let Some(v) = roles_obj.get("worker").and_then(fmt_role) {
                        cfg.roles.worker = v;
                    }
                    if let Some(v) = roles_obj
                        .get("planner_critic")
                        .or_else(|| roles_obj.get("planner"))
                        .and_then(fmt_role)
                    {
                        cfg.roles.planner_critic = v;
                    }
                    if let Some(v) = roles_obj.get("fast_voice").and_then(fmt_role) {
                        cfg.roles.fast_voice = v;
                    }
                    if let Some(v) = roles_obj.get("vision").and_then(fmt_role) {
                        cfg.roles.vision = v;
                    }
                    if let Some(v) = roles_obj.get("embeddings").and_then(fmt_role) {
                        cfg.roles.embeddings = v;
                    }
                    cfg.onboarded_models = true;
                }
            }
            _ => {}
        }
    }
    if let Some(provs) = body.get("providers") {
        match serde_json::from_value::<Vec<ProviderPresetConfig>>(provs.clone()) {
            Ok(list) => cfg.providers = list,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"ok": false, "error": format!("invalid providers: {e}")})),
                );
            }
        }
    }
    if body.get("action").is_none() {
        if let Some(roles) = body.get("roles") {
            match serde_json::from_value::<RoleRoutingConfig>(roles.clone()) {
                Ok(r) => cfg.roles = r,
                Err(e) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"ok": false, "error": format!("invalid roles: {e}")})),
                    );
                }
            }
        }
    }
    if let Some(done) = body.get("onboarded_models").and_then(Value::as_bool) {
        cfg.onboarded_models = done;
    }
    if let Err(e) = save_models_settings(&cfg) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": e})),
        );
    }
    state.pool.reload_from_settings(&cfg).await;
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "hot_reloaded": true,
            "providers": cfg.providers,
            "roles": cfg.roles,
            "onboarded_models": cfg.onboarded_models,
        })),
    )
}

/// Discover live models & test connection for Ollama, Anthropic, Gemini, OpenAI, OpenRouter, or Custom.
pub async fn discover_models_impl(
    kind: &str,
    base_url: &str,
    api_key: Option<&str>,
    anthropic_version: Option<&str>,
    local_only: bool,
) -> Result<Value, (StatusCode, String)> {
    let validation = validate_endpoint_url(base_url, local_only, false, true)?;
    let base = base_url.trim().trim_end_matches('/');
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("http client: {e}"),
            )
        })?;

    let t0 = Instant::now();
    let kind_low = kind.trim().to_ascii_lowercase();
    let mut models: Vec<Value> = Vec::new();
    let mut ps_loaded: Vec<Value> = Vec::new();

    match kind_low.as_str() {
        "ollama" => {
            let resp = client
                .get(format!("{base}/api/tags"))
                .send()
                .await
                .map_err(|e| {
                    (
                        StatusCode::BAD_GATEWAY,
                        format!("Ollama /api/tags failed: {e}"),
                    )
                })?;
            if !resp.status().is_success() {
                return Err((
                    StatusCode::BAD_GATEWAY,
                    format!("Ollama /api/tags HTTP {}", resp.status()),
                ));
            }
            let val: Value = resp
                .json()
                .await
                .map_err(|e| (StatusCode::BAD_GATEWAY, format!("parse /api/tags: {e}")))?;
            if let Some(arr) = val.get("models").and_then(Value::as_array) {
                for m in arr.iter().take(25) {
                    let name = m
                        .get("name")
                        .or_else(|| m.get("model"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if name.is_empty() {
                        continue;
                    }
                    // Probe POST /api/show for real capabilities (tools, vision, thinking)
                    let mut caps: Vec<String> = Vec::new();
                    if let Ok(sr) = client
                        .post(format!("{base}/api/show"))
                        .json(&json!({ "model": name }))
                        .send()
                        .await
                    {
                        if let Ok(sv) = sr.json::<Value>().await {
                            if let Some(carr) = sv.get("capabilities").and_then(Value::as_array) {
                                caps = carr
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .map(String::from)
                                    .collect();
                            }
                        }
                    }
                    let supports_tools = caps.iter().any(|c| c == "tools");
                    let supports_vision = caps.iter().any(|c| c == "vision");
                    models.push(json!({
                        "id": name,
                        "size_bytes": m.get("size").and_then(Value::as_u64),
                        "capabilities": caps,
                        "supports_tools": supports_tools,
                        "supports_vision": supports_vision,
                    }));
                }
            }
            if let Ok(pr) = client.get(format!("{base}/api/ps")).send().await {
                if let Ok(pv) = pr.json::<Value>().await {
                    if let Some(parr) = pv.get("models").and_then(Value::as_array) {
                        ps_loaded = parr.clone();
                    }
                }
            }
        }
        "anthropic" => {
            let ver = anthropic_version
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("2026-10-21");
            let mut req = client
                .get(format!("{base}/v1/models"))
                .header("anthropic-version", ver);
            if let Some(k) = api_key.filter(|s| !s.trim().is_empty()) {
                req = req.header("Authorization", format!("Bearer {}", k.trim()));
            }
            let resp = req.send().await.map_err(|e| {
                let msg = crate::vault::scrub_secrets(
                    &format!("Anthropic /v1/models failed: {e}"),
                    api_key.map(|k| vec![k]).unwrap_or_default().as_slice(),
                );
                (StatusCode::BAD_GATEWAY, msg)
            })?;
            if !resp.status().is_success() {
                return Err((
                    StatusCode::BAD_GATEWAY,
                    format!("Anthropic /v1/models HTTP {}", resp.status()),
                ));
            }
            let val: Value = resp.json().await.map_err(|e| {
                (
                    StatusCode::BAD_GATEWAY,
                    format!("parse Anthropic models: {e}"),
                )
            })?;
            if let Some(arr) = val.get("data").and_then(Value::as_array) {
                for m in arr.iter().take(40) {
                    if let Some(id) = m.get("id").and_then(Value::as_str) {
                        models.push(json!({
                            "id": id,
                            "display_name": m.get("display_name").and_then(Value::as_str),
                            "supports_tools": true,
                        }));
                    }
                }
            }
        }
        "gemini" => {
            // Strictly pass key via x-goog-api-key header (NEVER ?key= query parameter!)
            let mut req = client.get(format!("{base}/v1beta/models"));
            if let Some(k) = api_key.filter(|s| !s.trim().is_empty()) {
                req = req.header("x-goog-api-key", k.trim());
            }
            let resp = req.send().await.map_err(|e| {
                let msg = crate::vault::scrub_secrets(
                    &format!("Gemini /v1beta/models failed: {e}"),
                    api_key.map(|k| vec![k]).unwrap_or_default().as_slice(),
                );
                (StatusCode::BAD_GATEWAY, msg)
            })?;
            if !resp.status().is_success() {
                return Err((
                    StatusCode::BAD_GATEWAY,
                    format!("Gemini /v1beta/models HTTP {}", resp.status()),
                ));
            }
            let val: Value = resp
                .json()
                .await
                .map_err(|e| (StatusCode::BAD_GATEWAY, format!("parse Gemini models: {e}")))?;
            if let Some(arr) = val.get("models").and_then(Value::as_array) {
                for m in arr.iter().take(40) {
                    let id = m
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim_start_matches("models/");
                    if id.is_empty() {
                        continue;
                    }
                    let methods: Vec<String> = m
                        .get("supportedGenerationMethods")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(String::from)
                                .collect()
                        })
                        .unwrap_or_default();
                    let can_generate = methods.iter().any(|x| x == "generateContent");
                    models.push(json!({
                        "id": id,
                        "supported_methods": methods,
                        "supports_tools": can_generate,
                    }));
                }
            }
        }
        _ => {
            // OpenAI / OpenRouter / LM Studio / llama.cpp / vLLM / Custom OpenAI-compatible
            let url = if base.ends_with("/v1") {
                format!("{base}/models")
            } else {
                format!("{base}/v1/models")
            };
            let mut req = client.get(&url);
            if let Some(k) = api_key.filter(|s| !s.trim().is_empty()) {
                req = req.header("Authorization", format!("Bearer {}", k.trim()));
            }
            let resp = req.send().await.map_err(|e| {
                let msg = crate::vault::scrub_secrets(
                    &format!("OpenAI-compat /v1/models failed: {e}"),
                    api_key.map(|k| vec![k]).unwrap_or_default().as_slice(),
                );
                (StatusCode::BAD_GATEWAY, msg)
            })?;
            if !resp.status().is_success() {
                return Err((
                    StatusCode::BAD_GATEWAY,
                    format!("OpenAI-compat /v1/models HTTP {}", resp.status()),
                ));
            }
            let val: Value = resp
                .json()
                .await
                .map_err(|e| (StatusCode::BAD_GATEWAY, format!("parse /v1/models: {e}")))?;
            if let Some(arr) = val.get("data").and_then(Value::as_array) {
                for m in arr.iter().take(40) {
                    if let Some(id) = m.get("id").and_then(Value::as_str) {
                        models.push(json!({
                            "id": id,
                            "owned_by": m.get("owned_by").and_then(Value::as_str),
                            "supports_tools": true,
                        }));
                    }
                }
            }
        }
    }

    let latency_ms = t0.elapsed().as_millis() as u64;
    Ok(json!({
        "ok": true,
        "kind": kind_low,
        "base_url": base,
        "latency_ms": latency_ms,
        "model_count": models.len(),
        "models": models,
        "ps_loaded": ps_loaded,
        "warning": validation.warning,
    }))
}

pub async fn models_discover_post(Json(body): Json<Value>) -> impl IntoResponse {
    let provider_id = body
        .get("provider_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let kind = body
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("openai_compat");
    let base_url = body.get("base_url").and_then(Value::as_str).unwrap_or("");
    let anthropic_version = body.get("anthropic_version").and_then(Value::as_str);

    // Fetch stored secret strictly inside buttersauce-hive (or optional inline test key)
    let stored_key = if !provider_id.trim().is_empty() {
        crate::vault::get_secret(provider_id).await
    } else {
        None
    };
    let inline_key = body
        .get("api_key")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(String::from);
    let effective_key = inline_key.or(stored_key);

    match discover_models_impl(
        kind,
        base_url,
        effective_key.as_deref(),
        anthropic_version,
        is_local_only_active(),
    )
    .await
    {
        Ok(val) => (StatusCode::OK, Json(val)),
        Err((status, msg)) => (
            status,
            Json(json!({
                "ok": false,
                "local_only_blocked": status == StatusCode::FORBIDDEN,
                "error": msg,
            })),
        ),
    }
}

// ============================================================================
// HTTP Handlers: Connectors / MCP Manager (/api/hive/settings/mcp)
// ============================================================================

pub fn mcp_templates() -> Value {
    json!([
        {
            "id": "filesystem_ro",
            "label": "Filesystem (Read-Only)",
            "transport": "stdio",
            "command": "npx",
            "args": ["-y", "@modelcontextprotocol/server-filesystem", "."],
            "default_policy": "read_only"
        },
        {
            "id": "git_local",
            "label": "Git Repository",
            "transport": "stdio",
            "command": "uvx",
            "args": ["mcp-server-git", "--repository", "."],
            "default_policy": "ask_before_write"
        },
        {
            "id": "sqlite_local",
            "label": "SQLite Inspector",
            "transport": "stdio",
            "command": "uvx",
            "args": ["mcp-server-sqlite", "--db-path", "./data/buttersauce_semantic.db"],
            "default_policy": "read_only"
        }
    ])
}

pub async fn mcp_settings_get() -> impl IntoResponse {
    let cfg = load_mcp_settings();
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "local_only": is_local_only_active(),
            "oauth2_status": "deferred_post_v0_1",
            "connectors": cfg.connectors,
            "templates": mcp_templates(),
        })),
    )
}

pub async fn mcp_settings_post(Json(body): Json<Value>) -> impl IntoResponse {
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("upsert")
        .trim()
        .to_ascii_lowercase();
    let mut cfg = load_mcp_settings();

    match action.as_str() {
        "upsert" => {
            let entry: McpConnectorEntry = match body.get("connector") {
                Some(v) => match serde_json::from_value(v.clone()) {
                    Ok(e) => e,
                    Err(err) => {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(
                                json!({"ok": false, "error": format!("invalid connector: {err}")}),
                            ),
                        );
                    }
                },
                None => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"ok": false, "error": "connector object required"})),
                    );
                }
            };
            if entry.name.trim().is_empty() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"ok": false, "error": "connector name is required"})),
                );
            }
            if entry.transport == "http" {
                let url = entry.url.as_deref().unwrap_or("");
                if let Err((st, msg)) =
                    validate_endpoint_url(url, false, true, entry.allow_lan_http)
                {
                    return (st, Json(json!({"ok": false, "error": msg})));
                }
            }
            if let Some(pos) = cfg.connectors.iter().position(|c| c.name == entry.name) {
                cfg.connectors[pos] = entry;
            } else {
                cfg.connectors.push(entry);
            }
        }
        "remove" | "delete" => {
            let name = body.get("name").and_then(Value::as_str).unwrap_or("");
            cfg.connectors.retain(|c| c.name != name);
        }
        "toggle" => {
            let name = body.get("name").and_then(Value::as_str).unwrap_or("");
            let enabled = body.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            if let Some(c) = cfg.connectors.iter_mut().find(|c| c.name == name) {
                c.enabled = enabled;
            }
        }
        "set_tool_policy" => {
            let name = body.get("name").and_then(Value::as_str).unwrap_or("");
            let tool = body.get("tool").and_then(Value::as_str).unwrap_or("");
            let policy = body
                .get("policy")
                .and_then(Value::as_str)
                .unwrap_or("ask_before_write");
            if let Some(c) = cfg.connectors.iter_mut().find(|c| c.name == name) {
                c.tool_policies.insert(tool.to_string(), policy.to_string());
            }
        }
        other => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"ok": false, "error": format!("unsupported mcp action '{other}'")})),
            );
        }
    }

    if let Err(e) = save_mcp_settings(&cfg) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": e})),
        );
    }
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "connectors": cfg.connectors })),
    )
}

fn parse_json_or_sse_body(raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        return serde_json::from_str(trimmed).map_err(|e| format!("parse JSON-RPC: {e}"));
    }
    // Request-scoped SSE response (`data: {...}`)
    for line in trimmed.lines() {
        if let Some(rest) = line.trim().strip_prefix("data:") {
            let cand = rest.trim();
            if cand.starts_with('{') {
                return serde_json::from_str(cand).map_err(|e| format!("parse SSE JSON-RPC: {e}"));
            }
        }
    }
    Err("empty or non-JSON MCP response".into())
}

/// Stateless Streamable HTTP MCP probe:
/// 1) Tries MCP `2026-07-28` stateless `server/discover` (checking `_meta` `io.modelcontextprotocol/*` + tools).
/// 2) Falls back cleanly to legacy `initialize` -> `tools/list` on `-32601` / error.
pub async fn probe_http_mcp_impl(
    url: &str,
    auth_header: Option<(&str, &str)>,
    allow_lan_http: bool,
    local_only: bool,
) -> Result<Value, (StatusCode, String)> {
    let validation = validate_endpoint_url(url, local_only, true, allow_lan_http)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("http client: {e}"),
            )
        })?;

    let t0 = Instant::now();
    let post_rpc = |method: &'static str, params: Value, modern: bool| {
        let mut req = client
            .post(url.trim())
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": method,
                "params": params,
            }));
        if modern {
            req = req.header("MCP-Protocol-Version", "2026-07-28");
        }
        if let Some((hk, hv)) = auth_header {
            req = req.header(hk, hv);
        }
        req
    };
    let modern_discover_params = json!({
        "_meta": {
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientInfo": { "name": "buttersauce-hive", "version": "0.1.0" },
            "io.modelcontextprotocol/clientCapabilities": {}
        }
    });

    // Step 1: MCP 2026-07-28 stateless `server/discover`
    let disc_attempt = post_rpc("server/discover", modern_discover_params, true)
        .send()
        .await;
    let parsed_disc = match disc_attempt {
        Ok(r_disc) if r_disc.status().is_success() => match r_disc.text().await {
            Ok(body_disc) => parse_json_or_sse_body(&body_disc).ok(),
            Err(_) => None,
        },
        _ => None,
    };

    if let Some(result) = parsed_disc
        .as_ref()
        .and_then(|v| v.get("result"))
        .filter(|result| {
            result
                .get("supportedVersions")
                .and_then(Value::as_array)
                .is_some()
                || result
                    .get("capabilities")
                    .and_then(Value::as_object)
                    .is_some()
                || result.get("tools").and_then(Value::as_array).is_some()
                || result.get("_meta").is_some()
        })
    {
        let mut tools: Vec<Value> = result
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let meta = result.get("_meta").cloned().unwrap_or(json!({}));
        // If server/discover returned metadata without inline tools, call stateless tools/list
        if tools.is_empty() {
            if let Ok(r_tl) = post_rpc(
                "tools/list",
                json!({
                    "_meta": {
                        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                        "io.modelcontextprotocol/clientInfo": { "name": "buttersauce-hive", "version": "0.1.0" },
                        "io.modelcontextprotocol/clientCapabilities": {}
                    }
                }),
                true,
            )
            .send()
            .await
            {
                if let Ok(txt) = r_tl.text().await {
                    if let Ok(v) = parse_json_or_sse_body(&txt) {
                        if let Some(arr) = v.pointer("/result/tools").and_then(Value::as_array) {
                            tools = arr.clone();
                        }
                    }
                }
            }
        }
        return Ok(json!({
            "ok": true,
            "protocol_mode": "mcp_2026_07_28_stateless",
            "latency_ms": t0.elapsed().as_millis() as u64,
            "meta": meta,
            "tool_count": tools.len(),
            "tools": tools,
            "warning": validation.warning,
        }));
    }

    // Step 2: Legacy fallback (`initialize` -> `tools/list`)
    let r_init = post_rpc(
        "initialize",
        json!({
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "buttersauce-hive", "version": "0.1.0" }
        }),
        false,
    )
    .send()
    .await
    .map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            format!("MCP legacy initialize failed: {e}"),
        )
    })?;
    if !r_init.status().is_success() {
        return Err((
            StatusCode::BAD_GATEWAY,
            format!("MCP legacy initialize HTTP {}", r_init.status()),
        ));
    }
    let init_txt = r_init
        .text()
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("read legacy init: {e}")))?;
    let init_val = parse_json_or_sse_body(&init_txt).map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    if init_val.get("error").is_some() {
        return Err((
            StatusCode::BAD_GATEWAY,
            format!("MCP initialize error: {}", init_val["error"]),
        ));
    }

    let r_list = post_rpc("tools/list", json!({}), false)
        .send()
        .await
        .map_err(|e| {
            (
                StatusCode::BAD_GATEWAY,
                format!("MCP tools/list failed: {e}"),
            )
        })?;
    let list_txt = r_list
        .text()
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("read tools/list: {e}")))?;
    let list_val = parse_json_or_sse_body(&list_txt).map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    let tools = list_val
        .pointer("/result/tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    Ok(json!({
        "ok": true,
        "protocol_mode": "mcp_legacy_initialize",
        "latency_ms": t0.elapsed().as_millis() as u64,
        "server_info": init_val.pointer("/result/serverInfo").cloned().unwrap_or(json!({})),
        "tool_count": tools.len(),
        "tools": tools,
        "warning": validation.warning,
    }))
}

pub async fn mcp_probe_post(Json(body): Json<Value>) -> impl IntoResponse {
    let transport = body
        .get("transport")
        .and_then(Value::as_str)
        .unwrap_or("http");
    if transport != "http" {
        return (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "protocol_mode": "stdio_bwrap",
                "tool_count": 0,
                "tools": [],
                "note": "stdio connectors execute inside Bubblewrap containment on tool invocation.",
            })),
        );
    }
    let url = body.get("url").and_then(Value::as_str).unwrap_or("");
    let allow_lan_http = body
        .get("allow_lan_http")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let auth_type = body
        .get("auth_type")
        .and_then(Value::as_str)
        .unwrap_or("none");
    let vault_key_id = body.get("vault_key_id").and_then(Value::as_str);

    let header_pair: Option<(String, String)> = if auth_type != "none" {
        if let Some(kid) = vault_key_id {
            if let Some(sec) = crate::vault::get_secret(kid).await {
                if auth_type == "bearer" {
                    Some(("Authorization".into(), format!("Bearer {sec}")))
                } else {
                    let hname = body
                        .get("auth_header_name")
                        .and_then(Value::as_str)
                        .unwrap_or("X-API-Key");
                    Some((hname.to_string(), sec))
                }
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let auth_ref = header_pair.as_ref().map(|(k, v)| (k.as_str(), v.as_str()));
    match probe_http_mcp_impl(url, auth_ref, allow_lan_http, is_local_only_active()).await {
        Ok(val) => (StatusCode::OK, Json(val)),
        Err((status, msg)) => (
            status,
            Json(json!({
                "ok": false,
                "local_only_blocked": status == StatusCode::FORBIDDEN,
                "error": msg,
            })),
        ),
    }
}

/// Lightweight live environment diagnostics for Settings -> Environment / Doctor and First-Run Wizard.
pub async fn doctor_get() -> impl IntoResponse {
    let mut checks: Vec<Value> = Vec::new();

    // 0. Compiled Build SHA coherence
    checks.push(json!({
        "id": "build_sha",
        "name": "Compiled Build SHA",
        "status": "ok",
        "detail": format!("buttersauce-hive running commit {}", env!("BUTTERSAUCE_BUILD_SHA")),
        "fix": null,
    }));

    // 1. Bubblewrap sandbox check
    let bwrap_res = buttersauce_sandbox::run_async(
        "bwrap",
        &["--ro-bind", "/", "/", "--unshare-user", "--", "/bin/true"],
    )
    .await;
    match bwrap_res {
        Ok(out) if out.success => checks.push(json!({
            "id": "bwrap",
            "name": "Bubblewrap Containment",
            "status": "ok",
            "detail": "Unprivileged user namespace sandbox operational",
            "fix": null,
        })),
        Ok(out) => checks.push(json!({
            "id": "bwrap",
            "name": "Bubblewrap Containment",
            "status": "warn",
            "detail": format!("bwrap returned exit {} ({})", out.code, out.stderr.trim()),
            "fix": "sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0",
        })),
        Err(e) => checks.push(json!({
            "id": "bwrap",
            "name": "Bubblewrap Containment",
            "status": "fail",
            "detail": format!("bwrap unavailable: {e}"),
            "fix": "sudo apt install bubblewrap",
        })),
    }

    // 2. Local Ollama reachability
    let ollama_base = std::env::var("OLLAMA_API_BASE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:11434".into());
    let ollama_url = format!("{}/api/tags", ollama_base.trim_end_matches('/'));
    let ollama_check = match reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
    {
        Ok(client) => match client.get(&ollama_url).send().await {
            Ok(resp) if resp.status().is_success() => {
                let count = resp
                    .json::<Value>()
                    .await
                    .ok()
                    .and_then(|v| v.get("models").and_then(Value::as_array).map(|a| a.len()))
                    .unwrap_or(0);
                json!({
                    "id": "ollama",
                    "name": "Local Ollama Runtime",
                    "status": "ok",
                    "detail": format!("Reachable at {ollama_base} ({count} installed models)"),
                    "fix": null,
                })
            }
            Ok(resp) => json!({
                "id": "ollama",
                "name": "Local Ollama Runtime",
                "status": "warn",
                "detail": format!("HTTP {} from {ollama_base}", resp.status()),
                "fix": "systemctl status ollama",
            }),
            Err(_) => json!({
                "id": "ollama",
                "name": "Local Ollama Runtime",
                "status": "warn",
                "detail": format!("Not reachable at {ollama_base}"),
                "fix": "ollama serve",
            }),
        },
        Err(e) => json!({
            "id": "ollama",
            "name": "Local Ollama Runtime",
            "status": "warn",
            "detail": format!("HTTP client error: {e}"),
            "fix": null,
        }),
    };
    checks.push(ollama_check);

    // 3. Key Vault backend
    let vault_summary = crate::vault::list_keys_masked().await;
    let is_fallback = !vault_summary
        .get("secret_service_available")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    checks.push(json!({
        "id": "vault",
        "name": "Credential Key Vault",
        "status": if is_fallback { "warn" } else { "ok" },
        "detail": if is_fallback {
            "Headless 0600 file fallback active (Linux Secret Service unavailable)"
        } else {
            "Linux Secret Service (GNOME Keyring / KWallet) active"
        },
        "fix": if is_fallback {
            Some("sudo apt install libsecret-tools gnome-keyring")
        } else {
            None::<&str>
        },
    }));

    // 3b. Companion Phantom-Token Broker (buttersauce-vault / bsv)
    let broker = crate::vault::probe_bsv_broker().await;
    let broker_ok = broker.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let broker_installed = broker
        .get("installed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let broker_packaged = broker
        .get("packaged_mode")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let broker_unlocked = broker
        .get("unlocked")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let broker_status_str = broker
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("not_installed");
    let broker_ver = broker
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("—");
    let broker_detail_raw = broker.get("detail").and_then(Value::as_str);
    let broker_fix_raw = broker.get("fix").and_then(Value::as_str);
    checks.push(json!({
        "id": "vault_broker",
        "name": "Phantom-Token Broker (buttersauce-vault)",
        "status": if !broker_installed {
            if broker_packaged { "fail" } else { "info" }
        } else if !broker_ok {
            "fail"
        } else if broker_status_str == "running" {
            "ok"
        } else {
            "warn"
        },
        "detail": if !broker_installed {
            if broker_packaged {
                broker_detail_raw
                    .unwrap_or("Packaged mode requires /usr/bin/bsv, which is missing or unresolvable")
                    .to_string()
            } else {
                "Optional companion (`bsv` / `buttersauce-vaultd`) not installed; using built-in Key Vault".to_string()
            }
        } else if !broker_ok {
            broker_detail_raw
                .unwrap_or("buttersauce-vault broker probe failed")
                .to_string()
        } else {
            format!(
                "buttersauce-vaultd v{broker_ver} ({broker_status_str}, {})",
                if broker_unlocked { "unlocked" } else { "locked" }
            )
        },
        "fix": if !broker_installed {
            Some(broker_fix_raw.unwrap_or(
                "Install buttersauce-vault (`bsv`) for phantom-token proxy & tripwire kill isolation"
            ))
        } else if !broker_ok {
            Some("Check `buttersauce-vaultd` daemon status and socket permissions")
        } else if !broker_unlocked {
            Some("Run `bsv unlock` outside the IDE to enable phantom-token brokering")
        } else {
            None::<&str>
        },
    }));

    // 4. SQLite vec0.so extension
    let vec_path = crate::config::default_repo_dir().join("vendor/vec0.so");
    checks.push(json!({
        "id": "vec0",
        "name": "Semantic Vector Extension (vec0.so)",
        "status": if vec_path.is_file() { "ok" } else { "warn" },
        "detail": if vec_path.is_file() {
            format!("Loaded from {}", vec_path.display())
        } else {
            "Not installed — falling back cleanly to SQLite FTS5 lexical search".into()
        },
        "fix": if vec_path.is_file() {
            None::<&str>
        } else {
            Some("See scripts/verify-vec0.sh to install pinned sqlite-vec")
        },
    }));

    // 5. Privacy Mode
    let local_only = is_local_only_active();
    checks.push(json!({
        "id": "privacy",
        "name": "Privacy Firewall Mode",
        "status": "ok",
        "detail": if local_only {
            "Local-Only enforced — all cloud discovery and remote MCP probes fail closed (403)"
        } else {
            "Cloud Allowed — configured remote providers and HTTPS MCP connectors enabled"
        },
        "fix": null,
    }));

    let ok_count = checks.iter().filter(|c| c["status"] == "ok").count();
    let total = checks.len();
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "local_only": local_only,
            "ok_count": ok_count,
            "total": total,
            "checks": checks,
        })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::{get, post};
    use axum::Router;
    use tokio::net::TcpListener;

    #[test]
    fn url_validator_blocks_ssrf_schemes_and_local_only_egress() {
        assert!(validate_endpoint_url("file:///etc/passwd", false, true, false).is_err());
        assert!(validate_endpoint_url("javascript:alert(1)", false, true, false).is_err());
        assert!(validate_endpoint_url(
            "http://169.254.169.254/latest/meta-data",
            false,
            false,
            true
        )
        .is_err());

        // Local-Only blocks remote HTTPS but allows loopback
        let remote_err = validate_endpoint_url("https://api.openai.com", true, false, false)
            .expect_err("must block remote in local-only");
        assert_eq!(remote_err.0, StatusCode::FORBIDDEN);
        assert!(validate_endpoint_url("http://127.0.0.1:11434", true, false, false).is_ok());

        // Remote HTTP MCP rejected unless allow_lan_http=true
        assert!(validate_endpoint_url("http://192.168.1.50:8080/mcp", false, true, false).is_err());
        let lan_ok = validate_endpoint_url("http://192.168.1.50:8080/mcp", false, true, true)
            .expect("lan opt-in");
        assert!(lan_ok.warning.is_some());
    }

    #[tokio::test]
    async fn live_discovery_supports_ollama_anthropic_gemini_openai_and_both_mcp_protocols() {
        let app = Router::new()
            // Ollama local test endpoint
            .route(
                "/ollama/api/tags",
                get(|| async { Json(json!({"models": [{"name": "llama3.2:latest", "size": 2000}]})) }),
            )
            .route(
                "/ollama/api/show",
                post(|| async { Json(json!({"capabilities": ["completion", "tools"]})) }),
            )
            .route(
                "/ollama/api/ps",
                get(|| async { Json(json!({"models": [{"name": "llama3.2:latest"}]})) }),
            )
            // Anthropic local test endpoint (verifies anthropic-version header)
            .route(
                "/anthropic/v1/models",
                get(|headers: axum::http::HeaderMap| async move {
                    let ver = headers
                        .get("anthropic-version")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    assert_eq!(ver, "2026-10-21");
                    Json(json!({"data": [{"id": "claude-sonnet-5-5", "display_name": "Claude Sonnet 5.5"}]}))
                }),
            )
            // Gemini local test endpoint (verifies x-goog-api-key header, NO ?key= query!)
            .route(
                "/gemini/v1beta/models",
                get(|uri: axum::http::Uri, headers: axum::http::HeaderMap| async move {
                    assert!(uri.query().is_none(), "Gemini key must not be in query string");
                    assert_eq!(
                        headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()),
                        Some("gm-test-key")
                    );
                    Json(json!({"models": [{"name": "models/gemini-2.5-flash", "supportedGenerationMethods": ["generateContent"]}]}))
                }),
            )
            // OpenAI-compat local test endpoint
            .route(
                "/openai/v1/models",
                get(|| async { Json(json!({"data": [{"id": "gpt-4.1-mini"}]})) }),
            )
            // MCP 2026-07-28 stateless server/discover local test endpoint
            .route(
                "/mcp-new",
                post(|Json(body): Json<Value>| async move {
                    if body["method"] == "server/discover" {
                        Json(json!({
                            "jsonrpc": "2.0",
                            "id": 1,
                            "result": {
                                "_meta": { "io.modelcontextprotocol/version": "2026-07-28" },
                                "tools": [{"name": "repo_search", "description": "Search workspace"}]
                            }
                        }))
                    } else {
                        Json(json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32601, "message": "not found"}}))
                    }
                }),
            )
            // Legacy 2024/2025 MCP initialize + tools/list local test endpoint
            .route(
                "/mcp-legacy",
                post(|Json(body): Json<Value>| async move {
                    match body["method"].as_str().unwrap_or("") {
                        "server/discover" => Json(json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32601, "message": "Method not found"}})),
                        "initialize" => Json(json!({"jsonrpc": "2.0", "id": 1, "result": {"serverInfo": {"name": "legacy-mcp"}}})),
                        "tools/list" => Json(json!({"jsonrpc": "2.0", "id": 1, "result": {"tools": [{"name": "legacy_ping"}]}})),
                        _ => Json(json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32601}})),
                    }
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv = tokio::spawn(async move {
            let _res = axum::serve(listener, app).await;
        });
        let base = format!("http://{addr}");

        let o = discover_models_impl("ollama", &format!("{base}/ollama"), None, None, true)
            .await
            .expect("ollama");
        assert_eq!(o["models"][0]["supports_tools"], true);

        let a = discover_models_impl(
            "anthropic",
            &format!("{base}/anthropic"),
            Some("sk-ant-1"),
            Some("2026-10-21"),
            true,
        )
        .await
        .expect("anthropic");
        assert_eq!(a["models"][0]["id"], "claude-sonnet-5-5");

        let g = discover_models_impl(
            "gemini",
            &format!("{base}/gemini"),
            Some("gm-test-key"),
            None,
            true,
        )
        .await
        .expect("gemini");
        assert_eq!(g["models"][0]["id"], "gemini-2.5-flash");

        let oa = discover_models_impl(
            "openai",
            &format!("{base}/openai"),
            Some("sk-1"),
            None,
            true,
        )
        .await
        .expect("openai");
        assert_eq!(oa["models"][0]["id"], "gpt-4.1-mini");

        let m_new = probe_http_mcp_impl(&format!("{base}/mcp-new"), None, false, true)
            .await
            .expect("mcp 2026-07-28");
        assert_eq!(m_new["protocol_mode"], "mcp_2026_07_28_stateless");
        assert_eq!(m_new["tool_count"], 1);

        let m_leg = probe_http_mcp_impl(&format!("{base}/mcp-legacy"), None, false, true)
            .await
            .expect("mcp legacy");
        assert_eq!(m_leg["protocol_mode"], "mcp_legacy_initialize");
        assert_eq!(m_leg["tool_count"], 1);

        srv.abort();
    }
}
