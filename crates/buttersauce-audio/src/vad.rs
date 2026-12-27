//! In-process neural Silero VAD via `ort` (`load-dynamic`) with fast energy fallback.
//! Avoids static `ort-sys` glibc 2.38+ linking and avoids Python child processes.

use std::path::{Path, PathBuf};

use ort::session::{builder::GraphOptimizationLevel, Session};
use ort::value::Tensor;
use tracing::{info, warn};

pub struct VadEngine {
    silero: Option<SileroOrt>,
}

impl VadEngine {
    pub fn open(model: Option<&Path>) -> Self {
        let force_energy = matches!(
            std::env::var("BUTTERSAUCE_VAD").ok().as_deref(),
            Some("energy") | Some("off") | Some("none")
        );
        let silero = if force_energy {
            info!("VAD mode=energy (forced)");
            None
        } else {
            let path = model.map(Path::to_path_buf).or_else(default_model_path);
            path.and_then(|p| match SileroOrt::load(&p) {
                Ok(w) => {
                    info!(path = %p.display(), "Silero VAD (ort load-dynamic) online");
                    Some(w)
                }
                Err(e) => {
                    warn!(error = %e, "Silero ort load-dynamic failed — energy VAD only");
                    None
                }
            })
        };
        Self { silero }
    }

    pub fn is_silero(&self) -> bool {
        self.silero.is_some()
    }

    /// Speech probability in [0.0, 1.0] for a PCM s16le mono frame (@16kHz).
    pub fn prob(&mut self, pcm_i16: &[i16]) -> f32 {
        let energy = energy_prob(pcm_i16);
        if let Some(s) = &mut self.silero {
            match s.prob(pcm_i16) {
                Ok(p) => return p.clamp(0.0, 1.0),
                Err(e) => {
                    warn!(error = %e, "Silero inference error; falling back to energy");
                }
            }
        }
        energy
    }
}

struct SileroOrt {
    session: Session,
    state: Vec<f32>,
    context: [f32; 64],
}

fn find_ort_dylib() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("ORT_DYLIB_PATH") {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return Some(pb);
        }
    }
    for candidate in [
        "/usr/lib/firefox/libonnxruntime.so",
        "/usr/lib/x86_64-linux-gnu/libonnxruntime.so",
        "/usr/lib/libonnxruntime.so",
        "/usr/local/lib/libonnxruntime.so",
    ] {
        let pb = PathBuf::from(candidate);
        if pb.exists() {
            return Some(pb);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let user_lib = PathBuf::from(home).join(".local/lib/libonnxruntime.so");
        if user_lib.exists() {
            return Some(user_lib);
        }
    }
    None
}

static ORT_ENV: std::sync::OnceLock<Result<ort::environment::Environment, String>> =
    std::sync::OnceLock::new();

pub(crate) fn ort_env() -> Result<&'static ort::environment::Environment, String> {
    let res = ORT_ENV.get_or_init(|| {
        let dylib = find_ort_dylib().ok_or_else(|| "no libonnxruntime.so found".to_string())?;
        ort::init_from(dylib.to_string_lossy().as_ref())
            .map_err(|e| format!("ort::init_from: {e}"))?
            .with_name("buttersauce-vad")
            .build()
            .map_err(|e| format!("ort build: {e}"))
    });
    res.as_ref().map_err(|e| e.clone())
}

impl SileroOrt {
    fn load(model: &Path) -> Result<Self, String> {
        let env = ort_env()?;
        let session = Session::builder(env)
            .map_err(|e| format!("Session::builder: {e}"))?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|e| format!("opt_level: {e}"))?
            .with_intra_threads(1)
            .map_err(|e| format!("intra_threads: {e}"))?
            .commit_from_file(model)
            .map_err(|e| format!("commit_from_file: {e}"))?;
        Ok(Self {
            session,
            state: vec![0.0f32; 2 * 128],
            context: [0.0f32; 64],
        })
    }

    fn prob(&mut self, pcm_i16: &[i16]) -> Result<f32, String> {
        if pcm_i16.is_empty() {
            return Ok(0.0);
        }
        let mut max_p = 0.0f32;
        for chunk in pcm_i16.chunks(512) {
            let mut input_data = vec![0.0f32; 64 + 512];
            input_data[..64].copy_from_slice(&self.context);
            for (i, &s) in chunk.iter().enumerate() {
                input_data[64 + i] = (s as f32) / 32768.0;
            }
            self.context.copy_from_slice(&input_data[512..576]);
            let input_tensor = Tensor::from_array(([1usize, 576], input_data))
                .map_err(|e| format!("input tensor: {e}"))?;
            let state_tensor = Tensor::from_array(([2usize, 1, 128], self.state.clone()))
                .map_err(|e| format!("state tensor: {e}"))?;
            let sr_tensor = Tensor::from_array(([1usize], vec![16000i64]))
                .map_err(|e| format!("sr tensor: {e}"))?;

            let outputs = self
                .session
                .run(ort::inputs![
                    "input" => input_tensor,
                    "state" => state_tensor,
                    "sr" => sr_tensor
                ])
                .map_err(|e| format!("session.run: {e}"))?;

            let (_, probs) = outputs[0]
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("extract output: {e}"))?;
            let p = probs.first().copied().unwrap_or(0.0);

            if outputs.len() > 1 {
                if let Ok((_, next_state)) = outputs[1].try_extract_tensor::<f32>() {
                    if next_state.len() == self.state.len() {
                        self.state.copy_from_slice(next_state);
                    }
                }
            }
            if p > max_p {
                max_p = p;
            }
        }
        Ok(max_p)
    }
}

