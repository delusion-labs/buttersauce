//! Pure native Rust biometric speaker verification via `ort` + `speaker_ecapa.onnx`.
//! Zero Python runtime dependency; shares `vad::ort_env()` dynamic ONNX Runtime.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use ort::session::{builder::GraphOptimizationLevel, Session};
use ort::value::Tensor;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

pub const EMBED_DIM: usize = 192;
const MIN_SAMPLES: usize = 12_800; // 0.8s @ 16kHz
const MIN_SCORE_DEFAULT: f32 = 0.36;
const MIN_MARGIN_DEFAULT: f32 = 0.06;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceprintsDb {
    pub version: u32,
    pub model: String,
    pub dim: usize,
    pub speakers: HashMap<String, SpeakerEntry>,
}

impl Default for VoiceprintsDb {
    fn default() -> Self {
        Self {
            version: 1,
            model: "speechbrain/spkrec-ecapa-voxceleb".into(),
            dim: EMBED_DIM,
            speakers: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeakerEntry {
    pub centroid: Vec<f32>,
    #[serde(default)]
    pub samples: Vec<Vec<f32>>,
    #[serde(default)]
    pub sample_count: usize,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SpeakerMatch {
    pub status: String,
    pub speaker: Option<String>,
    pub confidence: f32,
    pub margin: f32,
    pub speaker_ms: u64,
}

pub struct SpeakerEngine {
    session: Option<Mutex<Session>>,
    vp_path: PathBuf,
    last_path: PathBuf,
    min_score: f32,
    min_margin: f32,
}

fn data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("BUTTERSAUCE_DATA_DIR") {
        let t = d.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    if let Ok(r) = std::env::var("BUTTERSAUCE_ROOT").or_else(|_| std::env::var("BUTTERSAUCE_REPO")) {
        let t = r.trim();
        if !t.is_empty() {
            return PathBuf::from(t).join("data");
        }
    }
    let manifest_data = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data"));
    if manifest_data.exists() {
        return manifest_data;
    }
    directories::UserDirs::new()
        .map(|u| u.home_dir().join("buttersauce/data"))
        .unwrap_or_else(|| PathBuf::from("data"))
}

pub fn default_speaker_model_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("BUTTERSAUCE_SPEAKER_ONNX") {
        let pb = PathBuf::from(p.trim());
        if pb.exists() {
            return Some(pb);
        }
    }
    for candidate in [
        PathBuf::from("models/speaker_ecapa.onnx"),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../models/speaker_ecapa.onnx"
        )),
    ] {
        if candidate.exists() {
            return Some(candidate);
        }
    }
    directories::UserDirs::new()
        .map(|u| u.home_dir().join("buttersauce/models/speaker_ecapa.onnx"))
        .filter(|p| p.exists())
}

fn l2_normalize(v: &[f32]) -> Vec<f32> {
    let norm = v
        .iter()
        .map(|&x| (x as f64) * (x as f64))
        .sum::<f64>()
        .sqrt();
    if norm <= 1e-8 {
        return vec![0.0; v.len()];
    }
    v.iter().map(|&x| ((x as f64) / norm) as f32).collect()
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b.iter()).map(|(&x, &y)| x * y).sum()
}

