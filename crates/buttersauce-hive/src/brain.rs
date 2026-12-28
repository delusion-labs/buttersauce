//! Autonomous OODA / ReAct brain — Observe → Orient → Decide → Act → Verify.
//! Replaces thin single-shot prompt forwarding for live user turns.

use std::sync::{Arc, Mutex};

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{AudioCommand, BusTopic, ButtersauceEvent, TraceEvent};
use tracing::{info, warn};
use uuid::Uuid;

use crate::context::SharedSnapshot;
use crate::llm::ProviderPool;
use crate::location::SharedLocation;
use crate::memory::MemoryStore;

/// Result of one OODA turn — shared by desk bus loop and mobile /api/mobile/ask.
#[derive(Debug, Clone)]
pub struct OodaResult {
    pub turn_id: String,
    pub speech: String,
    pub route: String,
    pub hud_card: serde_json::Value,
    pub waze_url: Option<String>,
    pub apple_maps_url: Option<String>,
    pub google_maps_url: Option<String>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone)]
pub struct OodaRequest {
    pub turn_id: String,
    pub text: String,
    pub source: String,
    /// When false, return speech for the client but do not publish desk TTS (one-voice rule).
    pub desk_speak: bool,
    pub origin: Option<(f64, f64)>,
    pub detected_lang: Option<String>,
    pub lang_prob: f32,
    pub speaker_id: Option<String>,
    pub speaker_status: Option<String>,
    pub speaker_conf: f32,
    pub avg_token_prob: f32,
    pub min_token_prob: f32,
    pub uncertain_ratio: f32,
    pub max_no_speech_prob: f32,
    pub snr_db: f32,
    pub near_field_score: f32,
    pub uncertain_words: Vec<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone)]
struct AsrMeta {
    lang: Option<String>,
    lang_prob: f32,
    speaker: Option<String>,
    speaker_status: Option<String>,
    speaker_conf: f32,
    avg_token_prob: f32,
    min_token_prob: f32,
    uncertain_ratio: f32,
    max_no_speech_prob: f32,
    snr_db: f32,
    near_field_score: f32,
    uncertain_words: Vec<String>,
    duration_ms: u64,
}

impl Default for AsrMeta {
    fn default() -> Self {
        Self {
            lang: None,
            lang_prob: 0.0,
            speaker: None,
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
        }
    }
}

static ASR_META: Mutex<Vec<(String, AsrMeta)>> = Mutex::new(Vec::new());

fn record_asr_meta(turn_id: &str, meta: AsrMeta) {
    if turn_id.is_empty() {
        return;
    }
    let mut g = match ASR_META.lock() {
        Ok(guard) => guard,
        Err(p) => p.into_inner(),
    };
    g.retain(|(id, _)| id != turn_id);
    g.push((turn_id.to_string(), meta));
    if g.len() > 24 {
        let excess = g.len() - 24;
        g.drain(0..excess);
    }
}

fn take_asr_meta(turn_id: &str) -> AsrMeta {
    let mut g = match ASR_META.lock() {
        Ok(guard) => guard,
        Err(p) => {
            warn!("ASR_META mutex poisoned during take_asr_meta; recovering");
            p.into_inner()
        }
    };
    match g.iter().position(|(id, _)| id == turn_id) {
        Some(idx) => g.remove(idx).1,
        None => AsrMeta::default(),
    }
}

