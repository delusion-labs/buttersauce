//! BUTTERSAUCE audio — physical mic only, Silero VAD, FloorOwner, barge-in, Whisper ASR.
//! NEVER capture `*.monitor` / `buttersauce_loop.monitor` (echo → self-talk).

use buttersauce_audio::{
    acoustic, asr, autonomy_gate, capture, device_manager, eot, floor, hive_heartbeat, speaker,
    tts, vad, vocoder,
};

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CALIBRATION_MUTE_TTL_MS: u64 = 30_000;

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn is_calibration_muted(until_ms: u64, now_ms: u64) -> bool {
    until_ms > 0 && now_ms < until_ms
}

fn session_file_path() -> PathBuf {
    if let Ok(root) = std::env::var("BUTTERSAUCE_ROOT").or_else(|_| std::env::var("BUTTERSAUCE_REPO")) {
        let trimmed = root.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("data/session.json");
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(root) = exe.parent().and_then(|p| p.parent()) {
            if root.join("buttersauce.toml").is_file() || root.join("models.toml").is_file() {
                return root.join("data/session.json");
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("buttersauce/data/session.json");
        }
    }
    PathBuf::from("data/session.json")
}

fn session_on_from_json(raw: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|v| v.get("on").and_then(|x| x.as_bool()))
        .unwrap_or(false)
}

fn load_session_on() -> bool {
    std::fs::read_to_string(session_file_path())
        .ok()
        .map(|raw| session_on_from_json(&raw))
        .unwrap_or(false)
}

use buttersauce_events::{ButtersauceEvent, AudioCommand, BusTopic, FloorOwner};
use asr::AsrEngine;
use clap::Parser;
use floor::FloorMachine;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;
use uuid::Uuid;
use vad::VadEngine;

/// Deck voice bridge reads `~/buttersauce/run/voice-live.json` (no HTTP poll).
fn write_voice_live(mode: &str, rms: f32, wave: &[f32]) {
    let dir = std::env::var("BUTTERSAUCE_ROOT")
        .map(|r| PathBuf::from(r).join("run"))
        .unwrap_or_else(|_| {
            directories::UserDirs::new()
                .map(|u| u.home_dir().join("buttersauce/run"))
                .unwrap_or_else(|| std::env::temp_dir().join("buttersauce-run"))
        });
    if let Err(err) = std::fs::create_dir_all(&dir) {
        tracing::debug!(%err, "create voice-live dir failed");
        return;
    }
    let path = dir.join("voice-live.json");
    let tmp = dir.join("voice-live.json.tmp");
    let payload = serde_json::json!({
        "mode": mode,
        "floor": mode,
        "rms": rms,
        "wave": wave,
        "ts": jiff::Timestamp::now().to_string(),
    });
    if std::fs::write(&tmp, payload.to_string()).is_ok() {
        if let Err(err) = std::fs::rename(&tmp, &path) {
            tracing::debug!(%err, "rename voice-live.json failed");
        }
    }
}

fn floor_mode(owner: FloorOwner) -> &'static str {
    match owner {
        FloorOwner::Idle => "idle",
        FloorOwner::Listening => "hear",
        FloorOwner::Thinking => "think",
        FloorOwner::Speaking => "speak",
        FloorOwner::Interrupted => "barge",
    }
}

#[derive(Debug, Parser)]
#[command(name = "buttersauce-audio", about = "BUTTERSAUCE audio floor + VAD + TTS")]
struct Args {
    #[arg(long, env = "BUTTERSAUCE_SOCK")]
    sock: Option<PathBuf>,
    /// Optional PipeWire/Pulse source override (follows default source when omitted).
    #[arg(long, env = "BUTTERSAUCE_AUDIO_DEVICE")]
    device: Option<String>,
    /// Optional PipeWire/Pulse sink override (follows default sink when omitted).
    #[arg(long, env = "BUTTERSAUCE_AUDIO_SINK")]
    sink: Option<String>,
    #[arg(long, env = "BUTTERSAUCE_SILERO_MODEL")]
    silero: Option<PathBuf>,
    #[arg(long, default_value_t = 0.45)]
    vad_threshold: f32,
    /// Run audio self-test (tone -> mic dBFS + latency + AEC check) and exit.
    #[arg(long)]
    selftest: bool,
    /// ASR backend: whisper (default) or parakeet (fp32 CUDA via parakeet_worker.py).
    #[arg(long)]
    asr: Option<String>,
}

async fn connect_authed(
    sock: &std::path::Path,
) -> Result<buttersauce_blackboard::BlackboardClient, Box<dyn std::error::Error + Send + Sync>> {
    let mut c = buttersauce_blackboard::BlackboardClient::connect(sock).await?;
    if let Ok(secret) = std::env::var("BUTTERSAUCE_BUS_SECRET") {
        if !secret.is_empty() {
            if let buttersauce_events::BusOp::Hello {
                auth_required: true,
                ..
            } = &c.hello
            {
                c.auth(&secret).await?;
            } else {
                drop(c.auth(&secret).await);
            }
        }
    }
    Ok(c)
}

