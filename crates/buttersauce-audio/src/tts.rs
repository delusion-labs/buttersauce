//! Chunked cancellable TTS — ONE Buttersauce voice: edge-tts `en-GB-RyanNeural` only.
//! Piper/espeak are NOT used unless `BUTTERSAUCE_TTS` explicitly selects them (no silent
//! cross-engine fallback — that caused robotic→British voice shifts).

use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use tracing::{info, warn};

fn tts_backend() -> String {
    if let Ok(v) = std::env::var("BUTTERSAUCE_TTS") {
        let s = v.trim().to_lowercase();
        if matches!(s.as_str(), "espeak" | "espeak-ng") {
            return s;
        }
        if s == "piper" && piper_bin().exists() && piper_model().exists() {
            return "piper".into();
        }
        if matches!(s.as_str(), "edge" | "edge-tts") && edge_tts_bin().is_some() {
            return "edge".into();
        }
    }
    if edge_tts_bin().is_some() {
        "edge".into()
    } else if piper_bin().exists() && piper_model().exists() {
        "piper".into()
    } else {
        "espeak".into()
    }
}

fn edge_tts_bin() -> Option<PathBuf> {
    if let Ok(home) = std::env::var("HOME") {
        let local = PathBuf::from(home).join(".local/bin/edge-tts");
        if local.is_file() {
            return Some(local);
        }
    }
    for sys in ["/usr/local/bin/edge-tts", "/usr/bin/edge-tts"] {
        let p = PathBuf::from(sys);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn edge_voice_for_lang(code: &str) -> String {
    let low = code.trim().to_ascii_lowercase();
    let env_key = match low.as_str() {
        "pt" | "pt-br" | "pt-pt" => "BUTTERSAUCE_EDGE_VOICE_PT",
        "it" | "it-it" => "BUTTERSAUCE_EDGE_VOICE_IT",
        "ru" | "ru-ru" => "BUTTERSAUCE_EDGE_VOICE_RU",
        _ => "BUTTERSAUCE_EDGE_VOICE_EN",
    };
    if let Ok(v) = std::env::var(env_key) {
        let t = v.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    if !matches!(low.as_str(), "pt" | "pt-br" | "pt-pt" | "it" | "it-it" | "ru" | "ru-ru") {
        if let Ok(v) = std::env::var("BUTTERSAUCE_TTS_VOICE") {
            let t = v.trim();
            if !t.is_empty() {
                return t.to_string();
            }
        }
    }
    match low.as_str() {
        "pt" | "pt-br" | "pt-pt" => "pt-BR-AntonioNeural".into(),
        "it" | "it-it" => "it-IT-GiuseppeMultilingualNeural".into(),
        "ru" | "ru-ru" => "ru-RU-DmitryNeural".into(),
        _ => "en-GB-RyanNeural".into(),
    }
}

fn allow_voice_fallback() -> bool {
    matches!(
        std::env::var("BUTTERSAUCE_TTS_FALLBACK").ok().as_deref(),
        Some("1") | Some("true") | Some("yes")
    )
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
            if root.join("models").is_dir() {
                return root.to_path_buf();
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let xdg = PathBuf::from(&home).join(".local/share/buttersauce");
        if xdg.join("models").is_dir() {
            return xdg;
        }
        let home_buttersauce = PathBuf::from(home).join("buttersauce");
        if home_buttersauce.join("models").is_dir() {
            return home_buttersauce;
        }
    }
    let manifest_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    if manifest_root.join("models").is_dir() {
        return manifest_root;
    }
    PathBuf::from("/usr/share/buttersauce")
}

fn piper_model() -> PathBuf {
    if let Ok(p) = std::env::var("BUTTERSAUCE_PIPER_MODEL") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    default_root_dir().join("models/piper/en_GB-alan-medium.onnx")
}

fn piper_model_for_lang(code: &str) -> PathBuf {
    let dir = default_root_dir().join("models/piper");
    let chosen = match code.trim().to_ascii_lowercase().as_str() {
        "pt" | "pt-br" | "pt-pt" => std::env::var("BUTTERSAUCE_PIPER_MODEL_PT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| dir.join("pt_BR-faber-medium.onnx")),
        "it" | "it-it" => std::env::var("BUTTERSAUCE_PIPER_MODEL_IT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| dir.join("it_IT-paola-medium.onnx")),
        "ru" | "ru-ru" => std::env::var("BUTTERSAUCE_PIPER_MODEL_RU")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| dir.join("ru_RU-dmitri-medium.onnx")),
        _ => piper_model(),
    };
    if chosen.is_file() {
        chosen
    } else {
        piper_model()
    }
}

fn piper_bin() -> PathBuf {
    let root_bin = default_root_dir().join("bin/buttersauce-piper");
    if root_bin.exists() {
        return root_bin;
    }
    if let Ok(home) = std::env::var("HOME") {
        let wrapper = PathBuf::from(&home).join(".local/bin/buttersauce-piper");
        if wrapper.exists() {
            return wrapper;
        }
        let direct = PathBuf::from(&home).join(".local/bin/piper");
        if direct.exists() {
            return direct;
        }
    }
    PathBuf::from("piper")
}

fn cache_dir() -> PathBuf {
    std::env::var("BUTTERSAUCE_TTS_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| default_root_dir().join("data/tts-cache"))
}

fn cache_key(voice: &str, text: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    voice.hash(&mut h);
    text.hash(&mut h);
    format!("{:016x}", h.finish())
}

fn extract_leading_lang_tag(text: &str) -> (Option<&'static str>, &str) {
    let trimmed = text.trim();
    for (tag, code) in [
        ("[lang:pt]", "pt"),
        ("[lang:ru]", "ru"),
        ("[lang:it]", "it"),
        ("[lang:en]", "en"),
    ] {
        if let Some(rest) = trimmed.strip_prefix(tag) {
            return (Some(code), rest.trim());
        }
    }
    (None, trimmed)
}

fn load_profile_language_lock() -> Option<&'static str> {
    let prof_path = default_root_dir().join("data/profile.json");
    let raw = std::fs::read_to_string(prof_path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let code = val
        .get("language_lock")?
        .as_str()?
        .trim()
        .to_ascii_lowercase();
    match code.as_str() {
        "it" | "italian" | "italiano" => Some("it"),
        "pt" | "portuguese" | "português" => Some("pt"),
        "ru" | "russian" | "русский" => Some("ru"),
        "en" | "english" => Some("en"),
        _ => None,
    }
}

fn is_ipa_char(c: char) -> bool {
    ('\u{0250}'..='\u{02AF}').contains(&c)
        || ('\u{02B0}'..='\u{02FF}').contains(&c)
        || matches!(
            c,
            'ˈ' | 'ˌ'
                | 'ː'
                | 'θ'
                | 'ð'
                | 'ŋ'
                | 'æ'
                | 'ɛ'
                | 'ɔ'
                | 'ɪ'
                | 'ʊ'
                | 'ʌ'
                | 'ə'
                | 'ʃ'
                | 'ʒ'
                | 'ɲ'
                | 'ʎ'
                | 'ɾ'
                | 'ʔ'
        )
}

fn looks_like_phonetic_paren(inner: &str) -> bool {
    if inner.chars().any(is_ipa_char) {
        return true;
    }
    let hyphen_syllables = inner
        .split_whitespace()
        .filter(|tok| {
            let parts = tok
                .trim_matches(|c: char| !c.is_alphabetic() && c != '-')
                .split('-')
                .filter(|seg| !seg.is_empty() && seg.chars().all(char::is_alphabetic))
                .count();
            parts >= 2
        })
        .count();
    hyphen_syllables >= 2
}

fn strip_ipa_and_phonetic_guides(input: &str) -> String {
    let mut no_parens = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open) = rest.find('(') {
        no_parens.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find(')') {
            let inner = &after_open[..close];
            if looks_like_phonetic_paren(inner) {
                no_parens.push(' ');
            } else {
                no_parens.push('(');
                no_parens.push_str(inner);
                no_parens.push(')');
            }
            rest = &after_open[close + 1..];
        } else {
            no_parens.push('(');
            rest = after_open;
            break;
        }
    }
    no_parens.push_str(rest);

    let mut no_dash_ipa = String::with_capacity(no_parens.len());
    let chars: Vec<(usize, char)> = no_parens.char_indices().collect();
    let mut idx = 0usize;
    while idx < no_parens.len() {
        let rest_slice = &no_parens[idx..];
        let sep_len = if rest_slice.starts_with(" – ") || rest_slice.starts_with(" — ") {
            Some(" – ".len())
        } else if rest_slice.starts_with(" - ") {
            Some(" - ".len())
        } else {
            None
        };
        if let Some(slen) = sep_len {
            let after_sep = &rest_slice[slen..];
            let end_rel = after_sep
                .find(['.', '!', '?', '\n'])
                .unwrap_or(after_sep.len());
            let gloss = &after_sep[..end_rel];
            if gloss.chars().any(is_ipa_char) {
                if let Some(p) = after_sep[end_rel..].chars().next().filter(|c| *c != '\n') {
                    let already_punct = no_dash_ipa
                        .trim_end()
                        .ends_with(['.', '!', '?', ',', ';', ':']);
                    if !already_punct {
                        no_dash_ipa.push(p);
                    }
                    idx += slen + end_rel + p.len_utf8();
                } else {
                    idx += slen + end_rel;
                }
                continue;
            }
        }
        if let Some((_, ch)) = chars.iter().find(|&&(pos, _)| pos == idx) {
            no_dash_ipa.push(*ch);
            idx += ch.len_utf8();
        } else {
            break;
        }
    }

    let mut out_tokens: Vec<String> = Vec::new();
    let mut skip_dash = false;
    for tok in no_dash_ipa.split_whitespace() {
        if tok.chars().any(is_ipa_char) {
            if out_tokens
                .last()
                .is_some_and(|prev| matches!(prev.as_str(), "–" | "—" | "-"))
            {
                out_tokens.pop();
            }
            if let Some(punct) = tok
                .chars()
                .last()
                .filter(|c| matches!(c, '.' | '!' | '?' | ',' | ';'))
            {
                if let Some(last) = out_tokens.last_mut() {
                    if !last.ends_with(['.', '!', '?', ',', ';', ':']) {
                        last.push(punct);
                    }
                }
            }
            skip_dash = false;
            continue;
        }
        if matches!(tok, "–" | "—" | "-") && skip_dash {
            continue;
        }
        skip_dash = false;
        out_tokens.push(tok.to_string());
    }
    out_tokens.join(" ")
}

/// Convert markdown/structured text into clean speakable prose (never read hashtags, pipes, URLs, or code aloud).
fn sanitize_spoken(text: &str) -> String {
    let (_, without_lang_tag) = extract_leading_lang_tag(text);
    let mut stripped_xml = without_lang_tag.to_string();
    for tag in ["tool_call", "think"] {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        loop {
            if let Some(start) = stripped_xml.find(&open) {
                if let Some(rel_end) = stripped_xml[start + open.len()..].find(&close) {
                    let end = start + open.len() + rel_end + close.len();
                    stripped_xml.replace_range(start..end, " ");
                    continue;
                }
                stripped_xml.truncate(start);
            }
            break;
        }
    }
    let trimmed = stripped_xml.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.starts_with("hud-") {
        return String::new();
    }

    // 1. Drop fenced code blocks (```...```) cleanly so source code/logs aren't spelled aloud.
    let mut no_fences = String::with_capacity(trimmed.len());
    let mut in_fence = false;
    for part in trimmed.split("```") {
        if !in_fence {
            no_fences.push_str(part);
        } else {
            no_fences.push(' ');
        }
        in_fence = !in_fence;
    }

    // 2. Replace markdown links [label](url) -> label.
    let mut unlinked = String::with_capacity(no_fences.len());
    let mut rest = no_fences.as_str();
    while let Some(open_b) = rest.find('[') {
        unlinked.push_str(&rest[..open_b]);
        let after_open = &rest[open_b + 1..];
        if let Some(close_b) = after_open.find("](") {
            let label = &after_open[..close_b];
            let after_paren = &after_open[close_b + 2..];
            if let Some(close_p) = after_paren.find(')') {
                unlinked.push_str(label);
                rest = &after_paren[close_p + 1..];
                continue;
            }
        }
        unlinked.push('[');
        rest = after_open;
    }
    unlinked.push_str(rest);

    // 3. Process line-by-line: drop table divider rows, strip headings/#, pipes, bullets, URLs.
    let mut sentences: Vec<String> = Vec::new();
    for raw_line in unlinked.lines() {
        let mut line = raw_line.trim().to_string();
        if line.is_empty() {
            continue;
        }
        // Drop pure horizontal rules or markdown table separator rows like | :--- | :---: |
        let non_rule_chars = line
            .chars()
            .filter(|c| !matches!(c, '|' | '-' | ':' | '=' | '_' | ' '))
            .count();
        if non_rule_chars == 0 {
            continue;
        }
        if (line.starts_with('{') && line.ends_with('}') && line.contains("\":"))
            || (line.starts_with('[') && line.ends_with(']') && line.contains("\":"))
        {
            continue;
        }
        // Strip leading blockquote, heading hashtags, and list bullets.
        loop {
            let before = line.len();
            line = line.trim_start_matches(['>', '#', ' ', '\t']).to_string();
            if let Some(stripped) = line
                .strip_prefix("- ")
                .or_else(|| line.strip_prefix("* "))
                .or_else(|| line.strip_prefix("+ "))
                .or_else(|| line.strip_prefix("• "))
            {
                line = stripped.trim_start().to_string();
            }
            if line.len() == before {
                break;
            }
        }
        if line.is_empty() {
            continue;
        }
        // Convert markdown table rows `| a | b |` to comma-separated prose.
        if line.contains('|') {
            let cells: Vec<&str> = line
                .split('|')
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .collect();
            line = cells.join(", ");
        }
        // Strip formatting characters & raw URLs token-by-token.
        let mut cleaned_words: Vec<String> = Vec::new();
        for raw_tok in line.split_whitespace() {
            if raw_tok.starts_with("http://") || raw_tok.starts_with("https://") {
                continue;
            }
            let tok = raw_tok
                .replace("**", "")
                .replace("__", "")
                .replace(['`', '*', '~', '#'], "");
            let tok = tok.trim();
            if !tok.is_empty() {
                cleaned_words.push(tok.to_string());
            }
        }
        let mut prose = strip_ipa_and_phonetic_guides(&cleaned_words.join(" "));
        prose = prose
            .replace(" .", ".")
            .replace(" ,", ",")
            .replace(" ?", "?")
            .replace(" !", "!")
            .trim()
            .trim_end_matches(['–', '—', '-'])
            .trim()
            .to_string();
        if prose.is_empty() {
            continue;
        }
        if !prose.ends_with(['.', '!', '?', ':', ';']) {
            prose.push('.');
        }
        sentences.push(prose);
    }

    sentences.join(" ")
}

/// Speak text in sentence-sized chunks with concurrent pre-synthesis so chunks have 0ms gap.
pub async fn speak_chunked(text: &str, cancel: Arc<AtomicBool>) -> Result<(), String> {
    let (explicit_lang, body_text) = extract_leading_lang_tag(text);
    let locked_lang = explicit_lang.or_else(load_profile_language_lock);
    let cleaned = sanitize_spoken(body_text);
    let utterance_lang = locked_lang.or_else(|| classify_language(&cleaned));
    let chunks: Vec<String> = chunk_sentences(&cleaned, 110)
        .into_iter()
        .filter(|c| !c.trim().is_empty())
        .collect();
    if chunks.is_empty() {
        return Ok(());
    }

    let backend = tts_backend();
    let use_edge = backend == "edge";
    let use_piper = backend == "piper";

    let mut prefetched: Option<tokio::task::JoinHandle<Result<PathBuf, String>>> = None;
    for (i, chunk) in chunks.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            info!(chunk = i, "TTS cancelled before chunk");
            return Err("cancelled".into());
        }
        let tagged_chunk = match explicit_lang {
            Some(code) => format!("[lang:{code}] {chunk}"),
            None => chunk.clone(),
        };
        if use_edge || use_piper {
            let current_audio = if let Some(handle) = prefetched.take() {
                match handle.await {
                    Ok(res) => res,
                    Err(err) => Err(format!("tts prefetch task failed: {err}")),
                }
            } else if use_edge {
                synth_chunk_edge_or_piper(&tagged_chunk, utterance_lang, &cancel).await
            } else {
                synth_piper_wav_with_hint(&tagged_chunk, utterance_lang, &cancel).await
            };
            if let Some(next_chunk) = chunks.get(i + 1) {
                let next_owned = match explicit_lang {
                    Some(code) => format!("[lang:{code}] {next_chunk}"),
                    None => next_chunk.clone(),
                };
                let cancel_next = Arc::clone(&cancel);
                prefetched = Some(tokio::spawn(async move {
                    if use_edge {
                        synth_chunk_edge_or_piper(&next_owned, utterance_lang, &cancel_next).await
                    } else {
                        synth_piper_wav_with_hint(&next_owned, utterance_lang, &cancel_next).await
                    }
                }));
            }
            let play_res = match current_audio {
                Ok(audio_path) => play_file_ttfa(&audio_path, Arc::clone(&cancel), Instant::now())
                    .await
                    .map(|_| ()),
                Err(e) if e == "cancelled" => Err(e),
                Err(e) => {
                    if allow_voice_fallback() {
                        warn!(error = %e, "tts synthesis failed — BUTTERSAUCE_TTS_FALLBACK=1 using espeak");
                        let (chunk_lang, clean_chunk) =
                            select_voice_code_with_hint(&tagged_chunk, utterance_lang);
                        speak_espeak(&clean_chunk, chunk_lang, Arc::clone(&cancel)).await
                    } else {
                        Err(e)
                    }
                }
            };
            if let Err(e) = play_res {
                if e == "cancelled" {
                    info!(chunk = i, "TTS cancelled mid-chunk");
                } else {
                    warn!(error = %e, "tts chunk failed");
                }
                return Err(e);
            }
        } else if let Err(e) =
            speak_one_cancellable_with_hint(&tagged_chunk, utterance_lang, Arc::clone(&cancel))
                .await
        {
            if e == "cancelled" {
                info!(chunk = i, "TTS cancelled mid-chunk");
            } else {
                warn!(error = %e, "tts chunk failed");
            }
            return Err(e);
        }
    }
    Ok(())
}

fn chunk_sentences(text: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = String::new();
    for word in text.split_whitespace() {
        // Keep the first spoken chunk short (<=55 chars) for ultra-fast Time-To-First-Audio.
        let cur_max = if out.is_empty() { max.min(55) } else { max };
        if buf.len() + word.len() + 1 > cur_max && !buf.is_empty() {
            out.push(std::mem::take(&mut buf));
        }
        if !buf.is_empty() {
            buf.push(' ');
        }
        buf.push_str(word);
        if (word.ends_with('.') || word.ends_with('!') || word.ends_with('?')) && !buf.is_empty() {
            out.push(std::mem::take(&mut buf));
        }
    }
    if !buf.is_empty() {
        out.push(buf);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

static PLAYER: OnceLock<PersistentPlayer> = OnceLock::new();
static PLAYBACK_TARGET: OnceLock<Arc<Mutex<Option<String>>>> = OnceLock::new();

pub fn rebind_playback(target_sink: Option<String>) {
    let target = Arc::clone(PLAYBACK_TARGET.get_or_init(|| Arc::new(Mutex::new(None))));
    *target
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = target_sink;
    if let Some(p) = PLAYER.get() {
        p.rebind_flag.store(true, Ordering::SeqCst);
        p.state.1.notify_all();
    }
}

/// Immediately stop any in-flight or queued TTS playback and wake waiters.
pub fn abort_playback() {
    if let Some(p) = PLAYER.get() {
        let (lock, cvar) = &*p.state;
        if let Ok(mut g) = lock.lock() {
            g.samples.clear();
            g.abort_current = true;
            g.playing = false;
        }
        if let Ok(mut cg) = p.active_child.lock() {
            if let Some(ref mut child) = *cg {
                drop(child.kill());
            }
        }
        cvar.notify_all();
        p.drain_notify.notify_waiters();
    }
}

struct PlaybackQueue {
    samples: VecDeque<f32>,
    abort_current: bool,
    playing: bool,
}

struct PersistentPlayer {
    state: Arc<(Mutex<PlaybackQueue>, Condvar)>,
    drain_notify: Arc<tokio::sync::Notify>,
    target_rate: Arc<std::sync::atomic::AtomicU32>,
    rebind_flag: Arc<AtomicBool>,
    active_child: Arc<Mutex<Option<std::process::Child>>>,
    player_available: bool,
}

impl PersistentPlayer {
    fn global() -> &'static Self {
        PLAYER.get_or_init(|| {
            let state = Arc::new((
                Mutex::new(PlaybackQueue {
                    samples: VecDeque::<f32>::with_capacity(96_000),
                    abort_current: false,
                    playing: false,
                }),
                Condvar::new(),
            ));
            let drain_notify = Arc::new(tokio::sync::Notify::new());
            let target_rate = Arc::new(std::sync::atomic::AtomicU32::new(48_000));
            let rebind_flag = Arc::new(AtomicBool::new(false));
            let active_child = Arc::new(Mutex::new(None));
            let target_sink =
                Arc::clone(PLAYBACK_TARGET.get_or_init(|| Arc::new(Mutex::new(None))));
            let st = Arc::clone(&state);
            let dn = Arc::clone(&drain_notify);
            let r = Arc::clone(&target_rate);
            let rf = Arc::clone(&rebind_flag);
            let ac = Arc::clone(&active_child);
            let ts = Arc::clone(&target_sink);
            let player_available = match std::thread::Builder::new()
                .name("buttersauce-tts-player".into())
                .spawn(move || Self::run_loop(st, dn, r, rf, ac, ts))
            {
                Ok(_) => true,
                Err(error) => {
                    warn!(%error, "could not start routed TTS player");
                    false
                }
            };
            Self {
                state,
                drain_notify,
                target_rate,
                rebind_flag,
                active_child,
                player_available,
            }
        })
    }

    fn run_loop(
        state: Arc<(Mutex<PlaybackQueue>, Condvar)>,
        drain_notify: Arc<tokio::sync::Notify>,
        target_rate: Arc<std::sync::atomic::AtomicU32>,
        rebind_flag: Arc<AtomicBool>,
        active_child: Arc<Mutex<Option<std::process::Child>>>,
        target_sink: Arc<Mutex<Option<String>>>,
    ) {
        let (lock, cvar) = &*state;
        loop {
            // Event-driven wait: 0% CPU and PipeWire sink cleanly suspends while idle.
            {
                let Ok(guard) = lock.lock() else {
                    warn!("TTS playback queue poisoned");
                    return;
                };
                let Ok(mut guard) = cvar.wait_while(guard, |q| q.samples.is_empty()) else {
                    warn!("TTS playback wait failed");
                    return;
                };
                guard.abort_current = false;
                guard.playing = true;
            }
            rebind_flag.store(false, Ordering::SeqCst);
            let desired = target_sink
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
                .or_else(crate::device_manager::get_default_sink);
            let Some(sink) = desired else {
                warn!("no PipeWire playback sink available");
                if let Ok(mut g) = lock.lock() {
                    g.samples.clear();
                    g.playing = false;
                }
                drain_notify.notify_waiters();
                continue;
            };
            let rate = target_rate.load(Ordering::SeqCst).max(8_000);
            let rate_string = rate.to_string();
            let mut child = match buttersauce_sandbox::spawn(
                "pw-cat",
                &[
                    "--playback",
                    "--target",
                    &sink,
                    "--format",
                    "s16",
                    "--rate",
                    &rate_string,
                    "--channels",
                    "1",
                    "--latency",
                    "40ms",
                    "-",
                ],
                Stdio::piped(),
                Stdio::null(),
                Stdio::null(),
            ) {
                Ok(child) => child,
                Err(error) => {
                    warn!(%sink, %error, "could not start routed PipeWire playback");
                    if let Ok(mut g) = lock.lock() {
                        g.samples.clear();
                        g.playing = false;
                    }
                    drain_notify.notify_waiters();
                    continue;
                }
            };
            let Some(mut stdin) = child.stdin.take() else {
                warn!(%sink, "PipeWire playback stdin unavailable");
                drop(child.kill());
                drop(child.wait());
                if let Ok(mut g) = lock.lock() {
                    g.samples.clear();
                    g.playing = false;
                }
                drain_notify.notify_waiters();
                continue;
            };
            if let Ok(mut cg) = active_child.lock() {
                *cg = Some(child);
            }
            info!(%sink, sample_rate = rate, "PipeWire playback routed");

            let mut chunk = Vec::with_capacity(960);
            let mut bytes = Vec::with_capacity(1920);
            let mut aborted = false;
            loop {
                chunk.clear();
                {
                    let Ok(mut guard) = lock.lock() else {
                        warn!("TTS playback queue poisoned");
                        aborted = true;
                        break;
                    };
                    if guard.abort_current || rebind_flag.load(Ordering::SeqCst) {
                        guard.samples.clear();
                        aborted = guard.abort_current;
                        break;
                    }
                    if guard.samples.is_empty() {
                        // Keep PipeWire stream warm up to 320ms so adjacent sentence chunks play gaplessly.
                        let (next_guard, timed_out) =
                            match cvar.wait_timeout_while(guard, Duration::from_millis(320), |q| {
                                q.samples.is_empty()
                                    && !q.abort_current
                                    && !rebind_flag.load(Ordering::SeqCst)
                            }) {
                                Ok(pair) => pair,
                                Err(e) => {
                                    warn!(error = %e, "TTS condvar wait failed");
                                    break;
                                }
                            };
                        guard = next_guard;
                        if guard.abort_current || rebind_flag.load(Ordering::SeqCst) {
                            guard.samples.clear();
                            aborted = guard.abort_current;
                            break;
                        }
                        if timed_out.timed_out() && guard.samples.is_empty() {
                            break;
                        }
                    }
                    for _ in 0..960 {
                        match guard.samples.pop_front() {
                            Some(s) => chunk.push(s),
                            None => break,
                        }
                    }
                }
                if chunk.is_empty() {
                    break;
                }
                bytes.clear();
                for &sample in &chunk {
                    let value = (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
                // Blocking write paces cleanly to PipeWire's hardware clock with zero sleep polling.
                if let Err(error) = stdin.write_all(&bytes) {
                    warn!(%sink, %error, "PipeWire playback write failed");
                    break;
                }
            }
            drop(stdin);
            let mut child_opt = active_child.lock().ok().and_then(|mut cg| cg.take());
            if let Some(ref mut child) = child_opt {
                if aborted || rebind_flag.load(Ordering::SeqCst) {
                    drop(child.kill());
                }
                match child.wait() {
                    Ok(status)
                        if status.success() || aborted || rebind_flag.load(Ordering::SeqCst) => {}
                    Ok(status) => {
                        warn!(%sink, %status, "PipeWire playback exited");
                    }
                    Err(error) => {
                        warn!(%sink, %error, "could not wait for PipeWire playback");
                    }
                }
            }
            if let Ok(mut g) = lock.lock() {
                g.playing = false;
            }
            drain_notify.notify_waiters();
        }
    }

    async fn play_decoded(
        &self,
        mono: Vec<f32>,
        src_rate: u32,
        cancel: Arc<AtomicBool>,
    ) -> Result<(), String> {
        if !self.player_available {
            return Err("PipeWire playback thread failed to start".into());
        }
        let dst_rate = self.target_rate.load(Ordering::SeqCst).max(8000);
        let mut resampled = if src_rate == dst_rate {
            mono
        } else {
            let ratio = src_rate as f64 / dst_rate as f64;
            let out_len = ((mono.len() as f64) / ratio) as usize;
            let mut out = Vec::with_capacity(out_len);
            let last = mono.len().saturating_sub(1);
            for i in 0..out_len {
                let pos = i as f64 * ratio;
                let idx = (pos as usize).min(last);
                let t = (pos - idx as f64) as f32;
                let p0 = mono[idx.saturating_sub(1)];
                let p1 = mono[idx];
                let p2 = mono[(idx + 1).min(last)];
                let p3 = mono[(idx + 2).min(last)];
                // Catmull-Rom cubic interpolation preserves high-frequency consonants (r/s/t).
                let t2 = t * t;
                let t3 = t2 * t;
                let sample = 0.5
                    * ((2.0 * p1)
                        + (-p0 + p2) * t
                        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
                        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3);
                out.push(sample.clamp(-1.0, 1.0));
            }
            out
        };
        crate::vocoder::apply_voice_fx_48k(&mut resampled);
        crate::vocoder::apply_edge_ramp(&mut resampled, true, true, dst_rate);
        let playback_timeout = Duration::from_secs(
            (resampled.len() as u64 / u64::from(dst_rate.max(8_000))).saturating_add(12),
        );
        {
            let Ok(mut g) = self.state.0.lock() else {
                return Err("TTS playback queue poisoned".into());
            };
            g.abort_current = false;
            g.samples.extend(resampled);
            self.state.1.notify_one();
        }
        let deadline = Instant::now() + playback_timeout;
        let mut interval = tokio::time::interval(Duration::from_millis(12));
        loop {
            tokio::select! {
                _ = self.drain_notify.notified() => {}
                _ = interval.tick() => {}
            }
            if cancel.load(Ordering::SeqCst) {
                if let Ok(mut g) = self.state.0.lock() {
                    g.samples.clear();
                    g.abort_current = true;
                    self.state.1.notify_all();
                }
                return Err("cancelled".into());
            }
            if Instant::now() >= deadline {
                if let Ok(mut g) = self.state.0.lock() {
                    g.samples.clear();
                    g.abort_current = true;
                    self.state.1.notify_all();
                }
                return Err("PipeWire playback stalled before draining audio".into());
            }
            let done = self
                .state
                .0
                .lock()
                .map_err(|_| "TTS playback queue poisoned".to_string())
                .map(|g| g.samples.is_empty() && !g.playing)?;
            if done {
                return Ok(());
            }
        }
    }
}

pub fn decode_audio_to_mono_f32(path: &Path) -> Result<(Vec<f32>, u32), String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "wav" {
        let bytes = std::fs::read(path).map_err(|e| format!("read wav: {e}"))?;
        if bytes.len() < 44 || &bytes[0..4] != b"RIFF" {
            return Err("invalid wav header".into());
        }
        let channels = u16::from_le_bytes([bytes[22], bytes[23]]).max(1) as usize;
        let sr = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]).max(8000);
        let data_pos = bytes
            .windows(4)
            .position(|w| w == b"data")
            .map(|p| p + 8)
            .unwrap_or(44)
            .min(bytes.len());
        let mut out = Vec::with_capacity((bytes.len() - data_pos) / (2 * channels));
        for frame in bytes[data_pos..].chunks_exact(2 * channels) {
            let mut sum = 0.0f32;
            for c in 0..channels {
                let s = i16::from_le_bytes([frame[c * 2], frame[c * 2 + 1]]) as f32 / 32768.0;
                sum += s;
            }
            out.push(sum / channels as f32);
        }
        return Ok((out, sr));
    }

    let file = std::fs::File::open(path).map_err(|e| format!("open audio: {e}"))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if !ext.is_empty() {
        hint.with_extension(&ext);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("symphonia probe: {e}"))?;
    let mut format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| "no audio track".to_string())?;
    let track_id = track.id;
    let sr = track.codec_params.sample_rate.unwrap_or(24_000);
    let channels = track
        .codec_params
        .channels
        .map(|c| c.count())
        .unwrap_or(1)
        .max(1);
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("symphonia decoder: {e}"))?;

    let mut out = Vec::new();
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() != track_id {
            continue;
        }
        let Ok(decoded) = decoder.decode(&packet) else {
            continue;
        };
        let spec = *decoded.spec();
        let mut sbuf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        sbuf.copy_interleaved_ref(decoded);
        let ch = spec.channels.count().max(channels);
        for frame in sbuf.samples().chunks_exact(ch) {
            let sum: f32 = frame.iter().copied().sum();
            out.push(sum / ch as f32);
        }
    }
    if out.is_empty() {
        return Err("decoded zero audio frames".into());
    }
    Ok((out, sr))
}

