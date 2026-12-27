//! Local voice anti-spoofing gate (`aasist.onnx`) via ONNX Runtime (`ort`).
//! Evaluates raw 16 kHz mono PCM waveforms to catch TTS / voice-conversion / replay artifacts.
//! Never fabricates a passing score when `aasist.onnx` is absent.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use ort::session::{builder::GraphOptimizationLevel, Session};
use ort::value::Tensor;
use serde::Serialize;
use tracing::{info, warn};

/// Standard AASIST raw waveform input length (64,600 samples = ~4.04s @ 16 kHz).
pub const AASIST_WINDOW_SAMPLES: usize = 64_600;
pub const DEFAULT_BONAFIDE_THRESHOLD: f32 = 0.55;

#[derive(Debug, Clone, Serialize)]
pub struct AntiSpoofVerdict {
    pub model_loaded: bool,
    pub passed: bool,
    pub bonafide_score: Option<f32>,
    pub spoof_score: Option<f32>,
    pub threshold: f32,
    pub latency_ms: u64,
    pub reason: String,
}

pub struct AntiSpoofEngine {
    session: Option<Mutex<Session>>,
    threshold: f32,
    required: bool,
}

pub fn default_aasist_model_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("BUTTERSAUCE_ANTISPOOF_ONNX") {
        let pb = PathBuf::from(p.trim());
        if pb.is_file() {
            return Some(pb);
        }
    }
    for candidate in [
        PathBuf::from("models/aasist.onnx"),
        PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../models/aasist.onnx")),
    ] {
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    directories::UserDirs::new()
        .map(|u| u.home_dir().join("buttersauce/models/aasist.onnx"))
        .filter(|p| p.is_file())
}

/// Condition arbitrary 16 kHz mono PCM into the fixed 64,600-sample AASIST window
/// (center-cropped if longer, tiled/zero-padded if shorter).
pub fn prepare_aasist_window(pcm: &[f32]) -> Vec<f32> {
    let mut out = vec![0.0f32; AASIST_WINDOW_SAMPLES];
    if pcm.is_empty() {
        return out;
    }
    if pcm.len() >= AASIST_WINDOW_SAMPLES {
        let start = (pcm.len() - AASIST_WINDOW_SAMPLES) / 2;
        out.copy_from_slice(&pcm[start..start + AASIST_WINDOW_SAMPLES]);
    } else {
        let mut offset = 0usize;
        while offset < AASIST_WINDOW_SAMPLES {
            let take = (AASIST_WINDOW_SAMPLES - offset).min(pcm.len());
            out[offset..offset + take].copy_from_slice(&pcm[..take]);
            offset += take;
        }
    }
    out
}

/// Convert raw 2-class AASIST logits `[spoof_logit, bonafide_logit]` into probabilities.
pub fn logits_to_bonafide_prob(spoof_logit: f32, bonafide_logit: f32) -> (f32, f32) {
    let max_v = spoof_logit.max(bonafide_logit);
    let e_spoof = (spoof_logit - max_v).exp();
    let e_bona = (bonafide_logit - max_v).exp();
    let sum = (e_spoof + e_bona).max(1e-12);
    (e_bona / sum, e_spoof / sum)
}

impl AntiSpoofEngine {
    pub fn load_default() -> Self {
        let required = std::env::var("BUTTERSAUCE_ANTISPOOF_REQUIRED").as_deref() == Ok("1");
        let threshold = std::env::var("BUTTERSAUCE_ANTISPOOF_THRESHOLD")
            .ok()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .filter(|v| (0.1..=0.99).contains(v))
            .unwrap_or(DEFAULT_BONAFIDE_THRESHOLD);
        let model_path = default_aasist_model_path();
        Self::load_from_path(model_path.as_deref(), threshold, required)
    }

