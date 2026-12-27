//! Multimodal Directedness & Clarification Engine.
//! Fuses acoustic near-field score, speaker biometrics, ASR token confidence,
//! and active dialogue continuity to decide: Execute | Clarify | IgnoreAmbient.

use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectednessDecision {
    Execute,
    Clarify(String),
    IgnoreAmbient,
}

#[derive(Debug, Clone)]
pub struct DirectednessAssessment {
    pub score: f32,
    pub decision: DirectednessDecision,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct DirectednessInput<'a> {
    pub user_text: &'a str,
    pub duration_ms: u64,
    pub speaker_status: Option<&'a str>,
    pub speaker_conf: f32,
    pub detected_lang: Option<&'a str>,
    pub session_lang: Option<&'a str>,
    pub avg_token_prob: f32,
    pub min_token_prob: f32,
    pub uncertain_ratio: f32,
    pub max_no_speech_prob: f32,
    pub snr_db: f32,
    pub near_field_score: f32,
}

static LAST_DIRECTED_TURN: Mutex<Option<Instant>> = Mutex::new(None);

pub fn mark_directed_turn_now() {
    if let Ok(mut g) = LAST_DIRECTED_TURN.lock() {
        *g = Some(Instant::now());
    }
}

fn in_active_dialogue_window() -> bool {
    LAST_DIRECTED_TURN
        .lock()
        .ok()
        .and_then(|g| *g)
        .is_some_and(|t| t.elapsed() <= Duration::from_secs(20))
}

fn is_known_short_command(norm: &str) -> bool {
    matches!(
        norm.trim(),
        "ok" | "okay"
            | "yes"
            | "no"
            | "hi"
            | "hey"
            | "bye"
            | "stop"
            | "wait"
            | "si"
            | "sim"
            | "não"
            | "nao"
            | "ciao"
            | "olá"
            | "ola"
            | "да"
            | "нет"
            | "стоп"
    )
}

fn localized_clarification(lang: &str) -> String {
    match lang.to_ascii_lowercase().as_str() {
        "it" | "it-it" => "Non ho capito bene, puoi ripetere?",
        "pt" | "pt-br" | "pt-pt" => "Não entendi direito, pode repetir?",
        "ru" | "ru-ru" => "Я не расслышал, повтори, пожалуйста.",
        _ => "I didn't catch that clearly—could you repeat it?",
    }
    .to_string()
}

