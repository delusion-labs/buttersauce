//! Continuous PCM capture: PipeWire via `pw-cat` (parec fallback), hardware via cpal, arecord last.

use std::io::Read;
use std::process::Stdio;

use std::sync::mpsc;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use tracing::{info, warn};

pub struct PcmChunk {
    pub samples: Vec<i16>,
    pub sample_rate: u32,
}

pub fn ear_stage_enabled() -> bool {
    matches!(
        std::env::var("BUTTERSAUCE_EAR_STAGE").ok().as_deref(),
        Some("1") | Some("true") | Some("on")
    )
}

/// duration_ms, RMS, peak, DC offset, speech-energy (frame RMS>0.02 fraction).
pub fn pcm_metrics(pcm: &[i16], sample_rate: u32) -> (u64, f32, f32, f32, f32) {
    if pcm.is_empty() || sample_rate == 0 {
        return (0, 0.0, 0.0, 0.0, 0.0);
    }
    let n = pcm.len() as f64;
    let mut sum = 0.0f64;
    let mut sumsq = 0.0f64;
    let mut peak = 0.0f32;
    for &s in pcm {
        let x = f64::from(s) / 32768.0;
        sum += x;
        sumsq += x * x;
        peak = peak.max(x.abs() as f32);
    }
    let dc = (sum / n) as f32;
    let rms = (sumsq / n).sqrt() as f32;
    let frame = (sample_rate as usize / 50).max(1);
    let mut voiced = 0usize;
    let mut frames = 0usize;
    for chunk in pcm.chunks(frame) {
        let mut e = 0.0f64;
        for &s in chunk {
            let x = f64::from(s) / 32768.0;
            e += x * x;
        }
        let fr = (e / chunk.len() as f64).sqrt();
        frames += 1;
        if fr > 0.02 {
            voiced += 1;
        }
    }
    let speech = if frames == 0 {
        0.0
    } else {
        voiced as f32 / frames as f32
    };
    let duration_ms = (pcm.len() as u64 * 1000) / u64::from(sample_rate);
    (duration_ms, rms, peak, dc, speech)
}

pub fn log_ear_stage(stage: &str, pcm: &[i16], sample_rate: u32) {
    if !ear_stage_enabled() {
        return;
    }
    let (duration_ms, rms, peak, dc, speech) = pcm_metrics(pcm, sample_rate);
    if (stage == "pw-cat" || stage == "pw-cat-chunk" || stage == "resampler") && speech < 0.05 {
        return;
    }
    info!(
        stage,
        duration_ms,
        rms,
        peak,
        dc,
        speech,
        samples = pcm.len(),
        "ear stage"
    );
}

pub struct CaptureGuard {
    _stream: Option<cpal::Stream>,
    _child: Option<std::process::Child>,
}

impl Drop for CaptureGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self._child.take() {
            drop(child.kill());
            drop(child.wait());
        }
    }
}

/// True for speaker monitors / virtual loopbacks — NEVER use these for ASR.
pub fn is_monitor_source(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains(".monitor") || n.starts_with("buttersauce_loop") || n.contains("buttersauce_loop")
}

fn is_virtual_capture_source(name: &str) -> bool {
    let name = name.to_lowercase();
    is_monitor_source(&name) || name.starts_with("buttersauce_aec_")
}

fn is_operator_pin_source(name: &str) -> bool {
    let name = name.to_lowercase();
    name.contains("pipe") || name.contains("fifo") || name.starts_with("buttersauce_proof")
}

/// Physical capture sources, excluding monitor and Buttersauce AEC loopback devices.
pub fn list_physical_sources() -> Vec<String> {
    physical_source_inventory()
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

fn physical_source_inventory() -> Vec<(String, bool)> {
    let out = match buttersauce_sandbox::run("pactl", &["list", "short", "sources"]) {
        Ok(o) if o.success => o,
        _ => return Vec::new(),
    };
    out.stdout
        .as_str()
        .lines()
        .filter_map(|line| {
            let cols: Vec<&str> = line.split_whitespace().collect();
            // PipeWire formats and rates contain spaces, so the state is the final column.
            let name = cols.get(1)?;
            if is_virtual_capture_source(name) {
                None
            } else {
                Some((
                    (*name).to_string(),
                    cols.last()
                        .is_some_and(|state| state.eq_ignore_ascii_case("running")),
                ))
            }
        })
        .collect()
}

/// True when the PipeWire echo-cancel module currently exposes `aiden_aec_source`.
fn aec_source_exists() -> bool {
    match buttersauce_sandbox::run("pactl", &["list", "short", "sources"]) {
        Ok(o) if o.success => o
            .stdout
            .lines()
            .any(|line| line.split_whitespace().nth(1) == Some("aiden_aec_source")),
        _ => false,
    }
}

fn choose_automatic_source<'a>(
    default_source: Option<&str>,
    sources: &'a [(String, bool)],
) -> Option<&'a str> {
    let default =
        default_source.and_then(|default| sources.iter().find(|(name, _)| name == default));
    default
        .filter(|(_, running)| *running)
        .or_else(|| sources.iter().find(|(_, running)| *running))
        .or(default)
        .or_else(|| sources.first())
        .map(|(name, _)| name.as_str())
}

