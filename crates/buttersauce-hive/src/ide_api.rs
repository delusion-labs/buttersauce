//! Unified Agent IDE & Studio APIs (Slices B & C):
//! - Workspace `@file` picker (canonicalized inside BUTTERSAUCE_ROOT)
//! - Sentinel live diagnostics & on-demand sandboxed `cargo check`
//! - Real `skills.rs` SQLite browser, editor, and test-run trigger
//! - Non-destructive Voice Biometrics (`voiceprints.json`, `operator_recordings`, CUDA status)
//! - Streaming Ask endpoint (`text/event-stream` stage + tool + token + done events)

use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::IntoResponse;
use axum::Json;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

use crate::mobile::MobileState;

static SENTINEL_CARGO_ENABLED: AtomicBool = AtomicBool::new(false);
static SENTINEL_LAST_DIAGNOSTICS: Mutex<Vec<Value>> = Mutex::new(Vec::new());
static SENTINEL_LAST_CHECK_MS: Mutex<Option<u64>> = Mutex::new(None);

pub fn sentinel_cargo_check_enabled() -> bool {
    SENTINEL_CARGO_ENABLED.load(Ordering::SeqCst)
        || std::env::var("BUTTERSAUCE_SENTINEL_CARGO_CHECK").as_deref() == Ok("1")
}

fn data_dir() -> PathBuf {
    std::env::var("BUTTERSAUCE_DATA_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::config::default_repo_dir().join("data"))
}

fn eval_dir() -> PathBuf {
    std::env::var("BUTTERSAUCE_EVAL_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::config::default_repo_dir().join("eval"))
}

#[derive(Deserialize)]
pub struct WorkspaceFilesQuery {
    pub q: Option<String>,
    pub limit: Option<usize>,
    pub root: Option<String>,
}

fn walk_workspace_files(
    base: &Path,
    dir: &Path,
    query_low: &str,
    limit: usize,
    out: &mut Vec<String>,
) {
    if out.len() >= limit {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if out.len() >= limit {
            break;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.')
            || matches!(
                name_str.as_ref(),
                "target" | "node_modules" | "dist" | "models" | "run" | "data"
            )
        {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            walk_workspace_files(base, &path, query_low, limit, out);
        } else if path.is_file() {
            if let Ok(rel) = path.strip_prefix(base) {
                let rel_s = rel.to_string_lossy().to_string();
                if query_low.is_empty() || rel_s.to_ascii_lowercase().contains(query_low) {
                    out.push(rel_s);
                }
            }
        }
    }
}

pub fn resolve_safe_workspace_root(requested: Option<&str>) -> Result<PathBuf, String> {
    let default_root = crate::config::default_repo_dir();
    let canon_default = std::fs::canonicalize(&default_root).unwrap_or(default_root);
    let Some(req) = requested.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(canon_default);
    };
    if req.contains("..") {
        return Err("path traversal outside workspace root is forbidden".into());
    }
    let candidate = std::fs::canonicalize(req).map_err(|e| format!("invalid root: {e}"))?;
    if !candidate.starts_with(&canon_default) {
        return Err(format!(
            "workspace path '{}' is outside allowed root '{}'",
            candidate.display(),
            canon_default.display()
        ));
    }
    Ok(candidate)
}

pub async fn workspace_files_get(Query(q): Query<WorkspaceFilesQuery>) -> impl IntoResponse {
    let root = match resolve_safe_workspace_root(q.root.as_deref()) {
        Ok(r) => r,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": err })),
            );
        }
    };
    let query_low = q.q.unwrap_or_default().trim().to_ascii_lowercase();
    let limit = q.limit.unwrap_or(40).clamp(1, 120);
    let root_clone = root.clone();
    let files = tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        walk_workspace_files(&root_clone, &root_clone, &query_low, limit, &mut out);
        out
    })
    .await
    .unwrap_or_default();

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "root": root.display().to_string(),
            "count": files.len(),
            "files": files,
        })),
    )
}

/// Sentinel live diagnostics status (CPU, RAM, GPU VRAM, cargo check toggle, last compiler errors).
pub async fn sentinel_status_get(State(state): State<MobileState>) -> impl IntoResponse {
    let sys = tokio::task::spawn_blocking(crate::world::sample_sys_sync)
        .await
        .unwrap_or_default();
    let snap = state.snap.read().await.clone();
    let diags = SENTINEL_LAST_DIAGNOSTICS
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    let last_ms = SENTINEL_LAST_CHECK_MS.lock().ok().and_then(|g| *g);
    let repo = if snap.cwd_repo.is_empty() {
        crate::config::default_repo_dir()
    } else {
        PathBuf::from(&snap.cwd_repo)
    };
    let git = tokio::task::spawn_blocking(move || crate::world::sample_git_sync(&repo))
        .await
        .unwrap_or_default();

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "cargo_check_enabled": sentinel_cargo_check_enabled(),
            "cpu_pct": sys.cpu_pct,
            "load_1m": sys.load_1m,
            "gpu_util": snap.gpu_util,
            "gpu_free_mb": snap.gpu_free_mb,
            "branch": git.branch,
            "dirty_files": git.dirty_files,
            "last_check_ms": last_ms,
            "diagnostics": diags,
        })),
    )
}

pub async fn sentinel_cargo_check_post(Json(body): Json<Value>) -> impl IntoResponse {
    if let Some(en) = body.get("cargo_check_enabled").and_then(Value::as_bool) {
        SENTINEL_CARGO_ENABLED.store(en, Ordering::SeqCst);
    }
    let run_now = body
        .get("run_now")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !run_now {
        return (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "cargo_check_enabled": sentinel_cargo_check_enabled(),
            })),
        );
    }
    let repo = match resolve_safe_workspace_root(body.get("repo").and_then(Value::as_str)) {
        Ok(r) => r,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": err })),
            );
        }
    };
    let t0 = Instant::now();
    match buttersauce_sandbox::run_async_in(
        "cargo",
        &["check", "--message-format=json"],
        Some(&repo),
    )
    .await
    {
        Ok(out) => {
            let mut diags = Vec::new();
            for line in out.stdout.lines() {
                if let Ok(val) = serde_json::from_str::<Value>(line) {
                    if val.get("reason").and_then(Value::as_str) == Some("compiler-message") {
                        let msg = &val["message"];
                        let level = msg.get("level").and_then(Value::as_str).unwrap_or("");
                        if level == "error" || level == "warning" {
                            let text = msg
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim();
                            let span = &msg["spans"][0];
                            let file = span.get("file_name").and_then(Value::as_str).unwrap_or("");
                            let line_no =
                                span.get("line_start").and_then(Value::as_u64).unwrap_or(0);
                            if !text.is_empty() {
                                diags.push(json!({
                                    "level": level,
                                    "file": file,
                                    "line": line_no,
                                    "message": text,
                                }));
                            }
                        }
                    }
                }
            }
            let elapsed_ms = t0.elapsed().as_millis() as u64;
            if let Ok(mut guard) = SENTINEL_LAST_DIAGNOSTICS.lock() {
                *guard = diags.clone();
            }
            if let Ok(mut guard) = SENTINEL_LAST_CHECK_MS.lock() {
                *guard = Some(elapsed_ms);
            }
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "passed": out.success,
                    "elapsed_ms": elapsed_ms,
                    "count": diags.len(),
                    "diagnostics": diags,
                })),
            )
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err.to_string() })),
        ),
    }
}