fn emit_bus(tx: &tokio::sync::mpsc::UnboundedSender<ButtersauceEvent>, ev: ButtersauceEvent) {
    if let Err(err) = tx.send(ev) {
        warn!(%err, "audio bus publisher queue closed");
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    // Desk locale: Italy. Do not inherit a wrong host Europe/London.
    if std::env::var_os("TZ").is_none() {
        std::env::set_var("TZ", "Europe/Rome");
    }
    let args = Args::parse();
    if args.selftest {
        let st = device_manager::resolve_existing_or_device_state(
            args.sink.as_deref(),
            args.device.as_deref(),
            1,
            true,
        );
        let report = device_manager::run_selftest(&st);
        println!("{}", serde_json::to_string_pretty(&report)?);
        if report.status == "Unavailable" {
            std::process::exit(1);
        }
        return Ok(());
    }
    let sock = args
        .sock
        .unwrap_or_else(buttersauce_blackboard::Blackboard::default_sock);

    let dev_mgr =
        device_manager::DeviceManager::start(args.sink.clone(), args.device.clone(), true);
    let init_dev = dev_mgr.current();
    tts::rebind_playback(init_dev.active_sink.clone());

    let mut client = connect_authed(&sock).await.map_err(|e| e.to_string())?;
    client.subscribe(Some("audio")).await?;
    client.publish(ButtersauceEvent::heartbeat("audio", true)).await?;
    client
        .publish(ButtersauceEvent::floor(
            FloorOwner::Idle,
            None,
            Some("boot".into()),
        ))
        .await?;

    let mut vad = VadEngine::open(args.silero.as_deref());
    let asr_backend = match args.asr.as_deref() {
        Some(v) if v.eq_ignore_ascii_case("parakeet") => asr::AsrBackend::Parakeet,
        Some(v) if v.eq_ignore_ascii_case("whisper") => asr::AsrBackend::Whisper,
        _ => asr::AsrBackend::from_env(),
    };
    let asr = Arc::new(AsrEngine::open_with_backend(asr_backend));
    let speaker_eng = Arc::new(speaker::SpeakerEngine::open());
    spawn_verify_rpc_server(Arc::clone(&asr), Arc::clone(&speaker_eng));
    if cfg!(feature = "cuda") && !asr.gpu_online() {
        return Err(
            "CUDA ASR expected because this binary was built with --features cuda, and whisper is not on a GPU"
                .into(),
        );
    }
    info!(
        silero = vad.is_silero(),
        asr_hot = asr.is_hot(),
        asr_gpu = asr.gpu_online(),
        device = ?args.device,
        "buttersauce-audio online (live PCM + hot ASR)"
    );

    let cancel_tts = Arc::new(AtomicBool::new(false));
    let calibration_mute_until_ms = Arc::new(AtomicU64::new(0));
    let session_on = Arc::new(AtomicBool::new(load_session_on()));
    let floor = Arc::new(tokio::sync::Mutex::new(FloorMachine::default()));
    let (bus_tx, mut bus_rx) = tokio::sync::mpsc::unbounded_channel::<ButtersauceEvent>();

    // Persistent blackboard publisher (zero per-utterance socket churn).
    {
        let sock_pub = sock.clone();
        tokio::spawn(async move {
            let mut pub_opt: Option<buttersauce_blackboard::BlackboardClient> = None;
            while let Some(ev) = bus_rx.recv().await {
                if pub_opt.is_none() {
                    if let Ok(mut c) = connect_authed(&sock_pub).await {
                        drop(c.subscribe(Some("audio-pub")).await);
                        pub_opt = Some(c);
                    }
                }
                if let Some(ref mut c) = pub_opt {
                    if c.publish(ev.clone()).await.is_err() {
                        pub_opt = None;
                        if let Ok(mut c2) = connect_authed(&sock_pub).await {
                            drop(c2.subscribe(Some("audio-pub")).await);
                            drop(c2.publish(ev).await);
                            pub_opt = Some(c2);
                        }
                    }
                }
            }
        });
    }

    // Bus listener: Speak / InjectBarge / Turn commands / audio_pin — auto-reconnects every 200ms on disconnect.
    {
        let floor_b = Arc::clone(&floor);
        let cancel_b = Arc::clone(&cancel_tts);
        let cal_mute_b = Arc::clone(&calibration_mute_until_ms);
        let session_on_b = Arc::clone(&session_on);
        let sock2 = sock.clone();
        let dev_mgr_bus = Arc::clone(&dev_mgr);
        let bus_tx_listen = bus_tx.clone();
        static SPEAK_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        tokio::spawn(async move {
            let (mut _sub_writer, mut ev_rx) = client.into_event_stream();
            loop {
                while let Some(ev) = ev_rx.recv().await {
                    match ev {
                        ButtersauceEvent::FloorChanged {
                            owner: FloorOwner::Thinking,
                            turn_id,
                            ..
                        } => {
                            let mut f = floor_b.lock().await;
                            // Only advance Listening/Idle → Thinking; never clobber Speaking.
                            if matches!(f.owner, FloorOwner::Listening | FloorOwner::Idle) {
                                let tid = turn_id
                                    .clone()
                                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                                let owner = f.enter_thinking(tid.clone());
                                emit_bus(
                                    &bus_tx_listen,
                                    ButtersauceEvent::floor(owner, Some(tid), Some("sync".into())),
                                );
                            }
                        }
                        ButtersauceEvent::FloorChanged {
                            owner: FloorOwner::Idle,
                            ..
                        } => {
                            let mut f = floor_b.lock().await;
                            if f.owner == FloorOwner::Thinking {
                                f.enter_idle();
                            }
                        }
                        ButtersauceEvent::AudioCommand {
                            command:
                                AudioCommand::Speak {
                                    text, turn_id, via, ..
                                },
                            ..
                        } => {
                            if !session_on_b.load(Ordering::SeqCst) {
                                continue;
                            }
                            let hb_fresh = hive_heartbeat::heartbeat_fresh();
                            let aut_mode = autonomy_gate::current_mode(hb_fresh);
                            let explicit_reply = turn_id.is_some();
                            if !autonomy_gate::should_speak_tts(aut_mode, hb_fresh, explicit_reply) {
                                tracing::info!(
                                    ?aut_mode,
                                    hb_fresh,
                                    explicit_reply,
                                    "suppressed TTS playback under active autonomy mode"
                                );
                                continue;
                            }
                            // Phone Speaks Text owns mobile replies — no desk overlap.
                            if via.as_deref() == Some("mobile") {
                                continue;
                            }
                            if text.is_empty() {
                                continue;
                            }
                            let turn_id = turn_id.unwrap_or_else(|| Uuid::new_v4().to_string());
                            let cancel = Arc::clone(&cancel_b);
                            let text2 = text.clone();
                            let turn2 = turn_id.clone();
                            let floor2 = Arc::clone(&floor_b);
                            let bus_tx_speak = bus_tx_listen.clone();
                            static TTS_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
                            let my_speak_gen = SPEAK_GEN.load(Ordering::SeqCst);
                            let lock = TTS_LOCK.get_or_init(|| tokio::sync::Mutex::new(()));
                            tokio::spawn(async move {
                                let _gate = lock.lock().await;
                                if SPEAK_GEN.load(Ordering::SeqCst) != my_speak_gen {
                                    return;
                                }
                                cancel.store(false, Ordering::SeqCst);
                                let owner = {
                                    let mut f = floor2.lock().await;
                                    f.enter_speaking(turn2.clone())
                                };
                                emit_bus(
                                    &bus_tx_speak,
                                    ButtersauceEvent::floor(owner, Some(turn2.clone()), None),
                                );
                                let res = tts::speak_chunked(&text2, Arc::clone(&cancel)).await;
                                let cancelled = matches!(res, Err(ref e) if e == "cancelled");
                                let finished_owner = {
                                    let mut f = floor2.lock().await;
                                    f.finish_speaking(&turn2)
                                };
                                if cancelled {
                                    emit_bus(
                                        &bus_tx_speak,
                                        ButtersauceEvent::interrupted(&turn2, "barge_in"),
                                    );
                                }
                                if let Some(owner) = finished_owner {
                                    emit_bus(
                                        &bus_tx_speak,
                                        ButtersauceEvent::floor(owner, None, Some("tts_done".into())),
                                    );
                                }
                            });
                        }
                        ButtersauceEvent::AudioCommand {
                            command: AudioCommand::Cancel { reason },
                            ..
                        } => {
                            SPEAK_GEN.fetch_add(1, Ordering::SeqCst);
                            cancel_b.store(true, Ordering::SeqCst);
                            tts::abort_playback();
                            emit_bus(
                                &bus_tx_listen,
                                ButtersauceEvent::LlmCancel {
                                    ts: jiff::Timestamp::now(),
                                    reason: reason.clone(),
                                },
                            );
                            let mut f = floor_b.lock().await;
                            if matches!(f.owner, FloorOwner::Speaking | FloorOwner::Thinking) {
                                let turn = f
                                    .turn_id
                                    .clone()
                                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                                let owner = f.enter_idle();
                                emit_bus(&bus_tx_listen, ButtersauceEvent::interrupted(&turn, reason));
                                emit_bus(
                                    &bus_tx_listen,
                                    ButtersauceEvent::floor(
                                        owner,
                                        Some(turn),
                                        Some("user_interrupt".into()),
                                    ),
                                );
                            }
                        }
                        ButtersauceEvent::AudioCommand {
                            command: AudioCommand::InjectBarge,
                            ..
                        } => {
                            let mut f = floor_b.lock().await;
                            if f.owner != FloorOwner::Speaking {
                                let tid = Uuid::new_v4().to_string();
                                f.enter_speaking(tid);
                            }
                            let t0 = Instant::now();
                            SPEAK_GEN.fetch_add(1, Ordering::SeqCst);
                            cancel_b.store(true, Ordering::SeqCst);
                            tts::abort_playback();
                            emit_bus(
                                &bus_tx_listen,
                                ButtersauceEvent::LlmCancel {
                                    ts: jiff::Timestamp::now(),
                                    reason: "barge_in".into(),
                                },
                            );
                            if let Some((turn, _)) = f.maybe_barge(true) {
                                let ms = t0.elapsed().as_millis() as u64;
                                f.last_barge_ms = Some(ms);
                                emit_bus(
                                    &bus_tx_listen,
                                    ButtersauceEvent::interrupted(&turn, format!("inject_barge_{ms}ms")),
                                );
                                emit_bus(
                                    &bus_tx_listen,
                                    ButtersauceEvent::floor(
                                        FloorOwner::Interrupted,
                                        Some(turn),
                                        Some(format!("latency_ms={ms}")),
                                    ),
                                );
                                emit_bus(
                                    &bus_tx_listen,
                                    ButtersauceEvent::BargeProof {
                                        ts: jiff::Timestamp::now(),
                                        latency_ms: ms,
                                        ok: ms <= 50,
                                        llm_cancelled: true,
                                    },
                                );
                            }
                        }
                        ButtersauceEvent::AudioCommand {
                            command: AudioCommand::SpeakClause { .. },
                            ..
                        } => {
                            continue;
                        }
                        ButtersauceEvent::AudioCommand {
                            command: AudioCommand::SetSession { on },
                            ..
                        } => {
                            session_on_b.store(on, Ordering::SeqCst);
                            if !on {
                                SPEAK_GEN.fetch_add(1, Ordering::SeqCst);
                                cancel_b.store(true, Ordering::SeqCst);
                                tts::abort_playback();
                            }
                            info!(on, "operator session");
                        }
                        ButtersauceEvent::AudioCommand {
                            command: AudioCommand::SetCalibrationMute { muted },
                            ..
                        } => {
                            if muted {
                                let until = now_epoch_ms().saturating_add(CALIBRATION_MUTE_TTL_MS);
                                cal_mute_b.store(until, Ordering::SeqCst);
                                cancel_b.store(true, Ordering::SeqCst);
                                tts::abort_playback();
                            } else {
                                cal_mute_b.store(0, Ordering::SeqCst);
                            }
                            info!(
                                muted,
                                ttl_ms = CALIBRATION_MUTE_TTL_MS,
                                "voice calibration mute heartbeat updated"
                            );
                        }
                        ButtersauceEvent::AudioCommand {
                            command: AudioCommand::PinDevices { sink, source },
                            ..
                        } => {
                            dev_mgr_bus.set_pins(sink, source);
                        }
                        ButtersauceEvent::AudioCommand {
                            command: AudioCommand::SimulateUtterance { text },
                            ..
                        } => {
                            if !session_on_b.load(Ordering::SeqCst) {
                                continue;
                            }
                            let turn_id = Uuid::new_v4().to_string();
                            {
                                let mut f = floor_b.lock().await;
                                let owner = f.enter_listening(turn_id.clone());
                                emit_bus(
                                    &bus_tx_listen,
                                    ButtersauceEvent::floor(owner, Some(turn_id.clone()), None),
                                );
                            }
                            emit_bus(
                                &bus_tx_listen,
                                ButtersauceEvent::TurnBegin {
                                    ts: jiff::Timestamp::now(),
                                    turn_id: turn_id.clone(),
                                    source: "audio-simulate".into(),
                                },
                            );
                            emit_bus(
                                &bus_tx_listen,
                                ButtersauceEvent::partial(&turn_id, &text[..text.len().min(3)]),
                            );
                            emit_bus(
                                &bus_tx_listen,
                                ButtersauceEvent::final_transcript(&turn_id, &text),
                            );
                        }
                        ButtersauceEvent::Publish { kind, payload, .. }
                            if BusTopic::parse(&kind) == Some(BusTopic::VoiceFx) =>
                        {
                            let req = payload.get("mode").and_then(|v| v.as_str()).unwrap_or("");
                            if let Some(mode) = vocoder::parse_voice_fx_mode(req) {
                                vocoder::set_voice_fx(mode);
                                info!(voice_fx = mode.as_str(), "voice FX switched");
                            }
                        }
                        _ => {}
                    }
                }
                // Failsafe: auto-unmute immediately if buttersauce-hive disconnects or restarts.
                cal_mute_b.store(0, Ordering::SeqCst);
                warn!("buttersauce-audio bus stream closed; calibration mute cleared; reconnecting in 200ms");
                loop {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    match connect_authed(&sock2).await {
                        Ok(mut sub_c) => {
                            if sub_c.subscribe(Some("audio")).await.is_ok() {
                                emit_bus(&bus_tx_listen, ButtersauceEvent::heartbeat("audio", true));
                                let (w, rx) = sub_c.into_event_stream();
                                _sub_writer = w;
                                ev_rx = rx;
                                tracing::info!("buttersauce-audio reconnected to buttersauce.sock");
                                break;
                            }
                        }
                        Err(e) => {
                            warn!(error = %e, "buttersauce-audio bus reconnect attempt failed");
                        }
                    }
                }
            }
        });
    }

    // Live PCM only — resilient PipeWire device following + hot rebind on topology change.
    let dev_mgr_cap = Arc::clone(&dev_mgr);
    let mut dev_rx = dev_mgr.subscribe();
    let init_state = dev_rx.borrow_and_update().clone();
    let threshold = args.vad_threshold;
    let cancel_c = Arc::clone(&cancel_tts);
    let cal_mute_c = Arc::clone(&calibration_mute_until_ms);
    let session_on_c = Arc::clone(&session_on);
    let floor_c = Arc::clone(&floor);
    let bus_tx_cap = bus_tx;

    // Real AEC uses 0ms echo tail; fallback tail is strictly <= 400ms.
    let fallback_tail_ms: u64 = std::env::var("BUTTERSAUCE_ECHO_TAIL_MS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(350)
        .min(400);
    let mut echo_tail_ms: u64 = if init_state.aec_active {
        0
    } else {
        fallback_tail_ms
    };
    let mut aec_active = init_state.aec_active;
    let rt = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let mut cap = if session_on_c.load(Ordering::SeqCst) {
            match capture::start_capture(init_state.active_source.as_deref()) {
                Ok(pair) => Some(pair),
                Err(e) => {
                    warn!(error = %e, "initial audio capture failed; refreshing audio graph and retrying");
                    dev_mgr_cap.refresh();
                    None
                }
            }
        } else {
            info!("session off at audio start; capture stream stays closed");
            None
        };
        let mut last_cap_retry = Instant::now() - Duration::from_secs(2);
        let mut last_defer_warn = Instant::now() - Duration::from_secs(30);
        let mut speech_run = 0u32;
        let mut barge_run = 0u32;
        let mut silence_run = 0u32;
        let mut speech_samples: usize = 0;
        let mut noise_floor_rms = 0.012f64;
        let mut pre_roll: VecDeque<i16> = VecDeque::with_capacity(4096);
        let mut turn_buf: Vec<i16> = Vec::new();
        let mut active_turn: Option<String> = None;
        let mut last_partial_text: Option<String> = None;
        let mut wave_ring: Vec<f32> = vec![0.0; 40];
        let mut wave_i = 0usize;
        let mut last_voice_write = Instant::now() - Duration::from_secs(1);
        let asr = asr;
        let speaker_eng = speaker_eng;
        loop {
            let hb_fresh = hive_heartbeat::heartbeat_fresh();
            let aut_mode = autonomy_gate::current_mode(hb_fresh);
            if !session_on_c.load(Ordering::SeqCst)
                || !autonomy_gate::should_capture_mic(aut_mode, hb_fresh)
            {
                if cap.is_some() {
                    cap = None;
                    turn_buf.clear();
                    pre_roll.clear();
                    active_turn = None;
                    speech_run = 0;
                    silence_run = 0;
                    barge_run = 0;
                    speech_samples = 0;
                    info!("session off; capture stream closed");
                }
                rt.block_on(tokio::time::sleep(Duration::from_millis(200)));
                continue;
            }
            let changed = dev_rx.has_changed().unwrap_or(false);
            if changed || (cap.is_none() && last_cap_retry.elapsed() >= Duration::from_millis(900))
            {
                last_cap_retry = Instant::now();
                let st = dev_rx.borrow_and_update().clone();
                tts::rebind_playback(st.active_sink.clone());
                aec_active = st.aec_active;
                echo_tail_ms = if aec_active { 0 } else { fallback_tail_ms };
                match capture::start_capture(st.active_source.as_deref()) {
                    Ok(pair) => {
                        if !session_on_c.load(Ordering::SeqCst) {
                            drop(pair);
                            cap = None;
                            info!("session off; dropped a capture opened during rebind");
                        } else {
                            cap = Some(pair);
                            info!(
                                source = ?st.active_source,
                                sink = ?st.active_sink,
                                aec = st.aec_active,
                                "capture + playback bound cleanly"
                            );
                        }
                    }
                    Err(error) => {
                        if last_defer_warn.elapsed() >= Duration::from_secs(15) {
                            last_defer_warn = Instant::now();
                            warn!(%error, source = ?st.active_source, "capture bind deferred; refreshing device graph");
                        }
                        if !changed {
                            dev_mgr_cap.refresh();
                        }
                    }
                }
            }
            let Some((ref pcm_rx, _)) = cap else {
                rt.block_on(tokio::time::sleep(Duration::from_millis(200)));
                continue;
            };
            let chunk = match pcm_rx.recv_timeout(Duration::from_millis(80)) {
                Ok(c) => c,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    warn!("capture stream disconnected; rebinding");
                    cap = None;
                    rt.block_on(tokio::time::sleep(Duration::from_millis(120)));
                    continue;
                }
            };
            capture::log_ear_stage("pw-cat-chunk", &chunk.samples, chunk.sample_rate);
            let pcm16 = capture::to_16k(&chunk.samples, chunk.sample_rate);
            capture::log_ear_stage("resampler", &pcm16, 16_000);
            for frame in pcm16.chunks(512) {
                if !session_on_c.load(Ordering::SeqCst) {
                    break;
                }
                if frame.len() < 256 {
                    continue;
                }
                let mut pad = frame.to_vec();
                if pad.len() < 512 {
                    pad.resize(512, 0);
                }
                let min_speak_ms: u64 = std::env::var("BUTTERSAUCE_BARGE_MIN_SPEAK_MS")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(if aec_active { 250 } else { 350 });
                let (speaking_now, mic_muted, owner_now, allow_barge_now) = if !session_on_c
                    .load(Ordering::SeqCst)
                    || is_calibration_muted(cal_mute_c.load(Ordering::Relaxed), now_epoch_ms())
                {
                    pad.fill(0);
                    (false, true, FloorOwner::Idle, false)
                } else {
                    rt.block_on(async {
                        let f = floor_c.lock().await;
                        let speak_settled = f
                            .speaking_started
                            .is_some_and(|t| t.elapsed() >= Duration::from_millis(min_speak_ms));
                        let can_barge = f.owner == FloorOwner::Speaking && speak_settled;
                        let muted = if can_barge {
                            false
                        } else {
                            f.gate_pcm_for_echo(&mut pad, echo_tail_ms)
                        };
                        (f.owner == FloorOwner::Speaking, muted, f.owner, can_barge)
                    })
                };
                let p = vad.prob(&pad);
                let wlen = wave_ring.len();
                wave_ring[wave_i % wlen] = p;
                wave_i = wave_i.wrapping_add(1);
                if last_voice_write.elapsed() >= Duration::from_millis(100) {
                    last_voice_write = Instant::now();
                    let mode = if mic_muted && speaking_now {
                        "speak"
                    } else if active_turn.is_some() || speech_run >= 3 {
                        "hear"
                    } else {
                        floor_mode(owner_now)
                    };
                    write_voice_live(mode, p, &wave_ring);
                }
                let frame_energy = {
                    let sum: f64 = pad
                        .iter()
                        .map(|s| {
                            let x = f64::from(*s) / 32768.0;
                            x * x
                        })
                        .sum();
                    (sum / pad.len() as f64).sqrt()
                };
                if allow_barge_now {
                    let barge_min_frames: u32 = std::env::var("BUTTERSAUCE_BARGE_MIN_FRAMES")
                        .ok()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(if aec_active { 4 } else { 6 });
                    let barge_energy_gate = if aec_active {
                        (noise_floor_rms * 2.3).clamp(0.024, 0.075)
                    } else {
                        (noise_floor_rms * 3.2).clamp(0.050, 0.12)
                    };
                    let barge_vad_gate = if aec_active { 0.72 } else { 0.80 };
                    if p >= barge_vad_gate && frame_energy >= barge_energy_gate {
                        barge_run += 1;
                        if active_turn.is_none() && turn_buf.is_empty() && !pre_roll.is_empty() {
                            turn_buf.extend(pre_roll.iter().copied());
                        }
                        turn_buf.extend_from_slice(&pad);
                        if barge_run >= barge_min_frames {
                            barge_run = 0;
                            let t_barge = Instant::now();
                            cancel_c.store(true, Ordering::SeqCst);
                            tts::abort_playback();
                            let barged = rt.block_on(async {
                                let mut f = floor_c.lock().await;
                                let res = f.maybe_barge(true);
                                if let Some((ref turn, _)) = res {
                                    let ms = t_barge.elapsed().as_millis() as u64;
                                    f.last_barge_ms = Some(ms);
                                    emit_bus(
                                        &bus_tx_cap,
                                        ButtersauceEvent::LlmCancel {
                                            ts: jiff::Timestamp::now(),
                                            reason: "barge_in".into(),
                                        },
                                    );
                                    emit_bus(
                                        &bus_tx_cap,
                                        ButtersauceEvent::interrupted(
                                            turn,
                                            format!("speech_barge_{ms}ms"),
                                        ),
                                    );
                                    emit_bus(
                                        &bus_tx_cap,
                                        ButtersauceEvent::floor(
                                            FloorOwner::Interrupted,
                                            Some(turn.clone()),
                                            Some(format!("latency_ms={ms}")),
                                        ),
                                    );
                                    emit_bus(
                                        &bus_tx_cap,
                                        ButtersauceEvent::BargeProof {
                                            ts: jiff::Timestamp::now(),
                                            latency_ms: ms,
                                            ok: ms <= 50,
                                            llm_cancelled: true,
                                        },
                                    );
                                }
                                res
                            });
                            if let Some((new_tid, _)) = barged {
                                active_turn = Some(new_tid);
                                speech_run = barge_min_frames;
                                silence_run = 0;
                            }
                        }
                    } else {
                        barge_run = 0;
                        if active_turn.is_none() {
                            turn_buf.clear();
                        }
                    }
                    continue;
                }
                barge_run = 0;
                // Maintain pre-roll ring (576ms = 18 * 512 samples) so opening syllables are preserved.
                if active_turn.is_none() {
                    pre_roll.extend(&pad);
                    while pre_roll.len() > 9216 {
                        pre_roll.pop_front();
                    }
                }
                if mic_muted {
                    if active_turn.take().is_some() || !turn_buf.is_empty() {
                        turn_buf.clear();
                        speech_run = 0;
                        silence_run = 0;
                        speech_samples = 0;
                    }
                    continue;
                }
                // Dual-threshold VAD hysteresis: stricter onset rejects steady fan/desk hum,
                // while softer sustain preserves soft trailing syllables and natural mid-phrase pauses.
                let onset_energy_gate = (noise_floor_rms * 1.9).clamp(0.006, 0.035);
                let sustain_energy_gate = (noise_floor_rms * 1.15).clamp(0.003, 0.018);
                // Softer sustain keeps mid-phrase TTS/operator dips from ending the turn early.
                let sustain_vad_threshold = (threshold * 0.40).max(0.12);
                let speech = if active_turn.is_some() {
                    p >= sustain_vad_threshold && frame_energy >= sustain_energy_gate
                } else {
                    p >= threshold && frame_energy >= onset_energy_gate
                };
                if !speaking_now && p < 0.16 {
                    noise_floor_rms = noise_floor_rms * 0.985 + frame_energy * 0.015;
                }

                if speech {
                    speech_run += 1;
                    silence_run = 0;
                    if active_turn.is_none() && turn_buf.is_empty() && !pre_roll.is_empty() {
                        turn_buf.extend(pre_roll.iter().copied());
                    }
                    turn_buf.extend_from_slice(&pad);
                    speech_samples = speech_samples.saturating_add(pad.len());
                    if active_turn.is_none() && speech_run >= 3 {
                        let tid = Uuid::new_v4().to_string();
                        active_turn = Some(tid.clone());
                        let rms_db = if frame_energy > 1e-6 {
                            (20.0 * frame_energy.log10()) as f32
                        } else {
                            -60.0
                        };
                        let owner = rt.block_on(async {
                            let mut f = floor_c.lock().await;
                            f.enter_listening(tid.clone())
                        });
                        emit_bus(
                            &bus_tx_cap,
                            ButtersauceEvent::TurnBegin {
                                ts: jiff::Timestamp::now(),
                                turn_id: tid.clone(),
                                source: "mic".into(),
                            },
                        );
                        emit_bus(
                            &bus_tx_cap,
                            ButtersauceEvent::trace(
                                &tid,
                                buttersauce_events::TraceEvent::Vad {
                                    state: "speech_start".into(),
                                    rms_db,
                                },
                            ),
                        );
                        emit_bus(&bus_tx_cap, ButtersauceEvent::floor(owner, Some(tid), None));
                    } else if let Some(tid) = &active_turn {
                        if speech_run >= 10 && speech_run.is_multiple_of(10) {
                            if let Some(partial_txt) = asr.transcribe_partial_16k(&turn_buf) {
                                last_partial_text = Some(partial_txt.clone());
                                emit_bus(&bus_tx_cap, ButtersauceEvent::partial(tid, &partial_txt));
                            }
                        }
                    }
                } else {
                    silence_run += 1;
                    if active_turn.is_none() {
                        if silence_run > 2 {
                            speech_run = 0;
                            speech_samples = 0;
                        }
                        turn_buf.clear();
                        last_partial_text = None;
                        continue;
                    }
                    turn_buf.extend_from_slice(&pad);
                    if silence_run == eot::MIN_HANGOVER_FRAMES
                        && last_partial_text.is_none()
                        && turn_buf.len() >= 12_800
                    {
                        last_partial_text = asr.transcribe_partial_16k(&turn_buf);
                    }
                    let hangover_frames =
                        eot::target_hangover_frames(silence_run, last_partial_text.as_deref());
                    // Require ~1.5s of actual speech frames before EOT (not silence padding).
                    const MIN_SPEECH_SAMPLES: usize = 24_000;
                    let force_end_on_long_silence =
                        silence_run >= eot::MAX_HANGOVER_FRAMES.saturating_add(16);
                    if silence_run >= hangover_frames
                        && (speech_samples >= MIN_SPEECH_SAMPLES || force_end_on_long_silence)
                    {
                        let Some(tid) = active_turn.take() else {
                            continue;
                        };
                        last_partial_text = None;
                        speech_samples = 0;
                        let pcm = std::mem::take(&mut turn_buf);
                        capture::log_ear_stage("vad-gate", &pcm, 16_000);
                        if !session_on_c.load(Ordering::SeqCst) {
                            speech_run = 0;
                            silence_run = 0;
                            let owner = rt.block_on(async {
                                let mut f = floor_c.lock().await;
                                f.enter_idle()
                            });
                            emit_bus(
                                &bus_tx_cap,
                                ButtersauceEvent::floor(owner, None, Some("session_off".into())),
                            );
                            continue;
                        }
                        let n = pcm.len();
                        let duration_ms = (n as u64 * 1000) / 16_000;
                        let rms_db = if frame_energy > 1e-6 {
                            (20.0 * frame_energy.log10()) as f32
                        } else {
                            -60.0
                        };
                        speech_run = 0;
                        silence_run = 0;

                        if n < 4_800 {
                            tracing::warn!(samples = n, turn = %tid, "ASR abandoned short utterance (<300ms)");
                            emit_bus(
                                &bus_tx_cap,
                                ButtersauceEvent::trace(
                                    &tid,
                                    buttersauce_events::TraceEvent::Vad {
                                        state: "speech_end".into(),
                                        rms_db,
                                    },
                                ),
                            );
                            emit_bus(
                                &bus_tx_cap,
                                ButtersauceEvent::trace(
                                    &tid,
                                    buttersauce_events::TraceEvent::AsrEmpty {
                                        reason: format!("too_short_{n}_samples"),
                                    },
                                ),
                            );
                            let owner = rt.block_on(async {
                                let mut f = floor_c.lock().await;
                                f.enter_idle()
                            });
                            emit_bus(
                                &bus_tx_cap,
                                ButtersauceEvent::floor(owner, None, Some("asr_short".into())),
                            );
                            continue;
                        }

                        emit_bus(
                            &bus_tx_cap,
                            ButtersauceEvent::trace(
                                &tid,
                                buttersauce_events::TraceEvent::Vad {
                                    state: "speech_end".into(),
                                    rms_db,
                                },
                            ),
                        );
                        emit_bus(
                            &bus_tx_cap,
                            ButtersauceEvent::trace(
                                &tid,
                                buttersauce_events::TraceEvent::Transcribing {
                                    samples: n,
                                    duration_ms,
                                },
                            ),
                        );

                        // Pre-ASR acoustic + speaker gate: drop far-field unknown-speaker room/TV chatter before Whisper.
                        let ac = acoustic::analyze_pcm_16k(&pcm);
                        let spk = speaker_eng.identify_and_save(&pcm);
                        if spk.status == "unknown"
                            && ac.near_field_score < 0.42
                            && spk.confidence < 0.30
                        {
                            tracing::info!(
                                turn = %tid,
                                near_field = ac.near_field_score,
                                snr_db = ac.snr_db,
                                speaker_conf = spk.confidence,
                                "pre-ASR dropped far-field unknown-speaker ambient audio"
                            );
                            emit_bus(
                                &bus_tx_cap,
                                ButtersauceEvent::trace(
                                    &tid,
                                    buttersauce_events::TraceEvent::AsrEmpty {
                                        reason: "ambient_far_field_unknown_speaker".into(),
                                    },
                                ),
                            );
                            let owner = rt.block_on(async {
                                let mut f = floor_c.lock().await;
                                f.enter_idle()
                            });
                            emit_bus(
                                &bus_tx_cap,
                                ButtersauceEvent::floor(owner, None, Some("ambient_dropped".into())),
                            );
                            continue;
                        }

                        let maybe = asr.transcribe_16k_meta(&pcm);
                        let Some(asr_res) = maybe else {
                            tracing::warn!(samples = n, "ASR returned zero tokens (hot worker)");
                            emit_bus(
                                &bus_tx_cap,
                                ButtersauceEvent::trace(
                                    &tid,
                                    buttersauce_events::TraceEvent::AsrEmpty {
                                        reason: "whisper_zero_tokens".into(),
                                    },
                                ),
                            );
                            let owner = rt.block_on(async {
                                let mut f = floor_c.lock().await;
                                f.enter_idle()
                            });
                            emit_bus(
                                &bus_tx_cap,
                                ButtersauceEvent::floor(owner, None, Some("asr_empty".into())),
                            );
                            continue;
                        };
                        let text = asr_res.text;
                        let asr_ms = asr_res.asr_ms;
                        let detected_lang = asr_res
                            .lang
                            .as_deref()
                            .filter(|_| asr_res.lang_prob >= 0.85)
                            .map(str::to_string);

                        if asr::has_repetition_loop(&text) {
                            tracing::warn!(%text, "repetition_loop_filtered");
                            emit_bus(
                                &bus_tx_cap,
                                ButtersauceEvent::trace(
                                    &tid,
                                    buttersauce_events::TraceEvent::AsrEmpty {
                                        reason: "repetition_loop_filtered".into(),
                                    },
                                ),
                            );
                            let owner = rt.block_on(async {
                                let mut f = floor_c.lock().await;
                                f.enter_idle()
                            });
                            emit_bus(
                                &bus_tx_cap,
                                ButtersauceEvent::floor(
                                    owner,
                                    None,
                                    Some("repetition_loop_filtered".into()),
                                ),
                            );
                            continue;
                        }

                        if looks_like_self_echo(&text) {
                            tracing::info!(%text, "dropped self-echo FinalTranscript");
                            emit_bus(
                                &bus_tx_cap,
                                ButtersauceEvent::trace(
                                    &tid,
                                    buttersauce_events::TraceEvent::AsrEmpty {
                                        reason: "dropped_self_echo".into(),
                                    },
                                ),
                            );
                            let owner = rt.block_on(async {
                                let mut f = floor_c.lock().await;
                                f.enter_idle()
                            });
                            emit_bus(&bus_tx_cap, ButtersauceEvent::floor(owner, None, None));
                            continue;
                        }

                        if spk.status == "unknown"
                            && spk.confidence < 0.25
                            && asr_res.avg_token_prob < 0.62
                        {
                            tracing::info!(
                                %text,
                                avg_tok_p = asr_res.avg_token_prob,
                                speaker_conf = spk.confidence,
                                "dropped low-confidence unknown-speaker hallucination"
                            );
                            emit_bus(
                                &bus_tx_cap,
                                ButtersauceEvent::trace(
                                    &tid,
                                    buttersauce_events::TraceEvent::AsrEmpty {
                                        reason: "low_conf_unknown_speaker".into(),
                                    },
                                ),
                            );
                            let owner = rt.block_on(async {
                                let mut f = floor_c.lock().await;
                                f.enter_idle()
                            });
                            emit_bus(&bus_tx_cap, ButtersauceEvent::floor(owner, None, None));
                            continue;
                        }

                        tracing::info!(
                            %text,
                            lang = ?detected_lang,
                            raw_lang = ?asr_res.lang,
                            lang_prob = asr_res.lang_prob,
                            near_field = ac.near_field_score,
                            snr_db = ac.snr_db,
                            avg_tok_p = asr_res.avg_token_prob,
                            speaker = ?spk.speaker,
                            speaker_status = %spk.status,
                            speaker_conf = spk.confidence,
                            speaker_ms = spk.speaker_ms,
                            samples = n,
                            asr_ms,
                            "ASR FinalTranscript (physical mic)"
                        );
                        emit_bus(
                            &bus_tx_cap,
                            ButtersauceEvent::trace(
                                &tid,
                                buttersauce_events::TraceEvent::Heard {
                                    source: "mic".into(),
                                    text: text.clone(),
                                    asr_ms,
                                },
                            ),
                        );
                        emit_bus(
                            &bus_tx_cap,
                            ButtersauceEvent::publish_topic(
                                BusTopic::AsrMeta,
                                serde_json::json!({
                                    "turn_id": tid,
                                    "lang": detected_lang,
                                    "raw_lang": asr_res.lang,
                                    "lang_prob": asr_res.lang_prob,
                                    "avg_token_prob": asr_res.avg_token_prob,
                                    "min_token_prob": asr_res.min_token_prob,
                                    "uncertain_ratio": asr_res.uncertain_ratio,
                                    "max_no_speech_prob": asr_res.max_no_speech_prob,
                                    "snr_db": ac.snr_db,
                                    "near_field_score": ac.near_field_score,
                                    "uncertain_words": asr_res.uncertain_words,
                                    "duration_ms": duration_ms,
                                    "speaker": spk.speaker,
                                    "speaker_status": spk.status,
                                    "speaker_conf": spk.confidence,
                                }),
                                Some("audio".into()),
                            ),
                        );
                        emit_bus(&bus_tx_cap, ButtersauceEvent::final_transcript(&tid, &text));
                        let owner = rt.block_on(async {
                            let mut f = floor_c.lock().await;
                            f.enter_idle()
                        });
                        emit_bus(&bus_tx_cap, ButtersauceEvent::floor(owner, None, None));
                    }
                }
            }
        }
    });

    loop {
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
}

