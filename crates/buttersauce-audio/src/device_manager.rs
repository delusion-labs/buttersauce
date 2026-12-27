//! PipeWire device following, WebRTC echo cancellation, and routed audio self-test.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::watch;
use tracing::{info, warn};

use crate::capture::{is_monitor_source, list_physical_sources};

const AEC_SOURCE: &str = "aiden_aec_source";
const AEC_SINK: &str = "aiden_aec_sink";

#[derive(Debug, Clone, Serialize)]
pub struct DeviceState {
    pub default_sink: Option<String>,
    pub default_source: Option<String>,
    pub master_sink: Option<String>,
    pub master_source: Option<String>,
    pub active_sink: Option<String>,
    pub active_source: Option<String>,
    pub pinned_sink: Option<String>,
    pub pinned_source: Option<String>,
    pub aec_active: bool,
    pub aec_module_id: Option<String>,
    pub status: String,
    pub reason: String,
    pub generation: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SelftestReport {
    pub status: String,
    pub reason: String,
    pub sink: Option<String>,
    pub source: Option<String>,
    pub aec_active: bool,
    pub aec_routing_verified: bool,
    pub peak_dbfs: f32,
    pub rms_dbfs: f32,
    pub latency_ms: Option<u64>,
    pub mic_heard_speaker: bool,
}

fn pactl(args: &[&str]) -> Option<String> {
    let output = buttersauce_sandbox::run("pactl", args).ok()?;
    output.success.then_some(output.stdout)
}

pub fn get_default_sink() -> Option<String> {
    let sink = pactl(&["get-default-sink"])?;
    let sink = sink.trim();
    (!sink.is_empty() && sink != "@DEFAULT_SINK@").then(|| sink.to_string())
}

pub fn get_default_source() -> Option<String> {
    let source = pactl(&["get-default-source"])?;
    let source = source.trim();
    (!source.is_empty()
        && source != "@DEFAULT_SOURCE@"
        && !is_monitor_source(source)
        && source != AEC_SOURCE)
        .then(|| source.to_string())
}

fn module_for_route(sink: &str, source: &str) -> Option<String> {
    let modules = pactl(&["list", "short", "modules"])?;
    modules.lines().find_map(|line| {
        let mut cols = line.splitn(3, char::is_whitespace);
        let id = cols.next()?.trim();
        let name = cols.next()?.trim();
        let args = cols.next().unwrap_or("");
        (name == "module-echo-cancel"
            && args.contains(&format!("sink_name={AEC_SINK}"))
            && args.contains(&format!("source_name={AEC_SOURCE}"))
            && args.contains(&format!("sink_master={sink}"))
            && args.contains(&format!("source_master={source}"))
            && args.contains("rate=48000")
            && args.contains("digital_gain_control=0"))
        .then(|| id.to_string())
    })
}

fn unload_owned_aec_modules() {
    let Some(modules) = pactl(&["list", "short", "modules"]) else {
        return;
    };
    for line in modules.lines() {
        if line.contains("module-echo-cancel")
            && line.contains(&format!("sink_name={AEC_SINK}"))
            && line.contains(&format!("source_name={AEC_SOURCE}"))
        {
            if let Some(id) = line.split_whitespace().next() {
                if let Err(err) = buttersauce_sandbox::run("pactl", &["unload-module", id]) {
                    warn!(%err, module_id = %id, "unload stale AEC module failed");
                }
            }
        }
    }
}

static DEAD_SOURCE_CACHE: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();

fn dead_cache() -> &'static Mutex<HashMap<String, Instant>> {
    DEAD_SOURCE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn invalidate_dead_source_cache() {
    if let Ok(mut guard) = dead_cache().lock() {
        guard.clear();
    }
}

fn is_cached_dead(source: &str) -> bool {
    if let Ok(mut guard) = dead_cache().lock() {
        if let Some(ts) = guard.get(source) {
            if ts.elapsed() < Duration::from_secs(10) {
                return true;
            }
            guard.remove(source);
        }
    }
    false
}

fn mark_source_dead(source: &str) {
    if let Ok(mut guard) = dead_cache().lock() {
        guard.insert(source.to_string(), Instant::now());
    }
}

/// Probe a physical source briefly (<=1000ms) to confirm PipeWire delivers live PCM bytes.
/// Returns `Some(rms_dbfs)` when PCM flows, or `None` when the device produces 0 bytes.
fn probe_source_pcm(source: &str) -> Option<f32> {
    if is_cached_dead(source) {
        return None;
    }
    let mut cap = buttersauce_sandbox::spawn(
        "pw-cat",
        &[
            "--record",
            "--target",
            source,
            "--format",
            "s16",
            "--rate",
            "16000",
            "--channels",
            "1",
            "-",
        ],
        Stdio::null(),
        Stdio::piped(),
        Stdio::null(),
    )
    .ok()?;
    let mut stdout = cap.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<i16>>(1);
    let handle = std::thread::spawn(move || {
        let mut collected = Vec::new();
        let mut buf = [0u8; 2048];
        while let Ok(n) = stdout.read(&mut buf) {
            if n == 0 {
                break;
            }
            collected.extend(
                buf[..n]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| i16::from_le_bytes(*p)),
            );
            if collected.len() >= 1024 {
                break;
            }
        }
        drop(tx.send(collected));
    });
    let samples = rx.recv_timeout(Duration::from_millis(1000)).ok();
    if let Err(err) = cap.kill() {
        tracing::debug!(%err, %source, "kill source probe");
    }
    if let Err(err) = cap.wait() {
        tracing::debug!(%err, %source, "wait source probe");
    }
    drop(handle.join());
    let samples = samples.filter(|s| s.len() > 80);
    let Some(samples) = samples else {
        mark_source_dead(source);
        return None;
    };
    let (peak_db, rms_db, _) = analyze_samples(&samples[80..]);
    if peak_db <= -90.0 {
        mark_source_dead(source);
        return None;
    }
    Some(rms_db)
}