/// Real distilled & seeded procedural skills from `MemoryStore` (`buttersauce_semantic.db`).
pub async fn skills_list_get(State(state): State<MobileState>) -> impl IntoResponse {
    let Some(mem) = &state.memory else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": "memory store unavailable" })),
        );
    };
    let mem = mem.clone();
    match tokio::task::spawn_blocking(move || mem.top_skills(200)).await {
        Ok(Ok(skills)) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "count": skills.len(),
                "skills": skills,
            })),
        ),
        Ok(Err(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err })),
        ),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err.to_string() })),
        ),
    }
}

pub async fn skills_upsert_post(
    State(state): State<MobileState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let recipe = body
        .get("recipe")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let verified = body
        .get("verified")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if name.len() < 3 || recipe.len() < 8 {
        return (
            StatusCode::BAD_REQUEST,
            Json(
                json!({ "ok": false, "error": "skill name (>=3 chars) and recipe (>=8 chars) required" }),
            ),
        );
    }
    let Some(mem) = &state.memory else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": "memory store unavailable" })),
        );
    };
    let mem = mem.clone();
    let name_out = name.clone();
    match tokio::task::spawn_blocking(move || {
        mem.upsert_skill_verified(&name, &recipe, None, verified)
    })
    .await
    {
        Ok(Ok(())) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "name": name_out, "verified": verified })),
        ),
        Ok(Err(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err })),
        ),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err.to_string() })),
        ),
    }
}

pub async fn skills_delete_handler(
    State(state): State<MobileState>,
    AxumPath(name): AxumPath<String>,
) -> impl IntoResponse {
    let clean = name.trim().to_string();
    if clean.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "skill name required" })),
        );
    }
    let Some(mem) = &state.memory else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": "memory store unavailable" })),
        );
    };
    let mem = mem.clone();
    match tokio::task::spawn_blocking(move || mem.delete_skill(&clean)).await {
        Ok(Ok(deleted)) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "deleted": deleted })),
        ),
        Ok(Err(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err })),
        ),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err.to_string() })),
        ),
    }
}

/// Non-destructive Voice Biometrics & Calibration status (reads real `voiceprints.json` +
/// both `eval/operator_recordings` and `eval/commands` WAV corpora + `settings_voice.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceStudioSettings {
    pub cosine_threshold: f64,
    #[serde(default)]
    pub speaker_roles: BTreeMap<String, String>, // name -> "owner" | "additional" | "guest"
}

impl Default for VoiceStudioSettings {
    fn default() -> Self {
        Self {
            cosine_threshold: 0.42,
            speaker_roles: BTreeMap::new(),
        }
    }
}

fn voice_settings_path(data_root: &Path) -> PathBuf {
    data_root.join("settings_voice.json")
}

pub fn load_voice_settings(data_root: &Path) -> VoiceStudioSettings {
    std::fs::read_to_string(voice_settings_path(data_root))
        .ok()
        .and_then(|s| serde_json::from_str::<VoiceStudioSettings>(&s).ok())
        .unwrap_or_default()
}

pub fn save_voice_settings(data_root: &Path, cfg: &VoiceStudioSettings) -> Result<(), String> {
    let p = voice_settings_path(data_root);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir: {e}"))?;
    }
    let body = serde_json::to_string_pretty(cfg).map_err(|e| format!("serialize: {e}"))?;
    let tmp = p.with_extension(format!("json.tmp.{}", std::process::id()));
    std::fs::write(&tmp, body).map_err(|e| format!("write: {e}"))?;
    std::fs::rename(&tmp, &p).map_err(|e| format!("rename: {e}"))?;
    Ok(())
}

pub fn scrub_skill_text(raw: &str) -> String {
    let mut out = raw.to_string();
    if let Ok(home) = std::env::var("HOME") {
        let h = home.trim();
        if !h.is_empty() && h != "/" {
            out = out.replace(h, "<HOME>");
        }
    }
    while let Some(pos) = out.find("/home/") {
        let after = pos + "/home/".len();
        let user_end = out[after..]
            .find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '.'))
            .map(|i| after + i)
            .unwrap_or(out.len());
        out.replace_range(pos..user_end, "<HOME>");
    }
    for prefix in ["sk-", "ghp_", "AIza", "nvapi-"] {
        while let Some(pos) = out.find(prefix) {
            let end = out[pos..]
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | '}'))
                .map(|i| pos + i)
                .unwrap_or(out.len());
            out.replace_range(pos..end, "[REDACTED]");
        }
    }
    out
}

