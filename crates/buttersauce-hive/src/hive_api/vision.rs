//! Multi-backend live camera/screen vision capture and analysis (Gemini, OpenRouter, NIM, Ollama).

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{json, Value};

pub static LOCAL_VISION_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

struct LocalVisionGuard;
impl LocalVisionGuard {
    fn enter() -> Self {
        LOCAL_VISION_IN_FLIGHT.store(true, Ordering::SeqCst);
        Self
    }
}
impl Drop for LocalVisionGuard {
    fn drop(&mut self) {
        LOCAL_VISION_IN_FLIGHT.store(false, Ordering::SeqCst);
    }
}

struct CapturedVisionFrame {
    label: String,
    b64: String,
    bytes_len: usize,
}

struct VisionMeta<'a> {
    source: &'a str,
    model: &'a str,
    bytes: usize,
    frames_analyzed: usize,
    motion_pct: Option<f64>,
    motion_peak_2s: Option<f64>,
    motion_region: Option<&'a str>,
    fps_actual: Option<f64>,
}

fn vision_ok_payload(meta: VisionMeta<'_>, analysis: String) -> Value {
    let low_model = meta.model.to_ascii_lowercase();
    let (egress, provider) = if low_model.starts_with("ollama/") || low_model.contains("qwen2.5vl")
    {
        ("local", "ollama")
    } else if low_model.starts_with("gemini") {
        ("cloud", "gemini")
    } else if low_model.starts_with("openrouter") {
        ("cloud", "openrouter")
    } else if low_model.starts_with("nvidia") || low_model.starts_with("nim") {
        ("cloud", "nim")
    } else {
        ("cloud", "cloud")
    };
    json!({
        "ok": true,
        "source": meta.source,
        "model": meta.model,
        "vision_egress": egress,
        "vision_provider": provider,
        "bytes": meta.bytes,
        "frames_analyzed": meta.frames_analyzed,
        "motion_pct": meta.motion_pct,
        "motion_peak_2s": meta.motion_peak_2s,
        "motion_region": meta.motion_region,
        "fps_actual": meta.fps_actual,
        "analysis": analysis,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VisionSource {
    Camera,
    Screen,
}

pub(crate) fn parse_vision_source(raw: &str) -> Result<VisionSource, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "camera" | "cam" => Ok(VisionSource::Camera),
        "screen" => Ok(VisionSource::Screen),
        other => Err(format!(
            "unsupported vision source `{other}` (expected `camera` or `screen`)"
        )),
    }
}

fn unix_now_secs() -> u64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs(),
        Err(err) => {
            tracing::warn!(%err, "vision clock precedes UNIX_EPOCH; clamping to 0");
            0
        }
    }
}

async fn try_nvidia_vision(
    client: &reqwest::Client,
    meta: VisionMeta<'_>,
    openai_content: &[Value],
) -> Result<Value, String> {
    static NVIDIA_VL_COOLDOWN_UNTIL: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    let now_secs = unix_now_secs();
    if now_secs < NVIDIA_VL_COOLDOWN_UNTIL.load(Ordering::Relaxed) {
        return Err("nvidia_vision: cooldown".into());
    }
    let nv_key =
        match std::env::var("NVIDIA_NIM_API_KEY").or_else(|_| std::env::var("NVIDIA_API_KEY")) {
            Ok(key) if !key.trim().is_empty() => key,
            _ => return Err("nvidia_vision: no key".into()),
        };
    let chat_url = crate::frame_firewall::nim_chat_url();
    let nv_model = "nvidia/nemotron-3.5-super-vl-120b-a12b";
    let body = json!({
        "model": nv_model,
        "messages": [{
            "role": "user",
            "content": openai_content,
        }],
        "temperature": 0.1,
        "max_tokens": 900,
        "stream": false,
        "chat_template_kwargs": { "enable_thinking": false }
    });
    match client
        .post(&chat_url)
        .bearer_auth(nv_key.trim())
        .json(&body)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            let parsed = resp
                .json::<Value>()
                .await
                .map_err(|_| "nvidia_vision: invalid json".to_string())?;
            let analysis = parsed["choices"][0]["message"]["content"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            if analysis.is_empty() {
                return Err("nvidia_vision: empty analysis".into());
            }
            Ok(vision_ok_payload(
                VisionMeta {
                    model: nv_model,
                    ..meta
                },
                analysis,
            ))
        }
        Ok(resp) => {
            let code = resp.status().as_u16();
            if code == 429 {
                NVIDIA_VL_COOLDOWN_UNTIL.store(now_secs.saturating_add(45), Ordering::Relaxed);
            }
            Err(format!("nvidia_vision: http_{code}"))
        }
        Err(err) => Err(format!("nvidia_vision: {err}")),
    }
}

