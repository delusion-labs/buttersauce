//! Local GPU semaphore gate, throttle bitmask, VRAM budgeting, and Ollama residency policy.

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{Mutex as AsyncMutex, Semaphore, SemaphorePermit};

pub(crate) const SELF_INFERENCE_COOLDOWN_MS: u64 = 6_000;
const SELF_COOLDOWN_GRACE_MS: u64 = 3_000;
const SELF_COOLDOWN_POLL_MS: u64 = 200;

pub(crate) struct LocalInferencePermit<'a> {
    _permit: SemaphorePermit<'a>,
    last_local_finish_ms: &'a AtomicU64,
}

impl Drop for LocalInferencePermit<'_> {
    fn drop(&mut self) {
        let now_ms = super::unix_epoch_duration().as_millis() as u64;
        self.last_local_finish_ms.store(now_ms, Ordering::Release);
    }
}

pub(crate) fn is_within_self_cooldown(now_ms: u64, last_end_ms: u64, cooldown_ms: u64) -> bool {
    last_end_ms > 0 && now_ms.saturating_sub(last_end_ms) <= cooldown_ms
}

pub(super) struct LocalInferenceGate {
    pub(super) permits: Semaphore,
    pub(super) transitions: AsyncMutex<()>,
    throttle_reasons: AtomicU8,
    last_local_finish_ms: AtomicU64,
}

#[derive(Debug, Clone, Copy)]
pub enum GpuThrottleReason {
    GpuGuard,
    Awareness,
    External,
}

impl GpuThrottleReason {
    fn bit(self) -> u8 {
        match self {
            Self::GpuGuard => 1,
            Self::Awareness => 2,
            Self::External => 4,
        }
    }
}

impl LocalInferenceGate {
    pub(super) fn new() -> Self {
        Self {
            permits: Semaphore::new(1),
            transitions: AsyncMutex::new(()),
            throttle_reasons: AtomicU8::new(0),
            last_local_finish_ms: AtomicU64::new(0),
        }
    }

    pub(super) fn is_throttled(&self) -> bool {
        self.throttle_reasons.load(Ordering::Acquire) != 0
    }

    fn is_only_gpu_guard_throttled(&self) -> bool {
        self.throttle_reasons.load(Ordering::Acquire) == GpuThrottleReason::GpuGuard.bit()
    }

    pub(super) fn is_recently_finished(&self, now_ms: u64, cooldown_ms: u64) -> bool {
        is_within_self_cooldown(
            now_ms,
            self.last_local_finish_ms.load(Ordering::Acquire),
            cooldown_ms,
        )
    }

    pub(super) fn update_reason(&self, reason: GpuThrottleReason, throttled: bool) -> (bool, bool) {
        let bit = reason.bit();
        let previous = if throttled {
            self.throttle_reasons.fetch_or(bit, Ordering::AcqRel)
        } else {
            self.throttle_reasons.fetch_and(!bit, Ordering::AcqRel)
        };
        let current = if throttled {
            previous | bit
        } else {
            previous & !bit
        };
        (previous != 0, current != 0)
    }

    pub(super) async fn acquire_transition(&self) -> Result<SemaphorePermit<'_>, String> {
        self.permits
            .acquire()
            .await
            .map_err(|_| "local inference gate closed".to_string())
    }

    async fn wait_for_self_cooldown_clear(&self, grace: Duration, poll: Duration) {
        let now_ms = super::unix_epoch_duration().as_millis() as u64;
        if !self.is_only_gpu_guard_throttled()
            || !self.is_recently_finished(now_ms, SELF_INFERENCE_COOLDOWN_MS)
        {
            return;
        }
        let deadline = tokio::time::Instant::now() + grace;
        while self.is_only_gpu_guard_throttled() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(poll).await;
        }
    }

    pub(super) async fn acquire(&self) -> Result<LocalInferencePermit<'_>, String> {
        self.acquire_with_grace(
            Duration::from_millis(SELF_COOLDOWN_GRACE_MS),
            Duration::from_millis(SELF_COOLDOWN_POLL_MS),
        )
        .await
    }

    pub(super) async fn acquire_with_grace(
        &self,
        grace: Duration,
        poll: Duration,
    ) -> Result<LocalInferencePermit<'_>, String> {
        if self.is_throttled() {
            self.wait_for_self_cooldown_clear(grace, poll).await;
            if self.is_throttled() {
                return Err("local inference denied: GPU throttled".into());
            }
        }
        let permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| "local inference gate closed".to_string())?;
        if self.is_throttled() {
            self.wait_for_self_cooldown_clear(grace, poll).await;
            if self.is_throttled() {
                return Err("local inference denied: GPU throttled".into());
            }
        }
        Ok(LocalInferencePermit {
            _permit: permit,
            last_local_finish_ms: &self.last_local_finish_ms,
        })
    }

    pub(super) fn try_acquire(&self) -> Result<LocalInferencePermit<'_>, String> {
        if self.is_throttled() {
            return Err("local inference denied: GPU throttled".into());
        }
        let permit = self
            .permits
            .try_acquire()
            .map_err(|_| "local inference denied: another local request is active".to_string())?;
        if self.is_throttled() {
            return Err("local inference denied: GPU throttled".into());
        }
        Ok(LocalInferencePermit {
            _permit: permit,
            last_local_finish_ms: &self.last_local_finish_ms,
        })
    }
}

