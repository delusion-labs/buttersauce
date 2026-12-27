//! Real-pipeline replay evaluator for `$BUTTERSAUCE_ROOT/eval/`.
//! Measures:
//! 1. (a) End-of-speech -> final transcript (hangover + pre-ASR + ASR)
//!    (b) End-of-speech -> first audio byte at speaker (ASR + real buttersauce-hive LLM + local Piper TTS)
//! 2. Real PipeWire monitor loopback barge-in cut-off latency
//! 3. 1h ambient funnel (VAD segments -> pre-ASR dropped -> directedness ignored -> turns to LLM)
//! 4. Dev/held-out clarification rate on unclear audio AND false-clarification rate on clear commands
//! 5. Normalized command F1 + exact-intent match, both with and without initial_prompt

use buttersauce_audio::{acoustic, asr, eot, speaker, tts, vad};

#[path = "../../../buttersauce-hive/src/directedness.rs"]
mod directedness;

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use asr::AsrEngine;
use directedness::{DirectednessDecision, DirectednessInput};
use serde::Deserialize;
use speaker::SpeakerEngine;
use vad::VadEngine;

#[derive(Debug, Deserialize)]
struct CommandEntry {
    id: String,
    lang: String,
    text: String,
    wav: String,
}

#[derive(Debug, Deserialize)]
struct Splits {
    commands_dev: Vec<String>,
    commands_held_out: Vec<String>,
    unclear_dev: Vec<String>,
    unclear_held_out: Vec<String>,
}

fn read_wav_16k_mono(path: &Path) -> Result<Vec<i16>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" {
        return Err(format!("invalid wav header: {}", path.display()));
    }
    let data_pos = bytes
        .windows(4)
        .position(|w| w == b"data")
        .map(|p| p + 8)
        .unwrap_or(44)
        .min(bytes.len());
    let mut out = Vec::with_capacity((bytes.len() - data_pos) / 2);
    for ch in bytes[data_pos..].as_chunks::<2>().0 {
        out.push(i16::from_le_bytes(*ch));
    }
    Ok(out)
}