/// Analyze a 16-bit PCM WAV byte slice for duration, peak clipping, and energy VAD speech ratio.
pub fn inspect_wav_bytes(bytes: &[u8]) -> Result<Value, String> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("invalid WAV header (expected RIFF/WAVE)".into());
    }
    let sample_rate = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]).max(8000);
    let channels = u16::from_le_bytes([bytes[22], bytes[23]]).max(1) as usize;
    let bits_per_sample = u16::from_le_bytes([bytes[34], bytes[35]]).max(16);
    // Find "data" chunk
    let mut pos = 12usize;
    let mut data_slice: &[u8] = &bytes[44..];
    while pos + 8 <= bytes.len() {
        let cid = &bytes[pos..pos + 4];
        let clen = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        if cid == b"data" {
            let start = pos + 8;
            let end = (start + clen).min(bytes.len());
            data_slice = &bytes[start..end];
            break;
        }
        pos = pos.saturating_add(8).saturating_add(clen);
    }
    let bytes_per_frame = ((bits_per_sample as usize / 8).max(2)) * channels;
    let total_frames = data_slice.len() / bytes_per_frame.max(1);
    let duration_s = (total_frames as f64) / (sample_rate as f64);

    let mut peak = 0.0f64;
    let mut sum_sq = 0.0f64;
    let mut active_windows = 0usize;
    let mut total_windows = 0usize;
    let win_samples = (sample_rate as usize / 50).max(160); // 20ms windows
    let mut cur_win_sq = 0.0f64;
    let mut cur_win_n = 0usize;

    let sample_count = data_slice.len() / 2;
    for &chunk in data_slice.as_chunks::<2>().0 {
        let s = i16::from_le_bytes(chunk) as f64 / 32768.0;
        let a = s.abs();
        if a > peak {
            peak = a;
        }
        sum_sq += s * s;
        cur_win_sq += s * s;
        cur_win_n += 1;
        if cur_win_n >= win_samples {
            let win_rms = (cur_win_sq / cur_win_n as f64).sqrt();
            if win_rms >= 0.015 {
                active_windows += 1;
            }
            total_windows += 1;
            cur_win_sq = 0.0;
            cur_win_n = 0;
        }
    }
    let rms = if sample_count > 0 {
        (sum_sq / sample_count as f64).sqrt()
    } else {
        0.0
    };
    let vad_pct = if total_windows > 0 {
        ((active_windows as f64 / total_windows as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    let quality = if duration_s < 0.35 {
        "too_short"
    } else if peak >= 0.99 {
        "clipped"
    } else if rms < 0.006 {
        "low_energy"
    } else {
        "good"
    };
    Ok(json!({
        "sample_rate": sample_rate,
        "duration_s": (duration_s * 100.0).round() / 100.0,
        "peak": (peak * 1000.0).round() / 1000.0,
        "rms": (rms * 10000.0).round() / 10000.0,
        "vad_speech_pct": vad_pct,
        "quality": quality,
    }))
}

pub fn collect_voice_status(data_root: &Path, eval_root: &Path) -> Value {
    let vp_path = data_root.join("voiceprints.json");
    let settings = load_voice_settings(data_root);
    let mut profiles: Vec<Value> = Vec::new();
    let mut model_name = String::from("speechbrain/spkrec-ecapa-voxceleb");
    let mut dim = 192u64;

    if let Ok(raw) = std::fs::read_to_string(&vp_path) {
        if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
            if let Some(m) = parsed.get("model").and_then(Value::as_str) {
                model_name = m.to_string();
            }
            if let Some(d) = parsed.get("dim").and_then(Value::as_u64) {
                dim = d;
            }
            let speakers_val = parsed.get("speakers").unwrap_or(&parsed);
            if let Some(obj) = speakers_val.as_object() {
                for (name, val) in obj {
                    if matches!(name.as_str(), "dim" | "model" | "version" | "speakers") {
                        continue;
                    }
                    let samples = val
                        .get("samples")
                        .and_then(Value::as_array)
                        .map(Vec::len)
                        .or_else(|| {
                            val.get("embeddings")
                                .and_then(Value::as_array)
                                .map(Vec::len)
                        })
                        .or_else(|| val.as_array().map(Vec::len))
                        .unwrap_or(1);
                    let role = settings
                        .speaker_roles
                        .get(name)
                        .cloned()
                        .unwrap_or_else(|| {
                            if name.eq_ignore_ascii_case("frederico") {
                                "owner".into()
                            } else {
                                "additional".into()
                            }
                        });
                    profiles.push(json!({
                        "name": name,
                        "samples": samples,
                        "role": role,
                    }));
                }
            }
        }
    }

    let mut folders: Vec<Value> = Vec::new();
    let mut total_wavs = 0usize;
    let mut total_bytes = 0u64;
    for rel in ["operator_recordings", "commands"] {
        let dir = eval_root.join(rel);
        let mut count = 0usize;
        let mut bytes = 0u64;
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some("wav") {
                    count += 1;
                    if let Ok(meta) = p.metadata() {
                        bytes += meta.len();
                    }
                }
            }
        }
        total_wavs += count;
        total_bytes += bytes;
        folders.push(json!({
            "id": rel,
            "path": dir.display().to_string(),
            "wav_count": count,
            "bytes": bytes,
        }));
    }

    let last_emb_exists = data_root.join("last_speaker_emb.json").exists();
    let cuda_available = Path::new("/dev/nvidia0").exists();
    json!({
        "ok": true,
        "voiceprints_path": vp_path.display().to_string(),
        "model": model_name,
        "dim": dim,
        "cosine_threshold": settings.cosine_threshold,
        "profile_count": profiles.len(),
        "profiles": profiles,
        "folders": folders,
        "operator_recordings_dir": eval_root.join("operator_recordings").display().to_string(),
        "operator_wav_count": total_wavs,
        "operator_wav_bytes": total_bytes,
        "last_speaker_embedding_ready": last_emb_exists,
        "cuda_available": cuda_available,
        "calibration_page_url": "/calibration",
    })
}

pub async fn voice_settings_post(Json(body): Json<Value>) -> impl IntoResponse {
    let d = data_dir();
    let mut cfg = load_voice_settings(&d);
    if let Some(th) = body.get("cosine_threshold").and_then(Value::as_f64) {
        if !(0.15..=0.90).contains(&th) {
            return (
                StatusCode::BAD_REQUEST,
                Json(
                    json!({ "ok": false, "error": "cosine_threshold must be between 0.15 and 0.90" }),
                ),
            );
        }
        cfg.cosine_threshold = (th * 100.0).round() / 100.0;
    }
    if let Some(roles) = body.get("speaker_roles").and_then(Value::as_object) {
        for (name, role_val) in roles {
            if let Some(role) = role_val.as_str() {
                let norm = role.trim().to_ascii_lowercase();
                if matches!(norm.as_str(), "owner" | "additional" | "guest") {
                    cfg.speaker_roles.insert(name.clone(), norm);
                }
            }
        }
    }
    match save_voice_settings(&d, &cfg) {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "cosine_threshold": cfg.cosine_threshold,
                "speaker_roles": cfg.speaker_roles,
            })),
        ),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err })),
        ),
    }
}