static LOCAL_INFERENCE_GATE: OnceLock<LocalInferenceGate> = OnceLock::new();

pub(super) fn local_inference_gate() -> &'static LocalInferenceGate {
    LOCAL_INFERENCE_GATE.get_or_init(LocalInferenceGate::new)
}

/// Adaptive Ollama model residency policy from GPU throttle state and free VRAM headroom.
pub fn compute_ollama_keep_alive(
    gpu_throttled: bool,
    vram_headroom_bytes: Option<u64>,
    is_embedding: bool,
) -> Value {
    if gpu_throttled {
        return json!(0);
    }
    let Some(headroom) = vram_headroom_bytes else {
        return json!(0);
    };
    const MIB: u64 = 1024 * 1024;
    if is_embedding && headroom >= 2048 * MIB {
        json!("10m")
    } else if headroom >= 3072 * MIB {
        json!("5m")
    } else if headroom >= 1536 * MIB {
        json!("90s")
    } else {
        json!(0)
    }
}

pub(crate) fn is_local_gpu_throttled() -> bool {
    local_inference_gate().is_throttled()
}

pub(crate) fn is_local_inference_active() -> bool {
    local_inference_gate().permits.available_permits() == 0
}

pub(crate) fn is_recently_local_inference_active(cooldown_ms: u64) -> bool {
    let gate = local_inference_gate();
    if gate.permits.available_permits() == 0 {
        return true;
    }
    let now_ms = super::unix_epoch_duration().as_millis() as u64;
    gate.is_recently_finished(now_ms, cooldown_ms)
}

pub(crate) fn ollama_keep_alive_for_world(gpu_throttled: bool, is_embedding: bool) -> Value {
    if let Ok(raw) = std::env::var("BUTTERSAUCE_OLLAMA_KEEP_ALIVE") {
        let trimmed = raw.trim();
        if trimmed == "0" {
            return json!(0);
        }
        if !trimmed.is_empty() {
            return json!(trimmed);
        }
    }
    let throttled = gpu_throttled || local_inference_gate().is_throttled();
    let now = crate::world::sensors::now_mono_ns();
    let verdict = crate::world::snapshot().can_load_model(0, now);
    let headroom_bytes = if verdict.known {
        verdict.headroom_bytes.map(|h| h.max(0) as u64)
    } else {
        None
    };
    compute_ollama_keep_alive(throttled, headroom_bytes, is_embedding)
}

async fn ollama_model_size(
    client: &reqwest::Client,
    ollama: &str,
    model: &str,
) -> Result<u64, String> {
    let response: Value = client
        .get(format!(
            "{}/api/tags",
            ollama.trim_end_matches("/v1").trim_end_matches('/')
        ))
        .timeout(Duration::from_secs(3))
        .send()
        .await
        .map_err(|error| format!("query local model metadata: {error}"))?
        .error_for_status()
        .map_err(|error| format!("query local model metadata: {error}"))?
        .json()
        .await
        .map_err(|error| format!("parse local model metadata: {error}"))?;

    model_size_from_tags(&response, model)
}

pub(super) fn model_size_from_tags(response: &Value, model: &str) -> Result<u64, String> {
    response["models"]
        .as_array()
        .and_then(|models| {
            models.iter().find_map(|candidate| {
                let name = candidate["name"]
                    .as_str()
                    .or_else(|| candidate["model"].as_str())?;
                let matches = name == model
                    || name.strip_suffix(":latest") == Some(model)
                    || model.strip_suffix(":latest") == Some(name);
                matches.then(|| candidate["size"].as_u64()).flatten()
            })
        })
        .filter(|size| *size > 0)
        .ok_or_else(|| format!("local model {model:?} missing/invalid in Ollama /api/tags"))
}

