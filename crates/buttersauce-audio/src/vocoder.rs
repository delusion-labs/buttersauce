//! Studio-grade 30-band ERB Biquad Channel Vocoder for BUTTERSAUCE ("Daft Punk" robot voice).
//!
//! Design goals:
//! - Zero choppiness: continuous oscillator & filter state across sentence chunks.
//! - Multilingual clarity (en/pt/ru/it): PolyBLEP saw+pulse harmonic chord carrier
//!   modulated by cascaded RBJ bandpass envelopes, blended with high-passed unvoiced
//!   consonants (>3.6 kHz) and subtle dry formant presence so every syllable stays crisp.
//! - Zero external process latency (<2 ms per sentence at 48 kHz mono f32).

use std::f32::consts::PI;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

const SAMPLE_RATE: f32 = 48_000.0;
const NUM_BANDS: usize = 30;
const MIN_FREQ_HZ: f32 = 95.0;
const MAX_FREQ_HZ: f32 = 7_600.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum VoiceFx {
    Natural = 0,
    DaftPunk = 1,
}

impl VoiceFx {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Natural => "natural",
            Self::DaftPunk => "daftpunk",
        }
    }
}

pub fn parse_voice_fx_mode(raw: &str) -> Option<VoiceFx> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "daftpunk" | "daft_punk" | "daft-punk" | "daft" | "robot" | "vocoder" | "on" | "1" => {
            Some(VoiceFx::DaftPunk)
        }
        "natural" | "human" | "clean" | "off" | "0" => Some(VoiceFx::Natural),
        _ => None,
    }
}

fn state_file_path() -> PathBuf {
    if let Ok(root) = std::env::var("BUTTERSAUCE_ROOT").or_else(|_| std::env::var("BUTTERSAUCE_REPO")) {
        let trimmed = root.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("data/voice_fx.state");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("buttersauce/data/voice_fx.state");
        }
    }
    PathBuf::from("data/voice_fx.state")
}

static VOICE_FX_ATOM: OnceLock<AtomicU8> = OnceLock::new();

fn voice_fx_atom() -> &'static AtomicU8 {
    VOICE_FX_ATOM.get_or_init(|| {
        let initial = std::fs::read_to_string(state_file_path())
            .ok()
            .and_then(|s| parse_voice_fx_mode(&s))
            .or_else(|| {
                std::env::var("BUTTERSAUCE_VOICE_FX")
                    .ok()
                    .and_then(|s| parse_voice_fx_mode(&s))
            })
            .unwrap_or(VoiceFx::DaftPunk);
        AtomicU8::new(initial as u8)
    })
}

pub fn current_voice_fx() -> VoiceFx {
    if voice_fx_atom().load(Ordering::Acquire) == VoiceFx::Natural as u8 {
        VoiceFx::Natural
    } else {
        VoiceFx::DaftPunk
    }
}

pub fn set_voice_fx(mode: VoiceFx) {
    voice_fx_atom().store(mode as u8, Ordering::Release);
    let path = state_file_path();
    if let Some(parent) = path.parent() {
        drop(std::fs::create_dir_all(parent));
    }
    drop(std::fs::write(&path, mode.as_str()));
}

/// Apply active voice FX in-place on 48 kHz mono float PCM.
pub fn apply_voice_fx_48k(samples: &mut [f32]) {
    if samples.is_empty() || current_voice_fx() == VoiceFx::Natural {
        return;
    }
    static VOCODER: OnceLock<Mutex<DaftPunkVocoder>> = OnceLock::new();
    let lock = VOCODER.get_or_init(|| Mutex::new(DaftPunkVocoder::new(SAMPLE_RATE)));
    if let Ok(mut v) = lock.lock() {
        v.process(samples);
    }
}