async fn try_gemini_once(
    client: &reqwest::Client,
    meta: VisionMeta<'_>,
    prompt: &str,
    frames: &[CapturedVisionFrame],
) -> Result<Value, String> {
    let key = match std::env::var("GEMINI_API_KEY").or_else(|_| std::env::var("GOOGLE_API_KEY")) {
        Ok(key) if !key.trim().is_empty() => key,
        _ => return Err("gemini_vision: no key".into()),
    };
    let model = std::env::var("BUTTERSAUCE_CLOUD_VISION_MODEL")
        .unwrap_or_else(|_| "gemini-3-flash-preview".into());
    let model = model.trim().to_string();
    if model.is_empty() {
        return Err("gemini_vision: no model".into());
    }
    let mut parts = vec![json!({ "text": prompt })];
    for frame in frames {
        parts.push(json!({
            "inline_data": { "mime_type": "image/jpeg", "data": frame.b64 }
        }));
    }
    let body = json!({
        "contents": [{ "parts": parts }],
        "generationConfig": { "temperature": 0.1, "maxOutputTokens": 900 }
    });
    let resp = client
        .post(crate::frame_firewall::gemini_generate_url(&model))
        .header("x-goog-api-key", key.trim())
        .json(&body)
        .send()
        .await
        .map_err(|err| format!("gemini_vision: {err}"))?;
    if !resp.status().is_success() {
        return Err(format!("gemini_vision: http_{}", resp.status().as_u16()));
    }
    let parsed: Value = resp
        .json()
        .await
        .map_err(|err| format!("gemini_vision: {err}"))?;
    let analysis = parsed["candidates"][0]["content"]["parts"][0]["text"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    if analysis.is_empty() {
        return Err("gemini_vision: empty analysis".into());
    }
    Ok(vision_ok_payload(
        VisionMeta {
            model: &model,
            ..meta
        },
        analysis,
    ))
}

async fn try_openrouter_once(
    client: &reqwest::Client,
    meta: VisionMeta<'_>,
    openai_content: &[Value],
) -> Result<Value, String> {
    let key = match std::env::var("OPENROUTER_API_KEY") {
        Ok(key) if !key.trim().is_empty() => key,
        _ => return Err("openrouter_vision: no key".into()),
    };
    let model = std::env::var("BUTTERSAUCE_CLOUD_VISION_MODEL")
        .map_err(|_| "openrouter_vision: BUTTERSAUCE_CLOUD_VISION_MODEL is required".to_string())?;
    let model = model.trim().to_string();
    if model.is_empty() {
        return Err("openrouter_vision: BUTTERSAUCE_CLOUD_VISION_MODEL is required".into());
    }
    let body = json!({
        "model": model,
        "messages": [{ "role": "user", "content": openai_content }],
        "temperature": 0.1,
        "max_tokens": 900
    });
    let resp = client
        .post(crate::frame_firewall::openrouter_chat_url())
        .bearer_auth(key.trim())
        .json(&body)
        .send()
        .await
        .map_err(|err| format!("openrouter_vision: {err}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "openrouter_vision: http_{}",
            resp.status().as_u16()
        ));
    }
    let parsed: Value = resp
        .json()
        .await
        .map_err(|err| format!("openrouter_vision: {err}"))?;
    let analysis = parsed["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    if analysis.is_empty() {
        return Err("openrouter_vision: empty analysis".into());
    }
    Ok(vision_ok_payload(
        VisionMeta {
            model: &model,
            ..meta
        },
        analysis,
    ))
}