/// Prefer a valid explicit override, then an active physical mic, then the OS default.
pub fn resolve_physical_capture(preferred: Option<&str>) -> Option<String> {
    let physical = physical_source_inventory();
    if physical.is_empty() {
        return None;
    }
    if let Some(p) = preferred.map(str::trim).filter(|s| !s.is_empty()) {
        // The device manager requests the echo-cancelled source explicitly once the
        // PipeWire AEC module is loaded. Honour it only when it is a live source.
        if p == "aiden_aec_source" && aec_source_exists() {
            return Some(p.to_string());
        }
        if is_operator_pin_source(p) {
            // Exact pin only — never fuzzy-remap onto buttersauce_aec_* leftovers.
            if let Some(resolved) = resolve_pulse_source(p)
                .filter(|s| s.eq_ignore_ascii_case(p) || !is_virtual_capture_source(s))
                .or_else(|| Some(p.to_string()))
            {
                if !is_virtual_capture_source(&resolved) || resolved.eq_ignore_ascii_case(p) {
                    return Some(resolved);
                }
            }
        }
        if is_virtual_capture_source(p) {
            warn!(requested = %p, "refusing monitor source — picking default physical mic");
        } else if let Some((hit, _)) = physical.iter().find(|(s, _)| {
            s.eq_ignore_ascii_case(p) || s.to_lowercase().contains(&p.to_lowercase())
        }) {
            return Some(hit.clone());
        } else if let Some(resolved) =
            resolve_pulse_source(p).filter(|s| !is_virtual_capture_source(s))
        {
            return Some(resolved);
        } else {
            warn!(requested = %p, "pinned audio device missing — auto-selecting a physical mic");
        }
    }
    let default = crate::device_manager::get_default_source();
    choose_automatic_source(default.as_deref(), &physical).map(str::to_string)
}

fn ensure_source_unmuted_and_sane_gain(source: &str) {
    if let Err(err) = buttersauce_sandbox::run("pactl", &["set-source-mute", source, "0"]) {
        warn!(%err, %source, "pactl unmute failed");
    }
    let vol_out = match buttersauce_sandbox::run("pactl", &["get-source-volume", source]) {
        Ok(o) => o.stdout.lines().next().unwrap_or("").trim().to_string(),
        Err(err) => {
            warn!(%err, %source, "pactl get-source-volume failed");
            String::new()
        }
    };
    let pct = vol_out
        .split('%')
        .next()
        .and_then(|prefix| prefix.split_whitespace().last())
        .and_then(|num| num.parse::<u32>().ok());
    // Avoid driving USB mics with low Base Volume (e.g. BRIO 13% = 0dB) to 100% (+54dB clipping);
    // only boost if current gain is below 25%.
    if let Some(p) = pct {
        if p < 25 {
            if let Err(err) = buttersauce_sandbox::run("pactl", &["set-source-volume", source, "50%"]) {
                warn!(%err, %source, "pactl gain boost failed");
            }
        }
    }
    let mute = match buttersauce_sandbox::run("pactl", &["get-source-mute", source]) {
        Ok(o) => o.stdout.trim().to_string(),
        Err(err) => {
            warn!(%err, %source, "pactl get-source-mute failed");
            "unknown".to_string()
        }
    };
    let vol = match buttersauce_sandbox::run("pactl", &["get-source-volume", source]) {
        Ok(o) => o.stdout.lines().next().unwrap_or("").trim().to_string(),
        Err(err) => {
            warn!(%err, %source, "pactl get-source-volume post-check failed");
            "unknown".to_string()
        }
    };
    info!(source = %source, %mute, %vol, "physical mic unmuted & gain verified");
}