/// Drop STT lines that are clearly our own TTS / assistant filler feeding back into the mic.
fn looks_like_self_echo(text: &str) -> bool {
    let l = text.to_lowercase();
    let l = l.trim();
    if l.is_empty() || l.starts_with("[vad utterance") || l.starts_with("…(speech") {
        return true;
    }
    const PHRASES: &[&str] = &[
        "how can i assist",
        "how can i help",
        "how may i help",
        "ready to assist",
        "i'm ready to assist",
        "i am ready to assist",
        "what can i do for you",
        "how can i assist you today",
        "is there anything else i can",
        "let me know if you need",
    ];
    PHRASES.iter().any(|p| l.contains(p))
}

fn audio_verify_sock_path() -> std::path::PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return std::path::PathBuf::from(trimmed).join("buttersauce-audio-verify.sock");
        }
    }
    std::path::PathBuf::from("/tmp/buttersauce-audio-verify.sock")
}

fn decode_wav_to_16k_mono(bytes: &[u8]) -> Result<Vec<i16>, String> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("invalid RIFF/WAVE header".into());
    }
    let mut pos = 12usize;
    let mut channels: u16 = 1;
    let mut sample_rate: u32 = 16000;
    let mut bits_per_sample: u16 = 16;
    let mut data_slice: Option<&[u8]> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let sz = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;
        if pos + sz > bytes.len() {
            break;
        }
        if id == b"fmt " && sz >= 16 {
            channels = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]);
            sample_rate = u32::from_le_bytes([
                bytes[pos + 4],
                bytes[pos + 5],
                bytes[pos + 6],
                bytes[pos + 7],
            ]);
            bits_per_sample = u16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]);
        } else if id == b"data" {
            data_slice = Some(&bytes[pos..pos + sz]);
            break;
        }
        pos += sz + (sz % 2);
    }
    if bits_per_sample != 16 {
        return Err(format!("unsupported WAV bit depth {bits_per_sample} (expected 16-bit PCM)"));
    }
    let raw = data_slice.ok_or_else(|| "WAV missing data chunk".to_string())?;
    let ch = channels.max(1) as usize;
    let mut mono = Vec::with_capacity(raw.len() / (2 * ch));
    for frame in raw.chunks_exact(2 * ch) {
        let mut acc: i32 = 0;
        for c in 0..ch {
            acc += i16::from_le_bytes([frame[c * 2], frame[c * 2 + 1]]) as i32;
        }
        mono.push((acc / ch as i32) as i16);
    }
    if sample_rate == 0 || sample_rate == 16000 {
        return Ok(mono);
    }
    let ratio = sample_rate as f64 / 16000.0;
    let out_len = ((mono.len() as f64) / ratio).round() as usize;
    let mut resampled = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let idx = ((i as f64) * ratio) as usize;
        resampled.push(mono[idx.min(mono.len().saturating_sub(1))]);
    }
    Ok(resampled)
}