pub(super) fn required_vram_bytes(model_size: u64) -> Result<u64, String> {
    // Short-turn KV only. `can_load_model` subtracts the 1 GiB reserve from
    // free VRAM on top of this, so a larger pad denies a 9 GiB weight on a
    // 12 GiB card after other Ollama models are evicted.
    const CONTEXT_OVERHEAD: u64 = 256 * 1024 * 1024;
    model_size
        .checked_add(CONTEXT_OVERHEAD)
        .filter(|bytes| *bytes <= i64::MAX as u64)
        .ok_or_else(|| "local model VRAM requirement overflow".into())
}

async fn ollama_ps_models(client: &reqwest::Client, ollama: &str) -> Vec<(String, u64)> {
    let base = ollama.trim_end_matches("/v1").trim_end_matches('/');
    let Ok(resp) = client
        .get(format!("{base}/api/ps"))
        .timeout(Duration::from_secs(2))
        .send()
        .await
    else {
        return Vec::new();
    };
    let Ok(val) = resp.json::<Value>().await else {
        return Vec::new();
    };
    let Some(arr) = val["models"].as_array() else {
        tracing::debug!("ollama /api/ps response missing models array");
        return Vec::new();
    };
    arr.iter()
        .filter_map(|m| {
            let name = m["name"].as_str().or_else(|| m["model"].as_str())?;
            let vram = m["size_vram"].as_u64().unwrap_or(0);
            Some((name.to_string(), vram))
        })
        .collect()
}

fn ollama_name_matches(a: &str, b: &str) -> bool {
    a == b || a.strip_suffix(":latest") == Some(b) || b.strip_suffix(":latest") == Some(a)
}

