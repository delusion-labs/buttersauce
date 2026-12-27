//! Real-time 16 kHz DSP acoustic analyzer: separates near-field human speech
//! at the desk mic from far-field room/TV/speaker bleed before Whisper runs.

#[derive(Debug, Clone, Copy)]
pub struct AcousticFeatures {
    pub snr_db: f32,
    /// Composite score in [0.0, 1.0]: higher = crisp near-field desk speech.
    pub near_field_score: f32,
}

/// Analyze 16 kHz mono PCM in < 1 ms using frame-level DSP statistics.
pub fn analyze_pcm_16k(pcm: &[i16]) -> AcousticFeatures {
    if pcm.len() < 1024 {
        return AcousticFeatures {
            snr_db: 0.0,
            near_field_score: 0.0,
        };
    }

    let mut frame_rms: Vec<f64> = Vec::with_capacity(pcm.len() / 512 + 1);
    let mut total_energy = 0.0f64;
    let mut hf_energy = 0.0f64;
    let mut peak = 0.0f64;

    for frame in pcm.as_chunks::<512>().0 {
        let mut sum_sq = 0.0f64;
        let mut diff_sq = 0.0f64;
        let mut prev = f64::from(frame[0]) / 32768.0;
        for &s in frame {
            let x = f64::from(s) / 32768.0;
            let ax = x.abs();
            if ax > peak {
                peak = ax;
            }
            sum_sq += x * x;
            let d = x - prev;
            diff_sq += d * d;
            prev = x;
        }
        total_energy += sum_sq;
        hf_energy += diff_sq;
        frame_rms.push((sum_sq / 512.0).sqrt());
    }

    if frame_rms.len() < 3 {
        return AcousticFeatures {
            snr_db: 12.0,
            near_field_score: 0.5,
        };
    }

    let overall_rms = (total_energy / (frame_rms.len() * 512) as f64)
        .sqrt()
        .max(1e-6);
    let crest_factor = (peak / overall_rms) as f32;
    let hf_presence_ratio = if total_energy > 1e-9 {
        (hf_energy / (total_energy * 2.0)).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };

    frame_rms.sort_by(|a, b| a.total_cmp(b));
    let n = frame_rms.len();
    let p10 = frame_rms[n / 10].max(1e-5);
    let p25 = frame_rms[n / 4].max(1e-5);
    let p90 = frame_rms[(n * 9) / 10].max(p10);
    let snr_db = (20.0 * (p90 / p10).log10()) as f32;
    let modulation_depth = ((p90 - p25) / p90).clamp(0.0, 1.0) as f32;

    // Normalize each physical cue into [0, 1] and fuse into near_field_score.
    let snr_norm = ((snr_db - 6.0) / 18.0).clamp(0.0, 1.0);
    let crest_norm = ((crest_factor - 2.2) / 4.5).clamp(0.0, 1.0);
    let mod_norm = ((modulation_depth - 0.20) / 0.60).clamp(0.0, 1.0);
    let hf_norm = ((hf_presence_ratio - 0.04) / 0.25).clamp(0.0, 1.0);

    let near_field_score =
        (0.40 * snr_norm + 0.25 * mod_norm + 0.20 * crest_norm + 0.15 * hf_norm).clamp(0.0, 1.0);

    AcousticFeatures {
        snr_db,
        near_field_score,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_field_modulated_speech_scores_higher_than_flat_hum() {
        let mut flat = vec![0i16; 16_000];
        for (i, s) in flat.iter_mut().enumerate() {
            let phase = 2.0 * std::f32::consts::PI * 180.0 * i as f32 / 16_000.0;
            *s = (phase.sin() * 1200.0) as i16;
        }
        let mut speech_like = vec![0i16; 16_000];
        for (i, s) in speech_like.iter_mut().enumerate() {
            // Burst of high-frequency speech-like modulation for half the clip, quiet floor for the rest.
            if (i / 1600) % 2 == 0 {
                let f1 = 2.0 * std::f32::consts::PI * 420.0 * i as f32 / 16_000.0;
                let f2 = 2.0 * std::f32::consts::PI * 2400.0 * i as f32 / 16_000.0;
                *s = ((f1.sin() * 0.6 + f2.sin() * 0.4) * 9000.0) as i16;
            } else {
                *s = 120;
            }
        }
        let ac_flat = analyze_pcm_16k(&flat);
        let ac_speech = analyze_pcm_16k(&speech_like);
        assert!(
            ac_speech.near_field_score > ac_flat.near_field_score + 0.25,
            "speech={:?} flat={:?}",
            ac_speech,
            ac_flat
        );
    }
}
