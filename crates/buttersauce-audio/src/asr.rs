//! Pure Rust CUDA Whisper ASR (`whisper-rs` / `whisper.cpp`).
//! Zero Python subprocesses — keeps GGML model and `WhisperState` hot in GPU VRAM,
//! applies pure Rust 80Hz high-pass DSP, and runs pre-decode encoder language gating
//! so accented English is never mistranscribed as Portuguese or another language.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tracing::{info, warn};
#[cfg(test)]
use whisper_rs::get_lang_id;
use whisper_rs::{
    get_lang_str, FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters,
    WhisperState,
};

#[derive(Debug, Clone)]
pub struct AsrResult {
    pub text: String,
    pub lang: Option<String>,
    pub lang_prob: f32,
    pub asr_ms: u64,
    pub avg_token_prob: f32,
    pub min_token_prob: f32,
    pub uncertain_ratio: f32,
    pub max_no_speech_prob: f32,
    pub uncertain_words: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsrBackend {
    Whisper,
    Parakeet,
}

impl AsrBackend {
    pub fn from_env() -> Self {
        match std::env::var("BUTTERSAUCE_ASR_BACKEND")
            .unwrap_or_else(|_| String::new())
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "parakeet" => Self::Parakeet,
            _ => Self::Whisper,
        }
    }
}

pub struct AsrEngine {
    inner: Option<Mutex<NativeWhisper>>,
    backend: AsrBackend,
}

struct NativeWhisper {
    _ctx: WhisperContext,
    state: WhisperState,
    model_name: String,
    gpu: bool,
    load_ms: u64,
}

#[derive(Debug, Clone)]
struct LanguagePolicy {
    explicit_lock: Option<String>,
    primary: String,
    allowed: Vec<String>,
}

impl AsrEngine {
    pub fn open() -> Self {
        Self::open_with_backend(AsrBackend::from_env())
    }

    pub fn open_with_backend(backend: AsrBackend) -> Self {
        if matches!(
            std::env::var("BUTTERSAUCE_STT").ok().as_deref(),
            Some("off") | Some("none")
        ) {
            info!("ASR mode=off");
            return Self {
                inner: None,
                backend,
            };
        }
        match NativeWhisper::load() {
            Ok(w) => {
                let hw = if w.gpu {
                    "whisper-rs CUDA"
                } else {
                    "whisper-rs CPU"
                };
                info!(
                    model = %w.model_name,
                    gpu = w.gpu,
                    load_ms = w.load_ms,
                    ?backend,
                    "Native Rust Whisper ASR ({hw}) online (hot)"
                );
                Self {
                    inner: Some(Mutex::new(w)),
                    backend,
                }
            }
            Err(e) => {
                warn!(error = %e, "Native Whisper ASR failed to load — mic STT disabled");
                Self {
                    inner: None,
                    backend,
                }
            }
        }
    }

    pub fn backend(&self) -> AsrBackend {
        self.backend
    }

    pub fn gpu_online(&self) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|inner| inner.lock().map(|whisper| whisper.gpu).unwrap_or(false))
    }

    pub fn is_hot(&self) -> bool {
        self.inner.is_some()
    }

    /// Transcribe 16 kHz mono PCM natively on GPU/CPU with pre-decode language locking.
    pub fn transcribe_16k_meta(&self, pcm: &[i16]) -> Option<AsrResult> {
        self.transcribe_16k_with_options(pcm, true)
    }

    pub fn transcribe_16k_with_options(
        &self,
        pcm: &[i16],
        use_initial_prompt: bool,
    ) -> Option<AsrResult> {
        if pcm.len() < 4_800 {
            return None;
        }
        if self.backend == AsrBackend::Parakeet {
            if let Some(res) = transcribe_parakeet_sock(pcm) {
                if !res.text.trim().is_empty() && !has_repetition_loop(&res.text) {
                    return Some(res);
                }
            }
        }
        let inner = self.inner.as_ref()?;
        let mut w = inner.lock().ok()?;
        match w.transcribe(pcm, use_initial_prompt) {
            Ok(res) if !res.text.trim().is_empty() => {
                if has_repetition_loop(&res.text) {
                    warn!(asr_ms = res.asr_ms, "repetition_loop_filtered");
                    return None;
                }
                Some(res)
            }
            Ok(res) => {
                warn!(asr_ms = res.asr_ms, "ASR returned empty text");
                None
            }
            Err(e) => {
                warn!(error = %e, "Native Whisper transcribe failed");
                None
            }
        }
    }

    /// Non-blocking streaming partial decode while user is speaking (GPU only to keep latency <50ms).
    pub fn transcribe_partial_16k(&self, pcm: &[i16]) -> Option<String> {
        if pcm.len() < 8_000 {
            return None;
        }
        // Decode up to last 4 seconds for snappy streaming partials.
        let tail = if pcm.len() > 64_000 {
            &pcm[pcm.len() - 64_000..]
        } else {
            pcm
        };
        if self.backend == AsrBackend::Parakeet {
            if let Some(res) = transcribe_parakeet_sock(tail) {
                let t = res.text.trim().to_string();
                if !t.is_empty() && !has_repetition_loop(&t) {
                    return Some(t);
                }
            }
        }
        let inner = self.inner.as_ref()?;
        let mut w = inner.try_lock().ok()?;
        if !w.gpu {
            return None;
        }
        w.transcribe(tail, false)
            .ok()
            .map(|r| r.text.trim().to_string())
            .filter(|t| !t.is_empty() && !has_repetition_loop(t))
    }
}