pub fn match_embedding(
    probe: &[f32],
    db: &VoiceprintsDb,
    min_score: f32,
    min_margin: f32,
) -> SpeakerMatch {
    if db.speakers.is_empty() {
        return SpeakerMatch {
            status: "unenrolled".into(),
            speaker: None,
            confidence: 0.0,
            margin: 0.0,
            speaker_ms: 0,
        };
    }
    let unit = l2_normalize(probe);
    if unit.len() != EMBED_DIM || unit.iter().all(|&x| x == 0.0) {
        return SpeakerMatch {
            status: "invalid_probe".into(),
            speaker: None,
            confidence: 0.0,
            margin: 0.0,
            speaker_ms: 0,
        };
    }
    let mut scored: Vec<(f32, String)> = db
        .speakers
        .iter()
        .filter_map(|(name, entry)| {
            if entry.centroid.len() != EMBED_DIM {
                return None;
            }
            let c = l2_normalize(&entry.centroid);
            Some((dot(&unit, &c), name.clone()))
        })
        .collect();
    if scored.is_empty() {
        return SpeakerMatch {
            status: "unenrolled".into(),
            speaker: None,
            confidence: 0.0,
            margin: 0.0,
            speaker_ms: 0,
        };
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (best_score, best_name) = &scored[0];
    let second_score = scored.get(1).map(|p| p.0);
    let margin = second_score.map(|s| *best_score - s).unwrap_or(*best_score);
    let ok_margin = second_score.is_none() || margin >= min_margin;
    if *best_score >= min_score && ok_margin {
        SpeakerMatch {
            status: "verified".into(),
            speaker: Some(best_name.clone()),
            confidence: (*best_score * 1000.0).round() / 1000.0,
            margin: (margin * 1000.0).round() / 1000.0,
            speaker_ms: 0,
        }
    } else {
        SpeakerMatch {
            status: "unknown".into(),
            speaker: Some("unknown".into()),
            confidence: (*best_score * 1000.0).round() / 1000.0,
            margin: (margin * 1000.0).round() / 1000.0,
            speaker_ms: 0,
        }
    }
}

fn load_db(path: &Path) -> VoiceprintsDb {
    let raw = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return VoiceprintsDb::default(),
        Err(err) => {
            warn!(%err, path = %path.display(), "failed reading voiceprints db");
            return VoiceprintsDb::default();
        }
    };
    match serde_json::from_str::<VoiceprintsDb>(&raw) {
        Ok(db) => db,
        Err(err) => {
            warn!(%err, path = %path.display(), "corrupt voiceprints db JSON");
            VoiceprintsDb::default()
        }
    }
}