fn source_skips_aec(source: &str) -> bool {
    let s = source.to_ascii_lowercase();
    s.contains("pipe") || s.contains("fifo") || s.starts_with("buttersauce_proof")
}

fn ensure_pipewire_aec(sink: &str, source: &str) -> Option<String> {
    if matches!(
        std::env::var("BUTTERSAUCE_AEC").ok().as_deref(),
        Some("0") | Some("off") | Some("false")
    ) {
        return None;
    }
    if source_skips_aec(source) {
        // Drop any leftover echo-cancel module so capture cannot bind buttersauce_aec_*.
        unload_owned_aec_modules();
        info!(%source, "skipping AEC for pinned pipe/fifo source");
        return None;
    }
    if let Some(id) = module_for_route(sink, source) {
        return Some(id);
    }
    unload_owned_aec_modules();
    let sink_master = format!("sink_master={sink}");
    let source_master = format!("source_master={source}");
    let args_full = [
        "load-module",
        "module-echo-cancel",
        "aec_method=webrtc",
        "aec_args=analog_gain_control=0 digital_gain_control=0 noise_suppression=1",
        &format!("source_name={AEC_SOURCE}"),
        &format!("sink_name={AEC_SINK}"),
        &source_master,
        &sink_master,
        "rate=48000",
        "channels=1",
    ];
    match buttersauce_sandbox::run("pactl", &args_full) {
        Ok(output) if output.success => {
            let id = output.stdout.trim().to_string();
            info!(%id, %sink, %source, "PipeWire WebRTC AEC (48kHz DSP) loaded");
            Some(id)
        }
        Ok(first_err) => {
            warn!(stderr = %first_err.stderr.trim(), "PipeWire WebRTC AEC 48k DSP failed; trying basic webrtc");
            match buttersauce_sandbox::run(
                "pactl",
                &[
                    "load-module",
                    "module-echo-cancel",
                    "aec_method=webrtc",
                    &format!("source_name={AEC_SOURCE}"),
                    &format!("sink_name={AEC_SINK}"),
                    &source_master,
                    &sink_master,
                    "rate=16000",
                    "channels=1",
                ],
            ) {
                Ok(output) if output.success => {
                    let id = output.stdout.trim().to_string();
                    info!(%id, %sink, %source, "PipeWire WebRTC AEC (16k fallback) loaded");
                    Some(id)
                }
                Ok(output) => {
                    warn!(stderr = %output.stderr.trim(), "PipeWire WebRTC AEC unavailable");
                    None
                }
                Err(error) => {
                    warn!(%error, "PipeWire WebRTC AEC load failed");
                    None
                }
            }
        }
        Err(error) => {
            warn!(%error, "PipeWire WebRTC AEC load failed");
            None
        }
    }
}