pub async fn voice_scan_folder_post(Json(body): Json<Value>) -> impl IntoResponse {
    let folder_req = body
        .get("folder")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if folder_req.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "folder path required" })),
        );
    }
    let dir = match resolve_safe_workspace_root(Some(folder_req)) {
        Ok(p) => p,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": err })),
            );
        }
    };
    let limit = body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200) as usize;
    let clips = tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(&dir) else {
            return out;
        };
        let mut paths: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("wav"))
            .collect();
        paths.sort();
        for p in paths.into_iter().take(limit) {
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if let Ok(bytes) = std::fs::read(&p) {
                match inspect_wav_bytes(&bytes) {
                    Ok(mut metrics) => {
                        metrics["filename"] = json!(name);
                        metrics["bytes"] = json!(bytes.len());
                        out.push(metrics);
                    }
                    Err(err) => {
                        out.push(json!({
                            "filename": name,
                            "bytes": bytes.len(),
                            "quality": "invalid",
                            "error": err,
                        }));
                    }
                }
            }
        }
        out
    })
    .await
    .unwrap_or_default();

    let good_count = clips.iter().filter(|c| c["quality"] == "good").count();
    let outlier_count = clips.len().saturating_sub(good_count);
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "count": clips.len(),
            "good_count": good_count,
            "outlier_count": outlier_count,
            "clips": clips,
        })),
    )
}

fn audio_verify_sock_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("buttersauce-audio-verify.sock");
        }
    }
    PathBuf::from("/tmp/buttersauce-audio-verify.sock")
}

async fn call_audio_verify_rpc(
    sock_path: &Path,
    secret: &str,
    wav_b64: &str,
    threshold: f32,
) -> Result<Value, String> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let stream = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        tokio::net::UnixStream::connect(sock_path),
    )
    .await
    .map_err(|_| "connect timeout".to_string())?
    .map_err(|e| format!("connect {}: {e}", sock_path.display()))?;
    let (r, mut w) = stream.into_split();
    let mut payload = json!({
        "secret": secret,
        "wav_b64": wav_b64,
        "threshold": threshold,
    })
    .to_string();
    payload.push('\n');
    w.write_all(payload.as_bytes())
        .await
        .map_err(|e| format!("write rpc: {e}"))?;
    w.shutdown()
        .await
        .map_err(|e| format!("shutdown rpc: {e}"))?;
    let mut reader = BufReader::new(r);
    let mut line = String::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(25),
        reader.read_line(&mut line),
    )
    .await
    .map_err(|_| "rpc response timeout".to_string())?
    .map_err(|e| format!("read rpc: {e}"))?;
    let val: Value =
        serde_json::from_str(line.trim()).map_err(|e| format!("parse rpc json: {e}"))?;
    if val.get("ok").and_then(Value::as_bool) != Some(true) {
        let msg = val
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("rpc error");
        return Err(msg.to_string());
    }
    Ok(val)
}

pub async fn voice_test_verify_post(Json(body): Json<Value>) -> impl IntoResponse {
    let t0 = Instant::now();
    let wav_b64 = body
        .get("wav_b64")
        .or_else(|| body.get("wav_base64"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if wav_b64.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "wav_b64 audio sample required" })),
        );
    }
    let bytes = match base64::engine::general_purpose::STANDARD.decode(wav_b64) {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": format!("invalid base64: {e}") })),
            );
        }
    };
    let quality = match inspect_wav_bytes(&bytes) {
        Ok(q) => q,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": e })),
            );
        }
    };
    let d = data_dir();
    let settings = load_voice_settings(&d);
    let vad_pct = quality["vad_speech_pct"].as_f64().unwrap_or(0.0);
    let rms = quality["rms"].as_f64().unwrap_or(0.0);
    let duration_s = quality["duration_s"].as_f64().unwrap_or(0.0);
    let peak = quality["peak"].as_f64().unwrap_or(0.0);
    let quality_label = quality["quality"].as_str().unwrap_or("unknown");
    let quality_ok = quality_label == "good" && vad_pct >= 10.0;

    let rpc_sock = audio_verify_sock_path();
    let secret = crate::mobile::bus_secret();
    let rpc_res = call_audio_verify_rpc(
        &rpc_sock,
        &secret,
        wav_b64,
        settings.cosine_threshold as f32,
    )
    .await;
    match rpc_res {
        Ok(mut val) => {
            if let Some(obj) = val.as_object_mut() {
                obj.insert("duration_s".into(), json!(duration_s));
                obj.insert("quality".into(), json!(quality_label));
                obj.insert("vad_speech_pct".into(), json!(vad_pct));
                obj.insert("peak".into(), json!(peak));
                obj.insert("vad_passed".into(), json!(quality_ok));
                obj.insert("rms".into(), json!(rms));
                if !obj.contains_key("latency_ms") {
                    obj.insert("latency_ms".into(), json!(t0.elapsed().as_millis() as u64));
                }
            }
            (StatusCode::OK, Json(val))
        }
        Err(err) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "ok": false,
                "verified": false,
                "error": format!("buttersauce-audio verify RPC unavailable: {err}"),
                "matched_speaker": Value::Null,
                "cosine_score": Value::Null,
                "transcript": Value::Null,
                "threshold": settings.cosine_threshold,
                "duration_s": duration_s,
                "quality": quality_label,
                "vad_speech_pct": vad_pct,
                "peak": peak,
                "vad_passed": quality_ok,
                "rms": rms,
                "latency_ms": t0.elapsed().as_millis() as u64,
            })),
        ),
    }
}

