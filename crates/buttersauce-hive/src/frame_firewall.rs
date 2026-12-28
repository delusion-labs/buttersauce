//! Single outbound HTTP client for vision / screen-frame traffic.
//! Vision modules must not construct `reqwest::Client` themselves.

use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static VISION_HTTP: OnceLock<reqwest::Client> = OnceLock::new();

/// Process-wide vision HTTP client. Timeouts are applied per request.
pub fn vision_http_client() -> Result<&'static reqwest::Client, String> {
    if let Some(client) = VISION_HTTP.get() {
        return Ok(client);
    }
    let built = reqwest::Client::builder()
        .timeout(Duration::from_secs(45))
        .build()
        .map_err(|e| format!("vision http client: {e}"))?;
    Ok(VISION_HTTP.get_or_init(|| built))
}

pub fn gemini_generate_url(model: &str) -> String {
    let base = std::env::var("BUTTERSAUCE_GEMINI_BASE")
        .unwrap_or_else(|_| "https://generativelanguage.googleapis.com".into());
    let base = base.trim_end_matches('/');
    format!("{base}/v1beta/models/{model}:generateContent")
}

pub fn nim_chat_url() -> String {
    let base = std::env::var("NVIDIA_NIM_BASE")
        .unwrap_or_else(|_| "https://integrate.api.nvidia.com/v1".into());
    format!("{}/chat/completions", base.trim_end_matches('/'))
}

pub fn openrouter_chat_url() -> String {
    let base = std::env::var("BUTTERSAUCE_OPENROUTER_BASE")
        .unwrap_or_else(|_| "https://openrouter.ai/api/v1".into());
    format!("{}/chat/completions", base.trim_end_matches('/'))
}

pub fn ollama_chat_url() -> String {
    let base = std::env::var("OLLAMA_API_BASE").unwrap_or_else(|_| "http://127.0.0.1:11434".into());
    let base = base.trim_end_matches("/v1").trim_end_matches('/');
    format!("{base}/api/chat")
}

pub fn ledger_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("buttersauce-vision.ledger");
        }
    }
    PathBuf::from("/tmp/buttersauce-vision.ledger")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Append-only meta ledger. Never writes pixels.
pub fn append_ledger(kind: &str, provider: &str, bytes: usize, class: &str, window_id: &str) {
    let line = serde_json::json!({
        "time_ms": now_ms(),
        "kind": kind,
        "provider": provider,
        "bytes": bytes,
        "window_class": class,
        "window_id": window_id,
        "image": false,
    });
    let path = ledger_path();
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        Ok(mut file) => {
            if let Err(err) = writeln!(file, "{line}") {
                tracing::warn!(%err, path = %path.display(), "vision ledger write failed");
            }
        }
        Err(err) => tracing::warn!(%err, path = %path.display(), "vision ledger open failed"),
    }
}

/// Five local warmup probes. Request bodies carry no image.
pub async fn warmup_local_vision() {
    let Ok(client) = vision_http_client() else {
        tracing::warn!("vision warmup skipped: http client unavailable");
        return;
    };
    let vlm =
        std::env::var("BUTTERSAUCE_LOCAL_VISION_MODEL").unwrap_or_else(|_| "qwen2.5vl:3b".into());
    for i in 0..5 {
        let body = serde_json::json!({
            "model": vlm,
            "stream": false,
            "keep_alive": "5m",
            "options": { "num_predict": 1, "temperature": 0.0 },
            "messages": [{ "role": "user", "content": format!("warmup probe {i}") }],
        });
        let bytes = serde_json::to_vec(&body).map(|v| v.len()).unwrap_or(0);
        append_ledger("warmup", "ollama", bytes, "none", "");
        tracing::info!(probe = i, bytes, image = false, "vision warmup probe");
        if let Err(err) = client
            .post(ollama_chat_url())
            .timeout(Duration::from_secs(20))
            .json(&body)
            .send()
            .await
        {
            tracing::warn!(probe = i, %err, "vision warmup probe failed");
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn vision_sources_do_not_construct_reqwest_client() {
        let sources = [
            include_str!("hive_api/vision.rs"),
            include_str!("vision.rs"),
            include_str!("screen_session.rs"),
        ];
        for src in sources {
            assert!(
                !src.contains("Client::builder") && !src.contains("Client::new("),
                "vision source constructs reqwest Client"
            );
        }
        let tools = include_str!("engine/tools.rs");
        assert!(
            !tools.contains("reqwest::Client::builder") && !tools.contains("reqwest::Client::new"),
            "tools.rs constructs reqwest Client"
        );
    }
}