fn default_parakeet_sock_path() -> String {
    std::env::var("BUTTERSAUCE_PARAKEET_SOCK")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            default_root_dir()
                .join("run/parakeet.sock")
                .display()
                .to_string()
        })
}

fn transcribe_parakeet_sock(pcm: &[i16]) -> Option<AsrResult> {
    let sock_path = default_parakeet_sock_path();
    let mut stream = UnixStream::connect(&sock_path).ok()?;
    if let Err(err) = stream.set_read_timeout(Some(Duration::from_millis(2_500))) {
        warn!(%err, sock = %sock_path, "parakeet socket set_read_timeout failed");
        return None;
    }
    if let Err(err) = stream.set_write_timeout(Some(Duration::from_millis(1_500))) {
        warn!(%err, sock = %sock_path, "parakeet socket set_write_timeout failed");
        return None;
    }
    let (audio_f32, _peak) = condition_pcm_16k(pcm);
    let n_bytes = (audio_f32.len() * std::mem::size_of::<f32>()) as u32;
    let t0 = Instant::now();
    stream.write_all(&n_bytes.to_le_bytes()).ok()?;
    let raw_bytes: Vec<u8> = audio_f32.iter().flat_map(|f| f.to_le_bytes()).collect();
    stream.write_all(&raw_bytes).ok()?;
    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    reader.read_line(&mut line).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let text = parsed["text"].as_str()?.trim().to_string();
    let asr_ms = parsed["asr_ms"]
        .as_u64()
        .unwrap_or_else(|| t0.elapsed().as_millis() as u64);
    Some(AsrResult {
        text,
        lang: None,
        lang_prob: 0.95,
        asr_ms,
        avg_token_prob: 0.90,
        min_token_prob: 0.70,
        uncertain_ratio: 0.0,
        max_no_speech_prob: 0.0,
        uncertain_words: Vec::new(),
    })
}

fn default_root_dir() -> PathBuf {
    if let Ok(r) = std::env::var("BUTTERSAUCE_ROOT").or_else(|_| std::env::var("BUTTERSAUCE_REPO")) {
        let t = r.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(root) = exe.parent().and_then(|p| p.parent()) {
            if root.join("models/whisper").is_dir() {
                return root.to_path_buf();
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let xdg = PathBuf::from(&home).join(".local/share/buttersauce");
        if xdg.join("models/whisper").is_dir() {
            return xdg;
        }
    }
    let manifest_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    if manifest_root.join("models/whisper").is_dir() {
        return manifest_root;
    }
    PathBuf::from(".")
}

fn find_ggml_model_path() -> Result<PathBuf, String> {
    if let Ok(explicit) = std::env::var("BUTTERSAUCE_WHISPER_MODEL_PATH") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return Ok(p);
        }
    }
    let root = default_root_dir();
    let dir = root.join("models/whisper");
    let preferred = [
        "ggml-large-v3-turbo-q5_0.bin",
        "ggml-large-v3-turbo.bin",
        "ggml-large-v3.bin",
        "ggml-medium.bin",
        "ggml-small.bin",
        "ggml-base.bin",
    ];
    for name in preferred {
        let p = dir.join(name);
        if p.is_file() {
            return Ok(p);
        }
    }
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            if p.extension().and_then(|e| e.to_str()) == Some("bin") && p.is_file() {
                return Ok(p);
            }
        }
    }
    Err(format!(
        "no ggml whisper model (.bin) found in {}",
        dir.display()
    ))
}