/// Typed audio transcripts and durable text intents → OODA turn.
pub async fn run_brain(
    bb: Arc<Blackboard>,
    pool: Arc<ProviderPool>,
    snap: SharedSnapshot,
    memory: Option<Arc<MemoryStore>>,
    loc: SharedLocation,
) {
    info!("OODA brain online — Observe/Orient/Decide/Act/Verify");
    bb.emit(ButtersauceEvent::heartbeat("brain", true)).await;
    if let Some(memory) = memory.as_ref() {
        let consumer_bb = Arc::clone(&bb);
        let consumer_pool = Arc::clone(&pool);
        let consumer_snap = Arc::clone(&snap);
        let consumer_memory = memory.clone();
        let consumer_loc = Arc::clone(&loc);
        let workspace = memory.workspace();
        tokio::spawn(async move {
            run_semantic_turn_consumer(
                consumer_bb,
                consumer_pool,
                consumer_snap,
                consumer_memory,
                consumer_loc,
                workspace,
            )
            .await
        });
    } else {
        warn!("durable text consumer unavailable because the semantic workspace is offline");
    }
    let mut rx = bb.subscribe();
    while let Ok(ev) = rx.recv().await {
        if let ButtersauceEvent::FloorChanged { owner, .. } = &ev {
            set_floor(*owner);
            continue;
        }
        if let ButtersauceEvent::LlmCancel { reason, .. } = &ev {
            info!(%reason, "brain received LlmCancel — interrupting active turn");
            interrupt_active_turn(&pool);
            continue;
        }
        if let ButtersauceEvent::CognitiveTrace {
            trace: TraceEvent::Vad { state, .. },
            ..
        } = &ev
        {
            if state == "speech_start" {
                let prewarm_pool = Arc::clone(&pool);
                tokio::spawn(async move {
                    let report = prewarm_pool.prewarm_on_speech_start().await;
                    if !report.warmed_models.is_empty() {
                        info!(
                            models = ?report.warmed_models,
                            elapsed_ms = report.elapsed_ms,
                            "VAD speech_start speculative local pre-warm complete"
                        );
                    } else if let Some(reason) = report.skipped_reason.as_deref() {
                        tracing::debug!(reason, "VAD speech_start speculative pre-warm skipped");
                    }
                });
            }
            continue;
        }
        if let ButtersauceEvent::Publish { kind, payload, .. } = &ev {
            if BusTopic::parse(kind) == Some(BusTopic::AsrMeta) {
                if let Some(tid) = payload.get("turn_id").and_then(|v| v.as_str()) {
                    let lang_prob = payload
                        .get("lang_prob")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0) as f32;
                    let lang = payload
                        .get("lang")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && (lang_prob == 0.0 || lang_prob >= 0.78))
                        .map(|s| s.to_ascii_lowercase());
                    let speaker = payload
                        .get("speaker")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let speaker_status = payload
                        .get("speaker_status")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let speaker_conf = payload
                        .get("speaker_conf")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0) as f32;
                    let avg_token_prob = payload
                        .get("avg_token_prob")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(1.0) as f32;
                    let min_token_prob = payload
                        .get("min_token_prob")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(1.0) as f32;
                    let uncertain_ratio = payload
                        .get("uncertain_ratio")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0) as f32;
                    let max_no_speech_prob = payload
                        .get("max_no_speech_prob")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0) as f32;
                    let snr_db = payload
                        .get("snr_db")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(30.0) as f32;
                    let near_field_score = payload
                        .get("near_field_score")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(1.0) as f32;
                    let uncertain_words =
                        match payload.get("uncertain_words").and_then(|v| v.as_array()) {
                            Some(arr) => arr
                                .iter()
                                .filter_map(|x| x.as_str().map(str::to_string))
                                .collect(),
                            None => Vec::new(),
                        };
                    let duration_ms = payload
                        .get("duration_ms")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    record_asr_meta(
                        tid,
                        AsrMeta {
                            lang,
                            lang_prob,
                            speaker,
                            speaker_status,
                            speaker_conf,
                            avg_token_prob,
                            min_token_prob,
                            uncertain_ratio,
                            max_no_speech_prob,
                            snr_db,
                            near_field_score,
                            uncertain_words,
                            duration_ms,
                        },
                    );
                }
            }
            continue;
        }
        let (turn_id, text, source) = match ev {
            ButtersauceEvent::FinalTranscript { turn_id, text, .. } => {
                (turn_id, text, "final_transcript".to_string())
            }
            _ => continue,
        };

        let text = normalize_buttersauce_variants(text.trim());
        if text.is_empty() || is_vad_placeholder(&text) {
            if source == "final_transcript" && !text.is_empty() {
                bb.emit(ButtersauceEvent::trace(
                    &turn_id,
                    TraceEvent::Thought {
                        step: 0,
                        phase: "DropGuard".into(),
                        reasoning: format!("dropped vad_placeholder: {text}"),
                        model: "brain-guard".into(),
                        elapsed_ms: 0,
                    },
                ))
                .await;
            }
            continue;
        }
        // Kill assist-you self-talk: mic heard our own TTS / filler greetings.
        if is_self_echo_utterance(&text) {
            warn!(%text, "brain dropped self-echo utterance");
            if source == "final_transcript" {
                bb.emit(ButtersauceEvent::trace(
                    &turn_id,
                    TraceEvent::Thought {
                        step: 0,
                        phase: "DropGuard".into(),
                        reasoning: format!("dropped self_echo: {text}"),
                        model: "brain-guard".into(),
                        elapsed_ms: 0,
                    },
                ))
                .await;
            }
            continue;
        }

        let bb = Arc::clone(&bb);
        let pool = Arc::clone(&pool);
        let snap = Arc::clone(&snap);
        let memory = memory.clone();
        let loc = Arc::clone(&loc);
        tokio::spawn(async move {
            let asr_meta = take_asr_meta(&turn_id);
            let req = OodaRequest {
                turn_id,
                text,
                source,
                desk_speak: true,
                origin: None,
                detected_lang: asr_meta.lang,
                lang_prob: asr_meta.lang_prob,
                speaker_id: asr_meta.speaker,
                speaker_status: asr_meta.speaker_status,
                speaker_conf: asr_meta.speaker_conf,
                avg_token_prob: asr_meta.avg_token_prob,
                min_token_prob: asr_meta.min_token_prob,
                uncertain_ratio: asr_meta.uncertain_ratio,
                max_no_speech_prob: asr_meta.max_no_speech_prob,
                snr_db: asr_meta.snr_db,
                near_field_score: asr_meta.near_field_score,
                uncertain_words: asr_meta.uncertain_words,
                duration_ms: asr_meta.duration_ms,
            };
            match execute_ooda_turn(Arc::clone(&bb), pool, snap, memory, loc, req).await {
                Ok(r) => {
                    info!(
                        turn_id = %r.turn_id,
                        route = %r.route,
                        elapsed_ms = r.elapsed_ms,
                        speech_chars = r.speech.len(),
                        speech = %trunc_speech(&r.speech, 400),
                        hud = %r.hud_card,
                        waze = ?r.waze_url,
                        apple = ?r.apple_maps_url,
                        google = ?r.google_maps_url,
                        "brain OODA turn ok"
                    );
                }
                Err(e) if e.contains("OODA busy") => {
                    warn!(error = %e, "brain dropped concurrent turn");
                }
                Err(e) => {
                    warn!(error = %e, "brain OODA turn failed");
                    // Honest desk voice — never silent-fail a mic turn.
                    let msg = format!("I hit an error: {e}");
                    maybe_speak(&bb, "ooda_err", &msg, true, std::time::Instant::now()).await;
                }
            }
        });
    }
}