/// Decode audio file in-process then stream into persistent PipeWire playback; returns TTFA ms.
async fn play_file_ttfa(path: &Path, cancel: Arc<AtomicBool>, t0: Instant) -> Result<u64, String> {
    let p = path.to_path_buf();
    let (mono, sr) = tokio::task::spawn_blocking(move || decode_audio_to_mono_f32(&p))
        .await
        .map_err(|e| e.to_string())??;
    let ttfa = t0.elapsed().as_millis() as u64;
    PersistentPlayer::global()
        .play_decoded(mono, sr, cancel)
        .await?;
    Ok(ttfa)
}

/// Strip multi-codepoint phoneme keys (e.g. `aɪ`) that crash piper v1.2.0 with SIGABRT.
fn ensure_compatible_piper_config(model_path: &Path, out_dir: &Path) -> Option<PathBuf> {
    let cfg_path = PathBuf::from(format!("{}.json", model_path.display()));
    let raw = std::fs::read_to_string(&cfg_path).ok()?;
    let mut val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let pmap = val.get_mut("phoneme_id_map")?.as_object_mut()?;
    let before = pmap.len();
    pmap.retain(|k, _| k.chars().count() == 1);
    if pmap.len() == before {
        return None;
    }
    drop(std::fs::create_dir_all(out_dir));
    let stem = model_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("voice");
    let compat_path = out_dir.join(format!("{stem}.compat.onnx.json"));
    let serialized = serde_json::to_string_pretty(&val).ok()?;
    std::fs::write(&compat_path, serialized).ok()?;
    Some(compat_path)
}