async fn evict_other_ollama_models(
    client: &reqwest::Client,
    ollama: &str,
    keep_model: &str,
    loaded: &[(String, u64)],
) {
    let base = ollama.trim_end_matches("/v1").trim_end_matches('/');
    let mut evicted = false;
    for (name, _) in loaded {
        if ollama_name_matches(name, keep_model) || name.contains("embed") {
            continue;
        }
        match client
            .post(format!("{base}/api/generate"))
            .timeout(Duration::from_secs(3))
            .json(&json!({"model": name, "keep_alive": 0}))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                evicted = true;
            }
            Ok(resp) => {
                tracing::warn!(
                    model = %name,
                    status = %resp.status(),
                    "ollama model eviction returned non-success status"
                );
            }
            Err(err) => {
                tracing::warn!(model = %name, %err, "ollama model eviction request failed");
            }
        }
    }
    if evicted {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

pub(crate) async fn admit_local_inference(
    client: &reqwest::Client,
    ollama: &str,
    model: &str,
) -> Result<LocalInferencePermit<'static>, String> {
    let permit = local_inference_gate().acquire().await?;
    let loaded = ollama_ps_models(client, ollama).await;
    if loaded
        .iter()
        .any(|(name, _)| ollama_name_matches(name, model))
    {
        // Model is already resident in GPU VRAM; only check thermal / non-zero GPU freshness.
        let now = crate::world::sensors::now_mono_ns();
        let verdict = crate::world::snapshot().can_load_model(0, now);
        if verdict.known && verdict.ok {
            return Ok(permit);
        }
    }
    let model_size = ollama_model_size(client, ollama, model).await?;
    let required = required_vram_bytes(model_size)?;
    let now = crate::world::sensors::now_mono_ns();
    let mut verdict = crate::world::snapshot().can_load_model(required, now);
    if (!verdict.known || !verdict.ok) && !loaded.is_empty() {
        evict_other_ollama_models(client, ollama, model, &loaded).await;
        for _ in 0..6 {
            let now2 = crate::world::sensors::now_mono_ns();
            verdict = crate::world::snapshot().can_load_model(required, now2);
            if verdict.known && verdict.ok {
                break;
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    }
    if !verdict.known || !verdict.ok {
        return Err(format!(
            "local model {model:?} denied by VRAM/thermal policy: known={}, headroom_bytes={:?}, risk={:?}",
            verdict.known, verdict.headroom_bytes, verdict.risk
        ));
    }
    Ok(permit)
}

pub(crate) fn admit_local_inference_blocking(
    client: &reqwest::blocking::Client,
    ollama: &str,
    model: &str,
) -> Result<LocalInferencePermit<'static>, String> {
    let permit = local_inference_gate().try_acquire()?;
    let response: Value = client
        .get(format!(
            "{}/api/tags",
            ollama.trim_end_matches("/v1").trim_end_matches('/')
        ))
        .timeout(Duration::from_secs(3))
        .send()
        .map_err(|error| format!("query local model metadata: {error}"))?
        .error_for_status()
        .map_err(|error| format!("query local model metadata: {error}"))?
        .json()
        .map_err(|error| format!("parse local model metadata: {error}"))?;
    let model_size = model_size_from_tags(&response, model)?;
    let required = required_vram_bytes(model_size)?;
    let now = crate::world::sensors::now_mono_ns();
    let verdict = crate::world::snapshot().can_load_model(required, now);
    if !verdict.known || !verdict.ok {
        return Err(format!(
            "local model {model:?} denied by VRAM/thermal policy: known={}, headroom_bytes={:?}, risk={:?}",
            verdict.known, verdict.headroom_bytes, verdict.risk
        ));
    }
    Ok(permit)
}

pub(crate) async fn evict_local_models(models: &[&str]) -> Value {
    let gate = local_inference_gate();
    let Ok(_permit) = gate.permits.acquire().await else {
        return json!({"ok": false, "error": "local inference gate closed"});
    };
    let base = std::env::var("OLLAMA_API_BASE")
        .unwrap_or_else(|_| "http://127.0.0.1:11434".into())
        .trim_end_matches("/v1")
        .trim_end_matches('/')
        .to_string();
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
    {
        Ok(client) => client,
        Err(error) => return json!({"ok": false, "error": error.to_string()}),
    };
    let mut results = Vec::with_capacity(models.len());
    for model in models {
        let response = client
            .post(format!("{base}/api/generate"))
            .json(&json!({
                "model": model,
                "prompt": "",
                "keep_alive": 0,
                "stream": false,
            }))
            .send()
            .await;
        match response {
            Ok(response) => results.push(json!({
                "model": model,
                "status": response.status().as_u16(),
            })),
            Err(error) => results.push(json!({
                "model": model,
                "error": error.to_string(),
            })),
        }
    }
    json!({"ok": results.iter().all(|result| result["status"].as_u64().is_some_and(|s| s < 400)), "unloaded": results})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn self_cooldown_helper_bounds_recent_vs_stale_finishes() {
        assert!(!is_within_self_cooldown(10_000, 0, 6_000));
        assert!(is_within_self_cooldown(10_000, 9_500, 6_000));
        assert!(is_within_self_cooldown(16_000, 10_000, 6_000));
        assert!(!is_within_self_cooldown(16_001, 10_000, 6_000));
    }

    #[tokio::test]
    async fn local_gate_grace_waits_for_transient_self_spike_but_fails_closed_on_sustained_or_external(
    ) {
        let gate = Arc::new(LocalInferenceGate::new());
        // Simulate a just-finished local inference turn (Drop stamps last_local_finish_ms).
        {
            let permit = match gate.acquire().await {
                Ok(p) => p,
                Err(e) => panic!("initial acquire should succeed: {e}"),
            };
            drop(permit);
        }

        // Case 1: Transient GpuGuard spike clears during grace window -> acquire succeeds.
        gate.update_reason(GpuThrottleReason::GpuGuard, true);
        let gate_clear = Arc::clone(&gate);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            gate_clear.update_reason(GpuThrottleReason::GpuGuard, false);
        });
        let res_ok = gate
            .acquire_with_grace(Duration::from_millis(400), Duration::from_millis(15))
            .await;
        assert!(
            res_ok.is_ok(),
            "transient GpuGuard spike clearing within grace should admit"
        );
        drop(res_ok);

        // Case 2: Sustained GpuGuard saturation past grace window -> fails closed.
        gate.update_reason(GpuThrottleReason::GpuGuard, true);
        let res_sustained = gate
            .acquire_with_grace(Duration::from_millis(60), Duration::from_millis(15))
            .await;
        assert!(
            res_sustained.is_err(),
            "sustained GpuGuard throttle must fail closed"
        );

        // Case 3: External/Awareness throttle -> fails closed immediately even during self-cooldown.
        gate.update_reason(GpuThrottleReason::GpuGuard, false);
        gate.update_reason(GpuThrottleReason::External, true);
        let res_ext = gate
            .acquire_with_grace(Duration::from_millis(400), Duration::from_millis(15))
            .await;
        assert!(
            res_ext.is_err(),
            "External throttle must fail closed without waiting"
        );
    }
}