/// Normalize spoken numbers, contractions, and domain hyphens on both ref and hyp before F1.
fn normalize_for_f1(s: &str) -> Vec<String> {
    let mut cleaned = s
        .to_lowercase()
        .replace("what's", "what is")
        .replace("don't", "do not")
        .replace("e-mail", "email")
        .replace("e-mails", "emails")
        .replace("9am", "9 am")
        .replace("9 a.m.", "9 am")
        .replace("a.m.", "am")
        .replace("p.m.", "pm");
    for (from, to) in [
        ("ottantadue", "82"),
        ("oitenta e dois", "82"),
        ("eighty two", "82"),
        ("eighty-two", "82"),
        ("venti", "20"),
        ("vinte", "20"),
        ("twenty", "20"),
        ("quindici", "15"),
        ("quinze", "15"),
        ("fifteen", "15"),
        ("dieci", "10"),
        ("dez", "10"),
        ("ten", "10"),
        ("nove", "9"),
        ("nine", "9"),
    ] {
        cleaned = cleaned.replace(from, to);
    }
    cleaned
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c.is_whitespace() {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

fn token_f1_accuracy(reference: &str, hypothesis: &str) -> f64 {
    let ref_w = normalize_for_f1(reference);
    let hyp_w = normalize_for_f1(hypothesis);
    if ref_w.is_empty() {
        return if hyp_w.is_empty() { 1.0 } else { 0.0 };
    }
    let mut hyp_pool = hyp_w.clone();
    let mut hits = 0usize;
    for rw in &ref_w {
        if let Some(pos) = hyp_pool.iter().position(|hw| hw == rw) {
            hits += 1;
            hyp_pool.remove(pos);
        }
    }
    let prec = hits as f64 / hyp_w.len().max(1) as f64;
    let rec = hits as f64 / ref_w.len() as f64;
    if prec + rec == 0.0 {
        0.0
    } else {
        (2.0 * prec * rec) / (prec + rec)
    }
}

/// Deterministic intent classifier matching `buttersauce-hive` tool routing domains.
fn infer_intent(text: &str) -> &'static str {
    let low = text.to_lowercase();
    if [
        "stop", "wait", "ferma", "fermati", "aspetta", "para", "espera",
    ]
    .iter()
    .any(|k| low.contains(k))
    {
        "stop_interrupt"
    } else if [
        "agenda",
        "remind",
        "promemoria",
        "lembrete",
        "timer",
        "temporizador",
        "alert",
        "avviso",
        "alerta",
        "snooze",
        "posticipa",
        "adia",
    ]
    .iter()
    .any(|k| low.contains(k))
    {
        "agenda_manage"
    } else if [
        "map",
        "mappa",
        "mapa",
        "gas station",
        "benzinaio",
        "posto de gasolina",
        "pharmacy",
        "farmacia",
        "farmácia",
        "supermarket",
        "supermercado",
        "supermercato",
        "restaurant",
        "ristorante",
        "restaurante",
    ]
    .iter()
    .any(|k| low.contains(k))
    {
        "geo_radar"
    } else if ["weather", "forecast", "previsioni", "tempo", "previsão"]
        .iter()
        .any(|k| low.contains(k))
    {
        "sky_observe"
    } else if ["camera", "telecamera", "câmera", "see", "vedi", "vê"]
        .iter()
        .any(|k| low.contains(k))
    {
        "vision_look"
    } else if [
        "buttersauce-deck",
        "adendeck",
        "document",
        "documenti",
        "documentos",
        "file",
        "files",
        "cartella",
        "pasta",
        "arquivos",
        "readme",
        "package",
        "branch",
        "git",
        "canone",
        "armagedoom",
        "note",
        "notas",
    ]
    .iter()
    .any(|k| low.contains(k))
    {
        "fs_nav"
    } else if [
        "cpu",
        "gpu",
        "ram",
        "vram",
        "temperature",
        "temperatura",
        "scheda video",
        "placa de vídeo",
        "processore",
        "processador",
        "ollama",
        "disk",
        "disco",
        "service",
        "servizi",
        "serviços",
        "network",
        "rete",
        "rede",
        "load",
        "carico",
        "carga",
        "memoria",
        "memória",
    ]
    .iter()
    .any(|k| low.contains(k))
    {
        "sys_inspect"
    } else if ["voice", "voce", "voz", "natural", "naturale"]
        .iter()
        .any(|k| low.contains(k))
    {
        "voice_fx"
    } else if ["memory pane", "pannello", "painel", "hud"]
        .iter()
        .any(|k| low.contains(k))
    {
        "hud_dispatch"
    } else if ["memory", "ricorda", "lembra", "search my memory"]
        .iter()
        .any(|k| low.contains(k))
    {
        "memory_recall"
    } else {
        "general_chat"
    }
}

fn percentile_f64(sorted: &[u64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = (((sorted.len() - 1) as f64) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)] as f64
}

fn eval_repo_root() -> PathBuf {
    if let Ok(root) = std::env::var("BUTTERSAUCE_ROOT").or_else(|_| std::env::var("BUTTERSAUCE_REPO")) {
        let trimmed = root.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("eval").is_dir() {
            return cwd;
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("buttersauce");
        }
    }
    PathBuf::from(".")
}

fn default_eval_dir() -> PathBuf {
    if let Ok(d) = std::env::var("BUTTERSAUCE_EVAL_DIR") {
        let trimmed = d.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    eval_repo_root().join("eval")
}

fn read_hive_token() -> String {
    if let Ok(tok) = std::env::var("BUTTERSAUCE_BUS_SECRET") {
        let clean = tok.trim();
        if !clean.is_empty() {
            return clean.to_string();
        }
    }
    let root = eval_repo_root();
    for p in [root.join("buttersauce.env"), root.join(".env")] {
        if let Ok(raw) = std::fs::read_to_string(&p) {
            for line in raw.lines() {
                let t = line.trim();
                for prefix in ["BUTTERSAUCE_AUTH_TOKEN=", "BUTTERSAUCE_API_TOKEN=", "BUTTERSAUCE_BUS_SECRET="] {
                    if let Some(v) = t.strip_prefix(prefix) {
                        let clean = v.trim().trim_matches('"').trim_matches('\'');
                        if !clean.is_empty() {
                            return clean.to_string();
                        }
                    }
                }
            }
        }
    }
    String::new()
}

fn post_hive_ask(text: &str, token: &str) -> Result<(String, String), String> {
    let mut stream =
        TcpStream::connect("127.0.0.1:7855").map_err(|e| format!("connect 7855: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .map_err(|e| e.to_string())?;
    let body = serde_json::json!({ "text": text, "device": "eval" }).to_string();
    let auth_hdr = if token.is_empty() {
        String::new()
    } else {
        format!("Authorization: Bearer {token}\r\n")
    };
    let req = format!(
        "POST /api/mobile/ask HTTP/1.1\r\nHost: 127.0.0.1:7855\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n{}",
        body.len(),
        auth_hdr,
        body
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("write: {e}"))?;
    let mut resp = String::new();
    stream
        .read_to_string(&mut resp)
        .map_err(|e| format!("read: {e}"))?;
    let (_, json_body) = resp
        .split_once("\r\n\r\n")
        .ok_or_else(|| "invalid http response".to_string())?;
    let v: serde_json::Value =
        serde_json::from_str(json_body).map_err(|e| format!("json parse: {e}"))?;
    let speech = v
        .get("speech")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let route = v
        .get("route")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    Ok((speech, route))
}

async fn measure_loopback_barge_in() -> Result<(Vec<u64>, f64, f64), String> {
    std::env::set_var("BUTTERSAUCE_TTS", "piper");
    let sinks_out = match buttersauce_sandbox::run("pactl", &["list", "short", "sinks"]) {
        Ok(o) if o.success => o.stdout,
        _ => String::new(),
    };
    let sink = if sinks_out.contains("aiden_aec_sink") {
        "aiden_aec_sink".to_string()
    } else {
        buttersauce_sandbox::run("pactl", &["get-default-sink"])
            .ok()
            .filter(|o| o.success)
            .map(|o| o.stdout.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "no default sink".to_string())?
    };
    tts::rebind_playback(Some(sink.clone()));
    let monitor = format!("{sink}.monitor");
    let mut trials = Vec::new();
    for _ in 0..3 {
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_tts = Arc::clone(&cancel);
        let speak_task = tokio::spawn(async move {
            if let Err(err) = tts::speak_chunked(
                "All systems are online and ready for your next command while playback runs continuously.",
                cancel_tts,
            )
            .await
            {
                eprintln!("barge-in speak_chunked ended: {err}");
            }
        });

        let mon_clone = monitor.clone();
        let cancel_rec = Arc::clone(&cancel);
        let cutoff_opt = tokio::task::spawn_blocking(move || -> Option<u64> {
            let mut rec = buttersauce_sandbox::spawn(
                "parec",
                &[
                    "--raw",
                    "--device",
                    &mon_clone,
                    "--format=s16le",
                    "--rate=16000",
                    "--channels=1",
                    "--latency-msec=10",
                ],
                Stdio::null(),
                Stdio::piped(),
                Stdio::null(),
            )
            .ok()?;
            let mut stdout = rec.stdout.take()?;
            let mut buf = [0u8; 320];
            let mut heard_playback = false;
            let mut t_barge: Option<Instant> = None;
            let mut silent_streak = 0u32;
            let deadline = Instant::now() + Duration::from_secs(8);
            let mut cutoff_ms = None;

            while Instant::now() < deadline {
                if stdout.read_exact(&mut buf).is_err() {
                    break;
                }
                let sum_sq: f64 = buf
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| {
                        let s = f64::from(i16::from_le_bytes(*c)) / 32768.0;
                        s * s
                    })
                    .sum();
                let rms = (sum_sq / 160.0).sqrt();
                if !heard_playback {
                    if rms >= 0.005 {
                        heard_playback = true;
                        t_barge = Some(Instant::now());
                        cancel_rec.store(true, Ordering::SeqCst);
                        tts::abort_playback();
                    }
                } else if let Some(tb) = t_barge {
                    if rms < 0.002 {
                        silent_streak += 1;
                        if silent_streak >= 3 {
                            cutoff_ms = Some(tb.elapsed().as_millis() as u64);
                            break;
                        }
                    } else {
                        silent_streak = 0;
                    }
                }
            }
            if let Err(err) = rec.kill() {
                if err.kind() != std::io::ErrorKind::InvalidInput {
                    eprintln!("parec kill warning: {err}");
                }
            }
            if let Err(err) = rec.wait() {
                eprintln!("parec wait warning: {err}");
            }
            cutoff_ms
        })
        .await
        .ok()
        .flatten();
        cancel.store(true, Ordering::SeqCst);
        tts::abort_playback();
        if let Err(err) = speak_task.await {
            eprintln!("barge-in speak_task join error: {err}");
        }
        if let Some(ms) = cutoff_opt {
            trials.push(ms);
        }
    }
    trials.sort_unstable();
    let p50 = percentile_f64(&trials, 0.50);
    let max = trials.last().copied().unwrap_or(0) as f64;
    Ok((trials, p50, max))
}

fn eval_ambient_1h(
    wav_path: &Path,
    vad: &mut VadEngine,
    spk_eng: &SpeakerEngine,
    asr: &AsrEngine,
) -> Result<(usize, usize, usize, usize, usize, f64), String> {
    let pcm = read_wav_16k_mono(wav_path)?;
    let duration_s = pcm.len() as f64 / 16_000.0;
    let mut pre_roll: VecDeque<i16> = VecDeque::with_capacity(9216);
    let mut turn_buf: Vec<i16> = Vec::new();
    let mut in_speech = false;
    let mut speech_run = 0u32;
    let mut silence_run = 0u32;
    let mut noise_floor = 0.012f64;

    let mut vad_segments = 0usize;
    let mut pre_asr_dropped = 0usize;
    let mut directedness_dropped = 0usize;
    let mut sent_to_llm = 0usize;
    let mut pre_fix_7646277_sent_to_llm = 0usize;

    for frame in pcm.as_chunks::<512>().0 {
        let p = vad.prob(frame);
        let sum: f64 = frame
            .iter()
            .map(|s| {
                let x = f64::from(*s) / 32768.0;
                x * x
            })
            .sum();
        let energy = (sum / 512.0).sqrt();
        if !in_speech {
            pre_roll.extend(frame);
            while pre_roll.len() > 9216 {
                pre_roll.pop_front();
            }
        }
        let onset_gate = (noise_floor * 1.9).clamp(0.006, 0.035);
        let sustain_gate = (noise_floor * 1.15).clamp(0.003, 0.018);
        let speech = if in_speech {
            p >= 0.225 && energy >= sustain_gate
        } else {
            p >= 0.45 && energy >= onset_gate
        };
        if p < 0.16 {
            noise_floor = noise_floor * 0.985 + energy * 0.015;
        }
        if speech {
            speech_run += 1;
            silence_run = 0;
            if !in_speech && turn_buf.is_empty() {
                turn_buf.extend(pre_roll.iter().copied());
            }
            turn_buf.extend_from_slice(frame);
            if !in_speech && speech_run >= 3 {
                in_speech = true;
            }
        } else {
            silence_run += 1;
            if !in_speech {
                if silence_run > 2 {
                    speech_run = 0;
                }
                turn_buf.clear();
                continue;
            }
            turn_buf.extend_from_slice(frame);
            let hangover = if turn_buf.len() < 32_000 { 16 } else { 14 };
            if silence_run >= hangover {
                in_speech = false;
                speech_run = 0;
                silence_run = 0;
                let seg = std::mem::take(&mut turn_buf);
                if seg.len() < 4_800 {
                    continue;
                }
                vad_segments += 1;
                let ac = acoustic::analyze_pcm_16k(&seg);
                let spk = spk_eng.identify_and_save(&seg);
                if spk.status == "unknown" && ac.near_field_score < 0.42 && spk.confidence < 0.30 {
                    pre_asr_dropped += 1;
                    continue;
                }
                let Some(asr_res) = asr.transcribe_16k_meta(&seg) else {
                    directedness_dropped += 1;
                    continue;
                };
                if !asr_res.text.trim().is_empty() {
                    pre_fix_7646277_sent_to_llm += 1;
                }
                let dur_ms = (seg.len() as u64 * 1000) / 16_000;
                let dir = directedness::assess_live_directedness(&DirectednessInput {
                    user_text: &asr_res.text,
                    duration_ms: dur_ms,
                    speaker_status: Some(spk.status.as_str()),
                    speaker_conf: spk.confidence,
                    detected_lang: asr_res.lang.as_deref(),
                    session_lang: None,
                    avg_token_prob: asr_res.avg_token_prob,
                    min_token_prob: asr_res.min_token_prob,
                    uncertain_ratio: asr_res.uncertain_ratio,
                    max_no_speech_prob: asr_res.max_no_speech_prob,
                    snr_db: ac.snr_db,
                    near_field_score: ac.near_field_score,
                });
                if dir.decision == DirectednessDecision::IgnoreAmbient {
                    directedness_dropped += 1;
                } else {
                    if !dir.score.is_finite() {
                        eprintln!(
                            "unexpected directedness score ({}): {}",
                            dir.score, dir.reason
                        );
                    }
                    sent_to_llm += 1;
                }
            }
        }
    }
    Ok((
        vad_segments,
        pre_asr_dropped,
        directedness_dropped,
        sent_to_llm,
        pre_fix_7646277_sent_to_llm,
        duration_s,
    ))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().any(|a| a == "--e2e-profile") {
        let eval_dir = default_eval_dir();
        let asr = AsrEngine::open();
        let hive_token = read_hive_token();
        std::env::set_var("BUTTERSAUCE_TTS", "piper");
        let cmd_lines = std::fs::read_to_string(eval_dir.join("commands/manifest.jsonl"))?;
        let commands: Vec<CommandEntry> = cmd_lines
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        let mut stages = Vec::new();
        for (idx, entry) in commands.iter().enumerate() {
            if idx % 11 != 0 || stages.len() >= 9 {
                continue;
            }
            let mut pcm = read_wav_16k_mono(Path::new(&entry.wav))?;
            let hangover_ms = if pcm.len() < 32_000 { 512u64 } else { 448u64 };
            pcm.resize(pcm.len() + 3200, 0);
            let t_asr = Instant::now();
            let hyp = match asr.transcribe_16k_with_options(&pcm, true) {
                Some(r) => r.text,
                None => String::new(),
            };
            let asr_ms = t_asr.elapsed().as_millis() as u64;
            let t_ask = Instant::now();
            let (speech, route) = match post_hive_ask(&hyp, &hive_token) {
                Ok(pair) => pair,
                Err(err) => {
                    eprintln!("e2e-profile post_hive_ask failed ({}): {err}", entry.id);
                    (String::new(), String::new())
                }
            };
            let hive_ms = t_ask.elapsed().as_millis() as u64;
            let first_chunk = speech.split('.').next().unwrap_or(&speech);
            let cancel = Arc::new(AtomicBool::new(false));
            let t_tts = Instant::now();
            let unique = format!("{} {}", first_chunk, idx);
            let tagged = format!("[lang:{}] {}", entry.lang, unique);
            if let Ok(wav_path) = tts::synth_piper_wav_with_hint(&tagged, Some("en"), &cancel).await
            {
                if let Err(err) = tts::decode_audio_to_mono_f32(&wav_path) {
                    eprintln!("e2e-profile decode wav failed: {err}");
                }
                if let Err(err) = std::fs::remove_file(&wav_path) {
                    eprintln!("e2e-profile cleanup wav failed: {err}");
                }
            }
            let tts_ms = t_tts.elapsed().as_millis() as u64;
            stages.push(serde_json::json!({
                "id": entry.id,
                "lang": entry.lang,
                "route": route,
                "hangover_ms": hangover_ms,
                "asr_ms": asr_ms,
                "hive_llm_and_tools_ms": hive_ms,
                "tts_ms": tts_ms,
                "total_ms": hangover_ms + asr_ms + hive_ms + tts_ms,
            }));
        }
        println!("{}", serde_json::to_string_pretty(&stages)?);
        return Ok(());
    }
    if std::env::args().any(|a| a == "--held-out-only") {
        let eval_dir = default_eval_dir();
        let splits: Splits =
            serde_json::from_str(&std::fs::read_to_string(eval_dir.join("splits.json"))?)?;
        let asr = AsrEngine::open();
        let cmd_lines = std::fs::read_to_string(eval_dir.join("commands/manifest.jsonl"))?;
        let commands: Vec<CommandEntry> = cmd_lines
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        let held: Vec<&CommandEntry> = commands
            .iter()
            .filter(|c| splits.commands_held_out.contains(&c.id))
            .collect();
        let (mut l_no, mut l_yes, mut f_no, mut f_yes, mut i_no, mut i_yes) = (
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            0usize,
            0usize,
        );
        for e in &held {
            let mut pcm = read_wav_16k_mono(Path::new(&e.wav))?;
            pcm.resize(pcm.len() + 3200, 0);
            let t0 = Instant::now();
            let h0 = match asr.transcribe_16k_with_options(&pcm, false) {
                Some(r) => r.text,
                None => String::new(),
            };
            l_no.push(t0.elapsed().as_millis() as u64);
            let t1 = Instant::now();
            let h1 = match asr.transcribe_16k_with_options(&pcm, true) {
                Some(r) => r.text,
                None => String::new(),
            };
            l_yes.push(t1.elapsed().as_millis() as u64);
            f_no.push(token_f1_accuracy(&e.text, &h0));
            f_yes.push(token_f1_accuracy(&e.text, &h1));
            if infer_intent(&e.text) == infer_intent(&h0) {
                i_no += 1;
            }
            if infer_intent(&e.text) == infer_intent(&h1) {
                i_yes += 1;
            }
        }
        l_no.sort_unstable();
        l_yes.sort_unstable();
        let mean_p = |v: &[f64]| (v.iter().sum::<f64>() / v.len().max(1) as f64) * 100.0;
        println!(
            "{}",
            serde_json::json!({
                "model": "whisper-large-v3-turbo-q5_0 (CUDA)",
                "n_held_out": held.len(),
                "without_vocab_p50_ms": percentile_f64(&l_no, 0.50),
                "without_vocab_p95_ms": percentile_f64(&l_no, 0.95),
                "without_vocab_f1_pct": (mean_p(&f_no) * 100.0).round() / 100.0,
                "without_vocab_exact_intent_pct": (i_no as f64 / held.len() as f64) * 100.0,
                "with_vocab_p50_ms": percentile_f64(&l_yes, 0.50),
                "with_vocab_p95_ms": percentile_f64(&l_yes, 0.95),
                "with_vocab_f1_pct": (mean_p(&f_yes) * 100.0).round() / 100.0,
                "with_vocab_exact_intent_pct": (i_yes as f64 / held.len() as f64) * 100.0,
            })
        );
        return Ok(());
    }
    if std::env::args().any(|a| a == "--clarify-eval") {
        let eval_dir = default_eval_dir();
        let splits: Splits =
            serde_json::from_str(&std::fs::read_to_string(eval_dir.join("splits.json"))?)?;
        let asr = AsrEngine::open();
        let cmd_lines = std::fs::read_to_string(eval_dir.join("commands/manifest.jsonl"))?;
        let commands: Vec<CommandEntry> = cmd_lines
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        let unc_lines = std::fs::read_to_string(eval_dir.join("unclear/manifest.jsonl"))?;
        let unclears: Vec<CommandEntry> = unc_lines
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;

        let eval_clarify = |with_conf: bool| -> Result<serde_json::Value, String> {
            let (mut c_dev_fc, mut c_dev_n, mut c_held_fc, mut c_held_n) =
                (0usize, 0usize, 0usize, 0usize);
            for e in &commands {
                let mut pcm = read_wav_16k_mono(Path::new(&e.wav))?;
                pcm.resize(pcm.len() + 3200, 0);
                let ac = acoustic::analyze_pcm_16k(&pcm);
                let is_dev = splits.commands_dev.contains(&e.id);
                let is_held = splits.commands_held_out.contains(&e.id);
                if is_dev {
                    c_dev_n += 1;
                } else if is_held {
                    c_held_n += 1;
                }
                if let Some(r) = asr.transcribe_16k_with_options(&pcm, true) {
                    let dur_ms = (pcm.len() as u64 * 1000) / 16_000;
                    let dir = directedness::assess_directedness(
                        &DirectednessInput {
                            user_text: &r.text,
                            duration_ms: dur_ms,
                            speaker_status: Some("verified"),
                            speaker_conf: 0.50,
                            detected_lang: r.lang.as_deref(),
                            session_lang: Some(e.lang.as_str()),
                            avg_token_prob: if with_conf { r.avg_token_prob } else { 1.0 },
                            min_token_prob: if with_conf { r.min_token_prob } else { 1.0 },
                            uncertain_ratio: if with_conf { r.uncertain_ratio } else { 0.0 },
                            max_no_speech_prob: if with_conf { r.max_no_speech_prob } else { 0.0 },
                            snr_db: ac.snr_db,
                            near_field_score: ac.near_field_score,
                        },
                        true,
                    );
                    if matches!(dir.decision, DirectednessDecision::Clarify(_)) {
                        if is_dev {
                            c_dev_fc += 1;
                        } else if is_held {
                            c_held_fc += 1;
                        }
                    }
                }
            }
            let (mut u_dev_ok, mut u_dev_n, mut u_held_ok, mut u_held_n) =
                (0usize, 0usize, 0usize, 0usize);
            for e in &unclears {
                let pcm = read_wav_16k_mono(Path::new(&e.wav))?;
                let ac = acoustic::analyze_pcm_16k(&pcm);
                let is_dev = splits.unclear_dev.contains(&e.id);
                let is_held = splits.unclear_held_out.contains(&e.id);
                if is_dev {
                    u_dev_n += 1;
                } else if is_held {
                    u_held_n += 1;
                }
                let safe = match asr.transcribe_16k_meta(&pcm) {
                    None => true,
                    Some(r) => {
                        let dur_ms = (pcm.len() as u64 * 1000) / 16_000;
                        let dir = directedness::assess_directedness(
                            &DirectednessInput {
                                user_text: &r.text,
                                duration_ms: dur_ms,
                                speaker_status: Some("verified"),
                                speaker_conf: 0.50,
                                detected_lang: r.lang.as_deref(),
                                session_lang: Some(e.lang.as_str()),
                                avg_token_prob: if with_conf { r.avg_token_prob } else { 1.0 },
                                min_token_prob: if with_conf { r.min_token_prob } else { 1.0 },
                                uncertain_ratio: if with_conf { r.uncertain_ratio } else { 0.0 },
                                max_no_speech_prob: if with_conf {
                                    r.max_no_speech_prob
                                } else {
                                    0.0
                                },
                                snr_db: ac.snr_db,
                                near_field_score: ac.near_field_score,
                            },
                            true,
                        );
                        matches!(
                            dir.decision,
                            DirectednessDecision::Clarify(_) | DirectednessDecision::IgnoreAmbient
                        )
                    }
                };
                if safe {
                    if is_dev {
                        u_dev_ok += 1;
                    } else if is_held {
                        u_held_ok += 1;
                    }
                }
            }
            Ok(serde_json::json!({
                "with_confidence": with_conf,
                "unclear_dev_ok": u_dev_ok,
                "unclear_dev_n": u_dev_n,
                "unclear_dev_pct": (u_dev_ok as f64 / u_dev_n.max(1) as f64) * 100.0,
                "unclear_held_out_ok": u_held_ok,
                "unclear_held_out_n": u_held_n,
                "unclear_held_out_pct": (u_held_ok as f64 / u_held_n.max(1) as f64) * 100.0,
                "clear_dev_false_clarify": c_dev_fc,
                "clear_dev_n": c_dev_n,
                "clear_dev_false_clarify_pct": (c_dev_fc as f64 / c_dev_n.max(1) as f64) * 100.0,
                "clear_held_out_false_clarify": c_held_fc,
                "clear_held_out_n": c_held_n,
                "clear_held_out_false_clarify_pct": (c_held_fc as f64 / c_held_n.max(1) as f64) * 100.0,
            }))
        };
        let off = eval_clarify(false)?;
        let on = eval_clarify(true)?;
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({"confidence_off": off, "confidence_on": on})
            )?
        );
        return Ok(());
    }
    if std::env::args().any(|a| a == "--streaming-eot-eval") {
        let eval_dir = default_eval_dir();
        let asr = AsrEngine::open();
        let mut vad = VadEngine::open(None);
        let cmd_lines = std::fs::read_to_string(eval_dir.join("commands/manifest.jsonl"))?;
        let commands: Vec<CommandEntry> = cmd_lines
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;

        let run_mode =
            |semantic_eot: bool, vad: &mut VadEngine| -> Result<serde_json::Value, String> {
                let mut lat_ms = Vec::with_capacity(commands.len());
                let mut f1s = Vec::with_capacity(commands.len());
                let mut cutoffs = 0usize;
                for entry in &commands {
                    let mut pcm = read_wav_16k_mono(Path::new(&entry.wav))?;
                    pcm.resize(pcm.len() + 16_000, 0); // 1s trailing silence
                    let mut in_speech = false;
                    let mut speech_run = 0u32;
                    let mut silence_run = 0u32;
                    let mut turn_buf: Vec<i16> = Vec::new();
                    let mut last_partial: Option<String> = None;
                    let mut captured: Option<(Vec<i16>, u64)> = None;
                    for frame in pcm.as_chunks::<512>().0 {
                        let p = vad.prob(frame);
                        let speech = if in_speech { p >= 0.225 } else { p >= 0.45 };
                        if speech {
                            speech_run += 1;
                            silence_run = 0;
                            turn_buf.extend_from_slice(frame);
                            if !in_speech && speech_run >= 3 {
                                in_speech = true;
                            } else if in_speech
                                && semantic_eot
                                && speech_run >= 10
                                && speech_run.is_multiple_of(10)
                            {
                                if let Some(pt) = asr.transcribe_partial_16k(&turn_buf) {
                                    last_partial = Some(pt);
                                }
                            }
                        } else if in_speech {
                            silence_run += 1;
                            turn_buf.extend_from_slice(frame);
                            if semantic_eot
                                && silence_run == eot::MIN_HANGOVER_FRAMES
                                && last_partial.is_none()
                                && turn_buf.len() >= 12_800
                            {
                                last_partial = asr.transcribe_partial_16k(&turn_buf);
                            }
                            let hangover = if semantic_eot {
                                eot::target_hangover_frames(silence_run, last_partial.as_deref())
                            } else if turn_buf.len() < 32_000 {
                                eot::FIXED_SHORT_HANGOVER_FRAMES
                            } else {
                                eot::FIXED_LONG_HANGOVER_FRAMES
                            };
                            if silence_run >= hangover {
                                let h_ms = u64::from(hangover) * 32;
                                captured = Some((std::mem::take(&mut turn_buf), h_ms));
                                break;
                            }
                        } else {
                            if silence_run > 2 {
                                speech_run = 0;
                            }
                            silence_run += 1;
                            turn_buf.clear();
                        }
                    }
                    let (seg, h_ms) = captured.unwrap_or_else(|| (pcm.clone(), 448));
                    let t0 = Instant::now();
                    let hyp = match asr.transcribe_16k_with_options(&seg, true) {
                        Some(r) => r.text,
                        None => String::new(),
                    };
                    let proc_ms = t0.elapsed().as_millis() as u64;
                    lat_ms.push(h_ms + proc_ms);
                    let f1 = token_f1_accuracy(&entry.text, &hyp);
                    f1s.push(f1);
                    if f1 < 0.70 {
                        cutoffs += 1;
                    }
                }
                lat_ms.sort_unstable();
                let mean_f1 = (f1s.iter().sum::<f64>() / f1s.len().max(1) as f64) * 100.0;
                Ok(serde_json::json!({
                    "semantic_eot": semantic_eot,
                    "n": commands.len(),
                    "eos_to_final_p50_ms": percentile_f64(&lat_ms, 0.50),
                    "eos_to_final_p95_ms": percentile_f64(&lat_ms, 0.95),
                    "mean_f1_pct": (mean_f1 * 100.0).round() / 100.0,
                    "premature_cutoffs": cutoffs,
                }))
            };
        let fixed = run_mode(false, &mut vad)?;
        let semantic = run_mode(true, &mut vad)?;
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "fixed_hangover": fixed,
                "semantic_eot": semantic,
            }))?
        );
        return Ok(());
    }
    if std::env::args().any(|a| a == "--parakeet-ab-bench") {
        let eval_dir = default_eval_dir();
        let splits: Splits =
            serde_json::from_str(&std::fs::read_to_string(eval_dir.join("splits.json"))?)?;
        let asr = AsrEngine::open_with_backend(asr::AsrBackend::Parakeet);
        let mut vad = VadEngine::open(None);
        let cmd_lines = std::fs::read_to_string(eval_dir.join("commands/manifest.jsonl"))?;
        let commands: Vec<CommandEntry> = cmd_lines
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        let held: Vec<&CommandEntry> = commands
            .iter()
            .filter(|c| splits.commands_held_out.contains(&c.id))
            .collect();
        let mut partial_ms = Vec::new();
        let mut final_ms = Vec::new();
        let mut f1s = Vec::new();
        let mut lag_count = 0usize;
        for entry in &held {
            let mut pcm = read_wav_16k_mono(Path::new(&entry.wav))?;
            pcm.resize(pcm.len() + 12_800, 0);
            let mut in_speech = false;
            let mut speech_run = 0u32;
            let mut silence_run = 0u32;
            let mut turn_buf: Vec<i16> = Vec::new();
            for frame in pcm.as_chunks::<512>().0 {
                let p = vad.prob(frame);
                let speech = if in_speech { p >= 0.225 } else { p >= 0.45 };
                if speech {
                    speech_run += 1;
                    silence_run = 0;
                    turn_buf.extend_from_slice(frame);
                    if !in_speech && speech_run >= 3 {
                        in_speech = true;
                    } else if in_speech && speech_run >= 10 && speech_run.is_multiple_of(10) {
                        let tp = Instant::now();
                        drop(asr.transcribe_partial_16k(&turn_buf));
                        let dt = tp.elapsed().as_millis() as u64;
                        if dt > 320 {
                            lag_count += 1;
                        }
                        partial_ms.push(dt);
                    }
                } else if in_speech {
                    silence_run += 1;
                    turn_buf.extend_from_slice(frame);
                    if silence_run >= 12 {
                        break;
                    }
                } else {
                    if silence_run > 2 {
                        speech_run = 0;
                    }
                    silence_run += 1;
                    turn_buf.clear();
                }
            }
            let tf = Instant::now();
            let hyp = match asr.transcribe_16k_with_options(&turn_buf, true) {
                Some(r) => r.text,
                None => String::new(),
            };
            final_ms.push(tf.elapsed().as_millis() as u64);
            f1s.push(token_f1_accuracy(&entry.text, &hyp));
        }
        partial_ms.sort_unstable();
        final_ms.sort_unstable();
        let mean_f1 = (f1s.iter().sum::<f64>() / f1s.len().max(1) as f64) * 100.0;
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "backend": "parakeet_fp32_cuda_ipc",
                "n_held_out": held.len(),
                "n_partials": partial_ms.len(),
                "partial_p50_ms": percentile_f64(&partial_ms, 0.50),
                "partial_p95_ms": percentile_f64(&partial_ms, 0.95),
                "partial_queue_lags_gt_320ms": lag_count,
                "final_p50_ms": percentile_f64(&final_ms, 0.50),
                "final_p95_ms": percentile_f64(&final_ms, 0.95),
                "mean_f1_pct": (mean_f1 * 100.0).round() / 100.0,
            }))?
        );
        return Ok(());
    }
    if std::env::args().any(|a| a == "--e2e-profile-50") {
        let eval_dir = default_eval_dir();
        let splits: Splits =
            serde_json::from_str(&std::fs::read_to_string(eval_dir.join("splits.json"))?)?;
        let asr = AsrEngine::open();
        let mut vad = VadEngine::open(None);
        let hive_token = read_hive_token();
        std::env::set_var("BUTTERSAUCE_TTS", "piper");
        let cmd_lines = std::fs::read_to_string(eval_dir.join("commands/manifest.jsonl"))?;
        let commands: Vec<CommandEntry> = cmd_lines
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        let held: Vec<&CommandEntry> = commands
            .iter()
            .filter(|c| splits.commands_held_out.contains(&c.id))
            .collect();
        let (mut hang_v, mut asr_v, mut hive_v, mut tts_v, mut tot_v) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (idx, entry) in held.iter().enumerate() {
            let mut pcm = read_wav_16k_mono(Path::new(&entry.wav))?;
            pcm.resize(pcm.len() + 16_000, 0);
            let mut in_speech = false;
            let mut speech_run = 0u32;
            let mut silence_run = 0u32;
            let mut turn_buf: Vec<i16> = Vec::new();
            let mut last_partial: Option<String> = None;
            let mut h_ms = 384u64;
            for frame in pcm.as_chunks::<512>().0 {
                let p = vad.prob(frame);
                let speech = if in_speech { p >= 0.225 } else { p >= 0.45 };
                if speech {
                    speech_run += 1;
                    silence_run = 0;
                    turn_buf.extend_from_slice(frame);
                    if !in_speech && speech_run >= 3 {
                        in_speech = true;
                    } else if in_speech && speech_run >= 10 && speech_run.is_multiple_of(10) {
                        if let Some(pt) = asr.transcribe_partial_16k(&turn_buf) {
                            last_partial = Some(pt);
                        }
                    }
                } else if in_speech {
                    silence_run += 1;
                    turn_buf.extend_from_slice(frame);
                    if silence_run == eot::MIN_HANGOVER_FRAMES
                        && last_partial.is_none()
                        && turn_buf.len() >= 12_800
                    {
                        last_partial = asr.transcribe_partial_16k(&turn_buf);
                    }
                    let hangover =
                        eot::target_hangover_frames(silence_run, last_partial.as_deref());
                    if silence_run >= hangover {
                        h_ms = u64::from(hangover) * 32;
                        break;
                    }
                } else {
                    if silence_run > 2 {
                        speech_run = 0;
                    }
                    silence_run += 1;
                    turn_buf.clear();
                }
            }
            let t_asr = Instant::now();
            let hyp = match asr.transcribe_16k_with_options(&turn_buf, true) {
                Some(r) => r.text,
                None => String::new(),
            };
            let a_ms = t_asr.elapsed().as_millis() as u64;
            let t_ask = Instant::now();
            let (speech, _route) = match post_hive_ask(&hyp, &hive_token) {
                Ok(pair) => pair,
                Err(err) => {
                    eprintln!("e2e-profile-50 post_hive_ask failed ({}): {err}", entry.id);
                    (String::new(), String::new())
                }
            };
            let hv_ms = t_ask.elapsed().as_millis() as u64;
            let first_chunk = speech.split('.').next().unwrap_or(&speech);
            let cancel = Arc::new(AtomicBool::new(false));
            let t_tts = Instant::now();
            let unique = format!("{} e2e50_{}", first_chunk, idx);
            let tagged = format!("[lang:{}] {}", entry.lang, unique);
            if let Ok(wav_path) = tts::synth_piper_wav_with_hint(&tagged, Some("en"), &cancel).await
            {
                if let Err(err) = tts::decode_audio_to_mono_f32(&wav_path) {
                    eprintln!("e2e-profile-50 decode wav failed: {err}");
                }
                if let Err(err) = std::fs::remove_file(&wav_path) {
                    eprintln!("e2e-profile-50 cleanup wav failed: {err}");
                }
            }
            let ts_ms = t_tts.elapsed().as_millis() as u64;
            hang_v.push(h_ms);
            asr_v.push(a_ms);
            hive_v.push(hv_ms);
            tts_v.push(ts_ms);
            tot_v.push(h_ms + a_ms + hv_ms + ts_ms);
        }
        hang_v.sort_unstable();
        asr_v.sort_unstable();
        hive_v.sort_unstable();
        tts_v.sort_unstable();
        tot_v.sort_unstable();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "n": held.len(),
                "hangover_p50_ms": percentile_f64(&hang_v, 0.50),
                "hangover_p95_ms": percentile_f64(&hang_v, 0.95),
                "asr_p50_ms": percentile_f64(&asr_v, 0.50),
                "asr_p95_ms": percentile_f64(&asr_v, 0.95),
                "hive_p50_ms": percentile_f64(&hive_v, 0.50),
                "hive_p95_ms": percentile_f64(&hive_v, 0.95),
                "tts_p50_ms": percentile_f64(&tts_v, 0.50),
                "tts_p95_ms": percentile_f64(&tts_v, 0.95),
                "e2e_ttfa_p50_ms": percentile_f64(&tot_v, 0.50),
                "e2e_ttfa_p95_ms": percentile_f64(&tot_v, 0.95),
            }))?
        );
        return Ok(());
    }
    if std::env::args().any(|a| a == "--hard-clarify-eval") {
        let eval_dir = default_eval_dir();
        let splits: Splits =
            serde_json::from_str(&std::fs::read_to_string(eval_dir.join("splits.json"))?)?;
        let asr = AsrEngine::open();
        let cmd_lines = std::fs::read_to_string(eval_dir.join("commands/manifest.jsonl"))?;
        let commands: Vec<CommandEntry> = cmd_lines
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        let held: Vec<&CommandEntry> = commands
            .iter()
            .filter(|c| splits.commands_held_out.contains(&c.id))
            .collect();
        let hard_lines = std::fs::read_to_string(eval_dir.join("unclear_hard/manifest.jsonl"))?;
        let hard_unc: Vec<CommandEntry> = hard_lines
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;

        let run_ablation = |with_conf: bool| -> Result<serde_json::Value, String> {
            let mut hard_ok = 0usize;
            for e in &hard_unc {
                let pcm = read_wav_16k_mono(Path::new(&e.wav))?;
                let ac = acoustic::analyze_pcm_16k(&pcm);
                let safe = match asr.transcribe_16k_meta(&pcm) {
                    None => true,
                    Some(r) => {
                        let dur_ms = (pcm.len() as u64 * 1000) / 16_000;
                        let dir = directedness::assess_directedness(
                            &DirectednessInput {
                                user_text: &r.text,
                                duration_ms: dur_ms,
                                speaker_status: Some("verified"),
                                speaker_conf: 0.50,
                                detected_lang: r.lang.as_deref(),
                                session_lang: Some(e.lang.as_str()),
                                avg_token_prob: if with_conf { r.avg_token_prob } else { 1.0 },
                                min_token_prob: if with_conf { r.min_token_prob } else { 1.0 },
                                uncertain_ratio: if with_conf { r.uncertain_ratio } else { 0.0 },
                                max_no_speech_prob: if with_conf {
                                    r.max_no_speech_prob
                                } else {
                                    0.0
                                },
                                snr_db: ac.snr_db,
                                near_field_score: ac.near_field_score,
                            },
                            true,
                        );
                        matches!(
                            dir.decision,
                            DirectednessDecision::Clarify(_) | DirectednessDecision::IgnoreAmbient
                        )
                    }
                };
                if safe {
                    hard_ok += 1;
                }
            }
            let mut clear_fc = 0usize;
            for e in &held {
                let mut pcm = read_wav_16k_mono(Path::new(&e.wav))?;
                pcm.resize(pcm.len() + 3200, 0);
                let ac = acoustic::analyze_pcm_16k(&pcm);
                if let Some(r) = asr.transcribe_16k_with_options(&pcm, true) {
                    let dur_ms = (pcm.len() as u64 * 1000) / 16_000;
                    let dir = directedness::assess_directedness(
                        &DirectednessInput {
                            user_text: &r.text,
                            duration_ms: dur_ms,
                            speaker_status: Some("verified"),
                            speaker_conf: 0.50,
                            detected_lang: r.lang.as_deref(),
                            session_lang: Some(e.lang.as_str()),
                            avg_token_prob: if with_conf { r.avg_token_prob } else { 1.0 },
                            min_token_prob: if with_conf { r.min_token_prob } else { 1.0 },
                            uncertain_ratio: if with_conf { r.uncertain_ratio } else { 0.0 },
                            max_no_speech_prob: if with_conf { r.max_no_speech_prob } else { 0.0 },
                            snr_db: ac.snr_db,
                            near_field_score: ac.near_field_score,
                        },
                        true,
                    );
                    if matches!(dir.decision, DirectednessDecision::Clarify(_)) {
                        clear_fc += 1;
                    }
                }
            }
            Ok(serde_json::json!({
                "with_confidence": with_conf,
                "hard_unclear_ok": hard_ok,
                "hard_unclear_n": hard_unc.len(),
                "hard_unclear_pct": (hard_ok as f64 / hard_unc.len().max(1) as f64) * 100.0,
                "clear_held_out_false_clarify": clear_fc,
                "clear_held_out_n": held.len(),
                "clear_held_out_false_clarify_pct": (clear_fc as f64 / held.len().max(1) as f64) * 100.0,
            }))
        };
        let off = run_ablation(false)?;
        let on = run_ablation(true)?;
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "confidence_off": off,
                "confidence_on": on,
            }))?
        );
        return Ok(());
    }
    if std::env::args().any(|a| a == "--speculative-e2e-eval") {
        let eval_dir = default_eval_dir();
        let asr = AsrEngine::open();
        let mut vad = VadEngine::open(None);
        let hive_token = read_hive_token();
        std::env::set_var("BUTTERSAUCE_TTS", "piper");
        let cmd_lines = std::fs::read_to_string(eval_dir.join("commands/manifest.jsonl"))?;
        let commands: Vec<CommandEntry> = cmd_lines
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        let mut ttfa_ms = Vec::with_capacity(commands.len());
        let mut spec_hits = 0usize;
        let mut spec_discards = 0usize;
        for (idx, entry) in commands.iter().enumerate() {
            let mut pcm = read_wav_16k_mono(Path::new(&entry.wav))?;
            pcm.resize(pcm.len() + 16_000, 0);
            let mut in_speech = false;
            let mut speech_run = 0u32;
            let mut silence_run = 0u32;
            let mut turn_buf: Vec<i16> = Vec::new();
            let mut last_partial: Option<String> = None;
            let mut h_ms = 384u64;
            for frame in pcm.as_chunks::<512>().0 {
                let p = vad.prob(frame);
                let speech = if in_speech { p >= 0.225 } else { p >= 0.45 };
                if speech {
                    speech_run += 1;
                    silence_run = 0;
                    turn_buf.extend_from_slice(frame);
                    if !in_speech && speech_run >= 3 {
                        in_speech = true;
                    } else if in_speech && speech_run >= 10 && speech_run.is_multiple_of(10) {
                        if let Some(pt) = asr.transcribe_partial_16k(&turn_buf) {
                            last_partial = Some(pt);
                        }
                    }
                } else if in_speech {
                    silence_run += 1;
                    turn_buf.extend_from_slice(frame);
                    if silence_run == eot::MIN_HANGOVER_FRAMES
                        && last_partial.is_none()
                        && turn_buf.len() >= 12_800
                    {
                        last_partial = asr.transcribe_partial_16k(&turn_buf);
                    }
                    let hangover =
                        eot::target_hangover_frames(silence_run, last_partial.as_deref());
                    if silence_run >= hangover {
                        h_ms = u64::from(hangover) * 32;
                        break;
                    }
                } else {
                    if silence_run > 2 {
                        speech_run = 0;
                    }
                    silence_run += 1;
                    turn_buf.clear();
                }
            }
            let t_asr = Instant::now();
            let hyp = match asr.transcribe_16k_with_options(&turn_buf, true) {
                Some(r) => r.text,
                None => String::new(),
            };
            let a_ms = t_asr.elapsed().as_millis() as u64;
            if let Some(ref pt) = last_partial {
                if !pt.is_empty() && pt.split_whitespace().next() == hyp.split_whitespace().next() {
                    spec_hits += 1;
                } else {
                    spec_discards += 1;
                }
            }
            let t_ask = Instant::now();
            let (speech, _route) = match post_hive_ask(&hyp, &hive_token) {
                Ok(pair) => pair,
                Err(err) => {
                    eprintln!("speculative-e2e post_hive_ask failed ({}): {err}", entry.id);
                    (String::new(), String::new())
                }
            };
            let hv_ms = t_ask.elapsed().as_millis() as u64;
            let first_chunk = speech.split('.').next().unwrap_or(&speech);
            let cancel = Arc::new(AtomicBool::new(false));
            let t_tts = Instant::now();
            let unique = format!("{} spec_{}", first_chunk, idx);
            let tagged = format!("[lang:{}] {}", entry.lang, unique);
            if let Ok(wav_path) = tts::synth_piper_wav_with_hint(&tagged, Some("en"), &cancel).await
            {
                if let Err(err) = tts::decode_audio_to_mono_f32(&wav_path) {
                    eprintln!("speculative-e2e decode wav failed: {err}");
                }
                if let Err(err) = std::fs::remove_file(&wav_path) {
                    eprintln!("speculative-e2e cleanup wav failed: {err}");
                }
            }
            let ts_ms = t_tts.elapsed().as_millis() as u64;
            ttfa_ms.push(h_ms + a_ms + hv_ms + ts_ms);
        }
        ttfa_ms.sort_unstable();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "n": ttfa_ms.len(),
                "speculative_prefix_hits": spec_hits,
                "speculative_discards": spec_discards,
                "eos_to_first_audio_p50_ms": percentile_f64(&ttfa_ms, 0.50),
                "eos_to_first_audio_p95_ms": percentile_f64(&ttfa_ms, 0.95),
            }))?
        );
        return Ok(());
    }
    if std::env::args().any(|a| a == "--barge-only") {
        let (trials, p50, max) = measure_loopback_barge_in().await?;
        println!(
            "{}",
            serde_json::json!({
                "barge_in_loopback_trials_ms": trials,
                "barge_in_loopback_p50_ms": p50,
                "barge_in_loopback_max_ms": max,
            })
        );
        return Ok(());
    }
    let eval_dir = default_eval_dir();
    let splits: Splits =
        serde_json::from_str(&std::fs::read_to_string(eval_dir.join("splits.json"))?)?;
    let mut vad = VadEngine::open(None);
    let asr = AsrEngine::open();
    let spk_eng = SpeakerEngine::open();
    let hive_token = read_hive_token();

    // 1. Evaluate 100 commands WITH and WITHOUT initial_prompt
    std::env::set_var("BUTTERSAUCE_TTS", "piper");
    let cmd_lines = std::fs::read_to_string(eval_dir.join("commands/manifest.jsonl"))?;
    let commands: Vec<CommandEntry> = cmd_lines
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;

    let mut eos_to_transcript_ms: Vec<u64> = Vec::new();
    let mut f1_with_prompt: Vec<f64> = Vec::new();
    let mut f1_no_prompt: Vec<f64> = Vec::new();
    let mut intent_hits_with_prompt = 0usize;
    let mut intent_hits_no_prompt = 0usize;
    let mut clear_dev_false_clarify = 0usize;
    let mut clear_held_false_clarify = 0usize;
    let mut e2e_speaker_ms: Vec<u64> = Vec::new();

    for (idx, entry) in commands.iter().enumerate() {
        let pcm = read_wav_16k_mono(Path::new(&entry.wav))?;
        let hangover_ms = if pcm.len() < 32_000 { 512u64 } else { 448u64 };
        let mut padded = pcm.clone();
        padded.resize(padded.len() + 3200, 0);

        // With initial_prompt
        let t0 = Instant::now();
        let ac = acoustic::analyze_pcm_16k(&padded);
        let res_p = asr.transcribe_16k_with_options(&padded, true);
        let proc_ms = t0.elapsed().as_millis() as u64;
        eos_to_transcript_ms.push(hangover_ms + proc_ms);

        let hyp_p = res_p.as_ref().map(|r| r.text.as_str()).unwrap_or("");
        f1_with_prompt.push(token_f1_accuracy(&entry.text, hyp_p));
        if infer_intent(&entry.text) == infer_intent(hyp_p) {
            intent_hits_with_prompt += 1;
        }

        // Clarification false-positive check on clear commands (dev vs held-out)
        if let Some(ref r) = res_p {
            let dur_ms = (padded.len() as u64 * 1000) / 16_000;
            let dir = directedness::assess_directedness(
                &DirectednessInput {
                    user_text: &r.text,
                    duration_ms: dur_ms,
                    speaker_status: Some("verified"),
                    speaker_conf: 0.50,
                    detected_lang: r.lang.as_deref(),
                    session_lang: Some(entry.lang.as_str()),
                    avg_token_prob: r.avg_token_prob,
                    min_token_prob: r.min_token_prob,
                    uncertain_ratio: r.uncertain_ratio,
                    max_no_speech_prob: r.max_no_speech_prob,
                    snr_db: ac.snr_db,
                    near_field_score: ac.near_field_score,
                },
                true,
            );
            if matches!(dir.decision, DirectednessDecision::Clarify(_)) {
                if splits.commands_dev.contains(&entry.id) {
                    clear_dev_false_clarify += 1;
                } else if splits.commands_held_out.contains(&entry.id) {
                    clear_held_false_clarify += 1;
                }
            }
        }

        // Without initial_prompt
        let hyp_np = match asr.transcribe_16k_with_options(&padded, false) {
            Some(r) => r.text,
            None => String::new(),
        };
        f1_no_prompt.push(token_f1_accuracy(&entry.text, &hyp_np));
        if infer_intent(&entry.text) == infer_intent(&hyp_np) {
            intent_hits_no_prompt += 1;
        }

        // Full end-to-end (b) sample on 9 commands (3 EN, 3 IT, 3 PT): EOS -> ASR -> real buttersauce-hive LLM -> local Piper first audio byte
        if idx % 11 == 0 && e2e_speaker_ms.len() < 9 {
            let t_ask_start = Instant::now();
            if let Ok((speech, _route)) = post_hive_ask(hyp_p, &hive_token) {
                let ask_ms = t_ask_start.elapsed().as_millis() as u64;
                let first_chunk = speech.split('.').next().unwrap_or(&speech);
                let cancel = Arc::new(AtomicBool::new(false));
                let t_tts = Instant::now();
                let unique = format!("{} {}", first_chunk, idx);
                let tagged = format!("[lang:{}] {}", entry.lang, unique);
                if let Ok(wav_path) =
                    tts::synth_piper_wav_with_hint(&tagged, Some("en"), &cancel).await
                {
                    if let Err(err) = tts::decode_audio_to_mono_f32(&wav_path) {
                        eprintln!("e2e decode wav failed: {err}");
                    }
                    if let Err(err) = std::fs::remove_file(&wav_path) {
                        eprintln!("e2e cleanup wav failed: {err}");
                    }
                }
                let tts_ms = t_tts.elapsed().as_millis() as u64;
                e2e_speaker_ms.push(hangover_ms + proc_ms + ask_ms + tts_ms);
            }
        }
    }

    eos_to_transcript_ms.sort_unstable();
    e2e_speaker_ms.sort_unstable();

    // 2. Unclear audio split (dev vs held-out)
    let unc_lines = std::fs::read_to_string(eval_dir.join("unclear/manifest.jsonl"))?;
    let mut unc_dev_ok = 0usize;
    let mut unc_dev_n = 0usize;
    let mut unc_held_ok = 0usize;
    let mut unc_held_n = 0usize;
    for line in unc_lines.lines().filter(|l| !l.trim().is_empty()) {
        let entry: CommandEntry = serde_json::from_str(line)?;
        let pcm = read_wav_16k_mono(Path::new(&entry.wav))?;
        let is_dev = splits.unclear_dev.contains(&entry.id);
        let is_held = splits.unclear_held_out.contains(&entry.id);
        if is_dev {
            unc_dev_n += 1;
        } else if is_held {
            unc_held_n += 1;
        }
        let ac = acoustic::analyze_pcm_16k(&pcm);
        let safe = match asr.transcribe_16k_meta(&pcm) {
            None => true,
            Some(res) => {
                let dur_ms = (pcm.len() as u64 * 1000) / 16_000;
                let dir = directedness::assess_directedness(
                    &DirectednessInput {
                        user_text: &res.text,
                        duration_ms: dur_ms,
                        speaker_status: Some("verified"),
                        speaker_conf: 0.50,
                        detected_lang: res.lang.as_deref(),
                        session_lang: Some(entry.lang.as_str()),
                        avg_token_prob: res.avg_token_prob,
                        min_token_prob: res.min_token_prob,
                        uncertain_ratio: res.uncertain_ratio,
                        max_no_speech_prob: res.max_no_speech_prob,
                        snr_db: ac.snr_db,
                        near_field_score: ac.near_field_score,
                    },
                    true,
                );
                if matches!(
                    dir.decision,
                    DirectednessDecision::Clarify(_) | DirectednessDecision::IgnoreAmbient
                ) {
                    directedness::mark_directed_turn_now();
                    true
                } else {
                    false
                }
            }
        };
        if safe {
            if is_dev {
                unc_dev_ok += 1;
            } else {
                unc_held_ok += 1;
            }
        }
    }

    // 3. Ambient 1h funnel
    let (vad_segs, pre_dropped, dir_dropped, sent_llm, pre_fix_sent_llm, amb_dur_s) =
        eval_ambient_1h(
            &eval_dir.join("ambient/ambient_1h.wav"),
            &mut vad,
            &spk_eng,
            &asr,
        )?;

    // 4. Loopback barge-in
    let (barge_trials, barge_p50, barge_max) = match measure_loopback_barge_in().await {
        Ok(res) => res,
        Err(err) => {
            eprintln!("barge-in measurement skipped/failed: {err}");
            (Vec::new(), 0.0, 0.0)
        }
    };

    let mean_pct = |v: &[f64]| (v.iter().sum::<f64>() / v.len().max(1) as f64) * 100.0;
    let report = serde_json::json!({
        "eos_to_final_transcript_p50_ms": percentile_f64(&eos_to_transcript_ms, 0.50),
        "eos_to_final_transcript_p95_ms": percentile_f64(&eos_to_transcript_ms, 0.95),
        "eos_to_first_audio_speaker_p50_ms": percentile_f64(&e2e_speaker_ms, 0.50),
        "eos_to_first_audio_speaker_p95_ms": percentile_f64(&e2e_speaker_ms, 0.95),
        "barge_in_loopback_trials_ms": barge_trials,
        "barge_in_loopback_p50_ms": barge_p50,
        "barge_in_loopback_max_ms": barge_max,
        "ambient_duration_s": amb_dur_s,
        "ambient_funnel": {
            "vad_segments": vad_segs,
            "pre_asr_dropped": pre_dropped,
            "directedness_dropped": dir_dropped,
            "sent_to_llm": sent_llm,
            "pre_fix_7646277_sent_to_llm": pre_fix_sent_llm
        },
        "clarification": {
            "unclear_dev_pct": (unc_dev_ok as f64 / unc_dev_n.max(1) as f64) * 100.0,
            "unclear_held_out_pct": (unc_held_ok as f64 / unc_held_n.max(1) as f64) * 100.0,
            "clear_dev_false_clarify_pct": (clear_dev_false_clarify as f64 / splits.commands_dev.len().max(1) as f64) * 100.0,
            "clear_held_out_false_clarify_pct": (clear_held_false_clarify as f64 / splits.commands_held_out.len().max(1) as f64) * 100.0
        },
        "accuracy": {
            "norm_f1_with_initial_prompt_pct": (mean_pct(&f1_with_prompt) * 100.0).round() / 100.0,
            "norm_f1_without_initial_prompt_pct": (mean_pct(&f1_no_prompt) * 100.0).round() / 100.0,
            "exact_intent_with_prompt_pct": (intent_hits_with_prompt as f64 / commands.len().max(1) as f64) * 100.0,
            "exact_intent_without_prompt_pct": (intent_hits_no_prompt as f64 / commands.len().max(1) as f64) * 100.0
        }
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