async fn run_semantic_turn_consumer(
    bb: Arc<Blackboard>,
    pool: Arc<ProviderPool>,
    snap: SharedSnapshot,
    memory: Arc<MemoryStore>,
    loc: SharedLocation,
    workspace: Arc<buttersauce_omniscience::SemanticWorkspace>,
) {
    const CONSUMER: &str = "brain";
    loop {
        let changes = match workspace
            .wait_for_consumer_changes(CONSUMER, 100, std::time::Duration::from_millis(250))
            .await
        {
            Ok(changes) => changes,
            Err(error) => {
                warn!(%error, "brain consumer could not read semantic changes");
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                continue;
            }
        };
        for change in changes {
            let result: Result<(), String> = async {
                if change.record.domain == "intent/user_text" {
                    let payload = &change.record.metadata;
                    if payload
                        .get("brain_skip")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false)
                    {
                        Ok(())
                    } else {
                        let text = payload
                            .get("text")
                            .or_else(|| payload.get("query"))
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or(&change.record.content);
                        let text = normalize_buttersauce_variants(text.trim());
                        let turn_id = payload
                            .get("turn_id")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| Uuid::new_v4().to_string());
                        let source = payload
                            .get("source")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("user_text")
                            .to_owned();

                        if text.is_empty() || is_vad_placeholder(&text) {
                            Ok(())
                        } else if is_self_echo_utterance(&text) {
                            warn!(%text, "brain dropped self-echo semantic text request");
                            Ok(())
                        } else {
                            let request = OodaRequest {
                                turn_id: turn_id.clone(),
                                text,
                                source,
                                desk_speak: true,
                                origin: None,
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
                            };
                            let outcome = execute_ooda_turn(
                                Arc::clone(&bb),
                                Arc::clone(&pool),
                                Arc::clone(&snap),
                                Some(Arc::clone(&memory)),
                                Arc::clone(&loc),
                                request,
                            )
                            .await;
                            let (domain, response) = match outcome {
                                Ok(outcome) => (
                                    "user_turn_result",
                                    serde_json::json!({
                                        "turn_id": outcome.turn_id,
                                        "speech": outcome.speech,
                                        "route": outcome.route,
                                        "hud_card": outcome.hud_card,
                                        "waze_url": outcome.waze_url,
                                        "apple_maps_url": outcome.apple_maps_url,
                                        "google_maps_url": outcome.google_maps_url,
                                        "elapsed_ms": outcome.elapsed_ms,
                                        "request_cursor": change.cursor
                                    }),
                                ),
                                Err(error) if error.contains("OODA busy") => {
                                    warn!(%error, turn_id, "durable OODA turn interrupted/preempted");
                                    (
                                        "user_turn_cancelled",
                                        serde_json::json!({
                                            "turn_id": turn_id,
                                            "error": error,
                                            "request_cursor": change.cursor
                                        }),
                                    )
                                }
                                Err(error) => {
                                    warn!(%error, turn_id, "durable OODA turn failed");
                                    let message = format!("I hit an error: {error}");
                                    maybe_speak(
                                        &bb,
                                        "ooda_err",
                                        &message,
                                        true,
                                        std::time::Instant::now(),
                                    )
                                    .await;
                                    (
                                        "user_turn_error",
                                        serde_json::json!({
                                            "turn_id": turn_id,
                                            "error": error,
                                            "request_cursor": change.cursor
                                        }),
                                    )
                                }
                            };
                            let content = serde_json::to_string(&response)
                                .map_err(|error| error.to_string())?;
                            workspace
                                .insert_record_and_notify(&bb, domain, &content, "brain", &response)
                                .await
                                .map(|_| ())
                                .map_err(|error| error.to_string())
                        }
                    }
                } else {
                    Ok(())
                }
            }
            .await;
            if let Err(error) = result {
                warn!(
                    cursor = change.cursor,
                    domain = %change.record.domain,
                    %error,
                    "brain left semantic change pending for retry"
                );
                break;
            }
            if let Err(error) = workspace.advance_consumer_cursor(CONSUMER, change.cursor) {
                warn!(
                    cursor = change.cursor,
                    %error,
                    "brain could not advance its durable cursor"
                );
                break;
            }
        }
    }
}

