//! OpenAI-compatible chat, tool-calling, SSE streaming, embeddings, and cost/token helpers.

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tracing::warn;

const LOCAL_COLD_LOAD_BUDGET_MS: u64 = 45_000;
const LOCAL_MAX_TIMEOUT_MS: u64 = 90_000;
const GPU_THROTTLE_WAIT_MS: u64 = 20_000;
const GPU_THROTTLE_POLL_MS: u64 = 200;

static WARMED_LOCAL_MODELS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
static LOCAL_WARMUP_STATUS: OnceLock<Mutex<(String, Option<String>)>> = OnceLock::new();

fn warmed_models() -> &'static Mutex<HashSet<String>> {
    WARMED_LOCAL_MODELS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn warmup_status_cell() -> &'static Mutex<(String, Option<String>)> {
    LOCAL_WARMUP_STATUS.get_or_init(|| Mutex::new(("idle".to_string(), None)))
}

fn is_local_model_warm(model: &str) -> bool {
    match warmed_models().lock() {
        Ok(guard) => guard.contains(model),
        Err(poisoned) => poisoned.into_inner().contains(model),
    }
}

pub fn mark_local_model_warming(model: &str) {
    match warmup_status_cell().lock() {
        Ok(mut guard) => *guard = ("warming".to_string(), Some(model.to_string())),
        Err(poisoned) => *poisoned.into_inner() = ("warming".to_string(), Some(model.to_string())),
    }
}

pub fn mark_local_model_ready(model: &str) {
    match warmed_models().lock() {
        Ok(mut guard) => {
            guard.insert(model.to_string());
        }
        Err(poisoned) => {
            poisoned.into_inner().insert(model.to_string());
        }
    }
    match warmup_status_cell().lock() {
        Ok(mut guard) => *guard = ("ready".to_string(), Some(model.to_string())),
        Err(poisoned) => *poisoned.into_inner() = ("ready".to_string(), Some(model.to_string())),
    }
}

pub fn local_warmup_status() -> Value {
    let (state, model) = match warmup_status_cell().lock() {
        Ok(guard) => guard.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    };
    json!({
        "state": state,
        "model": model,
    })
}

use super::{
    admit_local_inference, ollama_keep_alive_for_world, ChatResult, ProviderEndpoint, ProviderPool,
    Tier,
};

tokio::task_local! {
    pub static HEDGE_OVERRIDE: Option<bool>;
    pub static CURRENT_TURN_ID: String;
}

#[derive(Debug, Clone)]
pub struct ModelCallAttempt {
    pub provider: String,
    pub model: String,
    pub error: String,
    pub duration_ms: u64,
}

async fn persist_failed_attempts_if_turn_active(attempts: &[ModelCallAttempt]) {
    if attempts.is_empty() {
        return;
    }
    let Ok(turn_id) = CURRENT_TURN_ID.try_with(Clone::clone) else {
        return;
    };
    let Some(store) = crate::turn_log::TurnLogStore::global() else {
        return;
    };
    for (idx, att) in attempts.iter().enumerate() {
        let store = std::sync::Arc::clone(store);
        let rec = crate::turn_log::ModelCallRecord {
            turn_id: turn_id.clone(),
            ts: jiff::Timestamp::now().to_string(),
            role: "worker_tool_step".to_string(),
            provider: att.provider.clone(),
            model: att.model.clone(),
            family: "unknown".to_string(),
            purpose: format!("failed_attempt_{idx}"),
            ok: false,
            error: att.error.clone(),
            duration_ms: att.duration_ms,
            ttft_ms: att.duration_ms,
            prompt_tokens: 0,
            completion_tokens: 0,
            reasoning_tokens: 0,
        };
        if let Err(err) = tokio::task::spawn_blocking(move || store.record_model_call(&rec)).await {
            warn!(%turn_id, %err, "failed persisting failed tool attempt to model_calls");
        }
    }
}

fn bench_mode_env() -> bool {
    matches!(
        std::env::var("BUTTERSAUCE_BENCH_MODE").ok().as_deref(),
        Some("1") | Some("true") | Some("yes")
    )
}

fn chaos_429_env() -> String {
    match std::env::var("BUTTERSAUCE_CHAOS_429") {
        Ok(v) => v,
        Err(std::env::VarError::NotPresent) => String::new(),
        Err(err) => {
            warn!(%err, "invalid BUTTERSAUCE_CHAOS_429 env var");
            String::new()
        }
    }
}

fn extract_token_usage(
    parsed: &Value,
    prompt_chars: usize,
    completion_chars: usize,
) -> (u32, u32, u32) {
    let usage = &parsed["usage"];
    let prompt_tokens = usage["prompt_tokens"]
        .as_u64()
        .map(|v| v as u32)
        .filter(|&v| v > 0)
        .unwrap_or_else(|| (prompt_chars / 4).max(1) as u32);
    let completion_tokens = usage["completion_tokens"]
        .as_u64()
        .map(|v| v as u32)
        .filter(|&v| v > 0)
        .unwrap_or_else(|| (completion_chars / 4).max(1) as u32);
    let reasoning_tokens = usage["completion_tokens_details"]["reasoning_tokens"]
        .as_u64()
        .or_else(|| usage["reasoning_tokens"].as_u64())
        .unwrap_or(0) as u32;
    (prompt_tokens, completion_tokens, reasoning_tokens)
}

/// Estimate USD cost for a completion using `models.toml` rates (zero for local Ollama).
pub fn estimate_cost_usd(
    model: &str,
    prompt_tokens: u32,
    completion_tokens: u32,
    cfg: Option<&crate::hive::config::ModelsConfig>,
) -> f64 {
    if let Some(prof) =
        cfg.and_then(|c| c.models.iter().find(|m| m.model == model || m.id == model))
    {
        if prof.local_gpu {
            return 0.0;
        }
        if prof.cost_per_1m_in_usd > 0.0 || prof.cost_per_1m_out_usd > 0.0 {
            return (f64::from(prompt_tokens) / 1_000_000.0) * prof.cost_per_1m_in_usd
                + (f64::from(completion_tokens) / 1_000_000.0) * prof.cost_per_1m_out_usd;
        }
    }
    let lower = model.to_ascii_lowercase();
    let (in_per_1m, out_per_1m) = if lower.contains("llama3.2")
        || lower.contains("qwen2.5")
        || lower.contains("hermes3")
        || lower.contains("nomic-embed")
        || lower.contains("nemotron")
    {
        (0.0, 0.0)
    } else if lower.contains("gpt-oss-20b") {
        (0.075, 0.30)
    } else if lower.contains("gpt-oss-120b") {
        (0.15, 0.60)
    } else if lower.contains("haiku") {
        (0.80, 4.00)
    } else if lower.contains("sonnet") {
        (3.00, 15.00)
    } else if lower.contains("gpt-4o") {
        (2.50, 10.00)
    } else if lower.contains("gemini") && lower.contains("flash") {
        (0.15, 0.60)
    } else if lower.contains("gemini") && lower.contains("pro") {
        (1.25, 10.00)
    } else {
        (0.20, 0.60)
    };
    (f64::from(prompt_tokens) / 1_000_000.0) * in_per_1m
        + (f64::from(completion_tokens) / 1_000_000.0) * out_per_1m
}

fn apply_nim_non_thinking(ep: &ProviderEndpoint, body: &mut Value) {
    if ep.base_url.contains("integrate.api.nvidia.com")
        && (ep.model.contains("nemotron-3.5-lightning")
            || ep.model.contains("nemotron-3.5-bolt")
            || ep.model.contains("nemotron-3.5-super")
            || ep.model.contains("nemotron-3-ultra")
            || ep.model.contains("nemotron-3-nano"))
    {
        body["chat_template_kwargs"] = json!({"enable_thinking": false});
    }
    if ep.base_url.contains("api.groq.com") && ep.model.contains("gpt-oss") {
        body["reasoning_effort"] = json!("low");
    }
}

fn attach_openrouter_headers(
    ep: &ProviderEndpoint,
    req: reqwest::RequestBuilder,
) -> reqwest::RequestBuilder {
    if ep.name.starts_with("openrouter") {
        req.header("HTTP-Referer", "https://localhost/buttersauce")
            .header("X-Title", "BUTTERSAUCE")
    } else {
        req
    }
}

fn provider_timeout(ep: &ProviderEndpoint) -> Duration {
    let ms = if ep.is_local_gpu {
        ep.timeout_ms.clamp(15_000, 60_000)
    } else if ep.name.starts_with("groq") {
        ep.timeout_ms.clamp(6_000, 10_000)
    } else if ep.tier == Tier::FastVoice {
        ep.timeout_ms.clamp(8_000, 14_000)
    } else {
        ep.timeout_ms.clamp(10_000, 18_000)
    };
    Duration::from_millis(ms)
}

pub(super) fn qwen14_fits_sample(free_mb: u32, used_mb: u32, total_mb: u32) -> bool {
    const QWEN14_MB: u32 = 9_500;
    const FLOOR_MB: u32 = 1_536;
    let resident = total_mb >= 12_000 && used_mb >= 8_500;
    if resident {
        free_mb >= FLOOR_MB
    } else {
        free_mb >= QWEN14_MB + FLOOR_MB
    }
}

fn qwen14_fits_gpu() -> bool {
    let gpu = crate::world::sample_gpu_sync();
    qwen14_fits_sample(gpu.mem_free_mb, gpu.mem_used_mb, gpu.mem_total_mb)
}