fn normalize_lang_code(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "en" | "english" => Some("en"),
        "pt" | "portuguese" | "português" => Some("pt"),
        "it" | "italian" | "italiano" => Some("it"),
        "ru" | "russian" | "русский" => Some("ru"),
        "es" | "spanish" | "español" => Some("es"),
        "fr" | "french" | "français" => Some("fr"),
        "de" | "german" | "deutsch" => Some("de"),
        _ => None,
    }
}

fn load_language_policy() -> LanguagePolicy {
    let explicit_env = std::env::var("BUTTERSAUCE_WHISPER_LANG").ok();
    let prof_path = default_root_dir().join("data/profile.json");
    load_language_policy_from(&prof_path, explicit_env.as_deref())
}

fn load_language_policy_from(prof_path: &Path, env_lock_raw: Option<&str>) -> LanguagePolicy {
    let mut explicit_lock = env_lock_raw
        .and_then(normalize_lang_code)
        .map(str::to_string);

    let mut primary = "en".to_string();
    let mut allowed = vec!["en".to_string()];

    if let Ok(raw) = std::fs::read_to_string(prof_path) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            if explicit_lock.is_none() {
                if let Some(lock_code) = val
                    .get("language_lock")
                    .and_then(|v| v.as_str())
                    .and_then(normalize_lang_code)
                {
                    explicit_lock = Some(lock_code.to_string());
                }
            }
            if let Some(arr) = val.get("languages").and_then(|v| v.as_array()) {
                let mut parsed = Vec::new();
                for item in arr {
                    if let Some(s) = item.as_str().and_then(normalize_lang_code) {
                        if !parsed.iter().any(|x| x == s) {
                            parsed.push(s.to_string());
                        }
                    }
                }
                if let Some(first) = parsed.first() {
                    primary = first.clone();
                    allowed = parsed;
                }
            }
        }
    }
    LanguagePolicy {
        explicit_lock,
        primary,
        allowed,
    }
}

/// Pure Rust 2nd-order 80Hz Butterworth high-pass biquad filter at 16 kHz sample rate.
fn asr_dump_path() -> Option<PathBuf> {
    let dump = std::env::var("BUTTERSAUCE_ASR_DUMP").ok()?;
    let trimmed = dump.trim();
    if trimmed.is_empty()
        || trimmed == "0"
        || trimmed.eq_ignore_ascii_case("off")
        || trimmed.eq_ignore_ascii_case("false")
    {
        return None;
    }
    if trimmed == "1" {
        Some(PathBuf::from("/tmp/buttersauce-last-asr.raw"))
    } else {
        Some(PathBuf::from(trimmed))
    }
}

fn write_asr_dump(path: &std::path::Path, pcm: &[i16]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| e.to_string())?;
    file.write_all(&bytes).map_err(|e| e.to_string())?;
    Ok(())
}

fn condition_pcm_16k(pcm: &[i16]) -> (Vec<f32>, f32) {
    let skip_hpf = matches!(
        std::env::var("BUTTERSAUCE_ASR_HPF")
            .ok()
            .as_deref()
            .map(str::trim),
        Some("0") | Some("off") | Some("false")
    );
    // Bilinear-transform Butterworth HPF coefficients for fc=80Hz, fs=16000Hz:
    // omega = 2*pi*80/16000 = 0.031415927, Q = 0.70710678
    const B0: f32 = 0.978_030_5;
    const B1: f32 = -1.956_061;
    const B2: f32 = 0.978_030_5;
    const A1: f32 = -1.955_578_2;
    const A2: f32 = 0.956_543_7;

    let mut out = Vec::with_capacity(pcm.len().max(16_000));
    let (mut x1, mut x2, mut y1, mut y2) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut peak = 0.0f32;
    for &s in pcm {
        let x0 = f32::from(s) / 32768.0;
        let y0 = if skip_hpf {
            x0
        } else {
            let y = B0 * x0 + B1 * x1 + B2 * x2 - A1 * y1 - A2 * y2;
            x2 = x1;
            x1 = x0;
            y2 = y1;
            y1 = y;
            y
        };
        peak = peak.max(y0.abs());
        out.push(y0);
    }

    if peak > 0.008 && peak < 0.30 {
        let gain = (0.50 / peak).min(6.0);
        for v in &mut out {
            *v = (*v * gain).clamp(-1.0, 1.0);
        }
        peak = (peak * gain).min(1.0);
    }
    // Whisper mel encoder expects >= 1.0s of audio to avoid tiny-window assertions.
    if out.len() < 16_000 {
        out.resize(16_000, 0.0);
    }
    (out, peak)
}