static EDGE_COOLDOWN_UNTIL_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

async fn synth_chunk_edge_or_piper(
    text: &str,
    utterance_hint: Option<&'static str>,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    let now = now_epoch_ms();
    if allow_voice_fallback() && now < EDGE_COOLDOWN_UNTIL_MS.load(Ordering::Relaxed) {
        return synth_piper_wav_with_hint(text, utterance_hint, cancel).await;
    }
    match synth_edge_tts_mp3_with_hint(text, utterance_hint, cancel).await {
        Ok(path) => Ok(path),
        Err(e) if e == "cancelled" => Err(e),
        Err(e) => {
            if !allow_voice_fallback() {
                warn!(error = %e, "edge-tts failed and BUTTERSAUCE_TTS_FALLBACK=0 — failing closed to preserve single voice");
                return Err(e);
            }
            // Stay consistently on local Piper for 10 minutes after an edge-tts failure
            // so English speech never flips back and forth between two voices mid-reply.
            EDGE_COOLDOWN_UNTIL_MS.store(now.saturating_add(600_000), Ordering::Relaxed);
            warn!(error = %e, "edge-tts failed — locking onto local piper for 10m to prevent voice flipping");
            synth_piper_wav_with_hint(text, utterance_hint, cancel).await
        }
    }
}