fn prioritize_tool_candidates(needs_tools: bool, list: &mut Vec<std::sync::Arc<ProviderEndpoint>>) {
    if !needs_tools {
        return;
    }
    let qwen_ok = qwen14_fits_gpu();
    list.retain(|e| !(e.model.contains("qwen2.5:14b") && !qwen_ok));
    list.sort_by_key(|e| {
        if e.model.contains("qwen2.5:14b") && qwen_ok {
            0u16
        } else if e.is_local_gpu {
            10u16 + u16::from(e.priority)
        } else {
            200u16 + u16::from(e.priority)
        }
    });
}

/// Separates cold local Ollama model-load budget from warm active generation timeout.
fn effective_provider_timeout(ep: &ProviderEndpoint) -> Duration {
    let base = provider_timeout(ep);
    if ep.is_local_gpu && !is_local_model_warm(&ep.model) {
        let cold_ms = base
            .as_millis()
            .saturating_add(u128::from(LOCAL_COLD_LOAD_BUDGET_MS))
            .min(u128::from(LOCAL_MAX_TIMEOUT_MS)) as u64;
        Duration::from_millis(cold_ms)
    } else {
        base
    }
}

/// Normalize chat messages for OpenAI-compatible & Ollama `/v1/chat/completions` tool follow-up turns.
fn normalize_tool_messages_for_endpoint(ep: &ProviderEndpoint, messages: &[Value]) -> Vec<Value> {
    if !ep.is_local_gpu {
        return messages.to_vec();
    }
    messages
        .iter()
        .map(|msg| {
            let mut m = msg.clone();
            if let Some(obj) = m.as_object_mut() {
                let role = obj
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if role == "assistant" {
                    if let Some(tcs) = obj.get_mut("tool_calls").and_then(Value::as_array_mut) {
                        for tc in tcs.iter_mut() {
                            if let Some(func) =
                                tc.get_mut("function").and_then(Value::as_object_mut)
                            {
                                if let Some(args) = func.get("arguments") {
                                    if !args.is_string() {
                                        let serialized = match serde_json::to_string(args) {
                                            Ok(s) => s,
                                            Err(err) => {
                                                warn!(%err, "failed to serialize assistant tool_call arguments");
                                                "{}".to_string()
                                            }
                                        };
                                        func.insert("arguments".into(), Value::String(serialized));
                                    }
                                } else {
                                    func.insert("arguments".into(), Value::String("{}".into()));
                                }
                            }
                        }
                    }
                    if obj.get("content").is_none_or(Value::is_null) {
                        obj.insert("content".into(), Value::String(String::new()));
                    }
                } else if role == "tool" {
                    if let Some(content) = obj.get("content") {
                        if !content.is_string() {
                            let serialized = match serde_json::to_string(content) {
                                Ok(s) => s,
                                Err(err) => {
                                    warn!(%err, "failed to serialize tool message content");
                                    String::new()
                                }
                            };
                            obj.insert("content".into(), Value::String(serialized));
                        }
                    } else {
                        obj.insert("content".into(), Value::String(String::new()));
                    }
                }
            }
            m
        })
        .collect()
}

fn is_anthropic_endpoint(ep: &ProviderEndpoint) -> bool {
    let name_low = ep.name.to_ascii_lowercase();
    let base_low = ep.base_url.to_ascii_lowercase();
    name_low.contains("anthropic") || base_low.contains("anthropic.com")
}

/// Anthropic `2026-10-21` rejects `temperature`, `top_p`, and `top_k` with HTTP 400
/// even at default values. Strip them before dispatch on Anthropic endpoints.
pub(super) fn sanitize_anthropic_2026_body(ep: &ProviderEndpoint, body: &mut Value) {
    if is_anthropic_endpoint(ep) {
        if let Some(obj) = body.as_object_mut() {
            obj.remove("temperature");
            obj.remove("top_p");
            obj.remove("top_k");
        }
    }
}

fn attach_anthropic_headers(
    ep: &ProviderEndpoint,
    req: reqwest::RequestBuilder,
) -> reqwest::RequestBuilder {
    if is_anthropic_endpoint(ep) {
        req.header("anthropic-version", "2026-10-21")
    } else {
        req
    }
}

pub(super) fn build_tool_chat_body(
    ep: &ProviderEndpoint,
    messages: &[Value],
    tools: &[Value],
    max_tokens: u32,
    tool_choice: &str,
    throttled: bool,
) -> Value {
    let normalized_messages = normalize_tool_messages_for_endpoint(ep, messages);
    let mut body = json!({
        "model": ep.model,
        "messages": normalized_messages,
        "temperature": 0.15,
        "max_tokens": max_tokens,
        "stream": false,
    });
    apply_nim_non_thinking(ep, &mut body);
    sanitize_anthropic_2026_body(ep, &mut body);
    if !tools.is_empty() {
        body["tools"] = json!(tools);
        body["tool_choice"] = json!(tool_choice);
    }
    if ep.is_local_gpu {
        body["keep_alive"] = ollama_keep_alive_for_world(throttled, false);
        body["options"] = json!({"num_gpu": 99, "num_ctx": 8192});
    }
    body
}