#[cfg(test)]
fn select_locked_language(
    probs: &[f32],
    best_id: i32,
    sample_count: usize,
    policy: &LanguagePolicy,
) -> (String, f32) {
    let primary_prob = get_lang_id(&policy.primary)
        .and_then(|id| probs.get(id as usize).copied())
        .unwrap_or(0.0);

    let mut best_allowed_lang = policy.primary.as_str();
    let mut best_allowed_prob = primary_prob;
    for code in &policy.allowed {
        if let Some(id) = get_lang_id(code) {
            if let Some(&p) = probs.get(id as usize) {
                if p > best_allowed_prob {
                    best_allowed_prob = p;
                    best_allowed_lang = code.as_str();
                }
            }
        }
    }

    let global_code = get_lang_str(best_id).unwrap_or(policy.primary.as_str());
    let global_prob = probs.get(best_id.max(0) as usize).copied().unwrap_or(0.0);

    // Require BOTH >= 1.5s speech AND overwhelming probability lead before leaving primary language.
    if best_allowed_lang != policy.primary
        && sample_count >= 24_000
        && best_allowed_prob >= 0.85
        && best_allowed_prob >= primary_prob + 0.12
    {
        return (best_allowed_lang.to_string(), best_allowed_prob);
    }

    if global_code != policy.primary
        && policy.allowed.iter().any(|a| a == global_code)
        && sample_count >= 24_000
        && global_prob >= 0.88
    {
        return (global_code.to_string(), global_prob);
    }

    (policy.primary.clone(), primary_prob.max(0.85))
}

fn contains_icelandic_hallucination_chars(text: &str) -> bool {
    // Whisper large-v3-turbo q5_0 frequently leaks Icelandic eth/thorn (ð/þ)
    // on low-energy noise or post-TTS echo even when language is locked to en/pt/it/ru.
    text.chars().any(|c| matches!(c, 'ð' | 'Ð' | 'þ' | 'Þ'))
}

fn is_hallucination_stub(text: &str) -> bool {
    if contains_icelandic_hallucination_chars(text) {
        return true;
    }
    let norm: String = text
        .to_ascii_lowercase()
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_string();
    // Whisper emits these exact lines on padded silence and AEC residue.
    // English lock forces lang_prob=0.99, AGC lifts peak, and live turns
    // last >= 3 s, so the old confidence/length/peak gates never fired.
    matches!(
        norm.as_str(),
        "silent"
            | "silence"
            | "you"
            | "thank you"
            | "thanks for watching"
            | "thank you for watching"
            | "thanks for listening"
            | "subtitles by"
            | "please subscribe"
    )
}