fn default_model_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("BUTTERSAUCE_SILERO_MODEL") {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return Some(pb);
        }
    }
    for candidate in [
        PathBuf::from("models/silero_vad.onnx"),
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../models/silero_vad.onnx"
        )),
    ] {
        if candidate.exists() {
            return Some(candidate);
        }
    }
    directories::UserDirs::new()
        .map(|u| u.home_dir().join("buttersauce/models/silero_vad.onnx"))
        .filter(|p| p.exists())
}

fn energy_prob(pcm: &[i16]) -> f32 {
    if pcm.is_empty() {
        return 0.0;
    }
    let mut sum = 0f64;
    for &s in pcm {
        let x = (s as f64) / 32768.0;
        sum += x * x;
    }
    let rms = (sum / pcm.len() as f64).sqrt();
    (rms * 10.0).clamp(0.0, 1.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn energy_silence_low() {
        let silence = vec![0i16; 512];
        assert!(energy_prob(&silence) < 0.01);
    }

    #[test]
    fn energy_tone_high() {
        let mut tone = vec![0i16; 512];
        for (i, s) in tone.iter_mut().enumerate() {
            *s = ((i as f32 * 0.2).sin() * 20000.0) as i16;
        }
        assert!(energy_prob(&tone) > 0.2);
    }

    fn make_clip_silence(frames: usize) -> Vec<i16> {
        vec![0i16; frames * 512]
    }

    fn make_clip_white_noise(frames: usize) -> Vec<i16> {
        let mut out = Vec::with_capacity(frames * 512);
        let mut seed: u32 = 0x1234_5678;
        for _ in 0..(frames * 512) {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let val = (((seed >> 16) as i16) as f32) * 0.25;
            out.push(val as i16);
        }
        out
    }

    fn make_clip_fan_hum(frames: usize) -> Vec<i16> {
        let sr = 16000.0f32;
        (0..(frames * 512))
            .map(|i| {
                let t = i as f32 / sr;
                let s = 0.5 * (2.0 * std::f32::consts::PI * 60.0 * t).sin()
                    + 0.3 * (2.0 * std::f32::consts::PI * 120.0 * t).sin()
                    + 0.2 * (2.0 * std::f32::consts::PI * 180.0 * t).sin();
                (s * 6000.0) as i16
            })
            .collect()
    }

    fn make_clip_keyboard_clicks(frames: usize) -> Vec<i16> {
        let mut out = vec![0i16; frames * 512];
        for click_at in [1200usize, 4800, 9100, 12500] {
            for k in 0..48 {
                if click_at + k < out.len() {
                    let env = (-0.12 * k as f32).exp();
                    out[click_at + k] = (env * 16000.0 * ((k as f32) * 1.3).sin()) as i16;
                }
            }
        }
        out
    }

    fn make_clip_music_chord(frames: usize) -> Vec<i16> {
        let sr = 16000.0f32;
        (0..(frames * 512))
            .map(|i| {
                let t = i as f32 / sr;
                let s = (2.0 * std::f32::consts::PI * 261.63 * t).sin()
                    + (2.0 * std::f32::consts::PI * 329.63 * t).sin()
                    + (2.0 * std::f32::consts::PI * 392.00 * t).sin();
                (s * 4000.0) as i16
            })
            .collect()
    }

    fn load_wav_16k(path: &str) -> Option<Vec<i16>> {
        let bytes = std::fs::read(path).ok()?;
        if bytes.len() < 44 || &bytes[0..4] != b"RIFF" {
            return None;
        }
        let sr = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]) as f32;
        let data_pos = bytes
            .windows(4)
            .position(|w| w == b"data")
            .map(|p| p + 8)
            .unwrap_or(44)
            .min(bytes.len());
        let samples: Vec<i16> = bytes[data_pos..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i16::from_le_bytes(*c))
            .collect();
        if (sr - 16000.0).abs() < 1.0 {
            return Some(samples);
        }
        let ratio = sr / 16000.0;
        let out_len = ((samples.len() as f32) / ratio) as usize;
        let mut out = Vec::with_capacity(out_len);
        for i in 0..out_len {
            let src = (i as f32) * ratio;
            let idx = (src as usize).min(samples.len().saturating_sub(1));
            out.push(samples[idx]);
        }
        Some(out)
    }

    #[test]
    fn silero_ort_benchmark_false_accepts_and_rejects() {
        let Some(p) = default_model_path() else {
            eprintln!("skipping silero_ort_benchmark_false_accepts_and_rejects: optional models/silero_vad.onnx not installed");
            return;
        };
        let _check = SileroOrt::load(&p).expect("SileroOrt::load failed");
        let vad = VadEngine::open(Some(&p));
        assert!(
            vad.is_silero(),
            "expected Silero ONNX model to load via ort load-dynamic"
        );

        let threshold = 0.50f32;
        let frames = 30;
        let negatives: [(&str, Vec<i16>); 5] = [
            ("silence", make_clip_silence(frames)),
            ("white_noise", make_clip_white_noise(frames)),
            ("fan_hum", make_clip_fan_hum(frames)),
            ("keyboard_clicks", make_clip_keyboard_clicks(frames)),
            ("music_chord", make_clip_music_chord(frames)),
        ];

        let mut positives: Vec<(&str, Vec<i16>)> = Vec::new();
        if let Some(speech) = std::env::var("BUTTERSAUCE_EVAL_SPEECH_WAV")
            .ok()
            .and_then(|wav| load_wav_16k(&wav))
        {
            let noisy: Vec<i16> = speech
                .iter()
                .enumerate()
                .map(|(i, &s)| {
                    let t = i as f32 / 16000.0;
                    let hum = (2.0 * std::f32::consts::PI * 60.0 * t).sin() * 1200.0;
                    (s as f32 + hum).clamp(-32768.0, 32767.0) as i16
                })
                .collect();
            positives.push(("clean_speech", speech));
            positives.push(("noisy_speech_60hz", noisy));
        }

        let mut false_accepts = 0usize;
        for (_name, pcm) in &negatives {
            let mut v = VadEngine::open(Some(&p));
            let mut max_p = 0.0f32;
            for f in pcm.chunks(512) {
                let prob = v.prob(f);
                if prob > max_p {
                    max_p = prob;
                }
            }
            if max_p >= threshold {
                false_accepts += 1;
            }
        }

        let mut false_rejects = 0usize;
        for (name, pcm) in &positives {
            let mut v = VadEngine::open(Some(&p));
            let mut max_p = 0.0f32;
            for f in pcm.chunks(512) {
                let prob = v.prob(f);
                if prob > max_p {
                    max_p = prob;
                }
            }
            if max_p < threshold {
                false_rejects += 1;
            }
            eprintln!("POS {name:<18} max_p={max_p:.4}");
        }

        assert_eq!(
            false_accepts, 0,
            "Silero false-accepted non-speech noise/music"
        );
        assert_eq!(false_rejects, 0, "Silero false-rejected speech");
    }

    #[test]
    #[ignore = "requires /tmp/buttersauce-1a-eval external WAV corpus"]
    fn silero_1a_corpus_eval() {
        let eval_dir = std::path::Path::new("/tmp/buttersauce-1a-eval");
        if !eval_dir.exists() {
            return;
        }
        let p = default_model_path().expect("models/silero_vad.onnx missing");
        let threshold = 0.50f32;
        let mut negs: Vec<(String, Vec<i16>)> = Vec::new();
        for f in [
            "real_room_mic.wav",
            "sys_alarm-clock-elapsed.wav",
            "sys_bell.wav",
            "sys_complete.wav",
        ] {
            let full = eval_dir.join(f);
            if let Some(pcm) = load_wav_16k(&full.to_string_lossy()) {
                negs.push((f.to_string(), pcm));
            }
        }
        let room_noise = load_wav_16k(&eval_dir.join("real_room_mic.wav").to_string_lossy());

        let mut poss: Vec<(String, Vec<i16>)> = Vec::new();
        for f in [
            "spk_elsa_it_it.wav",
            "spk_guy_en_us.wav",
            "spk_jenny_en_us.wav",
            "spk_ryan_en_gb.wav",
        ] {
            let full = eval_dir.join(f);
            if let Some(pcm) = load_wav_16k(&full.to_string_lossy()) {
                if let Some(ref noise) = room_noise {
                    if !noise.is_empty() {
                        let noisy: Vec<i16> = pcm
                            .iter()
                            .enumerate()
                            .map(|(i, &s)| {
                                let n = noise[i % noise.len()] as f32 * 2.0;
                                (s as f32 + n).clamp(-32768.0, 32767.0) as i16
                            })
                            .collect();
                        poss.push((format!("{f}+real_noise_2x"), noisy));
                    }
                }
                poss.push((f.to_string(), pcm));
            }
        }

        let mut fa = 0usize;
        for (_, pcm) in &negs {
            let mut v = VadEngine::open(Some(&p));
            let mut max_p = 0.0f32;
            for c in pcm.chunks(512) {
                max_p = max_p.max(v.prob(c));
            }
            if max_p >= threshold {
                fa += 1;
            }
        }

        let mut fr = 0usize;
        for (_, pcm) in &poss {
            let mut v = VadEngine::open(Some(&p));
            let mut max_p = 0.0f32;
            for c in pcm.chunks(512) {
                max_p = max_p.max(v.prob(c));
            }
            if max_p < threshold {
                fr += 1;
            }
        }

        assert_eq!(fa, 0, "1A corpus had false accepts");
        assert_eq!(fr, 0, "1A corpus had false rejects");
    }
}