fn normalize_buttersauce_variants(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for (idx, word) in raw.split_whitespace().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let clean = word.trim_matches(|c: char| !c.is_alphanumeric());
        let lower = clean.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "edan" | "aidan" | "eden" | "hayden" | "ayden" | "eyden"
        ) {
            let replaced = word.replacen(clean, "Buttersauce", 1);
            out.push_str(&replaced);
        } else {
            out.push_str(word);
        }
    }
    out
}

fn trunc_speech(s: &str, max: usize) -> String {
    // Collapse whitespace so journalctl stays one line (proof parser + grep).
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= max {
        t
    } else {
        let mut out: String = t.chars().take(max).collect();
        out.push('…');
        out
    }
}

fn is_vad_placeholder(text: &str) -> bool {
    let t = text.trim();
    t.starts_with("[vad utterance") || t.starts_with("…(speech")
}

fn is_self_echo_utterance(text: &str) -> bool {
    let l = text.to_lowercase();
    const PHRASES: &[&str] = &[
        "how can i assist",
        "how can i help",
        "how may i help",
        "ready to assist",
        "i'm ready to assist",
        "i am ready to assist",
        "what can i do for you",
        "is there anything else i can",
        "let me know if you need anything",
        "happy to help with whatever",
    ];
    if PHRASES.iter().any(|p| l.contains(p)) {
        return true;
    }
    // Near-duplicate of something we just spoke on the desk.
    let recent = match RECENT_SPOKEN.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            warn!("RECENT_SPOKEN mutex poisoned during echo check; recovering");
            poisoned.into_inner()
        }
    };
    for prev in recent.iter() {
        if utterance_similar(&l, prev) {
            return true;
        }
    }
    false
}

fn normalize_utterance(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn utterance_similar(a: &str, b: &str) -> bool {
    let a = normalize_utterance(a);
    let b = normalize_utterance(b);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    // Containment for short spoken clauses
    if a.len() >= 12 && b.len() >= 12 && (a.contains(&b) || b.contains(&a)) {
        return true;
    }
    false
}

fn remember_spoken(text: &str) {
    let n = normalize_utterance(text);
    if n.is_empty() {
        return;
    }
    let mut recent = match RECENT_SPOKEN.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            warn!("RECENT_SPOKEN mutex poisoned during remember_spoken; recovering");
            poisoned.into_inner()
        }
    };
    recent.retain(|s| s != &n);
    recent.push(n);
    while recent.len() > 8 {
        recent.remove(0);
    }
}

struct ThinkingFloorGuard {
    active: bool,
}

impl ThinkingFloorGuard {
    fn enter(manage_floor: bool) -> Self {
        if manage_floor {
            set_floor(buttersauce_events::FloorOwner::Thinking);
        }
        Self {
            active: manage_floor,
        }
    }
}

impl Drop for ThinkingFloorGuard {
    fn drop(&mut self) {
        if self.active
            && FLOOR_OWNER
                .compare_exchange(
                    2,
                    0,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                )
                .is_ok()
        {
            tracing::debug!("ThinkingFloorGuard released Thinking -> Idle on turn exit/drop");
        }
    }
}

static RECENT_SPOKEN: Mutex<Vec<String>> = Mutex::new(Vec::new());

static TURN_MUTEX: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));
static TURN_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static TURN_CANCEL: std::sync::LazyLock<tokio::sync::Notify> =
    std::sync::LazyLock::new(tokio::sync::Notify::new);
static FLOOR_OWNER: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn floor_code(owner: buttersauce_events::FloorOwner) -> u8 {
    match owner {
        buttersauce_events::FloorOwner::Idle => 0,
        buttersauce_events::FloorOwner::Listening => 1,
        buttersauce_events::FloorOwner::Thinking => 2,
        buttersauce_events::FloorOwner::Speaking => 3,
        buttersauce_events::FloorOwner::Interrupted => 4,
    }
}