/// Evaluate whether an incoming mic turn is directed at BUTTERSAUCE and acoustically clear.
pub fn assess_directedness(
    input: &DirectednessInput<'_>,
    active_dialogue: bool,
) -> DirectednessAssessment {
    if input.duration_ms == 0 {
        return DirectednessAssessment {
            score: 1.0,
            decision: DirectednessDecision::Execute,
            reason: "non_mic_turn".into(),
        };
    }

    let trimmed = input.user_text.trim();
    let lower = trimmed.to_ascii_lowercase();
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    let norm: String = lower
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect();
    let short_cmd = is_known_short_command(&norm);

    let addresses_buttersauce = ["buttersauce", "eden", "jarvis"]
        .iter()
        .any(|k| lower.contains(k));
    let is_tv_outro = [
        "thanks for watching",
        "thank you for watching",
        "subscribe",
        "see you next time",
        "like and share",
    ]
    .iter()
    .any(|k| lower.contains(k));

    let verified_speaker = input.speaker_status == Some("verified") && input.speaker_conf >= 0.36;
    let strong_speaker = input.speaker_conf >= 0.48;
    let unknown_speaker = input.speaker_status == Some("unknown");

    // Weighted directedness score in [0, 1].
    let mut score = 0.0f32;
    if addresses_buttersauce {
        score += 0.50;
    }
    if verified_speaker {
        score += if strong_speaker { 0.38 } else { 0.24 };
    } else if unknown_speaker && input.speaker_conf < 0.34 {
        score -= 0.20;
    }
    score += (input.near_field_score.clamp(0.0, 1.0)) * 0.35;
    if active_dialogue {
        score += 0.15;
    }
    if is_tv_outro && !addresses_buttersauce {
        score -= 0.55;
    }
    score = score.clamp(0.0, 1.0);

    // 1. Ambient / TV / other-speaker rejection before LLM.
    if (is_tv_outro && !addresses_buttersauce)
        || (unknown_speaker && input.speaker_conf < 0.34 && !addresses_buttersauce)
        || (score < 0.32 && !addresses_buttersauce && !short_cmd)
    {
        return DirectednessAssessment {
            score,
            decision: DirectednessDecision::IgnoreAmbient,
            reason: format!(
                "ambient_drop(score={score:.2}, spk={:?}/{:.2}, nf={:.2})",
                input.speaker_status, input.speaker_conf, input.near_field_score
            ),
        };
    }

    // 2. Clarity gate: directed speech that is fragmented, muffled, or low-confidence -> Clarify.
    let last_word = norm.split_whitespace().last().unwrap_or("");
    let dangling_incomplete = matches!(
        last_word,
        "the"
            | "a"
            | "an"
            | "to"
            | "in"
            | "on"
            | "at"
            | "of"
            | "for"
            | "il"
            | "la"
            | "lo"
            | "un"
            | "una"
            | "di"
            | "da"
            | "os"
            | "as"
            | "do"
            | "em"
            | "no"
            | "na"
            | "de"
    );
    let single_non_command = words.len() == 1 && !short_cmd;
    let short_ambiguous_pronoun = input.duration_ms <= 650
        && words.len() <= 2
        && matches!(
            last_word,
            "that" | "this" | "it" | "quello" | "questo" | "isso" | "isto"
        );
    let broken_fragment = (words.len() == 1 && norm.trim().chars().count() <= 3 && !short_cmd)
        || single_non_command
        || dangling_incomplete
        || short_ambiguous_pronoun;
    let low_conf = (input.avg_token_prob > 0.0 && input.avg_token_prob < 0.42)
        || (input.uncertain_ratio >= 0.45 && input.min_token_prob < 0.25);
    let high_no_speech = input.max_no_speech_prob > 0.62;
    let noisy_short = input.snr_db < 6.0 && words.len() < 4 && !short_cmd;

    if broken_fragment || low_conf || high_no_speech || noisy_short {
        let lang = input.session_lang.or(input.detected_lang).unwrap_or("en");
        return DirectednessAssessment {
            score,
            decision: DirectednessDecision::Clarify(localized_clarification(lang)),
            reason: format!(
                "low_clarity(tok_p={:.2}, min_p={:.2}, unc={:.2}, no_sp={:.2}, snr={:.1}, frag={broken_fragment})",
                input.avg_token_prob,
                input.min_token_prob,
                input.uncertain_ratio,
                input.max_no_speech_prob,
                input.snr_db
            ),
        };
    }

    DirectednessAssessment {
        score,
        decision: DirectednessDecision::Execute,
        reason: format!(
            "directed_ok(score={score:.2}, spk={:?}/{:.2}, nf={:.2})",
            input.speaker_status, input.speaker_conf, input.near_field_score
        ),
    }
}

pub fn assess_live_directedness(input: &DirectednessInput<'_>) -> DirectednessAssessment {
    assess_directedness(input, in_active_dialogue_window())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tv_outro_and_unknown_far_field_are_ignored() {
        let res = assess_directedness(
            &DirectednessInput {
                user_text: "and we'll see you next time.",
                duration_ms: 1400,
                speaker_status: Some("unknown"),
                speaker_conf: 0.22,
                detected_lang: Some("en"),
                session_lang: None,
                avg_token_prob: 0.9,
                min_token_prob: 0.75,
                uncertain_ratio: 0.0,
                max_no_speech_prob: 0.1,
                snr_db: 9.0,
                near_field_score: 0.30,
            },
            false,
        );
        assert_eq!(res.decision, DirectednessDecision::IgnoreAmbient);
    }

    #[test]
    fn verified_speaker_low_token_prob_requests_clarification() {
        let res = assess_directedness(
            &DirectednessInput {
                user_text: "Colónica Federal.",
                duration_ms: 1200,
                speaker_status: Some("verified"),
                speaker_conf: 0.52,
                detected_lang: Some("pt"),
                session_lang: Some("pt"),
                avg_token_prob: 0.34,
                min_token_prob: 0.18,
                uncertain_ratio: 0.60,
                max_no_speech_prob: 0.20,
                snr_db: 14.0,
                near_field_score: 0.72,
            },
            true,
        );
        assert!(matches!(res.decision, DirectednessDecision::Clarify(_)));
    }
}