/// Start capture; returns channel of ~30ms PCM chunks (mono i16 @ 16 kHz preferred).
pub fn start_capture(
    device_hint: Option<&str>,
) -> Result<(mpsc::Receiver<PcmChunk>, CaptureGuard), String> {
    let hint = resolve_physical_capture(device_hint).ok_or_else(|| {
        "no physical mic source (pactl list short sources | grep -v .monitor)".to_string()
    })?;
    // Resolution already rejects AEC unless explicitly requested and live; only true
    // speaker monitors / loopbacks are refused here.
    if is_monitor_source(&hint) {
        return Err(format!("refusing monitor capture device {hint}"));
    }
    ensure_source_unmuted_and_sane_gain(&hint);
    info!(source = %hint, "physical mic capture");

    // 1) PipeWire/Pulse source via pw-cat (USB mics show up here).
    if let Some(src) = resolve_pulse_source(&hint).or_else(|| Some(hint.clone())) {
        if !is_monitor_source(&src) {
            match start_pw_cat(&src) {
                Ok(v) => return Ok(v),
                Err(e) => warn!(error = %e, source = %src, "pw-cat failed"),
            }
            match start_parec(&src) {
                Ok(v) => return Ok(v),
                Err(e) => warn!(error = %e, source = %src, "parec failed"),
            }
        }
    }

    // 2) cpal/ALSA hardware (USB mics, etc.) — still never monitors
    match start_cpal(Some(&hint)) {
        Ok(v) => return Ok(v),
        Err(e) => warn!(error = %e, "cpal failed"),
    }

    // 3) arecord default (never pass Pulse names to arecord)
    start_arecord(None)
}

/// Match `pactl` Name or Description (case-insensitive contains).
pub fn resolve_pulse_source(hint: &str) -> Option<String> {
    let out = buttersauce_sandbox::run("pactl", &["list", "sources"]).ok()?;
    if !out.success {
        return None;
    }
    let text = out.stdout.as_str();
    let hint_l = hint.to_lowercase();
    // Exact Name: match first — fuzzy "contains buttersauce" must not remap
    // buttersauce_proof_pipe onto a leftover aiden_aec_source.
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("Name:") {
            let n = rest.trim();
            if n.eq_ignore_ascii_case(hint) {
                return Some(n.to_string());
            }
        }
    }
    let mut name: Option<String> = None;
    let mut desc = String::new();
    let mut best: Option<String> = None;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("Source #") {
            name = None;
            desc.clear();
        } else if let Some(rest) = t.strip_prefix("Name:") {
            name = Some(rest.trim().to_string());
        } else if let Some(rest) = t.strip_prefix("Description:") {
            desc = rest.trim().to_string();
            if let Some(n) = &name {
                let n_l = n.to_lowercase();
                let d_l = desc.to_lowercase();
                if n_l.contains(&hint_l) || d_l.contains(&hint_l) {
                    best = Some(n.clone());
                    break;
                }
            }
        }
    }
    if best.is_none() {
        for line in text.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("Name:") {
                let n = rest.trim();
                let n_l = n.to_lowercase();
                if n_l.contains(&hint_l) {
                    return Some(n.to_string());
                }
            }
        }
    }
    best
}