    fn load_session(model_path: &Path) -> Result<Session, String> {
        let env = crate::vad::ort_env()?;
        Session::builder(env)
            .map_err(|e| format!("Session::builder: {e}"))?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|e| format!("opt_level: {e}"))?
            .with_intra_threads(2)
            .map_err(|e| format!("intra_threads: {e}"))?
            .commit_from_file(model_path)
            .map_err(|e| format!("commit_from_file: {e}"))
    }

    pub fn load_from_path(path: Option<&Path>, threshold: f32, required: bool) -> Self {
        let session = path.and_then(|p| match Self::load_session(p) {
            Ok(s) => {
                info!(model = %p.display(), "AASIST anti-spoofing ONNX model loaded");
                Some(Mutex::new(s))
            }
            Err(err) => {
                warn!(model = %p.display(), %err, "failed loading AASIST ONNX model");
                None
            }
        });
        Self {
            session,
            threshold,
            required,
        }
    }

    pub fn evaluate_pcm(&self, pcm_16k: &[f32]) -> AntiSpoofVerdict {
        let t0 = Instant::now();
        let Some(sess_lock) = &self.session else {
            return AntiSpoofVerdict {
                model_loaded: false,
                passed: !self.required,
                bonafide_score: None,
                spoof_score: None,
                threshold: self.threshold,
                latency_ms: t0.elapsed().as_millis() as u64,
                reason: if self.required {
                    "aasist_model_missing_required".into()
                } else {
                    "aasist_model_not_installed".into()
                },
            };
        };
        let window = prepare_aasist_window(pcm_16k);
        let tensor = match Tensor::<f32>::from_array(([1usize, AASIST_WINDOW_SAMPLES], window)) {
            Ok(t) => t,
            Err(err) => {
                return AntiSpoofVerdict {
                    model_loaded: true,
                    passed: false,
                    bonafide_score: None,
                    spoof_score: None,
                    threshold: self.threshold,
                    latency_ms: t0.elapsed().as_millis() as u64,
                    reason: format!("aasist_tensor_error:{err}"),
                };
            }
        };
        let mut guard = match sess_lock.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let outputs = match guard.run(ort::inputs![tensor]) {
            Ok(o) => o,
            Err(err) => {
                return AntiSpoofVerdict {
                    model_loaded: true,
                    passed: false,
                    bonafide_score: None,
                    spoof_score: None,
                    threshold: self.threshold,
                    latency_ms: t0.elapsed().as_millis() as u64,
                    reason: format!("aasist_infer_error:{err}"),
                };
            }
        };
        let extracted: Vec<f32> = match outputs[0].try_extract_tensor::<f32>() {
            Ok((_, slice)) => slice.to_vec(),
            Err(_) => Vec::new(),
        };
        if extracted.len() < 2 {
            return AntiSpoofVerdict {
                model_loaded: true,
                passed: false,
                bonafide_score: None,
                spoof_score: None,
                threshold: self.threshold,
                latency_ms: t0.elapsed().as_millis() as u64,
                reason: "aasist_unexpected_output_shape".into(),
            };
        }
        let (bonafide, spoof) = logits_to_bonafide_prob(extracted[0], extracted[1]);
        let passed = bonafide >= self.threshold;
        AntiSpoofVerdict {
            model_loaded: true,
            passed,
            bonafide_score: Some(bonafide),
            spoof_score: Some(spoof),
            threshold: self.threshold,
            latency_ms: t0.elapsed().as_millis() as u64,
            reason: if passed {
                "bonafide_live_speech".into()
            } else {
                "spoof_or_replay_rejected".into()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aasist_window_pads_and_center_crops_cleanly() {
        let short = vec![0.25f32; 1_000];
        let w = prepare_aasist_window(&short);
        assert_eq!(w.len(), AASIST_WINDOW_SAMPLES);
        assert!((w[0] - 0.25).abs() < 1e-6);

        let long: Vec<f32> = (0..100_000).map(|i| i as f32).collect();
        let w2 = prepare_aasist_window(&long);
        assert_eq!(w2.len(), AASIST_WINDOW_SAMPLES);
        let expected_start = (100_000 - AASIST_WINDOW_SAMPLES) / 2;
        assert!((w2[0] - expected_start as f32).abs() < 1e-3);
    }

    #[test]
    fn aasist_missing_model_fails_closed_when_required() {
        let strict = AntiSpoofEngine::load_from_path(None, DEFAULT_BONAFIDE_THRESHOLD, true);
        let v = strict.evaluate_pcm(&vec![0.1f32; 16_000]);
        assert!(!v.model_loaded);
        assert!(!v.passed);
        assert!(v.bonafide_score.is_none());
        assert_eq!(v.reason, "aasist_model_missing_required");

        let optional = AntiSpoofEngine::load_from_path(None, DEFAULT_BONAFIDE_THRESHOLD, false);
        let v2 = optional.evaluate_pcm(&vec![0.1f32; 16_000]);
        assert!(!v2.model_loaded);
        assert!(v2.bonafide_score.is_none());
        assert_eq!(v2.reason, "aasist_model_not_installed");
    }

    #[test]
    fn aasist_softmax_separates_bonafide_vs_spoof_logits() {
        let (bona, spoof) = logits_to_bonafide_prob(-2.5, 3.0);
        assert!(bona > 0.99 && spoof < 0.01);
        let (bona2, spoof2) = logits_to_bonafide_prob(3.0, -2.5);
        assert!(bona2 < 0.01 && spoof2 > 0.99);
    }
}