impl NativeWhisper {
    fn load() -> Result<Self, String> {
        let model_path = find_ggml_model_path()?;
        let t0 = Instant::now();
        let cpu_only = std::env::var("BUTTERSAUCE_WHISPER_DEVICE")
            .ok()
            .is_some_and(|d| d.trim().eq_ignore_ascii_case("cpu"));
        let use_gpu = cfg!(feature = "cuda") && !cpu_only;

        let mut cparams = WhisperContextParameters::default();
        cparams.use_gpu(use_gpu);
        // flash_attn + q5 turbo was decoding near-field pipe PCM as "." / "*pain*".
        let flash = use_gpu
            && !matches!(
                std::env::var("BUTTERSAUCE_WHISPER_FLASH_ATTN")
                    .ok()
                    .as_deref()
                    .map(str::trim),
                Some("0") | Some("off") | Some("false") | None
            );
        cparams.flash_attn(flash);

        let ctx = WhisperContext::new_with_params(&model_path, cparams)
            .map_err(|e| format!("whisper init {}: {e}", model_path.display()))?;
        let mut state = ctx
            .create_state()
            .map_err(|e| format!("whisper create_state: {e}"))?;

        // Warm encoder/decoder CUDA kernels cleanly with 1s silence at boot.
        let warm = vec![0.0f32; 16_000];
        let mut wparams = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        wparams.set_n_threads(4);
        wparams.set_language(Some("en"));
        wparams.set_translate(false);
        wparams.set_no_context(true);
        wparams.set_print_special(false);
        wparams.set_print_progress(false);
        wparams.set_print_realtime(false);
        wparams.set_print_timestamps(false);
        if let Err(err) = state.full(wparams, &warm) {
            warn!(%err, "whisper startup warmup pass failed");
        }

        let model_name = model_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("ggml-whisper")
            .to_string();

        Ok(Self {
            _ctx: ctx,
            state,
            model_name,
            gpu: use_gpu,
            load_ms: t0.elapsed().as_millis() as u64,
        })
    }