pub async fn run_vision_analyze(source: &str, prompt: &str) -> Result<Value, String> {
    let parsed = parse_vision_source(source)?;
    let mut face_scan = None;
    let grounded_extra = if parsed == VisionSource::Camera {
        match crate::face_id::fetch_and_scan_camera(true).await {
            Ok(scan) => {
                let block = format!(
                    "{}\n{}{}\n",
                    crate::face_id::identity_prompt_block(&scan),
                    crate::face_id::known_people_prompt_block(),
                    ""
                );
                face_scan = Some(scan);
                block
            }
            Err(err) => {
                tracing::warn!(%err, "local face scan unavailable for camera LOOK");
                crate::face_id::known_people_prompt_block()
            }
        }
    } else {
        String::new()
    };
    let prompt = if grounded_extra.trim().is_empty() {
        prompt.to_string()
    } else {
        format!("{grounded_extra}\n{prompt}")
    };
    let mut payload = run_vision_analyze_raw(source, &prompt).await?;
    if let Some(scan) = face_scan.as_ref() {
        crate::face_id::attach_scan_to_payload(&mut payload, scan);
    }
    Ok(payload)
}

async fn run_vision_analyze_raw(source: &str, prompt: &str) -> Result<Value, String> {
    use base64::Engine;
    let parsed_source = parse_vision_source(source)?;
    if parsed_source == VisionSource::Screen {
        let title = crate::screen_session::fresh_window_title(2_000);
        let class = crate::screen_session::focus_class();
        if crate::engine::agent_guard_self_window(&title, &class) {
            return Ok(serde_json::json!({
                "ok": true,
                "source": "screen",
                "vision_egress": "none",
                "vision_provider": "none",
                "analysis": crate::engine::agent_guard_self_window_note(),
                "self_window": true,
            }));
        }
    }
    let client = crate::frame_firewall::vision_http_client()?;

    let want_camera = parsed_source == VisionSource::Camera;
    let canonical_source = if want_camera { "camera" } else { "screen" };
    let mut frames: Vec<CapturedVisionFrame> = Vec::new();
    let mut motion_pct: Option<f64> = None;
    let mut motion_peak_2s: Option<f64> = None;
    let mut motion_region: Option<String> = None;
    let mut fps_actual: Option<f64> = None;

    if want_camera {
        async fn fetch_burst(cli: &reqwest::Client) -> Option<Value> {
            let resp = match crate::vision::cam_get(
                cli,
                "http://127.0.0.1:8765/stream/burst.json?count=2&span_ms=1000",
            )
            .send()
            .await
            {
                Ok(r) => r,
                Err(err) => {
                    tracing::debug!(%err, "camera burst fetch failed");
                    return None;
                }
            };
            if !resp.status().is_success() {
                return None;
            }
            match resp.json::<Value>().await {
                Ok(val) => Some(val),
                Err(err) => {
                    tracing::warn!(%err, "camera burst returned invalid JSON");
                    None
                }
            }
        }

        let mut burst_val = fetch_burst(client).await;
        if burst_val
            .as_ref()
            .and_then(|v| v["frames"].as_array())
            .is_none_or(|a| a.is_empty())
        {
            if crate::screen_session::is_on() {
                if let Err(err) = buttersauce_sandbox::run_async(
                    "systemctl",
                    &["--user", "start", "buttersauce-camera"],
                )
                .await
                {
                    tracing::warn!(%err, "failed starting buttersauce-camera.service on demand");
                }
                for _ in 0..8 {
                    tokio::time::sleep(std::time::Duration::from_millis(280)).await;
                    let candidate = fetch_burst(client).await;
                    if candidate
                        .as_ref()
                        .and_then(|v| v["frames"].as_array())
                        .is_some_and(|a| !a.is_empty())
                    {
                        burst_val = candidate;
                        break;
                    }
                }
            }
        } else if burst_val
            .as_ref()
            .and_then(|v| v["frames"].as_array())
            .and_then(|a| a.last())
            .and_then(|f| f["age_ms"].as_u64())
            .is_some_and(|age| age > 1500)
        {
            tokio::time::sleep(std::time::Duration::from_millis(180)).await;
            if let Some(fresher) = fetch_burst(client).await {
                if fresher["frames"].as_array().is_some_and(|a| !a.is_empty()) {
                    burst_val = Some(fresher);
                }
            }
        }

        if let Some(bv) = burst_val {
            let newest_age_ms = bv
                .get("frames")
                .and_then(|v| v.as_array())
                .and_then(|a| a.last())
                .and_then(|f| f.get("age_ms"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            if newest_age_ms > 5000 {
                return Err(format!(
                    "camera stream frame is stale ({newest_age_ms}ms old); refusing old-frame analysis"
                ));
            }
            motion_pct = bv.get("motion_pct").and_then(|v| v.as_f64());
            motion_peak_2s = bv.get("motion_peak_2s").and_then(|v| v.as_f64());
            motion_region = bv
                .get("motion_region")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            fps_actual = bv.get("fps_actual").and_then(|v| v.as_f64());
            if let Some(arr) = bv.get("frames").and_then(|v| v.as_array()) {
                for f in arr {
                    let age_ms = f.get("age_ms").and_then(|v| v.as_u64()).unwrap_or(0);
                    if age_ms > 4000 {
                        continue;
                    }
                    let b64 = f.get("b64").and_then(|v| v.as_str()).unwrap_or("").trim();
                    if b64.is_empty() {
                        continue;
                    }
                    let label = f
                        .get("label")
                        .and_then(|v| v.as_str())
                        .unwrap_or("frame")
                        .to_string();
                    let bytes_len = f
                        .get("bytes")
                        .and_then(|v| v.as_u64())
                        .map(|n| n as usize)
                        .unwrap_or_else(|| (b64.len() * 3) / 4);
                    frames.push(CapturedVisionFrame {
                        label,
                        b64: b64.to_string(),
                        bytes_len,
                    });
                }
            }
        }

        if frames.is_empty() {
            if let Ok(r) = crate::vision::cam_get(client, "http://127.0.0.1:8765/stream/camera.jpg")
                .send()
                .await
            {
                if r.status().is_success() {
                    if let Ok(b) = r.bytes().await {
                        if !b.is_empty() {
                            frames.push(CapturedVisionFrame {
                                label: "NOW".into(),
                                b64: base64::engine::general_purpose::STANDARD.encode(&b),
                                bytes_len: b.len(),
                            });
                        }
                    }
                }
            }
        }
        if frames.is_empty() {
            return Err(
                "camera frame unavailable at :8765/stream/burst.json or /stream/camera.jpg".into(),
            );
        }
    } else if let Some(jpeg) = crate::screen_session::fresh_jpeg(1_500) {
        frames.push(CapturedVisionFrame {
            label: "NOW".into(),
            b64: base64::engine::general_purpose::STANDARD.encode(&jpeg),
            bytes_len: jpeg.len(),
        });
    } else {
        match crate::screen_session::capture_desktop_jpeg().await {
            Ok(jpeg) => frames.push(CapturedVisionFrame {
                label: "NOW".into(),
                b64: base64::engine::general_purpose::STANDARD.encode(&jpeg),
                bytes_len: jpeg.len(),
            }),
            Err(err) => return Err(err),
        }
    }

    if want_camera && motion_peak_2s.unwrap_or(0.0) < 12.0 && frames.len() > 1 {
        let last = frames.pop();
        frames.clear();
        if let Some(f) = last {
            frames.push(f);
        }
    }

    let total_bytes: usize = frames.iter().map(|f| f.bytes_len).sum();
    let motion_line = if want_camera {
        format!(
            "Camera telemetry: {} chronological frame(s) ending NOW; live pixel motion={:.1}% (peak_2s={:.1}%, region={}). ",
            frames.len(),
            motion_pct.unwrap_or(0.0),
            motion_peak_2s.unwrap_or(0.0),
            motion_region.as_deref().unwrap_or("unknown"),
        )
    } else {
        String::new()
    };
    let sequence_rule = if frames.len() > 1 {
        "Examine frames chronologically ending with Frame NOW; prioritize exact current state in Frame NOW plus clear movement across frames. "
    } else {
        ""
    };
    let grounded_prompt = format!(
        "{motion_line}{sequence_rule}Start directly with what is clearly visible in Frame NOW (no '**Chronological Analysis of Frames:**' boilerplate). \
Give concrete spatial detail: foreground person (hair, facial hair, clothing, posture, items held), desk/surface items in sight, background shelves/furniture left-to-right, and readable on-screen text/code verbatim. \
If background shelves, distant items, or dark/covered areas are too small or blurry to resolve individually, explicitly say they are too small or blurry to identify cleanly — NEVER guess toy brands, LEGO figures, model cars, books, laptops, plants, or a phone/watch that is out of sight. \
Use the local face-gallery identity block when present. If a face is unmatched, describe visible traits and say the person is not yet in the gallery; do not invent a name.\n\nRequest: {prompt}"
    );
    let mut errors: Vec<String> = Vec::new();
    let mut openai_content: Vec<Value> = vec![json!({ "type": "text", "text": grounded_prompt })];
    for (idx, frame) in frames.iter().enumerate() {
        if frames.len() > 1 {
            openai_content.push(json!({
                "type": "text",
                "text": format!("Frame {}/{} ({})", idx + 1, frames.len(), frame.label),
            }));
        }
        openai_content.push(json!({
            "type": "image_url",
            "image_url": { "url": format!("data:image/jpeg;base64,{}", frame.b64) },
        }));
    }
    if parsed_source == VisionSource::Screen {
        let class = crate::screen_session::focus_class();
        let window_id = crate::screen_session::focus_id();
        let meta = VisionMeta {
            source: canonical_source,
            model: "",
            bytes: total_bytes,
            frames_analyzed: frames.len(),
            motion_pct,
            motion_peak_2s,
            motion_region: motion_region.as_deref(),
            fps_actual,
        };
        let prompt_low = prompt.to_ascii_lowercase();
        let prompt_forces_local = [
            "stay on this machine",
            "stay local",
            "keep it local",
            "local only",
            "offline only",
        ]
        .iter()
        .any(|k| prompt_low.contains(k));
        if !crate::screen_session::cloud_on() || prompt_forces_local {
            crate::screen_session::log_frame_sent("local", total_bytes, &class, &window_id);
            return match run_ollama_vision_with_frames(OllamaVisionReq {
                client,
                source: canonical_source,
                prompt: &grounded_prompt,
                frames: &frames,
                total_bytes,
                motion_pct,
                motion_peak_2s,
                motion_region: motion_region.as_deref(),
                fps_actual,
            })
            .await
            {
                Ok(mut val) => {
                    val["vision_egress"] = json!("local");
                    val["vision_provider"] = json!("ollama");
                    Ok(val)
                }
                Err(err) => Err(format!("local vision unavailable: {err}")),
            };
        }
        let provider = std::env::var("BUTTERSAUCE_CLOUD_VISION_PROVIDER")
            .unwrap_or_else(|_| "nim".into())
            .trim()
            .to_ascii_lowercase();
        crate::screen_session::log_frame_sent(&provider, total_bytes, &class, &window_id);
        let cloud_res = match provider.as_str() {
            "nim" => try_nvidia_vision(client, meta, &openai_content).await,
            "gemini" => try_gemini_once(client, meta, &grounded_prompt, &frames).await,
            "openrouter" => try_openrouter_once(client, meta, &openai_content).await,
            other => Err(format!("unknown cloud vision provider {other}")),
        };
        return cloud_res.map(|mut val| {
            val["vision_egress"] = json!("cloud");
            val["vision_provider"] = json!(provider);
            val
        });
    }

    static GEMINI_COOLDOWN_UNTIL: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    let now_secs = unix_now_secs();

    if now_secs >= GEMINI_COOLDOWN_UNTIL.load(Ordering::Relaxed) {
        if let Ok(key) =
            std::env::var("GEMINI_API_KEY").or_else(|_| std::env::var("GOOGLE_API_KEY"))
        {
            if !key.trim().is_empty() {
                let mut cam_models: Vec<String> = Vec::new();
                if let Ok(pref) = std::env::var("DESK_VOICE_RESEARCH_MODEL") {
                    if !pref.trim().is_empty() {
                        cam_models.push(pref);
                    }
                }
                for fb in ["gemini-3-flash-preview", "gemini-2.5-flash"] {
                    if !cam_models.iter().any(|m| m == fb) {
                        cam_models.push(fb.to_string());
                    }
                }
                let mut parts = vec![json!({ "text": grounded_prompt })];
                for (idx, frame) in frames.iter().enumerate() {
                    if frames.len() > 1 {
                        parts.push(json!({
                            "text": format!("Frame {}/{} ({})", idx + 1, frames.len(), frame.label)
                        }));
                    }
                    parts.push(json!({
                        "inline_data": { "mime_type": "image/jpeg", "data": frame.b64 }
                    }));
                }
                let body = json!({
                    "contents": [{ "parts": parts }],
                    "generationConfig": {
                        "temperature": 0.1,
                        "maxOutputTokens": 1200,
                        "mediaResolution": "MEDIA_RESOLUTION_HIGH",
                        "thinkingConfig": { "thinkingBudget": 0 }
                    }
                });
                for model in cam_models {
                    let url = crate::frame_firewall::gemini_generate_url(&model);
                    match client
                        .post(&url)
                        .header("x-goog-api-key", key.trim())
                        .json(&body)
                        .send()
                        .await
                    {
                        Ok(resp) if resp.status().is_success() => {
                            if let Ok(parsed) = resp.json::<Value>().await {
                                let analysis = parsed["candidates"][0]["content"]["parts"][0]
                                    ["text"]
                                    .as_str()
                                    .unwrap_or("")
                                    .trim()
                                    .to_string();
                                if !analysis.is_empty() {
                                    return Ok(vision_ok_payload(
                                        VisionMeta {
                                            source,
                                            model: &model,
                                            bytes: total_bytes,
                                            frames_analyzed: frames.len(),
                                            motion_pct,
                                            motion_peak_2s,
                                            motion_region: motion_region.as_deref(),
                                            fps_actual,
                                        },
                                        analysis,
                                    ));
                                }
                                errors.push(format!("gemini({model}): empty analysis"));
                            } else {
                                errors.push(format!("gemini({model}): invalid json"));
                            }
                        }
                        Ok(resp) => {
                            let code = resp.status().as_u16();
                            if matches!(code, 429) {
                                GEMINI_COOLDOWN_UNTIL
                                    .store(now_secs.saturating_add(90), Ordering::Relaxed);
                            } else if matches!(code, 403 | 404) {
                                GEMINI_COOLDOWN_UNTIL
                                    .store(now_secs.saturating_add(300), Ordering::Relaxed);
                            }
                            errors.push(format!("gemini({model}): http_{code}"));
                        }
                        Err(e) => errors.push(format!("gemini({model}): {e}")),
                    }
                }
            }
        }
    }

    static OPENROUTER_PAID_COOLDOWN_UNTIL: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    static OPENROUTER_FREE_COOLDOWN_UNTIL: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    if let Ok(or_key) = std::env::var("OPENROUTER_API_KEY") {
        if !or_key.trim().is_empty() {
            let paid_allowed = now_secs >= OPENROUTER_PAID_COOLDOWN_UNTIL.load(Ordering::Relaxed);
            let free_allowed = now_secs >= OPENROUTER_FREE_COOLDOWN_UNTIL.load(Ordering::Relaxed);
            let mut or_candidates: Vec<(&str, u32, bool)> = Vec::new();
            if paid_allowed {
                or_candidates.push(("google/gemini-2.5-flash", 900, true));
                or_candidates.push(("openai/gpt-4o", 700, true));
            }
            if free_allowed {
                or_candidates.push(("google/gemma-4-31b-it:free", 1400, false));
                or_candidates.push(("google/gemma-4-26b-a4b-it:free", 1400, false));
            }

            for (or_model, budget_tokens, is_paid) in or_candidates {
                if is_paid && now_secs < OPENROUTER_PAID_COOLDOWN_UNTIL.load(Ordering::Relaxed) {
                    continue;
                }
                if !is_paid && now_secs < OPENROUTER_FREE_COOLDOWN_UNTIL.load(Ordering::Relaxed) {
                    continue;
                }
                let body = json!({
                    "model": or_model,
                    "messages": [{
                        "role": "user",
                        "content": openai_content,
                    }],
                    "temperature": 0.1,
                    "max_tokens": budget_tokens,
                    "reasoning": { "effort": "none", "exclude": true },
                });
                match client
                    .post(crate::frame_firewall::openrouter_chat_url())
                    .bearer_auth(or_key.trim())
                    .header("HTTP-Referer", "https://buttersauce.local")
                    .header("X-Title", "BUTTERSAUCE Vision")
                    .json(&body)
                    .send()
                    .await
                {
                    Ok(resp) if resp.status().is_success() => {
                        if let Ok(parsed) = resp.json::<Value>().await {
                            let analysis = parsed["choices"][0]["message"]["content"]
                                .as_str()
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            if !analysis.is_empty() {
                                return Ok(vision_ok_payload(
                                    VisionMeta {
                                        source,
                                        model: or_model,
                                        bytes: total_bytes,
                                        frames_analyzed: frames.len(),
                                        motion_pct,
                                        motion_peak_2s,
                                        motion_region: motion_region.as_deref(),
                                        fps_actual,
                                    },
                                    analysis,
                                ));
                            }
                            errors.push(format!("openrouter({or_model}): empty analysis"));
                        }
                    }
                    Ok(resp) => {
                        let code = resp.status().as_u16();
                        if code == 402 && is_paid {
                            OPENROUTER_PAID_COOLDOWN_UNTIL
                                .store(now_secs.saturating_add(600), Ordering::Relaxed);
                        } else if !is_paid && code == 429 {
                            OPENROUTER_FREE_COOLDOWN_UNTIL
                                .store(now_secs.saturating_add(300), Ordering::Relaxed);
                        }
                        errors.push(format!(
                            "openrouter({or_model}@{budget_tokens}): http_{code}"
                        ));
                    }
                    Err(e) => errors.push(format!("openrouter({or_model}): {e}")),
                }
            }
        }
    }

    if !errors.is_empty() {
        tracing::warn!(
            ?errors,
            "vision falling back to NVIDIA NIM / local Ollama VL"
        );
    }

    if source != "screen" {
        match try_nvidia_vision(
            client,
            VisionMeta {
                source,
                model: "",
                bytes: total_bytes,
                frames_analyzed: frames.len(),
                motion_pct,
                motion_peak_2s,
                motion_region: motion_region.as_deref(),
                fps_actual,
            },
            &openai_content,
        )
        .await
        {
            Ok(val) => return Ok(val),
            Err(err) => {
                tracing::warn!(%err, "vision NIM failed");
                errors.push(err);
            }
        }
    }

    match run_ollama_vision_with_frames(OllamaVisionReq {
        client,
        source,
        prompt: &grounded_prompt,
        frames: &frames,
        total_bytes,
        motion_pct,
        motion_peak_2s,
        motion_region: motion_region.as_deref(),
        fps_actual,
    })
    .await
    {
        Ok(val) => return Ok(val),
        Err(e) => errors.push(format!("ollama_vision: {e}")),
    }

    if errors.is_empty() {
        Err("No vision backend configured or reachable".into())
    } else {
        Err(format!("vision failed ({})", errors.join("; ")))
    }
}

struct OllamaVisionReq<'a> {
    client: &'a reqwest::Client,
    source: &'a str,
    prompt: &'a str,
    frames: &'a [CapturedVisionFrame],
    total_bytes: usize,
    motion_pct: Option<f64>,
    motion_peak_2s: Option<f64>,
    motion_region: Option<&'a str>,
    fps_actual: Option<f64>,
}

async fn run_ollama_vision_with_frames(req: OllamaVisionReq<'_>) -> Result<Value, String> {
    let vlm =
        std::env::var("BUTTERSAUCE_LOCAL_VISION_MODEL").unwrap_or_else(|_| "qwen2.5vl:3b".into());
    let images: Vec<&str> = if req.frames.len() >= 2 {
        vec![
            req.frames[0].b64.as_str(),
            req.frames[req.frames.len() - 1].b64.as_str(),
        ]
    } else {
        req.frames.iter().map(|f| f.b64.as_str()).collect()
    };
    let _vision_guard = LocalVisionGuard::enter();
    let analyzed_count = images.len();
    let body = json!({
        "model": vlm,
        "stream": false,
        "keep_alive": crate::llm::pool::ollama_keep_alive_for_world(false, false),
        "options": { "num_predict": 450, "temperature": 0.1 },
        "messages": [{
            "role": "user",
            "content": req.prompt,
            "images": images,
        }],
    });
    let resp = req
        .client
        .post(crate::frame_firewall::ollama_chat_url())
        .timeout(std::time::Duration::from_secs(45))
        .json(&body)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("http_{}", resp.status().as_u16()));
    }
    let parsed: Value = resp.json().await.map_err(|e| e.to_string())?;
    let analysis = parsed["message"]["content"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    if analysis.is_empty() {
        return Err("empty analysis".into());
    }
    let model_tag = format!("ollama/{vlm}");
    Ok(vision_ok_payload(
        VisionMeta {
            source: req.source,
            model: &model_tag,
            bytes: req.total_bytes,
            frames_analyzed: analyzed_count,
            motion_pct: req.motion_pct,
            motion_peak_2s: req.motion_peak_2s,
            motion_region: req.motion_region,
            fps_actual: req.fps_actual,
        },
        analysis,
    ))
}