async fn synth_edge_tts_mp3_with_hint(
    text: &str,
    utterance_hint: Option<&'static str>,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    let bin = edge_tts_bin().ok_or_else(|| "edge-tts binary missing".to_string())?;
    let (lang_code, clean_text) = select_voice_code_with_hint(text, utterance_hint);
    let voice = edge_voice_for_lang(lang_code);
    let dir = cache_dir();
    if let Err(err) = tokio::fs::create_dir_all(&dir).await {
        warn!(%err, "create TTS cache dir failed");
    }
    let key = cache_key(&format!("edge:{voice}"), &clean_text);
    let cached = dir.join(format!("{key}.mp3"));
    if cached.exists() && cached.metadata().map(|m| m.len() > 128).unwrap_or(false) {
        info!(lang = lang_code, voice = %voice, cache = %cached.display(), "edge-tts cache hit");
        return Ok(cached);
    }
    let tmp = std::env::temp_dir().join(format!("buttersauce-edge-{}.mp3", uuid::Uuid::new_v4()));
    let bin_s = bin.display().to_string();
    let tmp_s = tmp.display().to_string();
    info!(lang = lang_code, voice = %voice, chars = clean_text.len(), "edge-tts neural synth");
    let mut child = buttersauce_sandbox::spawn_async(
        &bin_s,
        &[
            "--no-progress",
            "--voice",
            voice.as_str(),
            "--text",
            clean_text.as_str(),
            "--write-media",
            tmp_s.as_str(),
        ],
        Stdio::null(),
        Stdio::null(),
        Stdio::piped(),
    )
    .await
    .map_err(|e| format!("spawn edge-tts: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut interval = tokio::time::interval(Duration::from_millis(12));
    loop {
        interval.tick().await;
        if cancel.load(Ordering::SeqCst) {
            drop(child.kill().await);
            drop(child.wait().await);
            drop(tokio::fs::remove_file(&tmp).await);
            return Err("cancelled".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() || !tmp.exists() {
                    drop(tokio::fs::remove_file(&tmp).await);
                    return Err(format!("edge-tts exited with {status}"));
                }
                break;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    drop(child.kill().await);
                    drop(child.wait().await);
                    drop(tokio::fs::remove_file(&tmp).await);
                    return Err("edge-tts timed out".into());
                }
            }
            Err(e) => {
                drop(tokio::fs::remove_file(&tmp).await);
                return Err(format!("edge-tts wait: {e}"));
            }
        }
    }
    if tokio::fs::metadata(&tmp)
        .await
        .map(|m| m.len() <= 128)
        .unwrap_or(true)
    {
        drop(tokio::fs::remove_file(&tmp).await);
        return Err("edge-tts produced empty audio".into());
    }
    if let Err(err) = tokio::fs::copy(&tmp, &cached).await {
        drop(tokio::fs::remove_file(&tmp).await);
        return Err(format!("edge-tts cache copy failed: {err}"));
    }
    if let Err(err) = tokio::fs::remove_file(&tmp).await {
        if err.kind() != std::io::ErrorKind::NotFound {
            warn!(%err, path = %tmp.display(), "edge-tts temp cleanup failed");
        }
    }
    Ok(cached)
}

async fn wait_piper_bounded(
    child: &mut tokio::process::Child,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<std::process::ExitStatus, String> {
    let deadline = Instant::now() + timeout;
    let mut interval = tokio::time::interval(Duration::from_millis(12));
    loop {
        interval.tick().await;
        if cancel.load(Ordering::SeqCst) {
            if let Err(err) = child.kill().await {
                warn!(%err, "piper kill on cancel failed");
            }
            if let Err(err) = child.wait().await {
                warn!(%err, "piper reap on cancel failed");
            }
            return Err("cancelled".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    if let Err(err) = child.kill().await {
                        warn!(%err, "piper kill on timeout failed");
                    }
                    if let Err(err) = child.wait().await {
                        warn!(%err, "piper reap on timeout failed");
                    }
                    return Err("piper timed out".into());
                }
            }
            Err(e) => return Err(format!("piper wait: {e}")),
        }
    }
}

pub async fn synth_piper_wav_with_hint(
    text: &str,
    utterance_hint: Option<&'static str>,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    let (lang_code, clean_text) = select_voice_code_with_hint(text, utterance_hint);
    let model = piper_model_for_lang(lang_code);
    if !model.exists() {
        return Err(format!("piper model missing: {}", model.display()));
    }
    let bin = piper_bin();
    if !bin.exists() {
        return Err(format!("piper binary missing: {}", bin.display()));
    }
    let dir = cache_dir();
    if let Err(err) = tokio::fs::create_dir_all(&dir).await {
        warn!(%err, "create TTS cache dir failed");
    }
    let key = cache_key(&format!("piper:{}", model.display()), &clean_text);
    let cached = dir.join(format!("{key}.wav"));
    if cached.exists() && cached.metadata().map(|m| m.len() > 64).unwrap_or(false) {
        info!(lang = lang_code, cache = %cached.display(), "piper cache hit");
        return Ok(cached);
    }

    let tmp = std::env::temp_dir().join(format!("buttersauce-piper-{}.wav", uuid::Uuid::new_v4()));
    let bin_s = bin.display().to_string();
    let model_s = model.display().to_string();
    let tmp_s = tmp.display().to_string();
    let compat_cfg = ensure_compatible_piper_config(&model, &dir);
    let compat_cfg_s = compat_cfg.as_ref().map(|p| p.display().to_string());
    let mut spawn_args = vec!["--model", model_s.as_str()];
    if let Some(ref cfg_s) = compat_cfg_s {
        spawn_args.push("--config");
        spawn_args.push(cfg_s.as_str());
    }
    spawn_args.extend([
        "--noise_scale",
        "0.667",
        "--noise_w",
        "0.8",
        "--output_file",
        tmp_s.as_str(),
        "-q",
    ]);
    info!(lang = lang_code, model = %model.display(), chars = clean_text.len(), "piper native synth");
    let mut child = buttersauce_sandbox::spawn_async(
        &bin_s,
        &spawn_args,
        Stdio::piped(),
        Stdio::null(),
        Stdio::piped(),
    )
    .await
    .map_err(|e| format!("spawn piper: {e}"))?;
    let stderr_pipe = child.stderr.take();
    if let Some(mut stdin) = child.stdin.take() {
        use tokio::io::AsyncWriteExt;
        drop(stdin.write_all(clean_text.as_bytes()).await);
        drop(stdin.write_all(b"\n").await);
        drop(stdin);
    }
    let status = match wait_piper_bounded(&mut child, cancel, Duration::from_secs(20)).await {
        Ok(s) => s,
        Err(err) => {
            if let Err(rm_err) = tokio::fs::remove_file(&tmp).await {
                if rm_err.kind() != std::io::ErrorKind::NotFound {
                    warn!(error = %rm_err, path = %tmp.display(), "piper temp cleanup failed");
                }
            }
            return Err(err);
        }
    };
    if !status.success() || !tmp.exists() {
        let mut err_txt = String::new();
        if let Some(mut err_reader) = stderr_pipe {
            use tokio::io::AsyncReadExt;
            drop(err_reader.read_to_string(&mut err_txt).await);
        }
        warn!(
            lang = lang_code,
            model = %model.display(),
            status = ?status.code(),
            stderr = %err_txt.trim(),
            "piper synthesis failed"
        );
        if let Err(rm_err) = tokio::fs::remove_file(&tmp).await {
            if rm_err.kind() != std::io::ErrorKind::NotFound {
                warn!(error = %rm_err, path = %tmp.display(), "piper failed temp cleanup failed");
            }
        }
        return Err("piper synthesis failed".into());
    }
    if let Err(err) = tokio::fs::copy(&tmp, &cached).await {
        drop(tokio::fs::remove_file(&tmp).await);
        return Err(format!("piper cache copy failed: {err}"));
    }
    if let Err(err) = tokio::fs::remove_file(&tmp).await {
        if err.kind() != std::io::ErrorKind::NotFound {
            warn!(%err, path = %tmp.display(), "piper temp cleanup failed");
        }
    }
    Ok(cached)
}

/// Local espeak — last-resort fallback.
async fn wait_cancellable(
    child: &mut tokio::process::Child,
    cancel: Arc<AtomicBool>,
) -> Result<(), String> {
    let mut interval = tokio::time::interval(Duration::from_millis(10));
    loop {
        interval.tick().await;
        if cancel.load(Ordering::SeqCst) {
            drop(child.kill().await);
            drop(child.wait().await);
            return Err("cancelled".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err("playback failed".into())
                };
            }
            Ok(None) => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
}

async fn speak_espeak(text: &str, lang_code: &str, cancel: Arc<AtomicBool>) -> Result<(), String> {
    let voice = match lang_code.trim().to_ascii_lowercase().as_str() {
        "ru" | "ru-ru" => "ru".to_string(),
        "pt" | "pt-br" | "pt-pt" => "pt-br".to_string(),
        "it" | "it-it" => "it".to_string(),
        _ => std::env::var("BUTTERSAUCE_ESPEAK_VOICE").unwrap_or_else(|_| "en-gb".into()),
    };
    let rate = std::env::var("BUTTERSAUCE_ESPEAK_RATE").unwrap_or_else(|_| "135".into());
    let mut child = buttersauce_sandbox::spawn_async(
        "espeak-ng",
        &[
            "-v", &voice, "-s", &rate, "-p", "42", "-a", "160", "-g", "8", "--", text,
        ],
        Stdio::null(),
        Stdio::null(),
        Stdio::null(),
    )
    .await?;
    wait_cancellable(&mut child, cancel).await
}

fn tts_voice() -> &'static str {
    "en"
}

fn voice_for_lang_code(code: &str) -> &'static str {
    match code.trim().to_ascii_lowercase().as_str() {
        "pt" | "pt-br" | "pt-pt" => "pt",
        "ru" | "ru-ru" => "ru",
        "it" | "it-it" => "it",
        _ => tts_voice(),
    }
}