pub async fn skills_run_post(
    State(state): State<MobileState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let input = body
        .get("input")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if name.is_empty() || input.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "skill name and test input required" })),
        );
    }
    let Some(mem) = &state.memory else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": "memory store unavailable" })),
        );
    };
    let mem_clone = mem.clone();
    let name_lookup = name.clone();
    let skill = match tokio::task::spawn_blocking(move || mem_clone.top_skills(200)).await {
        Ok(Ok(list)) => list
            .into_iter()
            .find(|s| s.get("name").and_then(Value::as_str) == Some(name_lookup.as_str())),
        _ => None,
    };
    let Some(skill_obj) = skill else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("skill '{name}' not found") })),
        );
    };
    let recipe = skill_obj
        .get("recipe")
        .and_then(Value::as_str)
        .unwrap_or("");
    let t0 = Instant::now();
    let req = crate::mobile::MobileAskRequest {
        text: format!("Execute skill '{name}'.\nProcedure: {recipe}\n\nUser input: {input}"),
        image_base64: None,
        coords: None,
        device: Some("skill_run".into()),
        disable_hedge: None,
        critic_mode: None,
    };
    match crate::mobile::mobile_ask(&state, req).await {
        Ok(resp) => {
            let val = serde_json::to_value(&resp).unwrap_or_else(|_| json!({}));
            let mem_ok = mem.clone();
            let n_ok = name.clone();
            if let Err(err) =
                tokio::task::spawn_blocking(move || mem_ok.record_skill_outcome(&n_ok, true)).await
            {
                tracing::warn!(%err, "record_skill_outcome join failed");
            }
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "name": name,
                    "elapsed_ms": t0.elapsed().as_millis() as u64,
                    "reply": val.get("reply").or_else(|| val.get("text")).and_then(Value::as_str).unwrap_or(""),
                    "turn_id": val.get("turn_id"),
                })),
            )
        }
        Err(err) => {
            let mem_fail = mem.clone();
            let n_fail = name.clone();
            if let Err(err) =
                tokio::task::spawn_blocking(move || mem_fail.record_skill_outcome(&n_fail, false))
                    .await
            {
                tracing::warn!(%err, "record_skill_outcome join failed");
            }
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "ok": false, "error": format!("{err:?}") })),
            )
        }
    }
}

pub async fn skills_distill_post(Json(body): Json<Value>) -> impl IntoResponse {
    let turn_id = body
        .get("turn_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if turn_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "turn_id required" })),
        );
    }
    let tid = turn_id.clone();
    let detail = match crate::turn_log::TurnLogStore::global() {
        Some(store) => {
            let store = store.clone();
            tokio::task::spawn_blocking(move || store.turn_detail(&tid))
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
        }
        None => None,
    };
    let Some(trace) = detail else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("turn '{turn_id}' not found") })),
        );
    };
    let user_text = if trace.turn.input_text.trim().is_empty() {
        "Distilled workflow"
    } else {
        trace.turn.input_text.trim()
    };
    let reply_text = trace.turn.speech.trim();
    let tools_used: Vec<String> = trace
        .tool_calls
        .iter()
        .filter(|c| c.ok)
        .map(|c| c.tool_name.clone())
        .collect();
    let slug: String = user_text
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .take(4)
        .collect::<Vec<_>>()
        .join("-");
    let name = if slug.len() >= 3 {
        slug
    } else {
        format!("skill-{}", &turn_id[..turn_id.len().min(8)])
    };
    let tools_line = if tools_used.is_empty() {
        String::new()
    } else {
        format!("\nTools used: {}", tools_used.join(", "))
    };
    let recipe = scrub_skill_text(&format!(
        "When asked: {user_text}{tools_line}\nVerified steps: {}",
        reply_text.chars().take(400).collect::<String>()
    ));
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "source_turn_id": turn_id,
            "name": name,
            "recipe": recipe,
        })),
    )
}

pub async fn skills_export_get(State(state): State<MobileState>) -> impl IntoResponse {
    let Some(mem) = &state.memory else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": "memory store unavailable" })),
        );
    };
    let mem = mem.clone();
    match tokio::task::spawn_blocking(move || mem.top_skills(200)).await {
        Ok(Ok(skills)) => {
            let scrubbed: Vec<Value> = skills
                .into_iter()
                .map(|s| {
                    json!({
                        "name": s.get("name").and_then(Value::as_str).unwrap_or(""),
                        "recipe": scrub_skill_text(s.get("recipe").and_then(Value::as_str).unwrap_or("")),
                        "verified": s.get("verified").and_then(Value::as_bool).unwrap_or(false),
                    })
                })
                .collect();
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "format": "buttersauce-skills-pack-v1",
                    "scrubbed": true,
                    "count": scrubbed.len(),
                    "skills": scrubbed,
                })),
            )
        }
        Ok(Err(err)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err })),
        ),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": err.to_string() })),
        ),
    }
}

pub async fn skills_import_post(
    State(state): State<MobileState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    if let Some(md) = body.get("skill_md").and_then(Value::as_str) {
        let Some(mem) = &state.memory else {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "ok": false, "error": "memory store unavailable" })),
            );
        };
        let parsed = match crate::skills::parse_sandboxed_skill_md(md) {
            Ok(p) => p,
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": err })),
                );
            }
        };
        let recipe = scrub_skill_text(
            &json!({
                "format": "skill_md",
                "description": parsed.description,
                "permissions": parsed.permissions,
                "instructions": parsed.instructions,
            })
            .to_string(),
        );
        let name = parsed.name.clone();
        let m = mem.clone();
        return match tokio::task::spawn_blocking(move || {
            m.upsert_skill_verified(&name, &recipe, None, true)
        })
        .await
        {
            Ok(Ok(())) => (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "imported": 1,
                    "name": parsed.name,
                    "permissions": parsed.permissions,
                })),
            ),
            Ok(Err(err)) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": err })),
            ),
            Err(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": err.to_string() })),
            ),
        };
    }
    let items: Vec<Value> = if let Some(arr) = body.get("skills").and_then(Value::as_array) {
        arr.clone()
    } else if body.get("name").is_some() {
        vec![body]
    } else {
        return (
            StatusCode::BAD_REQUEST,
            Json(
                json!({ "ok": false, "error": "expected { skills: [...] } or single skill object" }),
            ),
        );
    };
    let Some(mem) = &state.memory else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "ok": false, "error": "memory store unavailable" })),
        );
    };
    let mut imported = 0usize;
    for item in items {
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let recipe = scrub_skill_text(
            item.get("recipe")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim(),
        );
        let verified = item
            .get("verified")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if name.len() < 3 || recipe.len() < 8 {
            continue;
        }
        let m = mem.clone();
        if matches!(
            tokio::task::spawn_blocking(
                move || m.upsert_skill_verified(&name, &recipe, None, verified)
            )
            .await,
            Ok(Ok(()))
        ) {
            imported += 1;
        }
    }
    if imported == 0 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "no valid skills found in import payload" })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "imported": imported })),
    )
}