fn atomic_write_json(path: &Path, payload: &serde_json::Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create_dir_all: {e}"))?;
    }
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    let encoded = serde_json::to_string(payload).map_err(|e| format!("serialize: {e}"))?;
    std::fs::write(&tmp, encoded).map_err(|e| format!("write tmp: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("rename: {e}"))?;
    Ok(())
}

impl SpeakerEngine {
    pub fn open() -> Self {
        let data = data_dir();
        let vp_path = std::env::var("BUTTERSAUCE_VOICEPRINTS_PATH")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| data.join("voiceprints.json"));
        let last_path = std::env::var("BUTTERSAUCE_LAST_SPEAKER_EMB_PATH")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| data.join("last_speaker_emb.json"));
        let min_score = std::env::var("BUTTERSAUCE_SPEAKER_MIN_SCORE")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(MIN_SCORE_DEFAULT);
        let min_margin = std::env::var("BUTTERSAUCE_SPEAKER_MIN_MARGIN")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(MIN_MARGIN_DEFAULT);

        let disabled = matches!(
            std::env::var("BUTTERSAUCE_SPEAKER_ID").ok().as_deref(),
            Some("0") | Some("off") | Some("false")
        );
        let session = if disabled {
            None
        } else if let Some(model_path) = default_speaker_model_path() {
            match Self::load_session(&model_path) {
                Ok(sess) => {
                    info!(path = %model_path.display(), "Native Rust ECAPA-TDNN speaker ID online (ort)");
                    Some(Mutex::new(sess))
                }
                Err(e) => {
                    warn!(error = %e, path = %model_path.display(), "ECAPA ONNX load failed — biometric ID inactive");
                    None
                }
            }
        } else {
            warn!("speaker_ecapa.onnx not found — biometric speaker ID inactive");
            None
        };

        Self {
            session,
            vp_path,
            last_path,
            min_score,
            min_margin,
        }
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

    pub fn encode_pcm_i16(&self, pcm_i16: &[i16]) -> Result<Vec<f32>, String> {
        if pcm_i16.len() < MIN_SAMPLES {
            return Err("speech sample too short (<0.8s)".into());
        }
        let peak = pcm_i16.iter().map(|&s| (s as i32).abs()).max().unwrap_or(0);
        if peak < 260 {
            return Err("speech amplitude too low".into());
        }
        let mut floats: Vec<f32> = pcm_i16.iter().map(|&s| (s as f32) / 32768.0).collect();
        let max_abs = floats.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
        if max_abs > 0.008 && max_abs < 0.30 {
            let gain = (0.50 / max_abs).min(6.0);
            for x in &mut floats {
                *x = (*x * gain).clamp(-1.0, 1.0);
            }
        }
        let sess_mutex = self
            .session
            .as_ref()
            .ok_or_else(|| "speaker ONNX session offline".to_string())?;
        let mut sess = sess_mutex
            .lock()
            .map_err(|_| "speaker ONNX lock poisoned".to_string())?;
        let n = floats.len();
        let tensor =
            Tensor::from_array(([1usize, n], floats)).map_err(|e| format!("tensor: {e}"))?;
        let outputs = sess
            .run(ort::inputs!["wav" => tensor])
            .map_err(|e| format!("ort run: {e}"))?;
        let (_, data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("extract emb: {e}"))?;
        if data.len() != EMBED_DIM {
            return Err(format!("bad embedding dim {}", data.len()));
        }
        Ok(l2_normalize(data))
    }

    /// Read-only speaker identification against `data/voiceprints.json` using an explicit
    /// cosine threshold (never mutates `voiceprints.json` or `last_speaker_emb.json`).
    pub fn identify_readonly(&self, pcm_i16: &[i16], min_score: f32) -> SpeakerMatch {
        let t0 = std::time::Instant::now();
        let Ok(emb) = self.encode_pcm_i16(pcm_i16) else {
            return SpeakerMatch {
                status: "skipped".into(),
                speaker: None,
                confidence: 0.0,
                margin: 0.0,
                speaker_ms: 0,
            };
        };
        let db = load_db(&self.vp_path);
        let mut m = match_embedding(&emb, &db, min_score, self.min_margin);
        m.speaker_ms = t0.elapsed().as_millis() as u64;
        m
    }

    pub fn identify_and_save(&self, pcm_i16: &[i16]) -> SpeakerMatch {
        let t0 = std::time::Instant::now();
        let Ok(emb) = self.encode_pcm_i16(pcm_i16) else {
            return SpeakerMatch {
                status: "skipped".into(),
                speaker: None,
                confidence: 0.0,
                margin: 0.0,
                speaker_ms: 0,
            };
        };
        let db = load_db(&self.vp_path);
        let mut m = match_embedding(&emb, &db, self.min_score, self.min_margin);
        m.speaker_ms = t0.elapsed().as_millis() as u64;
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let payload = serde_json::json!({
            "ts": ts,
            "dim": EMBED_DIM,
            "samples": pcm_i16.len(),
            "match": m,
            "embedding": emb,
        });
        if let Err(err) = atomic_write_json(&self.last_path, &payload) {
            warn!(%err, "failed persisting last_speaker_emb.json");
        }
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_onnx_speaker_embedding_and_matching_works() {
        let mut db = VoiceprintsDb::default();
        let mut v_a = vec![0.0f32; EMBED_DIM];
        v_a[0] = 1.0;
        let mut v_b = vec![0.0f32; EMBED_DIM];
        v_b[1] = 1.0;
        db.speakers.insert(
            "Operator".into(),
            SpeakerEntry {
                centroid: v_a.clone(),
                samples: vec![v_a.clone()],
                sample_count: 1,
                updated_at: 0,
            },
        );
        db.speakers.insert(
            "Guest".into(),
            SpeakerEntry {
                centroid: v_b.clone(),
                samples: vec![v_b.clone()],
                sample_count: 1,
                updated_at: 0,
            },
        );
        let hit = match_embedding(&v_a, &db, 0.36, 0.06);
        assert_eq!(hit.status, "verified");
        assert_eq!(hit.speaker.as_deref(), Some("Operator"));

        let mut mid = vec![0.0f32; EMBED_DIM];
        mid[0] = 0.7;
        mid[1] = 0.7;
        let rej = match_embedding(&mid, &db, 0.36, 0.06);
        assert_eq!(rej.status, "unknown");

        // Exercise real native ONNX inference when libonnxruntime.so + speaker_ecapa.onnx exist
        if default_speaker_model_path().is_some() && crate::vad::ort_env().is_ok() {
            let eng = SpeakerEngine::open();
            let pcm: Vec<i16> = (0..19_200)
                .map(|i| ((i as f32 * 0.055).sin() * 8000.0) as i16)
                .collect();
            let emb = eng
                .encode_pcm_i16(&pcm)
                .expect("native ecapa onnx inference");
            assert_eq!(emb.len(), EMBED_DIM);
            let norm: f32 = emb.iter().map(|x| x * x).sum::<f32>().sqrt();
            assert!((norm - 1.0).abs() < 1e-3);
        }
    }
}