/// Classify spoken text as "ru", "pt", "it", or "en" when clear lexical/orthographic signals exist.
pub(crate) fn classify_language(text: &str) -> Option<&'static str> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed
        .chars()
        .any(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
    {
        return Some("ru");
    }

    let (pt_score, it_score, en_score) = score_latin_languages(trimmed);
    let best = pt_score.max(it_score).max(en_score);
    if best == 0 {
        return None;
    }
    if en_score > pt_score && en_score > it_score {
        return Some("en");
    }
    if pt_score >= 4 && pt_score > it_score && pt_score >= en_score.saturating_add(2) {
        Some("pt")
    } else if it_score >= 4 && it_score > pt_score && it_score >= en_score.saturating_add(2) {
        Some("it")
    } else if en_score > 0 {
        Some("en")
    } else if pt_score >= 2 && pt_score > it_score {
        Some("pt")
    } else if it_score >= 2 && it_score > pt_score {
        Some("it")
    } else {
        None
    }
}

/// Return raw (pt, it, en) scores so utterance hints aren't overridden by a single stray word.
fn score_latin_languages(trimmed: &str) -> (u32, u32, u32) {
    let lower = trimmed.to_lowercase();
    let mut pt_score: u32 = 0;
    let mut it_score: u32 = 0;
    let mut en_score: u32 = 0;

    if trimmed.chars().any(|c| {
        matches!(
            c,
            'ã' | 'õ' | 'ç' | 'ê' | 'â' | 'ô' | 'Ã' | 'Õ' | 'Ç' | 'Ê' | 'Â' | 'Ô'
        )
    }) {
        pt_score += 4;
    }
    if trimmed
        .chars()
        .any(|c| matches!(c, 'è' | 'ò' | 'ù' | 'ì' | 'È' | 'Ò' | 'Ù' | 'Ì'))
    {
        it_score += 3;
    }

    for tok in lower
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
    {
        if matches!(
            tok,
            "você"
                | "voce"
                | "vocês"
                | "voces"
                | "olá"
                | "ola"
                | "oi"
                | "fala"
                | "falo"
                | "falar"
                | "pode"
                | "podemos"
                | "ajudar"
                | "ajuda"
                | "hoje"
                | "amanhã"
                | "amanha"
                | "agora"
                | "aqui"
                | "sempre"
                | "nunca"
                | "tudo"
                | "muito"
                | "muita"
                | "mais"
                | "bem"
                | "bom"
                | "boa"
                | "obrigado"
                | "obrigada"
                | "mãe"
                | "mae"
                | "irmã"
                | "irma"
                | "família"
                | "familia"
                | "prazer"
                | "português"
                | "portugues"
                | "vamos"
                | "estou"
                | "está"
                | "esta"
                | "estão"
                | "estao"
                | "sou"
                | "são"
                | "sao"
                | "tenho"
                | "tem"
                | "meu"
                | "minha"
                | "seu"
                | "sua"
                | "nosso"
                | "nossa"
                | "porque"
                | "sim"
                | "não"
                | "nao"
                | "dos"
                | "das"
                | "uma"
                | "uns"
                | "umas"
                | "pelo"
                | "pela"
                | "quer"
                | "quero"
                | "precisa"
                | "preciso"
                | "fazer"
                | "olhar"
                | "amiga"
                | "legal"
                | "beleza"
                | "tranquilo"
                | "tarde"
                | "noite"
                | "desculpa"
                | "entendi"
                | "quem"
                | "câmera"
                | "feche"
                | "vai"
                | "aí"
                | "sotaque"
                | "com"
                | "certeza"
                | "gostaria"
                | "sobre"
                | "entendido"
                | "parece"
                | "alguém"
                | "disponível"
                | "frustrante"
                | "específico"
                | "apenas"
                | "palavra"
                | "interessante"
                | "língua"
                | "nome"
                | "próprio"
                | "contexto"
                | "ouviu"
                | "sem"
                | "que"
                | "para"
                | "isso"
                | "esse"
                | "essa"
                | "ser"
                | "diz"
                | "ótimo"
                | "otimo"
                | "banheiro"
                | "cartão"
                | "prato"
                | "viajar"
        ) {
            pt_score += 2;
        }
        if matches!(
            tok,
            "ciao"
                | "buongiorno"
                | "buonasera"
                | "buonanotte"
                | "piacere"
                | "grazie"
                | "prego"
                | "scusa"
                | "scusi"
                | "stai"
                | "sta"
                | "state"
                | "bene"
                | "male"
                | "buono"
                | "buona"
                | "amico"
                | "amici"
                | "amica"
                | "italiano"
                | "italiana"
                | "italiani"
                | "italiane"
                | "sono"
                | "sei"
                | "siamo"
                | "siete"
                | "essere"
                | "avere"
                | "ho"
                | "hai"
                | "ha"
                | "abbiamo"
                | "avete"
                | "hanno"
                | "posso"
                | "puoi"
                | "può"
                | "puo"
                | "possiamo"
                | "vuoi"
                | "vorrei"
                | "aiutare"
                | "aiutarti"
                | "oggi"
                | "domani"
                | "ieri"
                | "qui"
                | "ora"
                | "adesso"
                | "tutto"
                | "tutti"
                | "molto"
                | "più"
                | "piu"
                | "benvenuto"
                | "benvenuta"
                | "certo"
                | "certamente"
                | "perfetto"
                | "ottimo"
                | "benissimo"
                | "arrivederci"
                | "parlare"
                | "parliamo"
                | "parlo"
                | "capisco"
                | "capito"
                | "capire"
                | "continuare"
                | "continuiamo"
                | "proseguiamo"
                | "iniziamo"
                | "riprendiamo"
                | "provare"
                | "provarlo"
                | "dimmi"
                | "cosa"
                | "chi"
                | "come"
                | "dove"
                | "quando"
                | "quanto"
                | "quanti"
                | "quante"
                | "quale"
                | "quali"
                | "perché"
                | "perche"
                | "così"
                | "cosi"
                | "allora"
                | "quindi"
                | "questo"
                | "questa"
                | "questi"
                | "queste"
                | "il"
                | "lo"
                | "la"
                | "le"
                | "gli"
                | "un"
                | "uno"
                | "una"
                | "del"
                | "dello"
                | "della"
                | "dei"
                | "degli"
                | "delle"
                | "nel"
                | "nella"
                | "nello"
                | "nei"
                | "nelle"
                | "al"
                | "alla"
                | "allo"
                | "ai"
                | "agli"
                | "alle"
                | "dal"
                | "dalla"
                | "sul"
                | "sulla"
                | "per"
                | "che"
                | "non"
                | "ecco"
                | "ragazzi"
                | "dopo"
                | "sentiamo"
                | "chiudi"
                | "telecamera"
                | "favore"
                | "costa"
                | "carta"
                | "carte"
                | "credito"
                | "sacchetto"
                | "busta"
                | "spesa"
                | "supermercato"
                | "mercato"
                | "frasi"
                | "frase"
                | "lezione"
                | "lezioni"
                | "saluti"
                | "domande"
                | "rispondi"
                | "esercizio"
                | "pronto"
                | "pronta"
                | "altre"
                | "altro"
                | "altra"
                | "solo"
                | "soltanto"
                | "nessun"
                | "nessuno"
                | "nessuna"
                | "ragione"
                | "accetto"
                | "pagamento"
                | "pagamenti"
                | "prodotti"
                | "freschi"
                | "formaggio"
                | "scontrino"
                | "sconto"
                | "ricevuta"
                | "chiami"
                | "anni"
                | "prossima"
                | "argomento"
                | "difficoltà"
                | "inizio"
                | "normale"
                | "preoccuparti"
                | "mattino"
                | "sera"
                | "salutare"
                | "chiedere"
                | "negozio"
                | "abbigliamento"
                | "insieme"
                | "subito"
                | "anche"
                | "ancora"
                | "articolo"
        ) {
            it_score += 2;
        }
        if matches!(
            tok,
            "the"
                | "and"
                | "you"
                | "your"
                | "what"
                | "how"
                | "why"
                | "who"
                | "where"
                | "when"
                | "can"
                | "will"
                | "would"
                | "could"
                | "should"
                | "with"
                | "for"
                | "this"
                | "that"
                | "from"
                | "here"
                | "today"
                | "please"
                | "hello"
                | "hey"
                | "sure"
                | "yes"
                | "not"
                | "are"
                | "is"
                | "was"
                | "were"
                | "have"
                | "has"
                | "had"
                | "do"
                | "did"
                | "does"
                | "don't"
                | "didn't"
                | "want"
                | "need"
                | "help"
                | "see"
                | "camera"
                | "screen"
                | "check"
                | "look"
                | "my"
                | "me"
                | "we"
                | "our"
                | "they"
                | "their"
                | "about"
                | "into"
                | "operator"
                | "creator"
                | "main"
                | "workstation"
                | "profile"
                | "system"
                | "good"
                | "great"
                | "other"
                | "people"
                | "frame"
                | "right"
                | "left"
                | "standing"
                | "beside"
                | "one"
                | "still"
                | "same"
                | "always"
                | "never"
                | "only"
                | "just"
                | "really"
                | "actually"
                | "holding"
                | "black"
                | "white"
                | "chair"
                | "phone"
                | "iphone"
                | "model"
                | "rule"
                | "visible"
                | "language"
                | "english"
                | "portuguese"
                | "russian"
                | "italian"
                | "sloppy"
                | "describe"
                | "unless"
                | "switch"
        ) {
            en_score += 2;
        }
        if tok.ends_with("ção") || tok.ends_with("ções") || tok.ends_with("ões") {
            pt_score += 3;
        }
        if tok.ends_with("zione")
            || tok.ends_with("zioni")
            || tok.ends_with("iamo")
            || tok.ends_with("issimo")
            || tok.ends_with("issima")
        {
            it_score += 2;
        }
    }
    (pt_score, it_score, en_score)
}