/// Inspect existing live PipeWire AEC route without unloading the daemon's active AEC module.
pub fn resolve_existing_or_device_state(
    pinned_sink: Option<&str>,
    pinned_source: Option<&str>,
    generation: u64,
    enable_aec: bool,
) -> DeviceState {
    if enable_aec {
        if let Some(mods) = pactl(&["list", "short", "modules"]) {
            if let Some(line) = mods.lines().find(|l| {
                l.contains("module-echo-cancel")
                    && l.contains(&format!("sink_name={AEC_SINK}"))
                    && l.contains(&format!("source_name={AEC_SOURCE}"))
            }) {
                let id = line.split_whitespace().next().map(str::to_string);
                let extract = |k: &str| -> Option<String> {
                    line.split_whitespace()
                        .find_map(|tok| tok.strip_prefix(k).map(str::to_string))
                };
                return DeviceState {
                    default_sink: get_default_sink(),
                    default_source: get_default_source(),
                    master_sink: extract("sink_master="),
                    master_source: extract("source_master="),
                    active_sink: Some(AEC_SINK.into()),
                    active_source: Some(AEC_SOURCE.into()),
                    pinned_sink: pinned_sink.map(str::to_string),
                    pinned_source: pinned_source.map(str::to_string),
                    aec_active: true,
                    aec_module_id: id,
                    status: "Ok".into(),
                    reason: "Active PipeWire WebRTC AEC session verified".into(),
                    generation,
                };
            }
        }
    }
    resolve_device_state(pinned_sink, pinned_source, generation, enable_aec)
}

pub fn resolve_device_state(
    pinned_sink: Option<&str>,
    pinned_source: Option<&str>,
    generation: u64,
    enable_aec: bool,
) -> DeviceState {
    let default_sink = get_default_sink();
    let default_source = get_default_source();
    let sinks = match pactl(&["list", "short", "sinks"]) {
        Some(s) => s,
        None => {
            warn!("pactl list short sinks returned no output during device resolution");
            String::new()
        }
    };
    let physical_sources = list_physical_sources();

    let sink = pinned_sink
        .filter(|pin| {
            sinks
                .lines()
                .any(|line| line.split_whitespace().nth(1) == Some(*pin))
        })
        .map(str::to_string)
        .or_else(|| default_sink.clone())
        .or_else(|| {
            sinks
                .lines()
                .find_map(|line| line.split_whitespace().nth(1).map(str::to_string))
        });
    let candidate_source = pinned_source
        .filter(|pin| {
            physical_sources.iter().any(|candidate| candidate == *pin) || source_skips_aec(pin)
        })
        .map(str::to_string)
        .or_else(|| {
            default_source
                .as_ref()
                .filter(|candidate| physical_sources.contains(candidate))
                .cloned()
        })
        .or_else(|| physical_sources.first().cloned());

    let mut degraded_note: Option<String> = None;
    if let Some(pin) = pinned_source {
        if candidate_source.as_deref() != Some(pin) {
            degraded_note = Some(format!(
                "pinned source {pin} missing; auto-selected candidate"
            ));
        }
    }

    // Verify selected source actually delivers PCM (if not, try remaining candidates).
    // Pipe/fifo pins are fed by the operator after capture opens; do not probe them dead.
    let mut source = candidate_source.clone();
    if let Some(ref primary) = candidate_source {
        if !source_skips_aec(primary) && probe_source_pcm(primary).is_none() {
            let mut best: Option<String> = None;
            for cand in physical_sources
                .iter()
                .filter(|c| !c.contains(".pci-"))
                .chain(physical_sources.iter().filter(|c| c.contains(".pci-")))
            {
                if cand == primary {
                    continue;
                }
                if probe_source_pcm(cand).is_some() {
                    best = Some(cand.clone());
                    break;
                }
            }
            if let Some(live_src) = best {
                warn!(
                    dead_source = %primary,
                    fallback_source = %live_src,
                    "primary source produced no PCM — auto-switched to live candidate"
                );
                degraded_note = Some(format!(
                    "source {primary} produced no PCM; auto-switched to live source {live_src} — confirm in HUD"
                ));
                source = Some(live_src);
            }
        }
    }

    let mut active_sink = sink.clone();
    let mut active_source = source.clone();
    let mut aec_module_id = None;
    if enable_aec {
        if let (Some(sink), Some(source)) = (sink.as_deref(), source.as_deref()) {
            aec_module_id = ensure_pipewire_aec(sink, source);
            if aec_module_id.is_some() {
                active_sink = Some(AEC_SINK.into());
                active_source = Some(AEC_SOURCE.into());
            }
        }
    }

    let unavailable = sink.is_none() || source.is_none();
    let aec_active = aec_module_id.is_some();
    let reason = if unavailable {
        "no usable physical sink/source".to_string()
    } else if let Some(note) = degraded_note.as_ref() {
        if aec_active {
            format!("{note}; PipeWire WebRTC AEC active")
        } else {
            format!("{note}; AEC unavailable")
        }
    } else if aec_active {
        "PipeWire WebRTC AEC routed to Buttersauce sink/source".to_string()
    } else {
        "AEC unavailable; floor echo gate remains active".to_string()
    };
    DeviceState {
        default_sink,
        default_source,
        master_sink: sink,
        master_source: source,
        active_sink,
        active_source,
        pinned_sink: pinned_sink.map(str::to_string),
        pinned_source: pinned_source.map(str::to_string),
        aec_active,
        aec_module_id,
        status: if unavailable {
            "Unavailable".into()
        } else if degraded_note.is_some() || (enable_aec && !aec_active) {
            "Degraded".into()
        } else {
            "Ok".into()
        },
        reason,
        generation,
    }
}