fn set_floor(owner: buttersauce_events::FloorOwner) {
    FLOOR_OWNER.store(floor_code(owner), std::sync::atomic::Ordering::SeqCst);
}

static INFLIGHT_TEXT: Mutex<Option<(String, std::time::Instant)>> = Mutex::new(None);

fn merge_coalesced_inflight(source: &str, text: String) -> String {
    let mut guard = match INFLIGHT_TEXT.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let prev = guard.take();
    if source == "final_transcript" {
        if let Some((prev_text, ts)) = prev {
            let trimmed_prev = prev_text.trim();
            let trimmed_cur = text.trim();
            if ts.elapsed() <= std::time::Duration::from_secs(10)
                && !trimmed_prev.is_empty()
                && !trimmed_cur.is_empty()
                && !utterance_similar(trimmed_prev, trimmed_cur)
            {
                return format!("{trimmed_prev} {trimmed_cur}");
            }
        }
    }
    text
}

fn set_inflight_text(text: &str) {
    let mut guard = match INFLIGHT_TEXT.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    *guard = Some((text.to_string(), std::time::Instant::now()));
}

fn clear_inflight_text() {
    let mut guard = match INFLIGHT_TEXT.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    *guard = None;
}

/// Immediately cancel any active OODA/LLM turn (triggered by UI STOP / interrupt control).
pub fn interrupt_active_turn(pool: &ProviderPool) {
    TURN_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    pool.request_stream_cancel();
    TURN_CANCEL.notify_waiters();
    clear_inflight_text();
}

fn floor_is_busy() -> bool {
    matches!(
        FLOOR_OWNER.load(std::sync::atomic::Ordering::SeqCst),
        2 | 3 // FloorOwner::Thinking | FloorOwner::Speaking
    )
}

fn is_stop_or_interrupt_phrase(text: &str) -> bool {
    let norm: String = text
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c.is_whitespace() {
                c
            } else {
                ' '
            }
        })
        .collect();
    let trimmed = norm.split_whitespace().collect::<Vec<_>>().join(" ");
    matches!(
        trimmed.as_str(),
        "stop"
            | "wait"
            | "no"
            | "cancel"
            | "shut up"
            | "be quiet"
            | "hold on"
            | "ferma"
            | "fermati"
            | "basta"
            | "aspetta"
            | "para"
            | "pare"
            | "chega"
            | "espera"
            | "стоп"
            | "хватит"
            | "подожди"
    )
}

/// Public OODA entry — desk bus and mobile ask share this path.
pub async fn execute_ooda_turn(
    bb: Arc<Blackboard>,
    pool: Arc<ProviderPool>,
    snap: SharedSnapshot,
    memory: Option<Arc<MemoryStore>>,
    loc: SharedLocation,
    mut req: OodaRequest,
) -> Result<OodaResult, String> {
    let word_count = req.text.split_whitespace().count();
    let is_api_caller = req.source.starts_with("mobile")
        || req.source == "audit"
        || req.source == "mission"
        || req.source == "api";
    if is_api_caller {
        static API_TURN_SEM: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);
        let _permit =
            tokio::time::timeout(std::time::Duration::from_secs(20), API_TURN_SEM.acquire())
                .await
                .map_err(|_| "OODA_OVERLOAD_429: OODA busy — turn lock timeout".to_string())?
                .map_err(|_| "OODA_OVERLOAD_429: OODA busy — semaphore closed".to_string())?;
        return execute_ooda_turn_inner(bb, Arc::clone(&pool), snap, memory, loc, req, false).await;
    }
    let floor_interrupted = FLOOR_OWNER.load(std::sync::atomic::Ordering::SeqCst) == 4;
    let may_preempt = floor_interrupted
        || is_stop_or_interrupt_phrase(&req.text)
        || (!floor_is_busy() && (word_count >= 3 || req.source != "final_transcript"));
    let my_gen = if may_preempt {
        let g = TURN_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        pool.request_stream_cancel();
        TURN_CANCEL.notify_waiters();
        g
    } else {
        TURN_GEN.load(std::sync::atomic::Ordering::SeqCst)
    };

    let _guard = tokio::time::timeout(std::time::Duration::from_secs(20), TURN_MUTEX.lock())
        .await
        .map_err(|_| "OODA busy — turn lock timeout".to_string())?;
    if may_preempt && TURN_GEN.load(std::sync::atomic::Ordering::SeqCst) != my_gen {
        return Err("OODA busy — preempted by newer utterance".into());
    }
    let active_gen = TURN_GEN.load(std::sync::atomic::Ordering::SeqCst);
    pool.clear_stream_cancel();
    req.text = merge_coalesced_inflight(&req.source, req.text);
    set_inflight_text(&req.text);
    let pool_c = Arc::clone(&pool);
    tokio::select! {
        res = execute_ooda_turn_inner(bb, pool_c, snap, memory, loc, req, true) => {
            clear_inflight_text();
            res
        }
        _ = async {
            loop {
                TURN_CANCEL.notified().await;
                if TURN_GEN.load(std::sync::atomic::Ordering::SeqCst) != active_gen {
                    break;
                }
            }
        } => Err("OODA busy — preempted by newer utterance".into()),
    }
}