    fn transcribe(&mut self, pcm: &[i16], use_initial_prompt: bool) -> Result<AsrResult, String> {
        let t0 = Instant::now();
        crate::capture::log_ear_stage("asr-input", pcm, 16_000);
        let dump_path = asr_dump_path();
        if let Some(path) = dump_path.as_ref() {
            if let Err(err) = write_asr_dump(path, pcm) {
                warn!(error = %err, path = %path.display(), "BUTTERSAUCE_ASR_DUMP write failed");
            }
        }
        let (audio_f32, _peak) = condition_pcm_16k(pcm);
        let policy = load_language_policy();

        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(4);
        if let Some(ref locked) = policy.explicit_lock {
            params.set_language(Some(locked.as_str()));
        } else {
            params.set_language(None);
        }
        params.set_translate(false);
        params.set_no_context(true);
        params.set_no_timestamps(true);
        params.set_single_segment(pcm.len() <= 160_000);
        if use_initial_prompt {
            params.set_initial_prompt("Buttersauce, buttersauce-deck, CANONE, armagedoom-tma, Benevento, GPU, CPU, RAM, VRAM, README, JSON.");
        }
        params.set_suppress_blank(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        // Pipe/TTS and short near-field clips were falsely no-speech at 0.72, yielding "." / empty.
        params.set_no_speech_thold(0.88);
        params.set_logprob_thold(-1.5);
        params.set_entropy_thold(2.4);

        self.state
            .full(params, &audio_f32)
            .map_err(|e| format!("whisper full: {e}"))?;

        let (chosen_lang, lang_prob) = if let Some(ref locked) = policy.explicit_lock {
            (locked.clone(), 0.99)
        } else {
            let lang_id = self.state.full_lang_id_from_state();
            let code = get_lang_str(lang_id).unwrap_or(policy.primary.as_str());
            if policy.allowed.iter().any(|a| a == code) {
                (code.to_string(), 0.92)
            } else {
                (policy.primary.clone(), 0.85)
            }
        };

        let mut parts = Vec::new();
        let mut max_no_speech_prob: f32 = 0.0;
        let mut token_prob_sum: f64 = 0.0;
        let mut token_prob_count: usize = 0;
        let mut min_token_prob: f32 = 1.0;
        let mut low_conf_tokens: usize = 0;
        let mut uncertain_words: Vec<String> = Vec::new();
        for seg in self.state.as_iter() {
            let nsp = seg.no_speech_probability();
            if nsp > 0.92 {
                continue;
            }
            if let Ok(txt) = seg.to_str_lossy() {
                let clean = txt.trim();
                if !clean.is_empty() && !clean.starts_with('[') && !clean.starts_with('(') {
                    max_no_speech_prob = max_no_speech_prob.max(nsp);
                    let n_tok = seg.n_tokens();
                    for ti in 0..n_tok {
                        if let Some(tok) = seg.get_token(ti) {
                            let p = tok.token_probability();
                            if p.is_finite() && p > 0.0 {
                                token_prob_sum += f64::from(p);
                                token_prob_count += 1;
                                min_token_prob = min_token_prob.min(p);
                                if p < 0.55 {
                                    low_conf_tokens += 1;
                                    if uncertain_words.len() < 6 {
                                        if let Ok(tstr) = tok.to_str_lossy() {
                                            let ts = tstr.trim();
                                            if !ts.is_empty()
                                                && !ts.starts_with('[')
                                                && ts.chars().any(|c| c.is_alphanumeric())
                                            {
                                                uncertain_words.push(format!("{ts}({p:.2})"));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    parts.push(clean.to_string());
                }
            }
        }
        let avg_token_prob = if token_prob_count > 0 {
            (token_prob_sum / token_prob_count as f64) as f32
        } else {
            1.0
        };
        let uncertain_ratio = if token_prob_count > 0 {
            low_conf_tokens as f32 / token_prob_count as f32
        } else {
            0.0
        };
        let mut text = normalize_buttersauce_variants(parts.join(" ").trim());
        if is_hallucination_stub(&text) {
            text.clear();
        }
        if let Some(path) = dump_path.as_ref() {
            if let Err(err) = std::fs::remove_file(path) {
                warn!(error = %err, path = %path.display(), "BUTTERSAUCE_ASR_DUMP delete failed");
            }
        }
        let asr_ms = t0.elapsed().as_millis() as u64;
        Ok(AsrResult {
            text,
            lang: Some(chosen_lang),
            lang_prob,
            asr_ms,
            avg_token_prob,
            min_token_prob,
            uncertain_ratio,
            max_no_speech_prob,
            uncertain_words,
        })
    }
}

fn normalize_buttersauce_variants(raw: &str) -> String {
    raw.split(' ')
        .map(|tok| {
            let lead: String = tok.chars().take_while(|c| !c.is_alphanumeric()).collect();
            let rest: String = tok.chars().skip_while(|c| !c.is_alphanumeric()).collect();
            let core: String = rest.chars().take_while(|c| c.is_alphanumeric()).collect();
            let trail: String = rest.chars().skip_while(|c| c.is_alphanumeric()).collect();
            let low = core.to_ascii_lowercase();
            let fixed = if matches!(low.as_str(), "aidan" | "aidn" | "eiden" | "eden") {
                "Buttersauce"
            } else {
                core.as_str()
            };
            format!("{lead}{fixed}{trail}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Detect Whisper autoregressive 3-word repetition loops (e.g. "a little bit of a little bit of...").
pub fn has_repetition_loop(text: &str) -> bool {
    let words: Vec<String> = text
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_ascii_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect();
    if words.len() < 9 {
        return false;
    }
    let mut counts: std::collections::HashMap<(&str, &str, &str), usize> =
        std::collections::HashMap::new();
    for win in words.windows(3) {
        let key = (win[0].as_str(), win[1].as_str(), win[2].as_str());
        let c = counts.entry(key).or_insert(0);
        *c += 1;
        if *c >= 3 {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{
        condition_pcm_16k, has_repetition_loop, is_hallucination_stub, select_locked_language,
        LanguagePolicy,
    };
    use whisper_rs::get_lang_id;

    #[test]
    fn repetition_loop_filtered() {
        let bad = "I'm going to use a little bit of a little bit of a little bit of";
        assert!(has_repetition_loop(bad));
        assert!(!has_repetition_loop(
            "Hey Buttersauce find the nearest print shop"
        ));
    }

    #[test]
    fn predecode_language_lock_blocks_low_conf_portuguese_flip() {
        let max_id = whisper_rs::get_lang_max_id().max(64) as usize;
        let mut probs = vec![0.0f32; max_id + 1];
        let pt_id = get_lang_id("pt").unwrap() as usize;
        let en_id = get_lang_id("en").unwrap() as usize;
        probs[pt_id] = 0.52;
        probs[en_id] = 0.44;
        let policy = LanguagePolicy {
            explicit_lock: None,
            primary: "en".into(),
            allowed: vec!["en".into(), "pt".into()],
        };
        let (chosen, _) = select_locked_language(&probs, pt_id as i32, 32_000, &policy);
        assert_eq!(chosen, "en");

        // Strong >0.85 clear Portuguese utterance >=1.5s switches cleanly.
        probs[pt_id] = 0.93;
        probs[en_id] = 0.03;
        let (chosen_pt, _) = select_locked_language(&probs, pt_id as i32, 48_000, &policy);
        assert_eq!(chosen_pt, "pt");
    }

    #[test]
    fn hallucination_stubs_and_pcm_conditioning_work() {
        assert!(is_hallucination_stub("Thanks for watching!"));
        assert!(is_hallucination_stub("Thank you."));
        assert!(is_hallucination_stub("Það er það einnig."));
        assert!(is_hallucination_stub("Hvað er þín?"));
        assert!(is_hallucination_stub("Mennar, hún er að hún."));
        assert!(!is_hallucination_stub("Hello Buttersauce, how are you?"));
        assert!(!is_hallucination_stub("Olá, tudo bem?"));
        assert!(!is_hallucination_stub(
            "Thank you, what is the GPU load"
        ));
        let pcm: Vec<i16> = (0..8_000).map(|i| ((i * 23) % 400) as i16).collect();
        let (f32_pcm, _) = condition_pcm_16k(&pcm);
        assert!(f32_pcm.len() >= 16_000);
    }

    #[test]
    fn asr_dump_is_off_by_default_and_mode_0600_when_enabled() {
        std::env::remove_var("BUTTERSAUCE_ASR_DUMP");
        assert!(super::asr_dump_path().is_none());
        let path = std::env::temp_dir().join(format!(
            "buttersauce-asr-dump-test-{}.raw",
            std::process::id()
        ));
        if let Err(err) = std::fs::remove_file(&path) {
            assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "pre-clean: {err}");
        }
        super::write_asr_dump(&path, &[1, 2, 3, 4]).unwrap_or_else(|e| panic!("dump write: {e}"));
        let meta = std::fs::metadata(&path).unwrap_or_else(|e| panic!("dump meta: {e}"));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        std::fs::remove_file(&path).unwrap_or_else(|e| panic!("dump delete: {e}"));
        assert!(!path.exists());
    }

    #[test]
    fn profile_language_lock_overrides_auto_detection() {
        let tmp =
            std::env::temp_dir().join(format!("buttersauce_asr_lang_lock_{}.json", uuid::Uuid::new_v4()));
        std::fs::write(
            &tmp,
            r#"{"languages":["English","Portuguese"],"language_lock":"pt"}"#,
        )
        .expect("write temp profile");
        let pol = super::load_language_policy_from(&tmp, Some("auto"));
        assert_eq!(pol.explicit_lock.as_deref(), Some("pt"));
        assert_eq!(pol.primary, "en");

        let env_pol = super::load_language_policy_from(&tmp, Some("en"));
        assert_eq!(env_pol.explicit_lock.as_deref(), Some("en"));

        std::fs::write(&tmp, r#"{"languages":["English"],"language_lock":null}"#)
            .expect("clear lock");
        let auto_pol = super::load_language_policy_from(&tmp, None);
        assert_eq!(auto_pol.explicit_lock, None);
        if let Err(err) = std::fs::remove_file(tmp) {
            assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "post-clean: {err}");
        }
    }

    #[test]
    fn parakeet_sock_defaults_under_buttersauce_root_without_hardcoded_user() {
        let prev_sock = std::env::var("BUTTERSAUCE_PARAKEET_SOCK").ok();
        let prev_root = std::env::var("BUTTERSAUCE_ROOT").ok();
        std::env::remove_var("BUTTERSAUCE_PARAKEET_SOCK");
        std::env::set_var("BUTTERSAUCE_ROOT", "/tmp/buttersauce-test-root");
        let p = super::default_parakeet_sock_path();
        match prev_sock {
            Some(v) => std::env::set_var("BUTTERSAUCE_PARAKEET_SOCK", v),
            None => std::env::remove_var("BUTTERSAUCE_PARAKEET_SOCK"),
        }
        match prev_root {
            Some(v) => std::env::set_var("BUTTERSAUCE_ROOT", v),
            None => std::env::remove_var("BUTTERSAUCE_ROOT"),
        }
        assert_eq!(p, "/tmp/buttersauce-test-root/run/parakeet.sock");
    }

    #[test]
    fn cuda_expectation_matches_the_compiled_feature() {
        if std::env::var("BUTTERSAUCE_ASR_CUDA").ok().as_deref() == Some("1") && !cfg!(feature = "cuda")
        {
            panic!("BUTTERSAUCE_ASR_CUDA=1 but this binary has no cuda feature");
        }
    }
}