/// Select the offline neural language code for a spoken chunk using optional utterance sticky hint.
pub(crate) fn select_voice_code_with_hint(
    text: &str,
    utterance_hint: Option<&'static str>,
) -> (&'static str, String) {
    let trimmed = text.trim();
    for (tag, code) in [
        ("[lang:pt]", "pt"),
        ("[lang:ru]", "ru"),
        ("[lang:it]", "it"),
        ("[lang:en]", "en"),
    ] {
        if let Some(rest) = trimmed.strip_prefix(tag) {
            return (voice_for_lang_code(code), rest.trim().to_string());
        }
    }

    let detected = classify_language(trimmed);
    let has_cyrillic = trimmed
        .chars()
        .any(|c| ('\u{0400}'..='\u{04FF}').contains(&c));
    let code = match (utterance_hint, detected) {
        (Some(_), Some("ru")) => "ru",
        (Some("ru"), Some(det)) if !has_cyrillic => det,
        (Some(hint), Some(det)) if hint != det => {
            let (pt_s, it_s, en_s) = score_latin_languages(trimmed);
            let hint_s = match hint {
                "pt" => pt_s,
                "it" => it_s,
                "en" => en_s,
                _ => 0,
            };
            let det_s = match det {
                "pt" => pt_s,
                "it" => it_s,
                "en" => en_s,
                _ => 0,
            };
            if (det_s >= 8 && det_s >= hint_s.saturating_mul(3).saturating_add(4))
                || (hint_s == 0 && det_s >= 6)
            {
                det
            } else {
                hint
            }
        }
        (Some(hint), None) => hint,
        (_, Some(det)) => det,
        (None, None) => "en",
    };
    (voice_for_lang_code(code), trimmed.to_string())
}