fn spawn_raw_pcm_reader(
    mut child: std::process::Child,
    rate: u32,
    backend: &str,
    source: &str,
) -> Result<(mpsc::Receiver<PcmChunk>, CaptureGuard), String> {
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("{backend} stdout"))?;
    // Prove the pipe actually delivers PCM (parec on PipeWire null sinks often hangs open with 0 bytes).
    let probe_len = (rate as usize / 50) * 2; // ~20ms
    let (ptx, prx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut stdout = stdout;
        let mut buf = vec![0u8; probe_len];
        let n = stdout.read(&mut buf).unwrap_or(0);
        drop(ptx.send((stdout, buf, n)));
    });
    let (mut stdout, probe, n) = prx.recv_timeout(Duration::from_millis(800)).map_err(|_| {
        drop(child.kill());
        drop(child.wait());
        format!("{backend} produced no PCM within 800ms")
    })?;
    if n == 0 {
        drop(child.kill());
        drop(child.wait());
        return Err(format!("{backend} produced empty PCM"));
    }

    let (tx, rx) = mpsc::channel();
    // Push probe samples first so VAD sees energy immediately when present.
    {
        let mut samples = Vec::with_capacity(n / 2);
        for c in probe[..n].as_chunks::<2>().0 {
            samples.push(i16::from_le_bytes(*c));
        }
        drop(tx.send(PcmChunk {
            samples,
            sample_rate: rate,
        }));
    }
    std::thread::spawn(move || {
        let mut buf = vec![0u8; (rate as usize / 30) * 2];
        while stdout.read_exact(&mut buf).is_ok() {
            let mut samples = Vec::with_capacity(buf.len() / 2);
            for c in buf.as_chunks::<2>().0 {
                samples.push(i16::from_le_bytes(*c));
            }
            log_ear_stage("pw-cat", &samples, rate);
            if tx
                .send(PcmChunk {
                    samples,
                    sample_rate: rate,
                })
                .is_err()
            {
                break;
            }
        }
    });
    if let Ok(Some(status)) = child.try_wait() {
        return Err(format!("{backend} exited early: {status}"));
    }
    info!(%source, rate, %backend, "pulse capture");
    Ok((
        rx,
        CaptureGuard {
            _stream: None,
            _child: Some(child),
        },
    ))
}

fn start_pw_cat(source: &str) -> Result<(mpsc::Receiver<PcmChunk>, CaptureGuard), String> {
    let rate: u32 = 16_000;
    let rate_s = rate.to_string();
    let child = buttersauce_sandbox::spawn(
        "pw-cat",
        &[
            "--record",
            "--target",
            source,
            "--format",
            "s16",
            "--rate",
            &rate_s,
            "--channels",
            "1",
            "--latency",
            "30ms",
            "-",
        ],
        Stdio::null(),
        Stdio::piped(),
        Stdio::null(),
    )
    .map_err(|e| format!("spawn pw-cat: {e}"))?;
    spawn_raw_pcm_reader(child, rate, "pw-cat", source)
}

fn start_parec(source: &str) -> Result<(mpsc::Receiver<PcmChunk>, CaptureGuard), String> {
    let rate: u32 = 16_000;
    let rate_s = rate.to_string();
    let child = buttersauce_sandbox::spawn(
        "parec",
        &[
            "--device",
            source,
            "--format=s16le",
            "--rate",
            &rate_s,
            "--channels=1",
            "--latency-msec=30",
            "--raw",
        ],
        Stdio::null(),
        Stdio::piped(),
        Stdio::null(),
    )
    .map_err(|e| format!("spawn parec: {e}"))?;
    spawn_raw_pcm_reader(child, rate, "parec", source)
}