async fn send_tool_chat_once(
    client: &reqwest::Client,
    ep: &ProviderEndpoint,
    messages: &[Value],
    tools: &[Value],
    max_tokens: u32,
    tool_choice: &str,
    throttled: bool,
) -> Result<ToolChatOutcome, String> {
    if !tools.is_empty() && !ep.supports_tools() {
        return Err(format!("tools_unsupported:{}", ep.model));
    }
    let _rate_slot = ep.acquire_rate_slot().await;
    let _local_permit = if ep.is_local_gpu {
        Some(admit_local_inference(client, &ep.base_url, &ep.model).await?)
    } else {
        None
    };
    let start = Instant::now();
    ep.total_requests.fetch_add(1, Ordering::Relaxed);
    let mut body = build_tool_chat_body(ep, messages, tools, max_tokens, tool_choice, throttled);
    let url = format!("{}/chat/completions", ep.base_url);
    let was_cold = ep.is_local_gpu && !is_local_model_warm(&ep.model);
    if was_cold {
        mark_local_model_warming(&ep.model);
    }
    let timeout = effective_provider_timeout(ep);
    let mut req = attach_openrouter_headers(ep, client.post(&url).timeout(timeout).json(&body));
    if let Some(key) = &ep.api_key {
        req = req.bearer_auth(key);
    }
    let resp = req.send().await.map_err(|e| {
        ep.trigger_cooldown(15);
        let elapsed = start.elapsed().as_millis();
        let phase = if was_cold { "cold_load+gen" } else { "warm_gen" };
        warn!(provider = %ep.name, model = %ep.model, phase, elapsed_ms = elapsed, %e, "tool chat request failed");
        if e.is_timeout() {
            format!("timeout after {elapsed}ms ({phase} budget={}ms)", timeout.as_millis())
        } else {
            e.to_string()
        }
    })?;
    if ep.is_local_gpu && resp.status().is_success() {
        mark_local_model_ready(&ep.model);
    }
    let resp = if !resp.status().is_success()
        && resp.status().as_u16() == 400
        && tool_choice != "auto"
        && !tools.is_empty()
    {
        body["tool_choice"] = json!("auto");
        let mut retry_req =
            attach_openrouter_headers(ep, client.post(&url).timeout(timeout).json(&body));
        if let Some(key) = &ep.api_key {
            retry_req = retry_req.bearer_auth(key);
        }
        retry_req.send().await.map_err(|e| {
            ep.trigger_cooldown(15);
            e.to_string()
        })?
    } else {
        resp
    };
    if !resp.status().is_success() {
        let st = resp.status().as_u16();
        let err_body = match resp.text().await {
            Ok(txt) => txt,
            Err(read_err) => format!("<unreadable body: {read_err}>"),
        };
        let snippet: String = err_body.chars().take(240).collect();
        warn!(
            provider = %ep.name,
            model = %ep.model,
            status = st,
            body = %snippet,
            "tool chat endpoint returned HTTP error"
        );
        if st == 400
            && err_body
                .to_ascii_lowercase()
                .contains("does not support tools")
        {
            ep.disable_tools();
            return Err(format!("tools_unsupported:{}", ep.model));
        }
        ep.trigger_http_cooldown(st);
        return Err(format!("http_{st}"));
    }
    let parsed: Value = resp.json().await.map_err(|e| {
        ep.trigger_cooldown(15);
        warn!(provider = %ep.name, %e, "tool chat endpoint returned malformed JSON");
        format!("json_err:{e}")
    })?;
    if let Some(err_val) = parsed.get("error").filter(|v| !v.is_null()) {
        ep.trigger_cooldown(15);
        warn!(provider = %ep.name, error = %err_val, "tool chat endpoint returned JSON error envelope");
        return Err(format!("provider_error:{err_val}"));
    }
    let msg = &parsed["choices"][0]["message"];
    let text = msg["content"].as_str().unwrap_or("").trim().to_string();
    let reasoning = msg["reasoning_content"]
        .as_str()
        .or_else(|| msg["reasoning"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mut tool_calls = Vec::new();
    if let Some(arr) = msg["tool_calls"].as_array() {
        for (idx, tc) in arr.iter().enumerate() {
            let id = tc["id"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| format!("call_{idx}"));
            let name = tc["function"]["name"].as_str().unwrap_or("").to_string();
            let raw_args = &tc["function"]["arguments"];
            let arguments = if let Some(s) = raw_args.as_str() {
                if s.trim().is_empty() {
                    json!({})
                } else {
                    match serde_json::from_str::<Value>(s) {
                        Ok(v) => v,
                        Err(err) => {
                            ep.trigger_cooldown(15);
                            warn!(
                                provider = %ep.name,
                                tool = %name,
                                %err,
                                "tool call returned malformed JSON arguments"
                            );
                            return Err(format!("malformed_tool_arguments:{name}:{err}"));
                        }
                    }
                }
            } else if raw_args.is_object() {
                raw_args.clone()
            } else if raw_args.is_null() {
                json!({})
            } else {
                ep.trigger_cooldown(15);
                warn!(
                    provider = %ep.name,
                    tool = %name,
                    "tool call returned non-object non-string arguments"
                );
                return Err(format!("malformed_tool_arguments:{name}:unexpected_type"));
            };
            if !name.is_empty() {
                tool_calls.push(NativeToolCall {
                    id,
                    name,
                    arguments,
                });
            }
        }
    }
    if tool_calls.is_empty() && !tools.is_empty() {
        let allowed_names: std::collections::HashSet<&str> = tools
            .iter()
            .filter_map(|t| t["function"]["name"].as_str())
            .collect();
        let parsed = parse_raw_json_tool_calls(&text, &allowed_names);
        if !parsed.is_empty() {
            tracing::info!(
                model = %ep.model,
                count = parsed.len(),
                "raw_json_tool_call_parsed"
            );
            tool_calls = parsed;
        }
    }
    if text.is_empty() && tool_calls.is_empty() {
        ep.trigger_cooldown(15);
        warn!(
            provider = %ep.name,
            model = %ep.model,
            "tool chat endpoint returned empty response (no text or tool_calls)"
        );
        return Err("empty_tool_response".into());
    }
    let ttft_ms = start.elapsed().as_millis() as u64;
    ep.record_ttft_ms(ttft_ms);
    let prompt_chars: usize = messages
        .iter()
        .map(|m| m["content"].as_str().map_or(0, str::len))
        .sum();
    let (prompt_tokens, completion_tokens, reasoning_tokens) =
        extract_token_usage(&parsed, prompt_chars, text.len());
    Ok(ToolChatOutcome {
        provider: ep.name.clone(),
        model: ep.model.clone(),
        text,
        reasoning,
        tool_calls,
        ttft_ms,
        total_ms: ttft_ms,
        prompt_tokens,
        completion_tokens,
        reasoning_tokens,
        failed_attempts: Vec::new(),
    })
}

pub async fn chat_one_public(
    client: &reqwest::Client,
    ep: &ProviderEndpoint,
    prompt: &str,
    system: Option<&str>,
    max_tokens: u32,
) -> Result<ChatResult, String> {
    chat_one(client, ep, prompt, system, max_tokens).await
}

async fn chat_one(
    client: &reqwest::Client,
    ep: &ProviderEndpoint,
    prompt: &str,
    system: Option<&str>,
    max_tokens: u32,
) -> Result<ChatResult, String> {
    let _local_permit = if ep.is_local_gpu {
        Some(admit_local_inference(client, &ep.base_url, &ep.model).await?)
    } else {
        None
    };
    let chaos = chaos_429_env();
    if chaos
        .split(',')
        .map(|s| s.trim().to_lowercase())
        .any(|s| !s.is_empty() && ep.name.to_lowercase().contains(&s))
    {
        ep.trigger_cooldown(60);
        warn!(provider = %ep.name, "chaos 429 injected (chat_one)");
        return Err("chaos_429".into());
    }
    let start = Instant::now();
    ep.total_requests.fetch_add(1, Ordering::Relaxed);
    let messages = if let Some(sys) = system {
        json!([
            {"role": "system", "content": sys},
            {"role": "user", "content": prompt}
        ])
    } else {
        json!([{"role": "user", "content": prompt}])
    };
    let mut body = json!({
        "model": ep.model,
        "messages": messages,
        "temperature": 0.15,
        "max_tokens": max_tokens,
        "stream": false
    });
    apply_nim_non_thinking(ep, &mut body);
    sanitize_anthropic_2026_body(ep, &mut body);
    if ep.is_local_gpu {
        body["keep_alive"] = ollama_keep_alive_for_world(false, false);
        body["options"] = json!({"num_gpu": 99, "num_ctx": 4096});
    }
    let url = format!("{}/chat/completions", ep.base_url);
    let was_cold = ep.is_local_gpu && !is_local_model_warm(&ep.model);
    if was_cold {
        mark_local_model_warming(&ep.model);
    }
    let timeout = effective_provider_timeout(ep);
    let mut req = attach_anthropic_headers(
        ep,
        attach_openrouter_headers(ep, client.post(&url).timeout(timeout).json(&body)),
    );
    if let Some(key) = &ep.api_key {
        req = req.bearer_auth(key);
    }
    let resp = req.send().await.map_err(|e| {
        ep.trigger_cooldown(15);
        if e.is_timeout() {
            format!(
                "timeout ({} budget={}ms)",
                if was_cold {
                    "cold_load+gen"
                } else {
                    "warm_gen"
                },
                timeout.as_millis()
            )
        } else {
            e.to_string()
        }
    })?;
    if ep.is_local_gpu && resp.status().is_success() {
        mark_local_model_ready(&ep.model);
    }
    if !resp.status().is_success() {
        let st = resp.status().as_u16();
        ep.trigger_cooldown(if st == 429 { 60 } else { 20 });
        return Err(format!("http_{st}"));
    }
    let parsed: Value = resp.json().await.map_err(|e| {
        ep.trigger_cooldown(15);
        warn!(provider = %ep.name, %e, "chat_one endpoint returned malformed JSON");
        format!("json_err:{e}")
    })?;
    if let Some(err_val) = parsed.get("error").filter(|v| !v.is_null()) {
        ep.trigger_cooldown(15);
        warn!(provider = %ep.name, error = %err_val, "chat_one endpoint returned JSON error envelope");
        return Err(format!("provider_error:{err_val}"));
    }
    let content = parsed["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    if content.is_empty() {
        ep.trigger_cooldown(15);
        return Err("empty".into());
    }
    let ttft_ms = start.elapsed().as_millis() as u64;
    ep.record_ttft_ms(ttft_ms);
    let p_chars = prompt.len() + system.map_or(0, str::len);
    let (prompt_tokens, completion_tokens, reasoning_tokens) =
        extract_token_usage(&parsed, p_chars, content.len());
    Ok(ChatResult {
        provider: ep.name.clone(),
        model: ep.model.clone(),
        text: content,
        ttft_ms,
        total_ms: ttft_ms,
        failovers: vec![],
        prompt_tokens,
        completion_tokens,
        reasoning_tokens,
    })
}

fn next_json_object(text: &str, from: usize) -> Option<(Value, usize)> {
    let start = text.get(from..)?.find('{')? + from;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut escape = false;
    for (idx, ch) in text[start..].char_indices() {
        if in_str {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    let end = start + idx + ch.len_utf8();
                    let val = serde_json::from_str::<Value>(&text[start..end]).ok()?;
                    return Some((val, end));
                }
            }
            _ => {}
        }
    }
    None
}

fn raw_tool_arguments(val: &Value) -> Value {
    if val["args"].is_object() {
        return val["args"].clone();
    }
    if val["arguments"].is_object() {
        return val["arguments"].clone();
    }
    let Some(obj) = val.as_object() else {
        return json!({});
    };
    let mut args = serde_json::Map::new();
    for (key, value) in obj {
        if matches!(key.as_str(), "name" | "tool" | "id" | "type" | "function") {
            continue;
        }
        args.insert(key.clone(), value.clone());
    }
    Value::Object(args)
}

fn parse_raw_json_tool_calls(
    text: &str,
    allowed_names: &std::collections::HashSet<&str>,
) -> Vec<NativeToolCall> {
    let mut tool_calls = Vec::new();
    if !text.contains('{') {
        return tool_calls;
    }
    let mut cursor = 0usize;
    while let Some((val, next)) = next_json_object(text, cursor) {
        cursor = next;
        let name = val["tool"]
            .as_str()
            .or_else(|| val["name"].as_str())
            .or_else(|| val["function"]["name"].as_str())
            .unwrap_or("")
            .trim();
        if name.is_empty() || !allowed_names.contains(name) {
            continue;
        }
        let arguments = if val["function"]["arguments"].is_object() {
            val["function"]["arguments"].clone()
        } else if let Some(raw) = val["function"]["arguments"].as_str() {
            serde_json::from_str(raw).unwrap_or_else(|_| json!({}))
        } else {
            raw_tool_arguments(&val)
        };
        tool_calls.push(NativeToolCall {
            id: format!("raw_json_{}", tool_calls.len()),
            name: name.to_string(),
            arguments,
        });
    }
    tool_calls
}

#[derive(Debug, Clone)]
pub struct NativeToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone)]
pub struct ToolChatOutcome {
    pub provider: String,
    pub model: String,
    pub text: String,
    pub reasoning: Option<String>,
    pub tool_calls: Vec<NativeToolCall>,
    pub ttft_ms: u64,
    pub total_ms: u64,
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub reasoning_tokens: u32,
    pub failed_attempts: Vec<ModelCallAttempt>,
}

fn find_sentence_boundary(buf: &str) -> Option<usize> {
    if buf.len() < 24 {
        return None;
    }
    for (idx, ch) in buf.char_indices() {
        if idx >= 18 && matches!(ch, '.' | '!' | '?' | '\n') {
            let next_idx = idx + ch.len_utf8();
            if ch == '\n' || buf[next_idx..].starts_with(' ') || buf[next_idx..].starts_with('\n') {
                return Some(next_idx);
            }
        }
    }
    None
}