fn spawn_verify_rpc_server(
    asr: Arc<AsrEngine>,
    speaker_eng: Arc<speaker::SpeakerEngine>,
) {
    tokio::spawn(async move {
        let sock_path = audio_verify_sock_path();
        if sock_path.exists() {
            if let Err(err) = std::fs::remove_file(&sock_path) {
                warn!(%err, path = %sock_path.display(), "remove stale audio verify socket failed");
            }
        }
        let listener = match tokio::net::UnixListener::bind(&sock_path) {
            Ok(l) => l,
            Err(err) => {
                warn!(%err, path = %sock_path.display(), "bind audio verify RPC socket failed");
                return;
            }
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(err) = std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600)) {
                warn!(%err, path = %sock_path.display(), "chmod 0600 audio verify socket failed");
            }
        }
        info!(path = %sock_path.display(), "buttersauce-audio on-demand ECAPA+Whisper verify RPC online");
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                continue;
            };
            let asr = Arc::clone(&asr);
            let speaker_eng = Arc::clone(&speaker_eng);
            tokio::spawn(async move {
                use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
                let (r, mut w) = stream.into_split();
                let mut reader = BufReader::new(r);
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                let reply = handle_verify_rpc_line(&line, asr, speaker_eng).await;
                let mut out = serde_json::to_string(&reply).unwrap_or_else(|_| "{\"ok\":false}".into());
                out.push('\n');
                if let Err(err) = w.write_all(out.as_bytes()).await {
                    warn!(%err, "audio verify RPC write failed");
                }
            });
        }
    });
}

fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn handle_verify_rpc_line(
    line: &str,
    asr: Arc<AsrEngine>,
    speaker_eng: Arc<speaker::SpeakerEngine>,
) -> serde_json::Value {
    let t0 = Instant::now();
    let req: serde_json::Value = match serde_json::from_str(line.trim()) {
        Ok(v) => v,
        Err(err) => return serde_json::json!({ "ok": false, "error": format!("bad json: {err}") }),
    };
    let expected = std::env::var("BUTTERSAUCE_BUS_SECRET").unwrap_or_default();
    let provided = req.get("secret").and_then(|v| v.as_str()).unwrap_or("");
    if expected.is_empty() || !constant_time_eq_bytes(expected.as_bytes(), provided.as_bytes()) {
        return serde_json::json!({ "ok": false, "error": "unauthorized" });
    }
    let wav_b64 = req.get("wav_b64").and_then(|v| v.as_str()).unwrap_or("");
    let threshold = req
        .get("threshold")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.42)
        .clamp(0.20, 0.80) as f32;
    use base64::Engine;
    let bytes = match base64::engine::general_purpose::STANDARD.decode(wav_b64) {
        Ok(b) => b,
        Err(err) => return serde_json::json!({ "ok": false, "error": format!("bad base64: {err}") }),
    };
    let pcm = match decode_wav_to_16k_mono(&bytes) {
        Ok(p) => p,
        Err(err) => return serde_json::json!({ "ok": false, "error": err }),
    };
    let provider = if asr.gpu_online() { "CUDA (GPU)" } else { "CPU" };
    // Reject silence honestly before claiming a speaker match
    let rms = if pcm.is_empty() {
        0.0
    } else {
        let sum_sq: f64 = pcm.iter().map(|&s| {
            let f = s as f64 / 32768.0;
            f * f
        }).sum();
        (sum_sq / pcm.len() as f64).sqrt()
    };
    if rms < 0.002 || pcm.len() < 1600 {
        return serde_json::json!({
            "ok": true,
            "matched_speaker": serde_json::Value::Null,
            "speaker_status": "silence",
            "cosine_score": 0.0,
            "margin": 0.0,
            "threshold": threshold,
            "passed": false,
            "transcript": "",
            "provider": provider,
            "speaker_ms": 0,
            "asr_ms": 0,
            "latency_ms": t0.elapsed().as_millis() as u64,
        });
    }
    let join = tokio::task::spawn_blocking(move || {
        let spk = speaker_eng.identify_readonly(&pcm, threshold);
        let t_asr = Instant::now();
        let asr_res = asr.transcribe_16k_meta(&pcm);
        let asr_ms = t_asr.elapsed().as_millis() as u64;
        (spk, asr_res, asr_ms)
    })
    .await;
    match join {
        Ok((spk, asr_res, asr_ms)) => {
            let transcript = asr_res.map(|r| r.text).unwrap_or_default();
            let passed = spk.status == "verified" && spk.confidence >= threshold;
            serde_json::json!({
                "ok": true,
                "matched_speaker": spk.speaker,
                "speaker_status": spk.status,
                "cosine_score": (spk.confidence as f64 * 1000.0).round() / 1000.0,
                "margin": (spk.margin as f64 * 1000.0).round() / 1000.0,
                "threshold": threshold,
                "passed": passed,
                "transcript": transcript,
                "provider": provider,
                "speaker_ms": spk.speaker_ms,
                "asr_ms": asr_ms,
                "latency_ms": t0.elapsed().as_millis() as u64,
            })
        }
        Err(err) => serde_json::json!({ "ok": false, "error": format!("verify worker failed: {err}") }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibration_mute_auto_unmutes_after_30s_ttl() {
        let t0 = 1_700_000_000_000u64;
        let until = t0 + CALIBRATION_MUTE_TTL_MS;
        assert!(is_calibration_muted(until, t0));
        assert!(is_calibration_muted(until, t0 + 29_999));
        assert!(!is_calibration_muted(until, t0 + 30_000));
        assert!(!is_calibration_muted(0, t0));
    }

    #[test]
    fn session_file_defaults_off() {
        assert!(!session_on_from_json(""));
        assert!(!session_on_from_json("{}"));
        assert!(!session_on_from_json("{\"on\":false}"));
        assert!(session_on_from_json("{\"on\":true}"));
    }
}