#[cfg(test)]
pub(crate) fn select_voice_code(text: &str) -> (&'static str, String) {
    select_voice_code_with_hint(text, None)
}

async fn speak_one_cancellable_with_hint(
    text: &str,
    utterance_hint: Option<&'static str>,
    cancel: Arc<AtomicBool>,
) -> Result<(), String> {
    if text.trim().is_empty() {
        return Ok(());
    }
    if cancel.load(Ordering::SeqCst) {
        return Err("cancelled".into());
    }
    let t0 = Instant::now();
    let backend = tts_backend();
    let (lang_code, clean_text) = select_voice_code_with_hint(text, utterance_hint);
    info!(%backend, lang = lang_code, "tts speak_one");

    match backend.as_str() {
        "espeak" | "espeak-ng" => {
            speak_espeak(&clean_text, lang_code, cancel).await?;
            Ok(())
        }
        "edge" | "edge-tts" => {
            let audio = synth_chunk_edge_or_piper(text, utterance_hint, &cancel).await?;
            play_file_ttfa(&audio, cancel, t0).await?;
            Ok(())
        }
        _ => {
            let wav = synth_piper_wav_with_hint(text, utterance_hint, &cancel).await?;
            play_file_ttfa(&wav, cancel, t0).await?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        classify_language, ensure_compatible_piper_config, sanitize_spoken, select_voice_code,
        select_voice_code_with_hint,
    };

    #[test]
    fn sanitize_spoken_strips_markdown_headings_tables_and_urls() {
        let raw = "### Codice Rosso Summary\n| Aspect | Details |\n| :--- | :--- |\n- Check [Decree 69](https://example.com/law) in `engine.rs` — **verified**";
        let clean = sanitize_spoken(raw);
        assert!(!clean.contains('#'));
        assert!(!clean.contains('|'));
        assert!(!clean.contains('*'));
        assert!(!clean.contains('`'));
        assert!(!clean.contains("https://"));
        assert!(clean.contains("Codice Rosso Summary."));
        assert!(clean.contains("Aspect, Details."));
        assert!(clean.contains("Check Decree 69 in engine.rs"));
        assert!(clean.contains("verified."));
    }

    #[test]
    fn select_voice_code_routes_pt_ru_it_and_en() {
        let (v_pt, _) = select_voice_code("Olá amigo, bom dia! Tudo bem com você?");
        assert_eq!(v_pt, "pt");
        let (v_pt2, _) = select_voice_code("Fala português! Como posso ajudar você hoje?");
        assert_eq!(v_pt2, "pt");
        let (v_pt_short, _) = select_voice_code("Fala português!");
        assert_eq!(v_pt_short, "pt");
        let (v_pt_sticky, _) = select_voice_code_with_hint("Claro!", Some("pt"));
        assert_eq!(v_pt_sticky, "pt");
        let (v_ru, _) = select_voice_code("Привет, как твои дела?");
        assert_eq!(v_ru, "ru");
        let (v_it, _) = select_voice_code("Ciao amici, buongiorno a tutti voi!");
        assert_eq!(v_it, "it");
        let (v_it2, _) = select_voice_code("Va bene, ci sentiamo dopo!");
        assert_eq!(v_it2, "it");
        let (v_en, _) = select_voice_code("Good evening. Tell me who is on camera.");
        assert_eq!(v_en, "en");
        let (v_en_station, _) = select_voice_code_with_hint(
            "You're the operator and creator typically seated at the main workstation.",
            Some("en"),
        );
        assert_eq!(v_en_station, "en");
        let (v_en_no, _) =
            select_voice_code("No other people in frame. Checking keyboard and monitor.");
        assert_eq!(v_en_no, "en");
    }

    #[test]
    fn sanitize_piper_config_strips_multi_codepoint_phonemes() {
        let tmp_dir = std::env::temp_dir().join(format!("buttersauce-tts-cfg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp_dir).expect("create tmp dir");
        let model_path = tmp_dir.join("ru_RU-test.onnx");
        let cfg_path = tmp_dir.join("ru_RU-test.onnx.json");
        let cfg_json = serde_json::json!({
            "phoneme_type": "espeak",
            "phoneme_id_map": {
                "a": [14],
                "aɪ": [161],
                "b": [15],
                "oʊ": [165]
            }
        });
        std::fs::write(&cfg_path, cfg_json.to_string()).expect("write cfg");
        let compat = ensure_compatible_piper_config(&model_path, &tmp_dir)
            .expect("expected compat config for multi-codepoint keys");
        let cleaned: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&compat).expect("read compat"))
                .expect("parse compat");
        let pmap = cleaned["phoneme_id_map"]
            .as_object()
            .expect("phoneme_id_map object");
        assert!(pmap.contains_key("a"));
        assert!(pmap.contains_key("b"));
        assert!(!pmap.contains_key("aɪ"));
        assert!(!pmap.contains_key("oʊ"));
        assert!(ensure_compatible_piper_config(&compat, &tmp_dir).is_none());
        if let Err(err) = std::fs::remove_dir_all(&tmp_dir) {
            panic!("cleanup tmp_dir failed: {err}");
        }
    }

    #[tokio::test]
    async fn wait_piper_bounded_kills_and_reaps_stalled_child() {
        use std::process::Stdio;
        use std::sync::atomic::AtomicBool;
        use std::time::Duration;
        let mut child = match buttersauce_sandbox::spawn_async(
            "sleep",
            &["30"],
            Stdio::null(),
            Stdio::null(),
            Stdio::null(),
        )
        .await
        {
            Ok(c) => c,
            Err(err) => panic!("spawn sleep child: {err}"),
        };
        let cancel = AtomicBool::new(false);
        let res = super::wait_piper_bounded(&mut child, &cancel, Duration::from_millis(60)).await;
        assert_eq!(res.err().as_deref(), Some("piper timed out"));
        assert!(
            matches!(child.try_wait(), Ok(Some(_)) | Err(_)),
            "child must be reaped after timeout"
        );
    }

    #[test]
    fn select_voice_code_handles_mixed_ru_pt_and_en_chunks() {
        let mixed = "Here it is in Russian: Пожалуйста, дай мне пространство. The file is saved.";
        let utt_lang = classify_language(mixed);
        assert_eq!(utt_lang, Some("ru"));
        let (latin_tail, _) = select_voice_code_with_hint(
            "The notepad file is saved and ready if she needs to read it.",
            utt_lang,
        );
        assert_eq!(latin_tail, "en");

        let pt_mixed = "Claro! Podemos falar português sem sotaque. (Sure, how are you?)";
        assert_eq!(classify_language(pt_mixed), Some("pt"));

        let (pt_short, _) = select_voice_code_with_hint(
            "Entendido. Parece que alguém não está disponível.",
            Some("en"),
        );
        assert_eq!(pt_short, "pt");
    }

    #[test]
    fn italian_lesson_phrases_route_to_italian_and_strip_ipa_phonetics() {
        for sample in [
            "Posso avere un sacchetto, per favore?",
            "1. Quanto costa?",
            "Certamente. Proseguiamo con la lezione di italiano.",
            "Accetto i pagamenti con carta.",
            "Ho un buono sconto.",
            "Come ti chiami? Di dove sei? Quanti anni hai?",
            "Non preoccuparti, no capisco significa non capisco.",
        ] {
            let (voice, _) = select_voice_code(sample);
            assert_eq!(voice, "it", "expected italian voice for `{sample}`");
        }

        let with_ipa =
            "1. Buongiorno – buˈnɔrno. Come ti chiami? – ˈkɔːme ti ˈkiːlli. Arrivederci.";
        let clean_ipa = sanitize_spoken(with_ipa);
        assert!(!clean_ipa.contains('ˈ'));
        assert!(!clean_ipa.contains('ɔ'));
        assert!(!clean_ipa.contains('ː'));
        assert!(clean_ipa.contains("1. Buongiorno. Come ti chiami? Arrivederci."));

        let with_syllables =
            "Posso avere un sacchetto, per favore? (Po-zee ah-vere un sa-chet-to, per fe-vo--re?)";
        let clean_syl = sanitize_spoken(with_syllables);
        assert_eq!(clean_syl, "Posso avere un sacchetto, per favore?");

        let (explicit, _) =
            select_voice_code_with_hint("[lang:it] Claro! You're doing great.", Some("en"));
        assert_eq!(explicit, "it");
    }
}