pub async fn voice_status_get() -> impl IntoResponse {
    let d = data_dir();
    let e = eval_dir();
    let payload = tokio::task::spawn_blocking(move || collect_voice_status(&d, &e))
        .await
        .unwrap_or_else(|_| json!({ "ok": false, "error": "voice status task failed" }));
    (StatusCode::OK, Json(payload))
}

async fn resolve_ollama_stream_model(http: &reqwest::Client, ollama_base: &str) -> Option<String> {
    if let Ok(m) = std::env::var("BUTTERSAUCE_OLLAMA_MODEL") {
        let trimmed = m.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    let tags_url = format!("{ollama_base}/api/tags");
    let resp = http
        .get(&tags_url)
        .timeout(std::time::Duration::from_secs(2))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: Value = resp.json().await.ok()?;
    let names: Vec<String> = body
        .get("models")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(|m| m.get("name").and_then(Value::as_str).map(str::to_string))
        .filter(|n| {
            let low = n.to_ascii_lowercase();
            !low.contains("embed") && !low.contains("nomic") && !low.contains("bge")
        })
        .collect();
    if names.is_empty() {
        return None;
    }

    // 1. Honor explicit Ollama worker model configured in Settings (`settings_models.json`).
    let settings_path = data_dir().join("settings_models.json");
    if let Ok(raw) = std::fs::read_to_string(&settings_path) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if let Some(worker) = v
                .pointer("/roles/worker")
                .and_then(Value::as_str)
                .and_then(|s| s.strip_prefix("ollama:"))
                .filter(|m| !m.to_ascii_lowercase().contains("vl"))
            {
                if let Some(matched) = names.iter().find(|n| n.as_str() == worker) {
                    return Some(matched.clone());
                }
            }
        }
    }

    // 2. Reuse an already-warm non-VLM chat model currently resident in VRAM (0 ms cold-load penalty).
    let ps_url = format!("{ollama_base}/api/ps");
    if let Ok(ps_resp) = http
        .get(&ps_url)
        .timeout(std::time::Duration::from_millis(800))
        .send()
        .await
    {
        if ps_resp.status().is_success() {
            if let Ok(ps_body) = ps_resp.json::<Value>().await {
                if let Some(running) = ps_body.get("models").and_then(Value::as_array) {
                    for m in running {
                        if let Some(name) = m.get("name").and_then(Value::as_str) {
                            let low = name.to_ascii_lowercase();
                            if !low.contains("embed")
                                && !low.contains("nomic")
                                && !low.contains("bge")
                                && !low.contains("vl")
                            {
                                return Some(name.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    // 3. Prefer fast, responsive local models first (llama3.2 ~2 GB -> 7B/8B -> 14B).
    for preferred in [
        "llama3.2",
        "qwen2.5:7b",
        "hermes3",
        "llama3",
        "qwen2.5",
        "mistral",
    ] {
        if let Some(found) = names.iter().find(|n| {
            let low = n.to_ascii_lowercase();
            low.contains(preferred) && !low.contains("vl")
        }) {
            return Some(found.clone());
        }
    }
    names.into_iter().next()
}

fn prompt_needs_hive_tools(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    [
        "screen",
        "camera",
        "webcam",
        "see ",
        "look at",
        "describe what",
        "open ",
        "launch ",
        "run ",
        "write ",
        "create ",
        "edit ",
        "save ",
        "fix ",
        "build ",
        "test ",
        "read ",
        "check ",
        "desktop",
        "downloads",
        "documents",
        "folder",
        "mini game",
        "game",
        "cargo",
        "git ",
        "diff",
        "sandbox",
        "audit",
        "memory",
        "remember",
        "skill",
        "phone",
        "pair ",
        "gpu",
        "cpu",
        "vram",
        "local",
        "weather",
        "map",
        "sky",
        "nearby",
        "search ",
        "find ",
    ]
    .iter()
    .any(|kw| low.contains(kw))
}

/// Streaming SSE Ask endpoint: emits real `stage`, `token`, and `done` events so Assistant
/// never sits on an opaque blank bubble while a turn runs.
pub async fn ask_stream_post(
    State(state): State<MobileState>,
    Json(body): Json<Value>,
) -> Sse<impl futures::Stream<Item = Result<Event, Infallible>>> {
    let mut text = body
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let attached_files: Vec<String> = body
        .get("files")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .take(6)
                .collect()
        })
        .unwrap_or_default();
    let inline_files: Vec<(String, String)> = body
        .get("inline_files")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let name = item.get("name").and_then(Value::as_str)?.trim().to_string();
                    let content = item.get("content").and_then(Value::as_str)?.to_string();
                    if name.is_empty() || content.is_empty() {
                        return None;
                    }
                    Some((name, content.chars().take(16_000).collect()))
                })
                .take(6)
                .collect()
        })
        .unwrap_or_default();
    let folders: Vec<String> = body
        .get("folders")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .take(4)
                .collect()
        })
        .unwrap_or_default();
    let attach_errors = body
        .get("attach_errors")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if text.is_empty() && (!attached_files.is_empty() || !inline_files.is_empty()) {
        text = "Inspect and summarize the attached file(s).".to_string();
    }

    let (tx, rx) = tokio::sync::mpsc::channel::<Event>(32);

    tokio::spawn(async move {
        if text.is_empty() {
            if tx
                .send(
                    Event::default()
                        .event("error")
                        .data(json!({"error": "prompt text required"}).to_string()),
                )
                .await
                .is_err()
            {
                tracing::debug!("ask_stream receiver dropped before error event");
            }
            return;
        }
        let mut prompt = text.clone();
        let total_attached = attached_files.len() + inline_files.len();
        if total_attached > 0 {
            if tx
                .send(
                    Event::default()
                        .event("stage")
                        .data(json!({"stage": "context", "detail": format!("Reading {total_attached} attached file(s)…")}).to_string()),
                )
                .await
                .is_err()
            {
                return;
            }
            let mut ctx_blocks = Vec::new();
            if !attached_files.is_empty() {
                if let Ok(root) = resolve_safe_workspace_root(None) {
                    for rel in &attached_files {
                        if rel.contains("..") {
                            continue;
                        }
                        let full = root.join(rel);
                        if let Ok(canon) = std::fs::canonicalize(&full) {
                            if canon.starts_with(&root) {
                                if let Ok(content) = std::fs::read_to_string(&canon) {
                                    let snippet: String = content.chars().take(6000).collect();
                                    ctx_blocks.push(format!("--- @{rel} ---\n{snippet}"));
                                }
                            }
                        }
                    }
                }
            }
            for (name, content) in &inline_files {
                ctx_blocks.push(format!("--- [PC File: {name}] ---\n{content}"));
            }
            if !ctx_blocks.is_empty() {
                prompt = format!(
                    "{}\n\n[Attached File Context]\n{}",
                    text,
                    ctx_blocks.join("\n\n")
                );
            }
        }
        if !folders.is_empty() {
            let mut folder_blocks = Vec::new();
            for folder in &folders {
                let listed = crate::engine::desk_list_for_context(folder);
                folder_blocks.push(format!("--- @Folder {folder} ---\n{listed}"));
            }
            prompt = format!(
                "{prompt}\n\n[Attached Folder Context]\n{}",
                folder_blocks.join("\n\n")
            );
        }
        if attach_errors {
            let diagnostics = crate::engine::latest_diagnostics_for_context();
            prompt = format!("{prompt}\n\n[@Errors]\n{diagnostics}");
        }

        // Route vision/tool/desktop/workspace actions through full Hive OODA (`mobile_ask`) so
        // `vision_look`, `workspace_write`, `desktop_open`, and all 12 models in ProviderPool run!
        let mut streamed_ok = false;
        if !prompt_needs_hive_tools(&text) {
            if tx
                .send(
                    Event::default()
                        .event("stage")
                        .data(json!({"stage": "streaming", "detail": "Streaming live tokens from local Ollama…"}).to_string()),
                )
                .await
                .is_err()
            {
                return;
            }

            // True incremental upstream token streaming via local Ollama `/api/chat` (`stream: true`).
            // Dropping `tx` when the user clicks Stop drops `resp` immediately and cancels generation upstream.
            let ollama_base = std::env::var("OLLAMA_HOST")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "http://127.0.0.1:11434".to_string());
            let ollama_base = ollama_base.trim_end_matches('/').to_string();
            let client = reqwest::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(3))
                .build();
            if let Ok(http) = client {
                let chosen_model = resolve_ollama_stream_model(&http, &ollama_base).await;
                if let Some(model_name) = chosen_model {
                    let t_start = Instant::now();
                    let chat_url = format!("{ollama_base}/api/chat");
                    let body_req = json!({
                        "model": model_name,
                        "stream": true,
                        "keep_alive": "10m",
                        "messages": [
                            {
                                "role": "system",
                                "content": "You are BUTTERSAUCE, a concise, accurate Linux workstation assistant. Answer directly using any attached workspace file context."
                            },
                            {
                                "role": "user",
                                "content": prompt
                            }
                        ]
                    });
                    if let Ok(mut resp) = http.post(&chat_url).json(&body_req).send().await {
                        if resp.status().is_success() {
                            let mut line_buf = String::new();
                            let mut full_reply = String::new();
                            let mut first_token_ms: Option<u64> = None;
                            let mut delta_count: u64 = 0;
                            let mut upstream_done = false;
                            while let Ok(Some(bytes)) = resp.chunk().await {
                                line_buf.push_str(&String::from_utf8_lossy(&bytes));
                                while let Some(nl) = line_buf.find('\n') {
                                    let raw_line: String = line_buf.drain(..=nl).collect();
                                    let trimmed = raw_line.trim();
                                    if trimmed.is_empty() {
                                        continue;
                                    }
                                    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                                        continue;
                                    };
                                    if let Some(piece) = val
                                        .get("message")
                                        .and_then(|m| m.get("content"))
                                        .and_then(Value::as_str)
                                    {
                                        if !piece.is_empty() {
                                            if first_token_ms.is_none() {
                                                first_token_ms =
                                                    Some(t_start.elapsed().as_millis() as u64);
                                            }
                                            delta_count += 1;
                                            full_reply.push_str(piece);
                                            if tx
                                                .send(
                                                    Event::default()
                                                        .event("token")
                                                        .data(json!({"delta": piece}).to_string()),
                                                )
                                                .await
                                                .is_err()
                                            {
                                                // Client disconnected / clicked Stop -> drop `resp` to cancel Ollama upstream!
                                                return;
                                            }
                                        }
                                    }
                                    if val.get("done").and_then(Value::as_bool) == Some(true) {
                                        upstream_done = true;
                                        break;
                                    }
                                }
                                if upstream_done {
                                    break;
                                }
                            }
                            if upstream_done && !full_reply.trim().is_empty() {
                                streamed_ok = true;
                                let elapsed_ms = t_start.elapsed().as_millis() as u64;
                                let turn_id = uuid::Uuid::new_v4().to_string();
                                if let Some(store) = crate::turn_log::TurnLogStore::global() {
                                    let rec = crate::turn_log::TurnRecord {
                                        turn_id: turn_id.clone(),
                                        ts: jiff::Timestamp::now().to_string(),
                                        source: "deck_stream".into(),
                                        input_text: text.clone(),
                                        task_class: "chat_stream".into(),
                                        route: "ollama_stream".into(),
                                        fast_path: true,
                                        role_model: model_name.clone(),
                                        family: "ollama".into(),
                                        verifier_type: "none".into(),
                                        verifier_passed: true,
                                        escalated: false,
                                        cost_usd: 0.0,
                                        elapsed_ms,
                                        speech: full_reply.clone(),
                                    };
                                    if let Err(err) = store.record(&rec) {
                                        tracing::warn!(%err, "failed to persist streamed turn record");
                                    }
                                }
                                let done_payload = json!({
                                    "ok": true,
                                    "done": true,
                                    "streamed_upstream": true,
                                    "turn_id": turn_id,
                                    "model": model_name,
                                    "route": "ollama_stream",
                                    "delta_count": delta_count,
                                    "first_token_ms": first_token_ms,
                                    "elapsed_ms": elapsed_ms,
                                    "reply": full_reply,
                                    "speech": full_reply,
                                    "text": full_reply,
                                });
                                if tx
                                    .send(
                                        Event::default()
                                            .event("done")
                                            .data(done_payload.to_string()),
                                    )
                                    .await
                                    .is_err()
                                {
                                    tracing::debug!(
                                        "ask_stream receiver dropped before done event"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        if streamed_ok {
            return;
        }

        if tx
            .send(
                Event::default()
                    .event("stage")
                    .data(json!({"stage": "thinking", "detail": "Routing turn through Hive OODA engine…"}).to_string()),
            )
            .await
            .is_err()
        {
            return;
        }

        let req = crate::mobile::MobileAskRequest {
            text: prompt,
            image_base64: None,
            coords: None,
            device: Some("deck_stream".into()),
            disable_hedge: None,
            critic_mode: None,
        };
        match crate::mobile::mobile_ask(&state, req).await {
            Ok(resp) => {
                let mut resp_val = serde_json::to_value(&resp).unwrap_or_else(|_| json!({}));
                let reply = ["reply", "text", "speech"]
                    .iter()
                    .filter_map(|k| resp_val.get(*k).and_then(Value::as_str))
                    .find(|s| !s.trim().is_empty())
                    .unwrap_or("")
                    .to_string();
                let chars: Vec<char> = reply.chars().collect();
                for chunk in chars.chunks(16) {
                    let piece: String = chunk.iter().collect();
                    if tx
                        .send(
                            Event::default()
                                .event("token")
                                .data(json!({"delta": piece}).to_string()),
                        )
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                if let Some(obj) = resp_val.as_object_mut() {
                    obj.insert("done".into(), json!(true));
                    obj.insert("reply".into(), json!(reply));
                }
                if tx
                    .send(Event::default().event("done").data(resp_val.to_string()))
                    .await
                    .is_err()
                {
                    tracing::debug!("ask_stream receiver dropped before done event");
                }
            }
            Err(err) => {
                let detail = format!("{err:?}");
                if tx
                    .send(
                        Event::default()
                            .event("error")
                            .data(json!({"error": detail}).to_string()),
                    )
                    .await
                    .is_err()
                {
                    tracing::debug!("ask_stream receiver dropped before error event");
                }
            }
        }
    });

    let stream = futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|ev| (Ok::<_, Infallible>(ev), rx))
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_pcm_wav(sample_rate: u32, samples: &[i16]) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // mono
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for &s in samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    #[test]
    fn workspace_root_blocks_traversal_and_reads_real_voiceprints_schema_and_both_wav_folders() {
        assert!(resolve_safe_workspace_root(Some("../../../etc")).is_err());

        let tmp =
            std::env::temp_dir().join(format!("buttersauce-ide-api-{}", uuid::Uuid::new_v4()));
        let rec_dir = tmp.join("operator_recordings");
        let cmd_dir = tmp.join("commands");
        std::fs::create_dir_all(&rec_dir).expect("mkdir rec");
        std::fs::create_dir_all(&cmd_dir).expect("mkdir cmd");
        std::fs::write(
            tmp.join("voiceprints.json"),
            r#"{"dim":192,"model":"speechbrain/spkrec-ecapa-voxceleb","version":1,"speakers":{"Frederico":{"samples":[[0.1,0.2],[0.3,0.4]]},"Julia":{"samples":[[0.5,0.6]]}}}"#,
        )
        .expect("write vp");
        let good_samples: Vec<i16> = (0..16000)
            .map(|i| if i % 40 < 20 { 6000 } else { -6000 })
            .collect();
        std::fs::write(
            rec_dir.join("cmd_001.wav"),
            make_pcm_wav(16000, &good_samples),
        )
        .expect("write wav");
        std::fs::write(
            cmd_dir.join("cmd_002.wav"),
            make_pcm_wav(16000, &good_samples),
        )
        .expect("write wav2");

        let status = collect_voice_status(&tmp, &tmp);
        assert_eq!(status["ok"], true);
        assert_eq!(status["dim"], 192);
        assert_eq!(status["profile_count"], 2);
        assert_eq!(status["operator_wav_count"], 2);
        assert_eq!(status["folders"].as_array().unwrap().len(), 2);

        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn skill_scrubber_and_wav_quality_inspector_catch_secrets_and_bad_audio() {
        let scrubbed = scrub_skill_text("Use key sk-test12345 and ghp_abc999 and AIzaSyTestKey");
        assert!(!scrubbed.contains("sk-test12345"));
        assert!(!scrubbed.contains("ghp_abc999"));
        assert!(!scrubbed.contains("AIzaSyTestKey"));
        assert!(scrubbed.contains("[REDACTED]"));

        assert!(inspect_wav_bytes(b"not-a-wav").is_err());
        let short_wav = make_pcm_wav(16000, &[1000i16; 1000]);
        assert_eq!(
            inspect_wav_bytes(&short_wav).unwrap()["quality"],
            "too_short"
        );
        let clipped_wav = make_pcm_wav(16000, &[i16::MAX; 16000]);
        assert_eq!(
            inspect_wav_bytes(&clipped_wav).unwrap()["quality"],
            "clipped"
        );
        let silent_wav = make_pcm_wav(16000, &[0i16; 16000]);
        assert_eq!(
            inspect_wav_bytes(&silent_wav).unwrap()["quality"],
            "low_energy"
        );
        let good_samples: Vec<i16> = (0..16000)
            .map(|i| if i % 40 < 20 { 6000 } else { -6000 })
            .collect();
        let good_wav = make_pcm_wav(16000, &good_samples);
        let good_res = inspect_wav_bytes(&good_wav).unwrap();
        assert_eq!(good_res["quality"], "good");
        assert!(good_res["vad_speech_pct"].as_f64().unwrap() > 80.0);
    }

    #[tokio::test]
    async fn voice_endpoints_reject_bad_threshold_and_path_traversal_with_400() {
        let bad_th = voice_settings_post(Json(json!({ "cosine_threshold": 0.99 })))
            .await
            .into_response();
        assert_eq!(bad_th.status(), StatusCode::BAD_REQUEST);

        let bad_dir = voice_scan_folder_post(Json(json!({ "folder": "../../../etc" })))
            .await
            .into_response();
        assert_eq!(bad_dir.status(), StatusCode::BAD_REQUEST);

        let bad_wav = voice_test_verify_post(Json(json!({ "wav_b64": "not-valid-b64!!!" })))
            .await
            .into_response();
        assert_eq!(bad_wav.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn action_prompts_route_through_hive_tools() {
        assert!(prompt_needs_hive_tools(
            "I wrote a mini game on my Desktop, find it and run it for me."
        ));
        assert!(prompt_needs_hive_tools(
            "Create a tiny Python script that prints sum of squares 1..10, run it, fix any error, and verify the output is 385."
        ));
        assert!(!prompt_needs_hive_tools("hello there"));
    }
}