/// Zero-cost local GPU vision pass for background motion monitoring without burning cloud VLM quotas.
pub async fn run_vision_analyze_local(source: &str, prompt: &str) -> Result<Value, String> {
    let client = crate::frame_firewall::vision_http_client()?;
    let bv = crate::vision::cam_get(
        client,
        "http://127.0.0.1:8765/stream/burst.json?count=3&span_ms=2000",
    )
    .send()
    .await
    .map_err(|e| e.to_string())?
    .json::<Value>()
    .await
    .map_err(|e| e.to_string())?;
    let motion_pct = bv.get("motion_pct").and_then(|v| v.as_f64());
    let motion_peak_2s = bv.get("motion_peak_2s").and_then(|v| v.as_f64());
    let motion_region = bv.get("motion_region").and_then(|v| v.as_str());
    let fps_actual = bv.get("fps_actual").and_then(|v| v.as_f64());
    let mut frames = Vec::new();
    if let Some(arr) = bv.get("frames").and_then(|v| v.as_array()) {
        for f in arr {
            let b64 = f.get("b64").and_then(|v| v.as_str()).unwrap_or("").trim();
            if b64.is_empty() {
                continue;
            }
            let label = f
                .get("label")
                .and_then(|v| v.as_str())
                .unwrap_or("frame")
                .to_string();
            let bytes_len = f
                .get("bytes")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
                .unwrap_or_else(|| (b64.len() * 3) / 4);
            frames.push(CapturedVisionFrame {
                label,
                b64: b64.to_string(),
                bytes_len,
            });
        }
    }
    if frames.is_empty() {
        return Err("no frames for local vision".into());
    }
    let total_bytes: usize = frames.iter().map(|f| f.bytes_len).sum();
    run_ollama_vision_with_frames(OllamaVisionReq {
        client,
        source,
        prompt,
        frames: &frames,
        total_bytes,
        motion_pct,
        motion_peak_2s,
        motion_region,
        fps_actual,
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::{parse_vision_source, run_vision_analyze, VisionSource};

    #[test]
    fn parse_vision_source_rejects_bypass_and_unknown_sources() {
        assert_eq!(parse_vision_source("camera"), Ok(VisionSource::Camera));
        assert_eq!(parse_vision_source("cam"), Ok(VisionSource::Camera));
        assert_eq!(parse_vision_source("screen"), Ok(VisionSource::Screen));
        assert_eq!(parse_vision_source(" SCREEN "), Ok(VisionSource::Screen));
        assert!(parse_vision_source("desktop").is_err());
        assert!(parse_vision_source("both").is_err());
        assert!(parse_vision_source("").is_err());
        assert!(parse_vision_source("file:///etc/passwd").is_err());
    }

    #[tokio::test]
    async fn run_vision_analyze_fails_closed_on_unsupported_source() {
        let err = match run_vision_analyze("desktop", "describe screen").await {
            Ok(val) => panic!("unsupported source must fail closed, got {val}"),
            Err(e) => e,
        };
        assert!(
            err.contains("unsupported vision source"),
            "unexpected error message: {err}"
        );
    }
}