pub struct DeviceManager {
    state: Arc<Mutex<DeviceState>>,
    tx: watch::Sender<DeviceState>,
    pinned_sink: Arc<Mutex<Option<String>>>,
    pinned_source: Arc<Mutex<Option<String>>>,
    enable_aec: bool,
}

impl DeviceManager {
    pub fn start(
        pinned_sink: Option<String>,
        pinned_source: Option<String>,
        enable_aec: bool,
    ) -> Arc<Self> {
        let initial = resolve_device_state(
            pinned_sink.as_deref(),
            pinned_source.as_deref(),
            1,
            enable_aec,
        );
        info!(
            sink = ?initial.active_sink,
            source = ?initial.active_source,
            aec = initial.aec_active,
            status = %initial.status,
            "Audio device manager initialized"
        );
        let (tx, _) = watch::channel(initial.clone());
        let manager = Arc::new(Self {
            state: Arc::new(Mutex::new(initial)),
            tx,
            pinned_sink: Arc::new(Mutex::new(pinned_sink)),
            pinned_source: Arc::new(Mutex::new(pinned_source)),
            enable_aec,
        });
        Self::spawn_watcher(Arc::clone(&manager));
        manager
    }

    pub fn current(&self) -> DeviceState {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<DeviceState> {
        self.tx.subscribe()
    }

    pub fn set_pins(&self, sink: Option<String>, source: Option<String>) {
        *self
            .pinned_sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            sink.filter(|value| !value.trim().is_empty());
        *self
            .pinned_source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            source.filter(|value| !value.trim().is_empty());
        self.refresh();
    }

    pub fn refresh(&self) {
        let pinned_sink = self
            .pinned_sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let pinned_source = self
            .pinned_source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let previous = self.current();
        let next = resolve_device_state(
            pinned_sink.as_deref(),
            pinned_source.as_deref(),
            previous.generation.wrapping_add(1),
            self.enable_aec,
        );
        if previous.active_sink != next.active_sink
            || previous.active_source != next.active_source
            || previous.master_sink != next.master_sink
            || previous.master_source != next.master_source
            || previous.aec_module_id != next.aec_module_id
            || previous.status != next.status
        {
            info!(
                old_sink = ?previous.active_sink,
                new_sink = ?next.active_sink,
                old_source = ?previous.active_source,
                new_source = ?next.active_source,
                "Audio topology changed"
            );
            *self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = next.clone();
            if let Err(err) = self.tx.send(next) {
                tracing::debug!(%err, "audio device watch receiver dropped");
            }
        }
    }

    fn spawn_watcher(manager: Arc<Self>) {
        tokio::spawn(async move {
            loop {
                let child = buttersauce_sandbox::spawn_async(
                    "pactl",
                    &["subscribe"],
                    Stdio::null(),
                    Stdio::piped(),
                    Stdio::null(),
                )
                .await;
                let Ok(mut child) = child else {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    manager.refresh();
                    continue;
                };
                if let Some(stdout) = child.stdout.take() {
                    let mut lines = BufReader::new(stdout).lines();
                    let mut last_ev = Instant::now() - Duration::from_secs(5);
                    while let Ok(Some(line)) = lines.next_line().await {
                        // Ignore 'change' on sink/source (stream open/close/volume noise causes probe loops).
                        // React only to default server changes or real hotplug ('new' / 'remove').
                        let is_server = line.contains(" on server ");
                        let is_hotplug = (line.contains(" on sink ")
                            || line.contains(" on source "))
                            && (line.contains("'new'") || line.contains("'remove'"));
                        if (is_server || is_hotplug)
                            && !line.contains(AEC_SINK)
                            && !line.contains(AEC_SOURCE)
                        {
                            if line.contains(" on source ") {
                                invalidate_dead_source_cache();
                            }
                            if last_ev.elapsed() >= Duration::from_millis(120) {
                                tokio::time::sleep(Duration::from_millis(60)).await;
                                manager.refresh();
                                last_ev = Instant::now();
                            }
                        }
                    }
                }
                if let Err(err) = child.wait().await {
                    tracing::debug!(%err, "pactl subscribe wait error");
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        });
    }
}

pub fn run_selftest(state: &DeviceState) -> SelftestReport {
    let route_exists = state
        .active_sink
        .as_deref()
        .zip(state.active_source.as_deref())
        .is_some_and(|(sink, source)| {
            let Some(sinks) = pactl(&["list", "short", "sinks"]) else {
                warn!("pactl list short sinks unavailable during selftest");
                return false;
            };
            let Some(sources) = pactl(&["list", "short", "sources"]) else {
                warn!("pactl list short sources unavailable during selftest");
                return false;
            };
            sinks
                .lines()
                .any(|line| line.split_whitespace().nth(1) == Some(sink))
                && sources
                    .lines()
                    .any(|line| line.split_whitespace().nth(1) == Some(source))
        });
    let aec_routing_verified = state.aec_active
        && state.active_sink.as_deref() == Some(AEC_SINK)
        && state.active_source.as_deref() == Some(AEC_SOURCE)
        && state.aec_module_id.as_ref().is_some_and(|id| {
            pactl(&["list", "short", "modules"]).is_some_and(|mods| {
                mods.lines().any(|l| {
                    l.split_whitespace().next() == Some(id.as_str())
                        && l.contains("module-echo-cancel")
                        && l.contains(&format!("sink_name={AEC_SINK}"))
                        && l.contains(&format!("source_name={AEC_SOURCE}"))
                })
            })
        });

    let (samples, probe_err) = match (
        route_exists,
        state.active_sink.as_deref(),
        state.active_source.as_deref(),
    ) {
        (true, Some(sink), Some(source)) => match capture_routed_probe(sink, source) {
            Ok(s) => (s, None),
            Err(err) => (Vec::new(), Some(err)),
        },
        _ => (
            Vec::new(),
            Some("selected PipeWire route is missing".into()),
        ),
    };
    let (peak_dbfs, rms_dbfs, onset) = analyze_samples(&samples);
    let mic_heard_speaker = peak_dbfs > -52.0;
    let status = if !route_exists {
        "Unavailable"
    } else if state.status == "Degraded"
        || (state.aec_active && !aec_routing_verified)
        || samples.is_empty()
        || probe_err.is_some()
    {
        "Degraded"
    } else {
        "Ok"
    };
    let reason = if let Some(err) = probe_err {
        err
    } else if state.status == "Degraded" {
        format!("{}; routed probe verified", state.reason)
    } else if state.aec_active && !aec_routing_verified {
        "AEC module does not own the active sink/source route".into()
    } else if samples.is_empty() {
        "routed capture returned no PCM".into()
    } else if state.aec_active {
        "AEC module and playback/capture targets verified; inspect captured metrics for echo".into()
    } else {
        "AEC unavailable; routed capture verified with floor gate fallback".into()
    };

    SelftestReport {
        status: status.into(),
        reason,
        sink: state.active_sink.clone(),
        source: state.active_source.clone(),
        aec_active: state.aec_active,
        aec_routing_verified,
        peak_dbfs,
        rms_dbfs,
        latency_ms: onset.map(|index| (index as u64 * 1000) / 16_000),
        mic_heard_speaker,
    }
}

fn capture_routed_probe(sink: &str, source: &str) -> Result<Vec<i16>, String> {
    let mut capture = buttersauce_sandbox::spawn(
        "pw-cat",
        &[
            "--record",
            "--target",
            source,
            "--format",
            "s16",
            "--rate",
            "16000",
            "--channels",
            "1",
            "--latency",
            "20ms",
            "-",
        ],
        Stdio::null(),
        Stdio::piped(),
        Stdio::null(),
    )?;
    let mut stdout = capture
        .stdout
        .take()
        .ok_or_else(|| "pw-cat capture stdout unavailable".to_string())?;
    let (first_tx, first_rx) = std::sync::mpsc::sync_channel::<()>(1);
    let (post_tx, post_rx) = std::sync::mpsc::sync_channel::<()>(1);
    let post_armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let post_armed_r = Arc::clone(&post_armed);
    let reader = std::thread::spawn(move || {
        let mut samples = Vec::new();
        let mut bytes = [0u8; 2048];
        let mut signaled_first = false;
        let mut post_bytes = 0usize;
        while let Ok(n) = stdout.read(&mut bytes) {
            if n == 0 {
                break;
            }
            if !signaled_first {
                signaled_first = true;
                if let Err(err) = first_tx.try_send(()) {
                    tracing::debug!(?err, "first_tx already signaled or closed");
                }
            }
            if post_armed_r.load(std::sync::atomic::Ordering::Acquire) {
                post_bytes += n;
                if post_bytes >= 6_400 {
                    if let Err(err) = post_tx.try_send(()) {
                        tracing::debug!(?err, "post_tx already signaled or closed");
                    }
                    break;
                }
            }
            samples.extend(
                bytes[..n]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| i16::from_le_bytes(*pair)),
            );
        }
        samples
    });

    first_rx
        .recv_timeout(Duration::from_millis(2500))
        .map_err(|err| format!("capture stream delivered no initial PCM within 2.5s: {err}"))?;
    let mut playback = buttersauce_sandbox::spawn(
        "pw-cat",
        &[
            "--playback",
            "--target",
            sink,
            "--format",
            "s16",
            "--rate",
            "48000",
            "--channels",
            "1",
            "--latency",
            "40ms",
            "-",
        ],
        Stdio::piped(),
        Stdio::null(),
        Stdio::null(),
    )?;
    let mut input = playback
        .stdin
        .take()
        .ok_or_else(|| "pw-cat playback stdin unavailable".to_string())?;
    let count = 48_000 * 3 / 10;
    let tone: Vec<u8> = (0..count)
        .flat_map(|index| {
            let sample = ((2.0 * std::f32::consts::PI * 880.0 * index as f32 / 48_000.0).sin()
                * 4_000.0) as i16;
            sample.to_le_bytes()
        })
        .collect();
    input
        .write_all(&tone)
        .map_err(|error| format!("write routed probe: {error}"))?;
    drop(input);
    let status = playback
        .wait()
        .map_err(|error| format!("wait for pw-cat playback: {error}"))?;
    if !status.success() {
        if let Err(err) = capture.kill() {
            warn!(%err, "kill capture after failed playback");
        }
        if let Err(err) = capture.wait() {
            warn!(%err, "wait capture after failed playback");
        }
        drop(reader.join());
        return Err(format!("pw-cat playback exited with {status}"));
    }
    post_armed.store(true, std::sync::atomic::Ordering::Release);
    if let Err(err) = post_rx.recv_timeout(Duration::from_millis(600)) {
        tracing::debug!(?err, "post-playback capture window elapsed");
    }
    if let Err(err) = capture.kill() {
        warn!(%err, "kill capture after probe");
    }
    if let Err(err) = capture.wait() {
        warn!(%err, "wait capture after probe");
    }
    let samples = reader
        .join()
        .map_err(|_| "pw-cat capture reader panicked".to_string())?;
    Ok(samples)
}

fn analyze_samples(samples: &[i16]) -> (f32, f32, Option<usize>) {
    if samples.is_empty() {
        return (-96.0, -96.0, None);
    }
    let mut peak = 0.0f32;
    let mut sum = 0.0f64;
    let mut onset = None;
    for (index, sample) in samples.iter().enumerate() {
        let value = f32::from(*sample).abs() / 32768.0;
        peak = peak.max(value);
        sum += f64::from(value).powi(2);
        if onset.is_none() && value > 0.008 && index > 800 {
            onset = Some(index);
        }
    }
    let rms = (sum / samples.len() as f64).sqrt() as f32;
    let to_dbfs = |value: f32| {
        if value > 1e-6 {
            20.0 * value.log10()
        } else {
            -96.0
        }
    };
    (to_dbfs(peak), to_dbfs(rms), onset)
}