impl ProviderPool {
    fn collect_chat_candidates(
        &self,
        tier: Tier,
        throttled: bool,
    ) -> Vec<std::sync::Arc<super::ProviderEndpoint>> {
        let all_eps = self.all_endpoints();
        let mut primary: Vec<_> = all_eps
            .iter()
            .filter(|e| e.tier == tier && e.is_available(throttled))
            .cloned()
            .collect();
        primary.sort_by_key(|e| e.priority);

        let fallback_tier = match tier {
            Tier::FastVoice => Some(Tier::DeepReasoning),
            Tier::DeepReasoning => Some(Tier::FastVoice),
            Tier::Embedding | Tier::Vision => None,
        };
        let mut secondary: Vec<_> = match fallback_tier {
            Some(ft) => all_eps
                .iter()
                .filter(|e| e.tier == ft && e.is_available(throttled))
                .cloned()
                .collect(),
            None => Vec::new(),
        };
        secondary.sort_by_key(|e| e.priority);

        let mut candidates = primary;
        candidates.extend(secondary);
        if bench_mode_env() {
            let local_only = matches!(
                std::env::var("BUTTERSAUCE_LOCAL_ONLY").ok().as_deref(),
                Some("1") | Some("true") | Some("yes")
            );
            if local_only {
                candidates.retain(|e| e.is_local_gpu && e.tier == Tier::DeepReasoning);
                candidates.sort_by_key(|e| e.priority);
                candidates.truncate(1);
            } else {
                candidates.retain(|e| !e.is_local_gpu && e.tier == Tier::DeepReasoning);
                candidates.sort_by_key(|e| e.priority);
            }
        }
        candidates
    }

    fn has_local_chat_endpoint(&self, tier: Tier) -> bool {
        let fallback_tier = match tier {
            Tier::FastVoice => Some(Tier::DeepReasoning),
            Tier::DeepReasoning => Some(Tier::FastVoice),
            Tier::Embedding | Tier::Vision => None,
        };
        self.all_endpoints().iter().any(|e| {
            e.is_local_gpu && (e.tier == tier || fallback_tier.is_some_and(|ft| e.tier == ft))
        })
    }