fn start_cpal(
    device_hint: Option<&str>,
) -> Result<(mpsc::Receiver<PcmChunk>, CaptureGuard), String> {
    let host = cpal::default_host();
    let device = if let Some(hint) = device_hint {
        // Skip pulse-style names — ALSA cpal will never match them
        if hint.contains(".monitor") || hint.starts_with("buttersauce_loop") {
            return Err(format!("cpal/ALSA cannot open pulse source {hint}"));
        }
        let hint_l = hint.to_lowercase();
        host.input_devices()
            .map_err(|e| e.to_string())?
            .find(|d| {
                d.name()
                    .map(|n| n.to_lowercase().contains(&hint_l))
                    .unwrap_or(false)
            })
            .ok_or_else(|| format!("no cpal input matching {hint}"))?
    } else {
        host.default_input_device()
            .ok_or_else(|| "no default input".to_string())?
    };
    let name = device.name().unwrap_or_else(|_| "?".into());
    let config = device.default_input_config().map_err(|e| e.to_string())?;
    let sample_rate = config.sample_rate().0;
    let channels = config.channels() as usize;
    info!(%name, sample_rate, channels, "cpal input");

    let (tx, rx) = mpsc::channel::<PcmChunk>();
    let err_fn = |e| warn!(error = %e, "cpal stream error");
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => {
            let mut buf: Vec<i16> = Vec::new();
            let target = (sample_rate as usize / 30).max(256);
            device
                .build_input_stream(
                    &config.into(),
                    move |data: &[f32], _| {
                        for frame in data.chunks(channels) {
                            let mono = frame.iter().sum::<f32>() / channels as f32;
                            buf.push((mono.clamp(-1.0, 1.0) * 32767.0) as i16);
                        }
                        while buf.len() >= target {
                            let chunk: Vec<i16> = buf.drain(..target).collect();
                            drop(tx.send(PcmChunk {
                                samples: chunk,
                                sample_rate,
                            }));
                        }
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| e.to_string())?
        }
        cpal::SampleFormat::I16 => {
            let mut buf: Vec<i16> = Vec::new();
            let target = (sample_rate as usize / 30).max(256);
            device
                .build_input_stream(
                    &config.into(),
                    move |data: &[i16], _| {
                        for frame in data.chunks(channels) {
                            let sum: i32 = frame.iter().map(|s| i32::from(*s)).sum();
                            buf.push((sum / channels as i32) as i16);
                        }
                        while buf.len() >= target {
                            let chunk: Vec<i16> = buf.drain(..target).collect();
                            drop(tx.send(PcmChunk {
                                samples: chunk,
                                sample_rate,
                            }));
                        }
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| e.to_string())?
        }
        other => return Err(format!("unsupported sample format {other:?}")),
    };
    stream.play().map_err(|e| e.to_string())?;
    Ok((
        rx,
        CaptureGuard {
            _stream: Some(stream),
            _child: None,
        },
    ))
}

fn start_arecord(
    device_hint: Option<&str>,
) -> Result<(mpsc::Receiver<PcmChunk>, CaptureGuard), String> {
    let device = device_hint.unwrap_or("default");
    if device.contains(".monitor") || device.starts_with("buttersauce_") {
        return Err(format!("arecord cannot open pulse source {device}"));
    }
    let child = buttersauce_sandbox::spawn(
        "arecord",
        &[
            "-f", "S16_LE", "-r", "16000", "-c", "1", "-t", "raw", "-D", device,
        ],
        Stdio::null(),
        Stdio::piped(),
        Stdio::null(),
    )?;
    spawn_raw_pcm_reader(child, 16_000, "arecord", device)
}

pub fn to_16k(samples: &[i16], sample_rate: u32) -> Vec<i16> {
    if sample_rate == 16_000 {
        return samples.to_vec();
    }
    if sample_rate == 0 || samples.is_empty() {
        return Vec::new();
    }
    if sample_rate.is_multiple_of(16_000) {
        let factor = (sample_rate / 16_000) as usize;
        let out_len = samples.len() / factor;
        let mut out = Vec::with_capacity(out_len);
        for chunk in samples.chunks_exact(factor) {
            let sum: i64 = chunk.iter().map(|&s| i64::from(s)).sum();
            let avg = (sum / factor as i64).clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
            out.push(avg);
        }
        return out;
    }
    let ratio = sample_rate as f64 / 16_000.0;
    let out_len = ((samples.len() as f64) / ratio) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = (pos as usize).min(samples.len().saturating_sub(1));
        let next = (idx + 1).min(samples.len().saturating_sub(1));
        let frac = pos - idx as f64;
        let v = f64::from(samples[idx]) * (1.0 - frac) + f64::from(samples[next]) * frac;
        out.push(v.round().clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::choose_automatic_source;

    fn sources(items: &[(&str, bool)]) -> Vec<(String, bool)> {
        items
            .iter()
            .map(|(name, running)| ((*name).to_string(), *running))
            .collect()
    }

    #[test]
    fn automatic_capture_prefers_active_mic_over_suspended_default() {
        let sources = sources(&[("active-mic", true), ("os-default", false)]);
        assert_eq!(
            choose_automatic_source(Some("os-default"), &sources),
            Some("active-mic")
        );
    }

    #[test]
    fn automatic_capture_keeps_running_os_default_when_multiple_mics_are_active() {
        let sources = sources(&[("other-mic", true), ("os-default", true)]);
        assert_eq!(
            choose_automatic_source(Some("os-default"), &sources),
            Some("os-default")
        );
    }

    #[test]
    fn automatic_capture_falls_back_to_os_default_when_all_mics_are_suspended() {
        let sources = sources(&[("other-mic", false), ("os-default", false)]);
        assert_eq!(
            choose_automatic_source(Some("os-default"), &sources),
            Some("os-default")
        );
    }

    #[test]
    fn to_16k_averages_48k_to_16k_cleanly() {
        let input = vec![100_i16, 200, 300, -100, -200, -300];
        let out = super::to_16k(&input, 48_000);
        assert_eq!(out, vec![200_i16, -200]);
    }
}