async fn execute_ooda_turn_inner(
    bb: Arc<Blackboard>,
    pool: Arc<ProviderPool>,
    snap: SharedSnapshot,
    memory: Option<Arc<MemoryStore>>,
    loc: SharedLocation,
    req: OodaRequest,
    manage_floor: bool,
) -> Result<OodaResult, String> {
    let t0 = std::time::Instant::now();
    let turn_id = req.turn_id;
    let text = req.text;
    let source = req.source;
    let desk_speak = req.desk_speak;

    // Mic Heard comes only from buttersauce-audio (real asr_ms). For typed/pane turns emit once as dock.
    if source != "final_transcript" {
        let src = if matches!(
            source.as_str(),
            "user_text" | "text_turn" | "desk_utterance" | "command" | "ask"
        ) {
            "dock"
        } else {
            "api"
        };
        bb.emit(ButtersauceEvent::trace(
            &turn_id,
            TraceEvent::Heard {
                source: src.into(),
                text: text.clone(),
                asr_ms: 0,
            },
        ))
        .await;
    }

    let turn_record = serde_json::json!({
        "turn_id": turn_id,
        "source": source,
        "text": text,
        "phase": "observe"
    });
    if let Err(error) = persist_brain_record(bb.as_ref(), "brain_turn", &turn_record).await {
        warn!(%error, turn_id, "could not persist brain turn");
    }
    let _thinking_floor_guard = ThinkingFloorGuard::enter(manage_floor);
    if manage_floor {
        bb.emit(ButtersauceEvent::floor(
            buttersauce_events::FloorOwner::Thinking,
            Some(turn_id.clone()),
            Some("ooda".into()),
        ))
        .await;
    }

    // ——— OBSERVE + ORIENT: inject live workstation situational awareness ———
    {
        let s = snap.read().await;
        bb.emit(ButtersauceEvent::trace(
            &turn_id,
            TraceEvent::ContextInjected {
                active_window: s.active_window.clone(),
                repo: s.cwd_repo.clone(),
                branch: s.git_branch.clone(),
                gpu_util: s.gpu_util.min(100) as u8,
                vram_mib: s.gpu_free_mb,
                open_panes: s.hud_windows.clone(),
            },
        ))
        .await;
    }

    // ——— DECIDE / ACT / VERIFY: streaming native tool-calling cognitive engine ———
    let outcome = match crate::engine::run_cognitive_turn(crate::engine::TurnContext {
        bb: &bb,
        pool: &pool,
        snap: &snap,
        memory: memory.as_ref(),
        loc: &loc,
        turn_id: &turn_id,
        user_text: &text,
        origin: req.origin,
        desk_speak,
        detected_lang: req.detected_lang.as_deref(),
        lang_prob: req.lang_prob,
        speaker_id: req.speaker_id.as_deref(),
        speaker_status: req.speaker_status.as_deref(),
        speaker_conf: req.speaker_conf,
        avg_token_prob: req.avg_token_prob,
        min_token_prob: req.min_token_prob,
        uncertain_ratio: req.uncertain_ratio,
        max_no_speech_prob: req.max_no_speech_prob,
        snr_db: req.snr_db,
        near_field_score: req.near_field_score,
        uncertain_words: &req.uncertain_words,
        duration_ms: req.duration_ms,
    })
    .await
    {
        Ok(outcome) => outcome,
        Err(err) => {
            if let Some(tlog) = crate::turn_log::TurnLogStore::global() {
                record_failed_turn(
                    tlog,
                    &turn_id,
                    &source,
                    &text,
                    &err,
                    t0.elapsed().as_millis() as u64,
                );
            }
            return Err(err);
        }
    };

    let speech = outcome.speech.trim().to_string();
    if !outcome.streamed_tts {
        maybe_speak(&bb, &turn_id, &speech, desk_speak, t0).await;
    } else if desk_speak && !speech.is_empty() {
        remember_spoken(&speech);
    }

    if let Err(error) = persist_brain_record(bb.as_ref(), "brain_reply", &outcome.hud_card).await {
        warn!(%error, turn_id, "could not persist brain reply");
    }

    let elapsed_ms = t0.elapsed().as_millis() as u64;
    info!(
        turn_id = %turn_id,
        prompt_tokens = outcome.prompt_tokens,
        completion_tokens = outcome.completion_tokens,
        cost_usd = outcome.cost_usd,
        escalated = outcome.escalated,
        verifier = %outcome.verifier_type,
        elapsed_ms,
        "turn telemetry"
    );
    if let Some(tlog) = crate::turn_log::TurnLogStore::global() {
        let model = outcome
            .hud_card
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let hive_cfg = crate::hive::config::ModelsConfig::load(
            &crate::hive::config::ModelsConfig::default_path(),
        )
        .ok();
        let fast_path = hive_cfg
            .as_ref()
            .map(|c| crate::hive::dag::is_fast_path(&text, &c.thresholds))
            .unwrap_or(true);
        let family = if outcome.family != "unknown" {
            outcome.family.clone()
        } else {
            hive_cfg
                .as_ref()
                .and_then(|c| c.models.iter().find(|m| m.model == model || m.id == model))
                .map(|m| m.family.clone())
                .unwrap_or_else(|| "unknown".into())
        };
        let rec = crate::turn_log::TurnRecord {
            turn_id: turn_id.clone(),
            ts: jiff::Timestamp::now().to_string(),
            source: source.clone(),
            input_text: text.clone(),
            task_class: if outcome.route.contains("geo") {
                "geo".into()
            } else if outcome.route.contains("sys") {
                "sys_inspect".into()
            } else {
                "general".into()
            },
            route: outcome.route.clone(),
            fast_path,
            role_model: model,
            family,
            verifier_type: outcome.verifier_type.clone(),
            verifier_passed: outcome.verifier_passed,
            escalated: outcome.escalated,
            cost_usd: outcome.cost_usd,
            elapsed_ms,
            speech: speech.clone(),
        };
        if let Err(err) = tlog.record(&rec) {
            warn!(%err, turn_id, "failed to record structured turn_log");
        }
    }

    if let Some(store) = memory {
        let body = format!("Q: {text}\nA: {speech}");
        match tokio::task::spawn_blocking(move || {
            store.remember("turn", "react_turn", &body, serde_json::json!({}))
        })
        .await
        {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => warn!(%error, turn_id, "could not store OODA turn memory"),
            Err(error) => warn!(%error, turn_id, "OODA memory task failed"),
        }
    }

    done(&bb, &turn_id, &outcome.route, t0, manage_floor).await;
    Ok(OodaResult {
        turn_id,
        speech,
        route: outcome.route,
        hud_card: outcome.hud_card,
        waze_url: outcome.waze_url,
        apple_maps_url: outcome.apple_maps_url,
        google_maps_url: outcome.google_maps_url,
        elapsed_ms: t0.elapsed().as_millis() as u64,
    })
}