    async fn wait_for_gpu_throttle_clear(&self) {
        let deadline = Instant::now() + Duration::from_millis(GPU_THROTTLE_WAIT_MS);
        while self.gpu_throttled() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(GPU_THROTTLE_POLL_MS)).await;
        }
    }

    /// Chat with failover across tier. Chaos: BUTTERSAUCE_CHAOS_429=groq,plugsky
    pub async fn chat(
        &self,
        tier: Tier,
        prompt: &str,
        system: Option<&str>,
        max_tokens: u32,
        force_json: bool,
    ) -> Result<ChatResult, String> {
        let mut throttled = self.gpu_throttled();
        let mut candidates = self.collect_chat_candidates(tier, throttled);
        if candidates.is_empty() && throttled && self.has_local_chat_endpoint(tier) {
            self.wait_for_gpu_throttle_clear().await;
            throttled = self.gpu_throttled();
            candidates = self.collect_chat_candidates(tier, throttled);
        }

        if candidates.is_empty() {
            if throttled && self.has_local_chat_endpoint(tier) {
                return Err("local inference denied: GPU throttled".into());
            }
            return Err("No healthy endpoints in tier".into());
        }

        let mut failovers = Vec::new();
        let mut last_reason = String::new();
        let mut last_provider: Option<String> = None;
        let chaos = chaos_429_env();

        for ep in candidates {
            let start = Instant::now();
            if let Some(prev) = &last_provider {
                failovers.push(json!({
                    "from": prev,
                    "to": ep.name,
                    "reason": last_reason,
                    "latency_ms": start.elapsed().as_millis() as u64,
                }));
            }
            ep.total_requests.fetch_add(1, Ordering::Relaxed);
            let _rate_slot = ep.acquire_rate_slot().await;

            if chaos
                .split(',')
                .map(|s| s.trim().to_lowercase())
                .any(|s| !s.is_empty() && ep.name.to_lowercase().contains(&s))
            {
                ep.trigger_cooldown(60);
                last_reason = "chaos_429".into();
                last_provider = Some(ep.name.clone());
                warn!(provider = %ep.name, "chaos 429 injected");
                continue;
            }

            let messages = if let Some(sys) = system {
                json!([
                    {"role": "system", "content": sys},
                    {"role": "user", "content": prompt}
                ])
            } else {
                json!([{"role": "user", "content": prompt}])
            };

            let mut body = json!({
                "model": ep.model,
                "messages": messages,
                "temperature": 0.15,
                "max_tokens": max_tokens,
                "stream": false
            });
            apply_nim_non_thinking(&ep, &mut body);
            sanitize_anthropic_2026_body(&ep, &mut body);
            let _local_permit = if ep.is_local_gpu {
                match admit_local_inference(&self.client, &ep.base_url, &ep.model).await {
                    Ok(permit) => Some(permit),
                    Err(error) => {
                        last_reason = error;
                        last_provider = Some(ep.name.clone());
                        continue;
                    }
                }
            } else {
                None
            };
            if ep.is_local_gpu {
                body["keep_alive"] = ollama_keep_alive_for_world(throttled, false);
                body["options"] = json!({"num_gpu": 99, "num_ctx": 4096});
            }
            if force_json {
                body["response_format"] = json!({"type": "json_object"});
            }

            let url = format!("{}/chat/completions", ep.base_url);
            if ep.is_local_gpu && !is_local_model_warm(&ep.model) {
                mark_local_model_warming(&ep.model);
            }
            let timeout = effective_provider_timeout(&ep);
            let mut req = attach_anthropic_headers(
                &ep,
                attach_openrouter_headers(&ep, self.client.post(&url).timeout(timeout).json(&body)),
            );
            if let Some(key) = &ep.api_key {
                req = req.bearer_auth(key);
            }

            match req.send().await {
                Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                    Ok(parsed) => {
                        if let Some(err_val) = parsed.get("error").filter(|v| !v.is_null()) {
                            ep.trigger_cooldown(15);
                            warn!(provider = %ep.name, error = %err_val, "chat endpoint returned JSON error envelope");
                            last_reason = format!("provider_error:{err_val}");
                        } else {
                            let content = parsed["choices"][0]["message"]["content"]
                                .as_str()
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            if !content.is_empty() {
                                let ttft_ms = start.elapsed().as_millis() as u64;
                                ep.record_ttft_ms(ttft_ms);
                                let p_chars = prompt.len() + system.map_or(0, str::len);
                                let (prompt_tokens, completion_tokens, reasoning_tokens) =
                                    extract_token_usage(&parsed, p_chars, content.len());
                                return Ok(ChatResult {
                                    provider: ep.name.clone(),
                                    model: ep.model.clone(),
                                    text: content,
                                    ttft_ms,
                                    total_ms: ttft_ms,
                                    failovers,
                                    prompt_tokens,
                                    completion_tokens,
                                    reasoning_tokens,
                                });
                            }
                            ep.trigger_cooldown(15);
                            last_reason = "empty_content".into();
                        }
                    }
                    Err(e) => {
                        ep.trigger_cooldown(15);
                        last_reason = format!("json_err:{e}");
                    }
                },
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    ep.trigger_http_cooldown(status);
                    last_reason = format!("http_{status}");
                }
                Err(err) => {
                    ep.trigger_cooldown(15);
                    last_reason = if err.is_timeout() {
                        "timeout".into()
                    } else {
                        format!("connect:{err}")
                    };
                }
            }
            last_provider = Some(ep.name.clone());
        }

        Err(format!("All providers exhausted: {last_reason}"))
    }

    pub async fn embed(&self, text: &str) -> Result<(String, Vec<f32>, u64), String> {
        let throttled = self.gpu_throttled();
        let ep = self
            .endpoints
            .iter()
            .find(|e| e.tier == Tier::Embedding && e.is_available(throttled))
            .cloned()
            .ok_or_else(|| "no embed endpoint".to_string())?;
        let _local_permit = admit_local_inference(&self.client, &ep.base_url, &ep.model).await?;
        let start = Instant::now();
        let ollama = ep.base_url.trim_end_matches("/v1");
        let body = json!({
            "model": ep.model,
            "prompt": text,
            "keep_alive": ollama_keep_alive_for_world(throttled, true),
        });
        let resp = self
            .client
            .post(format!("{ollama}/api/embeddings"))
            .timeout(Duration::from_secs(30))
            .json(&body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("embed http {}", resp.status()));
        }
        let parsed: Value = resp.json().await.map_err(|e| e.to_string())?;
        let emb: Vec<f32> = parsed["embedding"]
            .as_array()
            .ok_or_else(|| "no embedding".to_string())?
            .iter()
            .filter_map(|v| v.as_f64().map(|f| f as f32))
            .collect();
        let elapsed_ms = start.elapsed().as_millis() as u64;
        ep.record_ttft_ms(elapsed_ms);
        Ok((ep.name.clone(), emb, elapsed_ms))
    }

    /// Race remote FastVoice providers; local inference is deliberately sequential.
    pub async fn race_fast(&self, prompt: &str) -> Result<ChatResult, String> {
        let throttled = self.gpu_throttled();
        let candidates: Vec<_> = self
            .endpoints
            .iter()
            .filter(|e| e.tier == Tier::FastVoice && !e.is_local_gpu && e.is_available(throttled))
            .cloned()
            .collect();
        if candidates.is_empty() {
            return self
                .chat(
                    Tier::FastVoice,
                    prompt,
                    Some("You are Buttersauce. Reply in one short sentence. No markdown."),
                    160,
                    false,
                )
                .await;
        }

        let prompt = prompt.to_string();
        let sys = "You are Buttersauce. Reply in one short sentence. No markdown.".to_string();
        let (tx, mut rx) = tokio::sync::mpsc::channel::<ChatResult>(candidates.len());
        let mut handles = Vec::with_capacity(candidates.len());

        for ep in candidates {
            let tx = tx.clone();
            let client = self.client.clone();
            let prompt = prompt.clone();
            let sys = sys.clone();
            handles.push(tokio::spawn(async move {
                let result = chat_one(&client, &ep, &prompt, Some(&sys), 120).await;
                if let Ok(cr) = result {
                    drop(tx.send(cr).await);
                }
            }));
        }
        drop(tx);

        let winner = rx.recv().await;
        for h in handles {
            h.abort();
        }
        match winner {
            Some(cr) => Ok(cr),
            None => {
                self.chat(Tier::FastVoice, &prompt, Some(&sys), 1024, false)
                    .await
            }
        }
    }

    /// OpenAI-compatible SSE (`text/event-stream`) — emits token deltas via `on_token`.
    pub async fn chat_stream<F>(
        &self,
        tier: Tier,
        prompt: &str,
        system: Option<&str>,
        max_tokens: u32,
        mut on_token: F,
    ) -> Result<ChatResult, String>
    where
        F: FnMut(String) + Send,
    {
        use futures::StreamExt;

        let mut throttled = self.gpu_throttled();
        let mut ep = self
            .endpoints
            .iter()
            .find(|e| e.tier == tier && e.is_available(throttled) && e.openai_compat)
            .cloned();
        if ep.is_none()
            && throttled
            && self
                .endpoints
                .iter()
                .any(|e| e.is_local_gpu && e.tier == tier)
        {
            self.wait_for_gpu_throttle_clear().await;
            throttled = self.gpu_throttled();
            ep = self
                .endpoints
                .iter()
                .find(|e| e.tier == tier && e.is_available(throttled) && e.openai_compat)
                .cloned();
        }
        let ep = ep.ok_or_else(|| {
            if throttled {
                "local inference denied: GPU throttled".to_string()
            } else {
                "no stream endpoint".to_string()
            }
        })?;
        let _local_permit = if ep.is_local_gpu {
            Some(admit_local_inference(&self.client, &ep.base_url, &ep.model).await?)
        } else {
            None
        };

        let start = Instant::now();
        ep.total_requests.fetch_add(1, Ordering::Relaxed);
        let messages = if let Some(sys) = system {
            json!([
                {"role": "system", "content": sys},
                {"role": "user", "content": prompt}
            ])
        } else {
            json!([{"role": "user", "content": prompt}])
        };
        let mut body = json!({
            "model": ep.model,
            "messages": messages,
            "temperature": 0.15,
            "max_tokens": max_tokens,
            "stream": true
        });
        apply_nim_non_thinking(&ep, &mut body);
        sanitize_anthropic_2026_body(&ep, &mut body);
        if ep.is_local_gpu {
            body["keep_alive"] = ollama_keep_alive_for_world(throttled, false);
            body["options"] = json!({"num_gpu": 99, "num_ctx": 4096});
        }
        let url = format!("{}/chat/completions", ep.base_url);
        let mut req = attach_openrouter_headers(
            &ep,
            self.client
                .post(&url)
                .timeout(Duration::from_secs(60))
                .header(reqwest::header::ACCEPT, "text/event-stream")
                .json(&body),
        );
        if let Some(key) = &ep.api_key {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await.map_err(|e| {
            ep.trigger_cooldown(15);
            e.to_string()
        })?;
        if !resp.status().is_success() {
            let st = resp.status().as_u16();
            ep.trigger_http_cooldown(st);
            return Err(format!("http_{st}"));
        }

        self.clear_stream_cancel();
        let mut full = String::new();
        let mut ttft_ms = 0u64;
        let mut stream_usage: Option<(u32, u32, u32)> = None;
        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        while let Some(chunk) = stream.next().await {
            if self.stream_cancelled() {
                drop(stream);
                return Err("cancelled".into());
            }
            let chunk = chunk.map_err(|e| e.to_string())?;
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(pos) = buf.find('\n') {
                let line = buf[..pos].trim_end_matches('\r').to_string();
                buf.drain(..=pos);
                let line = line.trim();
                if line.is_empty() || line.starts_with(':') {
                    continue;
                }
                let data = line.strip_prefix("data:").map(str::trim).unwrap_or(line);
                if data == "[DONE]" {
                    break;
                }
                if let Ok(v) = serde_json::from_str::<Value>(data) {
                    if v["usage"]["prompt_tokens"].as_u64().is_some()
                        || v["usage"]["completion_tokens"].as_u64().is_some()
                    {
                        stream_usage = Some(extract_token_usage(
                            &v,
                            prompt.len() + system.map_or(0, str::len),
                            full.len(),
                        ));
                    }
                    let delta = v["choices"][0]["delta"]["content"]
                        .as_str()
                        .or_else(|| v["choices"][0]["message"]["content"].as_str())
                        .unwrap_or("");
                    if !delta.is_empty() {
                        if full.is_empty() {
                            ttft_ms = start.elapsed().as_millis() as u64;
                        }
                        full.push_str(delta);
                        on_token(delta.to_string());
                    }
                }
            }
        }
        if full.is_empty() {
            ep.trigger_cooldown(15);
            return Err("empty_stream".into());
        }
        let total_ms = start.elapsed().as_millis() as u64;
        let final_ttft_ms = if ttft_ms == 0 { total_ms } else { ttft_ms };
        ep.record_ttft_ms(final_ttft_ms);
        let p_chars = prompt.len() + system.map_or(0, str::len);
        let (prompt_tokens, completion_tokens, reasoning_tokens) =
            stream_usage.unwrap_or_else(|| {
                (
                    (p_chars / 4).max(1) as u32,
                    (full.len() / 4).max(1) as u32,
                    0,
                )
            });
        Ok(ChatResult {
            provider: ep.name.clone(),
            model: ep.model.clone(),
            text: full,
            ttft_ms: final_ttft_ms,
            total_ms,
            failovers: vec![],
            prompt_tokens,
            completion_tokens,
            reasoning_tokens,
        })
    }

    /// Native OpenAI/Gemini `tools` function-calling with tier failover.
    pub async fn chat_with_tools(
        &self,
        tier: Tier,
        messages: &[Value],
        tools: &[Value],
        max_tokens: u32,
    ) -> Result<ToolChatOutcome, String> {
        self.chat_with_tools_choice(tier, messages, tools, max_tokens, "auto")
            .await
    }

    pub async fn chat_with_tools_choice(
        &self,
        tier: Tier,
        messages: &[Value],
        tools: &[Value],
        max_tokens: u32,
        tool_choice: &str,
    ) -> Result<ToolChatOutcome, String> {
        let mut throttled = self.gpu_throttled();
        let needs_tools = !tools.is_empty();
        let collect_tools = |throttled_flag: bool| {
            let mut candidates: Vec<_> = self
                .endpoints
                .iter()
                .filter(|e| {
                    e.tier == tier
                        && e.is_available(throttled_flag)
                        && e.openai_compat
                        && (!needs_tools || e.supports_tools())
                        && !e.model.contains("bolt-e4b")
                })
                .cloned()
                .collect();
            candidates.sort_by_key(|e| e.priority);
            let fallback_tier = match tier {
                Tier::FastVoice => Tier::DeepReasoning,
                _ => Tier::FastVoice,
            };
            let mut secondary: Vec<_> = self
                .endpoints
                .iter()
                .filter(|e| {
                    e.tier == fallback_tier
                        && e.is_available(throttled_flag)
                        && e.openai_compat
                        && (!needs_tools || e.supports_tools())
                        && !e.model.contains("bolt-e4b")
                })
                .cloned()
                .collect();
            secondary.sort_by_key(|e| e.priority);
            candidates.extend(secondary);
            prioritize_tool_candidates(needs_tools, &mut candidates);
            candidates
        };
        let mut candidates = collect_tools(throttled);
        if candidates.is_empty()
            && throttled
            && self
                .endpoints
                .iter()
                .any(|e| e.is_local_gpu && e.openai_compat)
        {
            self.wait_for_gpu_throttle_clear().await;
            throttled = self.gpu_throttled();
            candidates = collect_tools(throttled);
        }

        if candidates.is_empty() {
            if throttled {
                return Err("local inference denied: GPU throttled".into());
            }
            return Err("No healthy tool-calling endpoints".into());
        }

        let mut last_err = String::new();
        let mut failed_attempts: Vec<ModelCallAttempt> = Vec::new();
        let chaos = chaos_429_env();
        let fallback_tier = match tier {
            Tier::FastVoice => Tier::DeepReasoning,
            _ => Tier::FastVoice,
        };
        let collect_active = |throttled_flag: bool| -> Vec<std::sync::Arc<ProviderEndpoint>> {
            let mut list: Vec<_> = self
                .endpoints
                .iter()
                .filter(|e| {
                    e.tier == tier
                        && e.is_available(throttled_flag)
                        && e.openai_compat
                        && (!needs_tools || e.supports_tools())
                        && !e.model.contains("bolt-e4b")
                })
                .cloned()
                .collect();
            list.sort_by_key(|e| e.priority);
            let mut sec: Vec<_> = self
                .endpoints
                .iter()
                .filter(|e| {
                    e.tier == fallback_tier
                        && e.is_available(throttled_flag)
                        && e.openai_compat
                        && (!needs_tools || e.supports_tools())
                        && !e.model.contains("bolt-e4b")
                })
                .cloned()
                .collect();
            sec.sort_by_key(|e| e.priority);
            list.extend(sec);
            // Also allow local Ollama fallback if available
            let mut loc: Vec<_> = self
                .endpoints
                .iter()
                .filter(|e| {
                    e.is_local_gpu
                        && e.is_available(throttled_flag)
                        && e.openai_compat
                        && (!needs_tools || e.supports_tools())
                        && !list.iter().any(|x| x.name == e.name)
                })
                .cloned()
                .collect();
            loc.sort_by_key(|e| e.priority);
            if needs_tools {
                let qwen_ok = qwen14_fits_gpu();
                loc.sort_by_key(|e| {
                    let qwen14 = e.model.contains("qwen2.5:14b");
                    let llama_small = e.model.contains("llama3.2");
                    if qwen14 && qwen_ok {
                        0u8
                    } else if llama_small {
                        8u8
                    } else if qwen14 {
                        9u8
                    } else {
                        4u8
                    }
                });
                loc.retain(|e| {
                    if e.model.contains("qwen2.5:14b") {
                        qwen_ok
                    } else {
                        true
                    }
                });
            }
            list.extend(loc);
            prioritize_tool_candidates(needs_tools, &mut list);
            list
        };
        let pool_has_cloud = self
            .endpoints
            .iter()
            .any(|e| !e.is_local_gpu && e.openai_compat);
        let mut active = Vec::new();
        for attempt in 0..3 {
            let pool_cands = if attempt == 0 {
                candidates.clone()
            } else {
                collect_active(self.gpu_throttled())
            };
            active.clear();
            for ep in pool_cands {
                if chaos
                    .split(',')
                    .map(|s| s.trim().to_lowercase())
                    .any(|s| !s.is_empty() && ep.name.to_lowercase().contains(&s))
                {
                    ep.trigger_cooldown(60);
                    last_err = "chaos_429".into();
                    failed_attempts.push(ModelCallAttempt {
                        provider: ep.name.clone(),
                        model: ep.model.clone(),
                        error: "chaos_429".into(),
                        duration_ms: 0,
                    });
                    warn!(provider = %ep.name, "chaos 429 injected in chat_with_tools");
                    continue;
                }
                active.push(ep);
            }
            let has_cloud = active.iter().any(|e| !e.is_local_gpu);
            if (!pool_has_cloud && !active.is_empty()) || has_cloud || attempt == 2 {
                break;
            }
            let jitter_ms = 500 + (super::unix_epoch_duration().subsec_millis() as u64 % 700);
            warn!(
                attempt,
                wait_ms = jitter_ms,
                "all tool endpoints throttled; backing off with jitter"
            );
            tokio::time::sleep(Duration::from_millis(jitter_ms)).await;
        }
        if active.is_empty() {
            persist_failed_attempts_if_turn_active(&failed_attempts).await;
            return Err(if last_err.is_empty() {
                "all tool endpoints failed".into()
            } else {
                last_err
            });
        }

        let mut start_idx = 0usize;
        let env_enabled = std::env::var("BUTTERSAUCE_DISABLE_HEDGE").as_deref() == Ok("0");
        let hedge_enabled = HEDGE_OVERRIDE
            .try_with(|v| *v)
            .ok()
            .flatten()
            .unwrap_or(env_enabled);
        if hedge_enabled && active.len() >= 2 && !active[0].is_local_gpu {
            let hedge_delay = if tier == Tier::FastVoice {
                Duration::from_millis(1_800)
            } else {
                Duration::from_millis(3_000)
            };
            let p_started = Instant::now();
            let p_fut = send_tool_chat_once(
                &self.client,
                &active[0],
                messages,
                tools,
                max_tokens,
                tool_choice,
                throttled,
            );
            tokio::pin!(p_fut);
            let hedge_triggered = tokio::select! {
                res = &mut p_fut => match res {
                    Ok(mut outcome) => {
                        outcome.failed_attempts = failed_attempts;
                        return Ok(outcome);
                    }
                    Err(e) => {
                        failed_attempts.push(ModelCallAttempt {
                            provider: active[0].name.clone(),
                            model: active[0].model.clone(),
                            error: e.clone(),
                            duration_ms: p_started.elapsed().as_millis() as u64,
                        });
                        last_err = e;
                        start_idx = 1;
                        false
                    }
                },
                () = tokio::time::sleep(hedge_delay) => true,
            };
            if hedge_triggered {
                let b_started = Instant::now();
                let b_fut = send_tool_chat_once(
                    &self.client,
                    &active[1],
                    messages,
                    tools,
                    max_tokens,
                    tool_choice,
                    throttled,
                );
                tokio::pin!(b_fut);
                let (mut p_done, mut b_done) = (false, false);
                while !(p_done && b_done) {
                    tokio::select! {
                        res = &mut p_fut, if !p_done => {
                            p_done = true;
                            match res {
                                Ok(mut outcome) => {
                                    outcome.failed_attempts = failed_attempts;
                                    return Ok(outcome);
                                }
                                Err(e) => {
                                    failed_attempts.push(ModelCallAttempt {
                                        provider: active[0].name.clone(),
                                        model: active[0].model.clone(),
                                        error: e.clone(),
                                        duration_ms: p_started.elapsed().as_millis() as u64,
                                    });
                                    last_err = e;
                                }
                            }
                        }
                        res = &mut b_fut, if !b_done => {
                            b_done = true;
                            match res {
                                Ok(mut outcome) => {
                                    outcome.failed_attempts = failed_attempts;
                                    return Ok(outcome);
                                }
                                Err(e) => {
                                    failed_attempts.push(ModelCallAttempt {
                                        provider: active[1].name.clone(),
                                        model: active[1].model.clone(),
                                        error: e.clone(),
                                        duration_ms: b_started.elapsed().as_millis() as u64,
                                    });
                                    last_err = e;
                                }
                            }
                        }
                    }
                }
                start_idx = 2;
            }
        }

        for ep in active.into_iter().skip(start_idx) {
            let attempt_started = Instant::now();
            match send_tool_chat_once(
                &self.client,
                &ep,
                messages,
                tools,
                max_tokens,
                tool_choice,
                throttled,
            )
            .await
            {
                Ok(mut outcome) => {
                    outcome.failed_attempts = failed_attempts;
                    return Ok(outcome);
                }
                Err(e) => {
                    failed_attempts.push(ModelCallAttempt {
                        provider: ep.name.clone(),
                        model: ep.model.clone(),
                        error: e.clone(),
                        duration_ms: attempt_started.elapsed().as_millis() as u64,
                    });
                    last_err = e;
                }
            }
        }
        persist_failed_attempts_if_turn_active(&failed_attempts).await;
        Err(if last_err.is_empty() {
            "all tool endpoints failed".into()
        } else {
            last_err
        })
    }

    /// SSE token streaming with real-time sentence boundary dispatch (first audio <250ms).
    pub async fn chat_stream_sentences<F, S>(
        &self,
        tier: Tier,
        messages: &[Value],
        max_tokens: u32,
        mut on_token: F,
        mut on_sentence: S,
    ) -> Result<ChatResult, String>
    where
        F: FnMut(&str) + Send,
        S: FnMut(&str) + Send,
    {
        use futures::StreamExt;

        let throttled = self.gpu_throttled();
        let all_eps = self.all_endpoints();
        let ep = all_eps
            .iter()
            .find(|e| e.tier == tier && e.is_available(throttled) && e.openai_compat)
            .or_else(|| {
                all_eps
                    .iter()
                    .find(|e| e.is_available(throttled) && e.openai_compat)
            })
            .cloned()
            .ok_or_else(|| "no stream endpoint".to_string())?;
        let _local_permit = if ep.is_local_gpu {
            Some(admit_local_inference(&self.client, &ep.base_url, &ep.model).await?)
        } else {
            None
        };

        let start = Instant::now();
        ep.total_requests.fetch_add(1, Ordering::Relaxed);
        let mut body = json!({
            "model": ep.model,
            "messages": messages,
            "temperature": 0.15,
            "max_tokens": max_tokens,
            "stream": true,
        });
        apply_nim_non_thinking(&ep, &mut body);
        sanitize_anthropic_2026_body(&ep, &mut body);
        if ep.is_local_gpu {
            body["keep_alive"] = ollama_keep_alive_for_world(throttled, false);
            body["options"] = json!({"num_gpu": 99, "num_ctx": 4096});
        }
        let url = format!("{}/chat/completions", ep.base_url);
        let mut req = attach_openrouter_headers(
            &ep,
            self.client
                .post(&url)
                .timeout(Duration::from_secs(60))
                .header(reqwest::header::ACCEPT, "text/event-stream")
                .json(&body),
        );
        if let Some(key) = &ep.api_key {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await.map_err(|e| {
            ep.trigger_cooldown(15);
            e.to_string()
        })?;
        if !resp.status().is_success() {
            let st = resp.status().as_u16();
            ep.trigger_http_cooldown(st);
            return Err(format!("http_{st}"));
        }

        self.clear_stream_cancel();
        let mut full = String::new();
        let mut sent_buf = String::new();
        let mut ttft_ms = 0u64;
        let prompt_chars: usize = messages
            .iter()
            .map(|m| m["content"].as_str().map_or(0, str::len))
            .sum();
        let mut stream_usage: Option<(u32, u32, u32)> = None;
        let mut stream = resp.bytes_stream();
        let mut line_buf = String::new();

        while let Some(chunk) = stream.next().await {
            if self.stream_cancelled() {
                drop(stream);
                return Err("cancelled".into());
            }
            let chunk = chunk.map_err(|e| e.to_string())?;
            line_buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(pos) = line_buf.find('\n') {
                let line = line_buf[..pos].trim_end_matches('\r').to_string();
                line_buf.drain(..=pos);
                let line = line.trim();
                if line.is_empty() || line.starts_with(':') {
                    continue;
                }
                let data = line.strip_prefix("data:").map(str::trim).unwrap_or(line);
                if data == "[DONE]" {
                    break;
                }
                if let Ok(v) = serde_json::from_str::<Value>(data) {
                    if v["usage"]["prompt_tokens"].as_u64().is_some()
                        || v["usage"]["completion_tokens"].as_u64().is_some()
                    {
                        stream_usage = Some(extract_token_usage(&v, prompt_chars, full.len()));
                    }
                    let delta = v["choices"][0]["delta"]["content"]
                        .as_str()
                        .or_else(|| v["choices"][0]["message"]["content"].as_str())
                        .unwrap_or("");
                    if !delta.is_empty() {
                        if full.is_empty() {
                            ttft_ms = start.elapsed().as_millis() as u64;
                        }
                        full.push_str(delta);
                        sent_buf.push_str(delta);
                        on_token(delta);

                        while let Some(split_at) = find_sentence_boundary(&sent_buf) {
                            let sentence = sent_buf[..split_at].trim().to_string();
                            sent_buf.drain(..split_at);
                            if !sentence.is_empty() {
                                on_sentence(&sentence);
                            }
                        }
                    }
                }
            }
        }
        let tail = sent_buf.trim();
        if !tail.is_empty() {
            on_sentence(tail);
        }
        if full.is_empty() {
            ep.trigger_cooldown(15);
            return Err("empty_stream".into());
        }
        let total_ms = start.elapsed().as_millis() as u64;
        let final_ttft_ms = if ttft_ms == 0 { total_ms } else { ttft_ms };
        ep.record_ttft_ms(final_ttft_ms);
        let (prompt_tokens, completion_tokens, reasoning_tokens) =
            stream_usage.unwrap_or_else(|| {
                (
                    (prompt_chars / 4).max(1) as u32,
                    (full.len() / 4).max(1) as u32,
                    0,
                )
            });
        Ok(ChatResult {
            provider: ep.name.clone(),
            model: ep.model.clone(),
            text: full,
            ttft_ms: final_ttft_ms,
            total_ms,
            failovers: vec![],
            prompt_tokens,
            completion_tokens,
            reasoning_tokens,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::parse_raw_json_tool_calls;

    #[test]
    fn raw_json_tool_and_args_line_is_parsed() {
        let allowed: HashSet<&str> = ["fs_read"].into_iter().collect();
        let calls = parse_raw_json_tool_calls(
            "note\n{\"tool\":\"fs_read\",\"args\":{\"path\":\"/tmp/a\"}}\n",
            &allowed,
        );
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "raw_json_0");
        assert_eq!(calls[0].name, "fs_read");
        assert_eq!(calls[0].arguments["path"], "/tmp/a");
    }

    #[test]
    fn raw_json_name_and_arguments_alias_is_parsed() {
        let allowed: HashSet<&str> = ["fs_list"].into_iter().collect();
        let calls = parse_raw_json_tool_calls(
            "{\"name\":\"fs_list\",\"arguments\":{\"path\":\"/tmp\"}}",
            &allowed,
        );
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "fs_list");
        assert_eq!(calls[0].arguments["path"], "/tmp");
    }

    #[test]
    fn raw_json_unknown_tool_is_ignored() {
        let allowed: HashSet<&str> = ["fs_read"].into_iter().collect();
        let calls = parse_raw_json_tool_calls("{\"tool\":\"web_search\",\"args\":{}}", &allowed);
        assert!(calls.is_empty());
    }

    #[test]
    fn raw_json_flat_args_and_concatenated_calls_are_parsed() {
        let allowed: HashSet<&str> = ["write_file", "run_command"].into_iter().collect();
        let calls = parse_raw_json_tool_calls(
            "{\"name\": \"write_file\", \"path\": \"/tmp/buttersauce-coder-test/sum_squares.py\", \"content\": \"print(385)\"}}; {\"name\": \"run_command\", \"cmd\": \"python3 /tmp/buttersauce-coder-test/sum_squares.py\"}",
            &allowed,
        );
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "write_file");
        assert_eq!(
            calls[0].arguments["path"],
            "/tmp/buttersauce-coder-test/sum_squares.py"
        );
        assert_eq!(calls[1].name, "run_command");
        assert!(calls[1].arguments["cmd"]
            .as_str()
            .unwrap_or("")
            .contains("sum_squares.py"));
    }

    fn test_endpoint(name: &str, base_url: String) -> super::ProviderEndpoint {
        super::ProviderEndpoint::from_spec(crate::llm::pool::EndpointSpec {
            name,
            base_url: &base_url,
            api_key: None,
            model: "test-model",
            tier: crate::llm::pool::Tier::DeepReasoning,
            is_local_gpu: false,
            openai_compat: true,
            priority: 1,
        })
    }

    #[tokio::test]
    async fn chat_one_rejects_malformed_json_error_envelope_and_http_500() {
        use axum::{http::StatusCode, routing::post, Router};

        let app = Router::new()
            .route(
                "/malformed/chat/completions",
                post(|| async { (StatusCode::OK, "not-valid-json{{{") }),
            )
            .route(
                "/err-envelope/chat/completions",
                post(|| async {
                    (
                        StatusCode::OK,
                        serde_json::json!({ "error": { "message": "upstream overloaded" } })
                            .to_string(),
                    )
                }),
            )
            .route(
                "/http500/chat/completions",
                post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom") }),
            );
        let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(l) => l,
            Err(err) => panic!("bind transport test server failed: {err}"),
        };
        let addr = match listener.local_addr() {
            Ok(a) => a,
            Err(err) => panic!("local_addr failed: {err}"),
        };
        tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                eprintln!("transport test server error: {err}");
            }
        });

        let client = reqwest::Client::new();
        let ep_mal = test_endpoint("test-mal", format!("http://{addr}/malformed"));
        let mal_err = match super::chat_one(&client, &ep_mal, "hi", None, 32).await {
            Ok(r) => panic!("malformed JSON must fail, got {r:?}"),
            Err(e) => e,
        };
        assert!(
            mal_err.starts_with("json_err:"),
            "unexpected error: {mal_err}"
        );

        let ep_env = test_endpoint("test-env", format!("http://{addr}/err-envelope"));
        let env_err = match super::chat_one(&client, &ep_env, "hi", None, 32).await {
            Ok(r) => panic!("error envelope must fail, got {r:?}"),
            Err(e) => e,
        };
        assert!(
            env_err.starts_with("provider_error:"),
            "unexpected error: {env_err}"
        );

        let ep_500 = test_endpoint("test-500", format!("http://{addr}/http500"));
        let err_500 = match super::chat_one(&client, &ep_500, "hi", None, 32).await {
            Ok(r) => panic!("HTTP 500 must fail, got {r:?}"),
            Err(e) => e,
        };
        assert_eq!(err_500, "http_500");
    }

    #[tokio::test]
    async fn send_tool_chat_once_rejects_malformed_tool_args_and_empty_choices() {
        use axum::{http::StatusCode, routing::post, Router};

        let app = Router::new()
            .route(
                "/bad-args/chat/completions",
                post(|| async {
                    (
                        StatusCode::OK,
                        serde_json::json!({
                            "choices": [{
                                "message": {
                                    "content": "",
                                    "tool_calls": [{
                                        "id": "c1",
                                        "function": {
                                            "name": "fs_read",
                                            "arguments": "{invalid json"
                                        }
                                    }]
                                }
                            }]
                        })
                        .to_string(),
                    )
                }),
            )
            .route(
                "/empty/chat/completions",
                post(|| async {
                    (
                        StatusCode::OK,
                        serde_json::json!({ "choices": [] }).to_string(),
                    )
                }),
            );
        let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(l) => l,
            Err(err) => panic!("bind tool transport test server failed: {err}"),
        };
        let addr = match listener.local_addr() {
            Ok(a) => a,
            Err(err) => panic!("local_addr failed: {err}"),
        };
        tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                eprintln!("tool transport test server error: {err}");
            }
        });

        let client = reqwest::Client::new();
        let msgs = vec![serde_json::json!({"role": "user", "content": "read file"})];
        let ep_bad = test_endpoint("test-bad-args", format!("http://{addr}/bad-args"));
        let bad_err =
            match super::send_tool_chat_once(&client, &ep_bad, &msgs, &[], 64, "auto", false).await
            {
                Ok(r) => panic!("malformed tool arguments must fail, got {r:?}"),
                Err(e) => e,
            };
        assert!(
            bad_err.starts_with("malformed_tool_arguments:fs_read:"),
            "unexpected error: {bad_err}"
        );

        let ep_empty = test_endpoint("test-empty", format!("http://{addr}/empty"));
        let empty_err =
            match super::send_tool_chat_once(&client, &ep_empty, &msgs, &[], 64, "auto", false)
                .await
            {
                Ok(r) => panic!("empty choices must fail, got {r:?}"),
                Err(e) => e,
            };
        assert_eq!(empty_err, "empty_tool_response");
    }

    #[test]
    fn build_tool_chat_body_normalizes_ollama_tool_followup_messages() {
        let ep = crate::llm::pool::ProviderEndpoint::from_spec(crate::llm::pool::EndpointSpec {
            name: "ollama-fast",
            base_url: "http://127.0.0.1:11434/v1",
            api_key: None,
            model: "llama3.2:latest",
            tier: crate::llm::pool::Tier::FastVoice,
            is_local_gpu: true,
            openai_compat: true,
            priority: 1,
        })
        .with_timeout_ms(20_000);
        assert!(ep.supports_tools());
        assert_eq!(
            super::provider_timeout(&ep),
            std::time::Duration::from_millis(20_000)
        );
        // Cold local GPU endpoint receives cold-load budget (20s + 45s = 65s); once warm, returns to 20s
        let cold_ep =
            crate::llm::pool::ProviderEndpoint::from_spec(crate::llm::pool::EndpointSpec {
                name: "ollama-cold-test",
                base_url: "http://127.0.0.1:11434/v1",
                api_key: None,
                model: "r01-cold-test-model:latest",
                tier: super::Tier::FastVoice,
                is_local_gpu: true,
                openai_compat: true,
                priority: 1,
            })
            .with_timeout_ms(20_000);
        assert_eq!(
            super::effective_provider_timeout(&cold_ep),
            std::time::Duration::from_millis(65_000)
        );
        super::mark_local_model_ready("r01-cold-test-model:latest");
        assert_eq!(
            super::effective_provider_timeout(&cold_ep),
            std::time::Duration::from_millis(20_000)
        );

        let coder = crate::llm::pool::ProviderEndpoint::from_spec(crate::llm::pool::EndpointSpec {
            name: "ollama-coder",
            base_url: "http://127.0.0.1:11434/v1",
            api_key: None,
            model: "deepseek-coder:6.7b",
            tier: crate::llm::pool::Tier::DeepReasoning,
            is_local_gpu: true,
            openai_compat: true,
            priority: 99,
        });
        assert!(!coder.supports_tools());

        let msgs = vec![
            serde_json::json!({"role": "system", "content": "You are BUTTERSAUCE."}),
            serde_json::json!({"role": "user", "content": "List files"}),
            serde_json::json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_0",
                    "type": "function",
                    "function": {
                        "name": "fs_list",
                        "arguments": {"path": "/tmp/demo"}
                    }
                }]
            }),
            serde_json::json!({
                "role": "tool",
                "tool_call_id": "call_0",
                "name": "fs_list",
                "content": {"ok": true, "entries": ["probe_readme.txt"]}
            }),
        ];
        let tools = vec![serde_json::json!({
            "type": "function",
            "function": {"name": "fs_list", "parameters": {"type": "object"}}
        })];
        let body = super::build_tool_chat_body(&ep, &msgs, &tools, 256, "auto", false);
        assert_eq!(body["options"]["num_ctx"], serde_json::json!(8192));
        assert_eq!(body["messages"][2]["content"], serde_json::json!(""));
        assert!(
            body["messages"][2]["tool_calls"][0]["function"]["arguments"].is_string(),
            "Ollama requires tool_calls[].function.arguments to be a JSON string"
        );
        assert!(
            body["messages"][3]["content"].is_string(),
            "Ollama requires role=tool content to be a JSON string"
        );
        assert_eq!(
            body["messages"][3]["tool_call_id"],
            serde_json::json!("call_0")
        );
        assert_eq!(body["messages"][3]["name"], serde_json::json!("fs_list"));
    }

    #[tokio::test]
    async fn send_tool_chat_once_disables_tools_on_ollama_400_unsupported_tools() {
        use axum::{http::StatusCode, routing::post, Router};

        let app = Router::new().route(
            "/no-tools/chat/completions",
            post(|| async {
                (
                    StatusCode::BAD_REQUEST,
                    r#"{"error":{"message":"registry.ollama.ai/library/custom:latest does not support tools","type":"api_error"}}"#,
                )
            }),
        );
        let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(l) => l,
            Err(err) => panic!("bind local test server: {err}"),
        };
        let addr = match listener.local_addr() {
            Ok(a) => a,
            Err(err) => panic!("local_addr: {err}"),
        };
        tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                eprintln!("local test server stopped: {err}");
            }
        });

        let ep = test_endpoint("test-no-tools", format!("http://{addr}/no-tools"));
        assert!(ep.supports_tools());
        let client = reqwest::Client::new();
        let msgs = vec![serde_json::json!({"role": "user", "content": "list files"})];
        let tools = vec![serde_json::json!({
            "type": "function",
            "function": {"name": "fs_list", "parameters": {"type": "object"}}
        })];
        let err = match super::send_tool_chat_once(&client, &ep, &msgs, &tools, 64, "auto", false)
            .await
        {
            Ok(outcome) => panic!("unsupported tools must fail, got {outcome:?}"),
            Err(err) => err,
        };
        assert!(err.starts_with("tools_unsupported:"));
        assert!(
            !ep.supports_tools(),
            "endpoint must be marked non-tool after Ollama 400 unsupported-tools response"
        );
    }

    #[tokio::test]
    async fn chat_with_tools_skips_non_tool_primary_and_logs_failed_fallback_attempts() {
        use axum::{http::StatusCode, routing::post, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let hermes_hits = Arc::new(AtomicUsize::new(0));
        let hermes_hits_srv = Arc::clone(&hermes_hits);
        let flaky_hits = Arc::new(AtomicUsize::new(0));
        let flaky_hits_srv = Arc::clone(&flaky_hits);

        let app = Router::new()
            .route(
                "/hermes/chat/completions",
                post(move || {
                    let c = Arc::clone(&hermes_hits_srv);
                    async move {
                        c.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            serde_json::json!({ "choices": [{ "message": { "content": "" } }] })
                                .to_string(),
                        )
                    }
                }),
            )
            .route(
                "/flaky/chat/completions",
                post(move || {
                    let c = Arc::clone(&flaky_hits_srv);
                    async move {
                        c.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            serde_json::json!({ "choices": [{ "message": { "content": "" } }] })
                                .to_string(),
                        )
                    }
                }),
            )
            .route(
                "/good/chat/completions",
                post(|| async {
                    (
                        StatusCode::OK,
                        serde_json::json!({
                            "choices": [{
                                "message": {
                                    "content": "",
                                    "tool_calls": [{
                                        "id": "call_1",
                                        "function": {
                                            "name": "fs_list",
                                            "arguments": "{\"path\":\"/tmp\"}"
                                        }
                                    }]
                                }
                            }]
                        })
                        .to_string(),
                    )
                }),
            );

        let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(l) => l,
            Err(err) => panic!("bind routing test server failed: {err}"),
        };
        let addr = match listener.local_addr() {
            Ok(a) => a,
            Err(err) => panic!("local_addr failed: {err}"),
        };
        tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                eprintln!("routing test server stopped: {err}");
            }
        });

        let ep_hermes = Arc::new(
            crate::llm::pool::ProviderEndpoint::from_spec(crate::llm::pool::EndpointSpec {
                name: "ollama-hermes3",
                base_url: &format!("http://{addr}/hermes"),
                api_key: None,
                model: "hermes3:latest",
                tier: crate::llm::pool::Tier::FastVoice,
                is_local_gpu: false,
                openai_compat: true,
                priority: 1,
            })
            .with_supports_tools(false),
        );
        let ep_flaky = Arc::new(crate::llm::pool::ProviderEndpoint::from_spec(
            crate::llm::pool::EndpointSpec {
                name: "tool-flaky",
                base_url: &format!("http://{addr}/flaky"),
                api_key: None,
                model: "flaky-tool-model",
                tier: crate::llm::pool::Tier::FastVoice,
                is_local_gpu: false,
                openai_compat: true,
                priority: 2,
            },
        ));
        let ep_good = Arc::new(crate::llm::pool::ProviderEndpoint::from_spec(
            crate::llm::pool::EndpointSpec {
                name: "ollama-fast",
                base_url: &format!("http://{addr}/good"),
                api_key: None,
                model: "llama3.2:latest",
                tier: crate::llm::pool::Tier::FastVoice,
                is_local_gpu: false,
                openai_compat: true,
                priority: 9,
            },
        ));
        assert!(!ep_hermes.supports_tools());
        assert!(ep_good.supports_tools());

        let pool = crate::llm::pool::ProviderPool {
            client: reqwest::Client::new(),
            endpoints: vec![ep_hermes, ep_flaky, ep_good],
            dynamic_overrides: std::sync::RwLock::new(Vec::new()),
            stream_cancel: std::sync::atomic::AtomicBool::new(false),
            last_prewarm_epoch_s: std::sync::atomic::AtomicU64::new(0),
        };
        let msgs = vec![serde_json::json!({"role": "user", "content": "list /tmp"})];
        let tools = vec![serde_json::json!({
            "type": "function",
            "function": {"name": "fs_list", "parameters": {"type": "object"}}
        })];
        let outcome = match pool
            .chat_with_tools(crate::llm::pool::Tier::FastVoice, &msgs, &tools, 128)
            .await
        {
            Ok(o) => o,
            Err(err) => panic!("expected fallback tool outcome, got error: {err}"),
        };
        assert_eq!(
            hermes_hits.load(Ordering::SeqCst),
            0,
            "supports_tools=false primary must receive zero HTTP hits on tool turns"
        );
        assert_eq!(flaky_hits.load(Ordering::SeqCst), 1);
        assert_eq!(outcome.provider, "ollama-fast");
        assert_eq!(outcome.tool_calls.len(), 1);
        assert_eq!(outcome.failed_attempts.len(), 1);
        assert_eq!(outcome.failed_attempts[0].provider, "tool-flaky");
        assert_eq!(outcome.failed_attempts[0].error, "empty_tool_response");
    }
}
