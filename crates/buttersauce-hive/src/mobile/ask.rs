//! POST /api/mobile/ask — full cognitive loop for iPhone Air / Shortcuts.

use std::path::PathBuf;
use std::time::Duration;

use base64::Engine;
use buttersauce_events::ButtersauceEvent;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};
use uuid::Uuid;

use super::MobileState;
use crate::location::{self, LiveFix};

#[derive(Debug, Clone, Deserialize)]
pub struct MobileAskRequest {
    pub text: String,
    #[serde(default)]
    pub image_base64: Option<String>,
    #[serde(default)]
    pub coords: Option<MobileCoords>,
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub disable_hedge: Option<bool>,
    #[serde(default)]
    pub critic_mode: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MobileCoords {
    pub lat: f64,
    pub lon: f64,
    #[serde(default)]
    pub accuracy_m: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MobileActions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waze_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apple_maps_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub google_maps_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clipboard_text: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MobileAskResponse {
    pub ok: bool,
    pub speech: String,
    pub text: String,
    pub hud_card: serde_json::Value,
    pub actions: MobileActions,
    pub turn_id: String,
    pub route: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ocr: Option<String>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone)]
pub struct MobileAskError {
    pub turn_id: String,
    pub message: String,
}

pub async fn mobile_ask(
    state: &MobileState,
    req: MobileAskRequest,
) -> Result<MobileAskResponse, MobileAskError> {
    let t0 = std::time::Instant::now();
    let turn_id = Uuid::new_v4().to_string();
    let device = req.device.clone().unwrap_or_else(|| "mobile".into());
    let text = req.text.trim().to_string();
    if text.is_empty() && req.image_base64.is_none() {
        return Err(MobileAskError {
            turn_id,
            message: "empty text".into(),
        });
    }

    // 1) Fold phone coords into LIVE GPS origin
    if let Some(c) = &req.coords {
        let fix = LiveFix {
            lat: c.lat,
            lon: c.lon,
            accuracy_m: c.accuracy_m,
            altitude_m: None,
            source: device.clone(),
            ts_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            label: Some(format!("mobile · {device}")),
        };
        let path = location::default_store_path();
        if let Err(err) = location::apply_fix(&state.loc, &path, fix.clone()).await {
            warn!(%err, path = %path.display(), "failed persisting mobile GPS fix");
        }
        state
            .bb
            .emit(ButtersauceEvent::SceneObservation {
                ts: jiff::Timestamp::now(),
                source: "mobile_ask_location".into(),
                detail: location::status_json(Some(&fix)),
            })
            .await;
        info!(lat = fix.lat, lon = fix.lon, %device, "mobile coords → live GPS");
    }

    // 2) Optional vision / OCR from image_base64
    let ocr = if let Some(b64) = req.image_base64.as_deref() {
        match ocr_image_base64(b64).await {
            Ok(t) if !t.trim().is_empty() => {
                state
                    .bb
                    .emit(ButtersauceEvent::SceneObservation {
                        ts: jiff::Timestamp::now(),
                        source: format!("mobile:{device}"),
                        detail: serde_json::json!({"ocr": t, "turn_id": turn_id}),
                    })
                    .await;
                Some(t)
            }
            Ok(_) => None,
            Err(e) => {
                warn!(error = %e, "mobile OCR failed");
                None
            }
        }
    } else {
        None
    };

    let mut utterance = text.clone();
    if let Some(ref o) = ocr {
        utterance = format!("{utterance}\n\n[camera OCR]\n{o}\n[/camera OCR]");
    }

    // 3) Route through unified OODA / ReAct brain (CognitiveTrace + 8-tool registry)
    let ooda = crate::brain::execute_ooda_turn(
        state.bb.clone(),
        state.pool.clone(),
        state.snap.clone(),
        state.memory.clone(),
        state.loc.clone(),
        crate::brain::OodaRequest {
            turn_id: turn_id.clone(),
            text: utterance,
            source: device,
            desk_speak: false,
            origin: req.coords.as_ref().map(|c| (c.lat, c.lon)),
            detected_lang: None,
            lang_prob: 0.0,
            speaker_id: None,
            speaker_status: None,
            speaker_conf: 0.0,
            avg_token_prob: 1.0,
            min_token_prob: 1.0,
            uncertain_ratio: 0.0,
            max_no_speech_prob: 0.0,
            snr_db: 30.0,
            near_field_score: 1.0,
            uncertain_words: Vec::new(),
            duration_ms: 0,
        },
    )
    .await
    .map_err(|message| MobileAskError {
        turn_id: turn_id.clone(),
        message,
    })?;

    let full_text = ooda
        .hud_card
        .get("text")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| ooda.speech.clone());
    Ok(MobileAskResponse {
        ok: true,
        speech: ooda.speech.clone(),
        text: full_text,
        hud_card: ooda.hud_card,
        actions: MobileActions {
            waze_url: ooda.waze_url,
            apple_maps_url: ooda.apple_maps_url,
            google_maps_url: ooda.google_maps_url,
            clipboard_text: Some(ooda.speech),
        },
        turn_id: ooda.turn_id,
        route: ooda.route,
        ocr,
        elapsed_ms: t0.elapsed().as_millis() as u64,
    })
}

async fn ocr_image_base64(b64: &str) -> Result<String, String> {
    let raw = b64.split(',').next_back().unwrap_or(b64).trim();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(raw)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 12_000_000 {
        return Err("image too large".into());
    }
    let dir = PathBuf::from("/tmp/buttersauce-mobile-ocr");
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| e.to_string())?;
    let path = dir.join(format!("{}.jpg", Uuid::new_v4()));
    tokio::fs::write(&path, &bytes)
        .await
        .map_err(|e| e.to_string())?;

    // Prefer tesseract when installed — real OCR only.
    let path_s = path.display().to_string();
    let tess_args = [path_s.as_str(), "stdout", "-l", "eng+ita"];
    let fut = buttersauce_sandbox::run_async("tesseract", &tess_args);
    let out = tokio::time::timeout(Duration::from_secs(20), fut)
        .await
        .map_err(|_| "tesseract timeout".to_string())?
        .map_err(|e| format!("tesseract: {e}"))?;
    if let Err(err) = tokio::fs::remove_file(&path).await {
        if err.kind() != std::io::ErrorKind::NotFound {
            warn!(%err, path = %path.display(), "failed cleaning up temp mobile OCR image");
        }
    }
    if !out.success {
        return Err(format!("tesseract exit {}: {}", out.code, out.stderr));
    }
    Ok(out.stdout.as_str().trim().to_string())
}