/// Smooth raised-cosine edge ramp (duration_ms at sample_rate) to prevent boundary clicks.
pub fn apply_edge_ramp(samples: &mut [f32], fade_in: bool, fade_out: bool, sample_rate: u32) {
    let ramp = ((sample_rate as usize) * 6 / 1000).min(samples.len() / 2);
    if ramp == 0 {
        return;
    }
    if fade_in {
        for (i, s) in samples.iter_mut().take(ramp).enumerate() {
            let phase = (i as f32) / (ramp as f32);
            let gain = 0.5 * (1.0 - (PI * phase).cos());
            *s *= gain;
        }
    }
    if fade_out {
        let len = samples.len();
        for i in 0..ramp {
            let phase = (i as f32) / (ramp as f32);
            let gain = 0.5 * (1.0 + (PI * phase).cos());
            samples[len - ramp + i] *= gain;
        }
    }
}

#[derive(Clone, Copy)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Biquad {
    fn bandpass(fs: f32, freq: f32, q: f32) -> Self {
        let w0 = 2.0 * PI * (freq / fs).clamp(0.001, 0.45);
        let alpha = w0.sin() / (2.0 * q.max(0.5));
        let cos_w0 = w0.cos();
        let a0 = 1.0 + alpha;
        Self {
            b0: alpha / a0,
            b1: 0.0,
            b2: -alpha / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    fn highpass(fs: f32, freq: f32, q: f32) -> Self {
        let w0 = 2.0 * PI * (freq / fs).clamp(0.001, 0.45);
        let alpha = w0.sin() / (2.0 * q.max(0.5));
        let cos_w0 = w0.cos();
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 + cos_w0) * 0.5) / a0,
            b1: (-(1.0 + cos_w0)) / a0,
            b2: ((1.0 + cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

struct VocoderBand {
    mod_bp1: Biquad,
    mod_bp2: Biquad,
    car_bp1: Biquad,
    car_bp2: Biquad,
    env: f32,
    tilt_gain: f32,
}

impl VocoderBand {
    fn new(fs: f32, freq: f32, q: f32, tilt_gain: f32) -> Self {
        Self {
            mod_bp1: Biquad::bandpass(fs, freq, q),
            mod_bp2: Biquad::bandpass(fs, freq, q),
            car_bp1: Biquad::bandpass(fs, freq, q),
            car_bp2: Biquad::bandpass(fs, freq, q),
            env: 0.0,
            tilt_gain,
        }
    }
}

/// PolyBLEP anti-aliased sawtooth + subtle pulse blend for smooth, non-buzzy analog carrier.
#[inline]
fn poly_blep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let x = t / dt;
        x + x - x * x - 1.0
    } else if t > 1.0 - dt {
        let x = (t - 1.0) / dt;
        x * x + x + x + 1.0
    } else {
        0.0
    }
}

struct DaftPunkVocoder {
    fs: f32,
    bands: Vec<VocoderBand>,
    dc_x1: f32,
    dc_y1: f32,
    sib_hp: Biquad,
    formant_bp: Biquad,
    phases: [f32; 6],
    carrier_freqs: [f32; 6],
    carrier_gains: [f32; 6],
    attack_coeff: f32,
    release_coeff: f32,
    pitch_bend_smooth: f32,
    pitch_buf: Vec<f32>,
    pitch_idx: usize,
}

impl DaftPunkVocoder {
    fn new(fs: f32) -> Self {
        let mut bands = Vec::with_capacity(NUM_BANDS);
        let ratio = (MAX_FREQ_HZ / MIN_FREQ_HZ).powf(1.0 / ((NUM_BANDS - 1) as f32));
        for i in 0..NUM_BANDS {
            let freq = MIN_FREQ_HZ * ratio.powi(i as i32);
            let frac = (i as f32) / ((NUM_BANDS - 1) as f32);
            // Boost speech presence zone (1.2 kHz - 5.2 kHz) cleanly for consonant articulation.
            let tilt_gain = 0.85 + 1.15 * frac + 0.35 * (-(frac - 0.68).powi(2) / 0.06).exp();
            bands.push(VocoderBand::new(fs, freq, 4.6, tilt_gain));
        }
        // Classic Daft Punk D-minor / A-minor rich analog chord stack (continuous phase).
        let carrier_freqs = [
            73.42,  // D2 fundamental warmth
            110.00, // A2 fifth anchor
            146.83, // D3 main octave
            147.38, // D3 slight analog detune (+0.55 Hz shimmer)
            174.61, // F3 harmonic color
            220.45, // A3 upper octave shimmer
        ];
        let carrier_gains = [0.22, 0.24, 0.26, 0.16, 0.09, 0.14];
        Self {
            fs,
            bands,
            dc_x1: 0.0,
            dc_y1: 0.0,
            sib_hp: Biquad::highpass(fs, 3_600.0, 0.707),
            formant_bp: Biquad::bandpass(fs, 1_900.0, 1.1),
            phases: [0.0, 0.17, 0.33, 0.51, 0.69, 0.83],
            carrier_freqs,
            carrier_gains,
            attack_coeff: 1.0 - (-1.0 / (0.0028 * fs)).exp(),
            release_coeff: 1.0 - (-1.0 / (0.022 * fs)).exp(),
            pitch_bend_smooth: 1.0,
            pitch_buf: vec![0.0; 512],
            pitch_idx: 0,
        }
    }

    fn update_pitch_bend(&mut self) {
        // Lightweight coarse pitch modulation from buffered voiced audio:
        // gives natural rising/falling robotic inflection instead of a flat deadpan drone.
        let n = self.pitch_buf.len();
        let energy: f32 = self.pitch_buf.iter().map(|s| s * s).sum::<f32>() / (n as f32);
        if energy < 0.0004 {
            self.pitch_bend_smooth = self.pitch_bend_smooth * 0.96 + 0.04;
            return;
        }
        // Autocorrelation across 85..240 Hz at 48 kHz -> lag 200..564? With 512 buffer, use 190..380 (~126..252 Hz).
        let mut best_lag = 0usize;
        let mut best_corr = 0.0f32;
        for lag in (180..360).step_by(4) {
            let mut acc = 0.0f32;
            let count = n - lag;
            for i in 0..count {
                acc += self.pitch_buf[i] * self.pitch_buf[i + lag];
            }
            let norm = acc / (count as f32);
            if norm > best_corr {
                best_corr = norm;
                best_lag = lag;
            }
        }
        if best_lag > 0 && best_corr > energy * 0.35 {
            let detected_hz = self.fs / (best_lag as f32);
            // Subtle ±6% harmonic bend tracking speaker inflection smoothly.
            let target_bend = (detected_hz / 155.0).sqrt().clamp(0.94, 1.07);
            self.pitch_bend_smooth = self.pitch_bend_smooth * 0.90 + target_bend * 0.10;
        } else {
            self.pitch_bend_smooth = self.pitch_bend_smooth * 0.96 + 0.04;
        }
    }

    #[inline]
    fn next_carrier(&mut self) -> f32 {
        let mut sum = 0.0f32;
        let bend = self.pitch_bend_smooth;
        for idx in 0..6 {
            let freq = self.carrier_freqs[idx] * bend;
            let dt = (freq / self.fs).clamp(0.0001, 0.25);
            let mut ph = self.phases[idx] + dt;
            if ph >= 1.0 {
                ph -= 1.0;
            }
            self.phases[idx] = ph;
            // Anti-aliased PolyBLEP sawtooth blended with warm sub-square pulse
            let mut saw = 2.0 * ph - 1.0;
            saw -= poly_blep(ph, dt);
            let pulse = if ph < 0.36 { 0.8 } else { -0.8 };
            sum += (0.72 * saw + 0.28 * pulse) * self.carrier_gains[idx];
        }
        sum * 0.95
    }

    fn process(&mut self, samples: &mut [f32]) {
        if samples.is_empty() {
            return;
        }
        let in_energy: f32 =
            (samples.iter().map(|s| s * s).sum::<f32>() / (samples.len() as f32)).sqrt();

        for s in samples.iter_mut() {
            let dry_raw = *s;
            // DC block (45 Hz)
            let dry = dry_raw - self.dc_x1 + 0.994 * self.dc_y1;
            self.dc_x1 = dry_raw;
            self.dc_y1 = dry;

            self.pitch_buf[self.pitch_idx] = dry;
            self.pitch_idx += 1;
            if self.pitch_idx >= self.pitch_buf.len() {
                self.pitch_idx = 0;
                self.update_pitch_bend();
            }

            let carrier = self.next_carrier();
            let mut vocoded = 0.0f32;

            for b in &mut self.bands {
                let m1 = b.mod_bp1.tick(dry);
                let m2 = b.mod_bp2.tick(m1);
                let inst = m2.abs();
                let coeff = if inst > b.env {
                    self.attack_coeff
                } else {
                    self.release_coeff
                };
                b.env += coeff * (inst - b.env);

                let c1 = b.car_bp1.tick(carrier);
                let c2 = b.car_bp2.tick(c1);
                // Soft gate tiny idle carrier bleed below -58 dB
                let gate = if b.env > 0.0012 { b.env } else { 0.0 };
                vocoded += c2 * gate * b.tilt_gain;
            }

            // Crisp unvoiced consonants (s/t/k/f/sh) + subtle formant presence lock intelligibility.
            let sib = self.sib_hp.tick(dry);
            let form = self.formant_bp.tick(dry);
            let mixed = vocoded * 3.8 + sib * 0.44 + form * 0.14;

            // Gentle analog saturation without harsh clipping
            *s = (mixed * 1.15).tanh() * 0.92;
        }

        // Match output loudness cleanly to natural TTS chunk loudness without pumping.
        let out_energy: f32 =
            (samples.iter().map(|s| s * s).sum::<f32>() / (samples.len() as f32)).sqrt();
        if in_energy > 0.005 && out_energy > 0.002 {
            let gain = (in_energy / out_energy * 1.08).clamp(0.45, 2.2);
            for s in samples.iter_mut() {
                *s = (*s * gain).clamp(-0.92, 0.92);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{apply_edge_ramp, apply_voice_fx_48k, parse_voice_fx_mode, set_voice_fx, VoiceFx};
    use std::f32::consts::PI;

    #[test]
    fn voice_fx_parser_handles_aliases() {
        assert_eq!(parse_voice_fx_mode("daftpunk"), Some(VoiceFx::DaftPunk));
        assert_eq!(parse_voice_fx_mode("robot"), Some(VoiceFx::DaftPunk));
        assert_eq!(parse_voice_fx_mode("natural"), Some(VoiceFx::Natural));
        assert_eq!(parse_voice_fx_mode("off"), Some(VoiceFx::Natural));
        assert_eq!(parse_voice_fx_mode("unknown"), None);
    }

    #[test]
    fn vocoder_transforms_speech_cleanly_without_clipping_or_silence() {
        let prev = super::current_voice_fx();
        set_voice_fx(VoiceFx::DaftPunk);

        // Generate 0.5s synthetic formant-modulated vowel at 48 kHz
        let n = 24_000;
        let mut pcm: Vec<f32> = (0..n)
            .map(|i| {
                let t = (i as f32) / 48_000.0;
                0.28 * (2.0 * PI * 140.0 * t).sin()
                    + 0.16 * (2.0 * PI * 520.0 * t).sin()
                    + 0.09 * (2.0 * PI * 1_900.0 * t).sin()
            })
            .collect();
        apply_voice_fx_48k(&mut pcm);
        apply_edge_ramp(&mut pcm, true, true, 48_000);

        let peak = pcm.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        let rms = (pcm.iter().map(|s| s * s).sum::<f32>() / (n as f32)).sqrt();
        assert!(peak <= 0.93, "vocoder peak exceeded safe ceiling: {peak}");
        assert!(
            rms > 0.05,
            "vocoder output collapsed to near-silence: {rms}"
        );
        assert!(pcm[0].abs() < 1e-4 && pcm[n - 1].abs() < 1e-2);
        assert!(pcm.iter().all(|s| s.is_finite()));

        set_voice_fx(prev);
    }
}