async fn maybe_speak(
    bb: &Blackboard,
    turn_id: &str,
    text: &str,
    desk_speak: bool,
    t0: std::time::Instant,
) {
    let clean = text.trim();
    if clean.is_empty() {
        return;
    }
    let ttfa_ms = t0.elapsed().as_millis() as u64;
    if desk_speak {
        remember_spoken(clean);
        let locked = crate::profile::load_profile().language_lock;
        let tts_text = match locked
            .as_deref()
            .filter(|s| matches!(*s, "it" | "pt" | "ru" | "en"))
        {
            Some(code) => format!("[lang:{code}] {clean}"),
            None => clean.to_string(),
        };
        bb.emit(ButtersauceEvent::audio(AudioCommand::Speak {
            text: tts_text,
            turn_id: Some(turn_id.to_string()),
            via: Some("desk".into()),
            chunk_index: None,
        }))
        .await;
    }
    bb.emit(ButtersauceEvent::trace(
        turn_id,
        TraceEvent::Speak {
            text: clean.to_string(),
            ttfa_ms,
            total_turn_ms: t0.elapsed().as_millis() as u64,
        },
    ))
    .await;
}

async fn done(
    bb: &Blackboard,
    turn_id: &str,
    route: &str,
    t0: std::time::Instant,
    manage_floor: bool,
) {
    if manage_floor
        && FLOOR_OWNER
            .compare_exchange(
                2,
                0,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_ok()
    {
        bb.emit(ButtersauceEvent::floor(
            buttersauce_events::FloorOwner::Idle,
            Some(turn_id.to_string()),
            Some("brain_done".into()),
        ))
        .await;
    }
    let payload = serde_json::json!({
        "turn_id": turn_id,
        "route": route,
        "elapsed_ms": t0.elapsed().as_millis() as u64,
    });
    if let Err(error) = persist_brain_record(bb, "brain_done", &payload).await {
        warn!(%error, turn_id, "could not persist brain completion");
    }
}

async fn persist_brain_record(
    bb: &Blackboard,
    domain: &str,
    payload: &serde_json::Value,
) -> Result<(), String> {
    let workspace =
        buttersauce_omniscience::shared_workspace().map_err(|error| error.to_string())?;
    let content = serde_json::to_string(payload).map_err(|error| error.to_string())?;
    workspace
        .insert_record_and_notify(bb, domain, &content, "brain", payload)
        .await
        .map_err(|error| error.to_string())?;
    Ok(())
}

fn build_failed_turn_record(
    turn_id: &str,
    source: &str,
    input_text: &str,
    err: &str,
    elapsed_ms: u64,
) -> crate::turn_log::TurnRecord {
    let err_summary: String = format!("ERROR: {err}").chars().take(500).collect();
    crate::turn_log::TurnRecord {
        turn_id: turn_id.to_string(),
        ts: jiff::Timestamp::now().to_string(),
        source: source.to_string(),
        input_text: input_text.to_string(),
        task_class: "error".into(),
        route: "error".into(),
        fast_path: false,
        role_model: "none".into(),
        family: "none".into(),
        verifier_type: "turn_error".into(),
        verifier_passed: false,
        escalated: false,
        cost_usd: 0.0,
        elapsed_ms,
        speech: err_summary,
    }
}

fn record_failed_turn(
    store: &crate::turn_log::TurnLogStore,
    turn_id: &str,
    source: &str,
    input_text: &str,
    err: &str,
    elapsed_ms: u64,
) {
    let rec = build_failed_turn_record(turn_id, source, input_text, err, elapsed_ms);
    if let Err(log_err) = store.record(&rec) {
        warn!(%log_err, turn_id, "failed to record failed turn_log entry");
    }
}

#[cfg(test)]
mod tests {
    use super::{
        clear_inflight_text, floor_is_busy, is_vad_placeholder, merge_coalesced_inflight,
        record_failed_turn, set_floor, set_inflight_text, ThinkingFloorGuard,
    };

    #[test]
    fn record_failed_turn_persists_error_row_in_turn_log() {
        let dir =
            std::env::temp_dir().join(format!("buttersauce-brain-err-{}", uuid::Uuid::new_v4()));
        if let Err(err) = std::fs::create_dir_all(&dir) {
            panic!("mkdir temp dir failed: {err}");
        }
        let db = dir.join("turn_log.sqlite");
        let store = match crate::turn_log::TurnLogStore::open(&db) {
            Ok(s) => s,
            Err(err) => panic!("open TurnLogStore failed: {err}"),
        };
        record_failed_turn(
            &store,
            "turn-err-1",
            "slice7-test",
            "list files",
            "local inference denied: GPU throttled",
            42,
        );
        let rows = match store.recent(5) {
            Ok(r) => r,
            Err(err) => panic!("recent turn_log failed: {err}"),
        };
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].turn_id, "turn-err-1");
        assert_eq!(rows[0].route, "error");
        assert_eq!(rows[0].verifier_type, "turn_error");
        assert!(!rows[0].verifier_passed);
        assert!(rows[0].speech.contains("GPU throttled"));
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup failed: {err}");
        }
    }

    #[test]
    fn split_utterance_coalesces_preempted_unspoken_turn() {
        clear_inflight_text();
        set_inflight_text(
            "I would like you to analyze how we can improve your intelligence, your autonomy.",
        );
        let merged = merge_coalesced_inflight(
            "final_transcript",
            "ways to help me in all desks.".to_string(),
        );
        assert_eq!(
            merged,
            "I would like you to analyze how we can improve your intelligence, your autonomy. ways to help me in all desks."
        );
        // Second call sees no leftover inflight text after it was consumed.
        let untouched = merge_coalesced_inflight("final_transcript", "next question".to_string());
        assert_eq!(untouched, "next question");
        clear_inflight_text();
    }

    #[test]
    fn thinking_floor_guard_releases_busy_state_on_drop_and_api_turns_do_not_clobber_floor() {
        set_floor(buttersauce_events::FloorOwner::Idle);
        assert!(!floor_is_busy());

        {
            let _guard = ThinkingFloorGuard::enter(true);
            assert!(floor_is_busy());
        }
        assert!(
            !floor_is_busy(),
            "dropping ThinkingFloorGuard after error/preemption must release Thinking -> Idle"
        );

        // API callers (manage_floor=false) must not clobber Speaking floor state.
        set_floor(buttersauce_events::FloorOwner::Speaking);
        {
            let _api_guard = ThinkingFloorGuard::enter(false);
            assert!(floor_is_busy());
        }
        assert!(floor_is_busy());
        set_floor(buttersauce_events::FloorOwner::Idle);
    }

    #[test]
    fn vad_placeholder_guard_filters_only_synthetic_placeholders() {
        assert!(is_vad_placeholder("[vad utterance 1200ms]"));
        assert!(is_vad_placeholder("  …(speech detected)"));
        assert!(!is_vad_placeholder("check the oil level"));
    }
}
