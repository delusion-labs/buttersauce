//! Semantic end-of-turn (EOT) detector for streaming ASR.
//!
//! Replaces a fixed 448–512 ms hangover with adaptive silence windows:
//! - Complete utterances endpoint at `MIN_HANGOVER_FRAMES` (8 frames = 256 ms).
//! - Incomplete / mid-clause pauses extend up to `MAX_HANGOVER_FRAMES` (22 frames = 704 ms).

pub const MIN_HANGOVER_FRAMES: u32 = 16; // 512 ms (16 * 32 ms)
pub const MAX_HANGOVER_FRAMES: u32 = 28; // 896 ms (28 * 32 ms)
pub const FIXED_SHORT_HANGOVER_FRAMES: u32 = 16; // 512 ms
pub const FIXED_LONG_HANGOVER_FRAMES: u32 = 14; // 448 ms

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EotDecision {
    /// Utterance looks syntactically complete; endpoint now.
    EndpointNow,
    /// Utterance looks mid-clause or too short; keep listening up to `MAX_HANGOVER_FRAMES`.
    WaitForContinuation,
}

fn is_dangling_tail_word(word: &str) -> bool {
    matches!(
        word,
        // English
        "a" | "an" | "the" | "to" | "in" | "on" | "at" | "of" | "for" | "with" | "from"
            | "by" | "into" | "about" | "and" | "or" | "but" | "if" | "that" | "which"
            | "who" | "is" | "are" | "was" | "were" | "will" | "can" | "could" | "should"
            | "would" | "have" | "has" | "had" | "my" | "your" | "our" | "their"
            // Italian
            | "il" | "lo" | "la" | "i" | "gli" | "le" | "un" | "uno" | "una" | "di" | "da"
            | "su" | "per" | "con" | "tra" | "fra" | "che" | "e" | "o" | "ma" | "se"
            | "del" | "della" | "dei" | "delle" | "nel" | "nella" | "sul" | "sulla"
            | "al" | "alla" | "mio" | "mia" | "tuo" | "tua"
            // Portuguese
            | "os" | "as" | "um" | "uma" | "uns" | "umas" | "de" | "do"
            | "dos" | "das" | "em" | "no" | "na" | "nos" | "nas" | "por" | "para"
            | "com" | "sem" | "ou" | "mas" | "como" | "quando" | "meu" | "minha"
            | "seu" | "sua"
    )
}

/// Decide whether `partial_text` is semantically complete enough to end the turn.
pub fn assess_semantic_eot(partial_text: Option<&str>) -> EotDecision {
    let Some(raw) = partial_text.map(str::trim).filter(|s| !s.is_empty()) else {
        return EotDecision::WaitForContinuation;
    };
    if raw.ends_with(',') || raw.ends_with('-') || raw.ends_with("...") || raw.ends_with('…') {
        return EotDecision::WaitForContinuation;
    }
    let has_terminal_punct = raw.ends_with('.') || raw.ends_with('?') || raw.ends_with('!');
    let last_token = raw
        .split_whitespace()
        .last()
        .unwrap_or("")
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    if is_dangling_tail_word(&last_token) {
        return EotDecision::WaitForContinuation;
    }
    let word_count = raw.split_whitespace().count();
    if has_terminal_punct || word_count >= 4 {
        EotDecision::EndpointNow
    } else {
        EotDecision::WaitForContinuation
    }
}

/// Compute target hangover frame budget for the current turn state.
pub fn target_hangover_frames(silence_run: u32, partial_text: Option<&str>) -> u32 {
    if silence_run < MIN_HANGOVER_FRAMES {
        return MIN_HANGOVER_FRAMES;
    }
    match assess_semantic_eot(partial_text) {
        EotDecision::EndpointNow => MIN_HANGOVER_FRAMES,
        EotDecision::WaitForContinuation => MAX_HANGOVER_FRAMES,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_sentence_endpoints_fast() {
        assert_eq!(
            assess_semantic_eot(Some("Check my live system CPU and GPU usage.")),
            EotDecision::EndpointNow
        );
        assert_eq!(
            target_hangover_frames(MIN_HANGOVER_FRAMES, Some("Check my live system CPU usage")),
            MIN_HANGOVER_FRAMES
        );
    }

    #[test]
    fn dangling_clause_extends_hangover() {
        assert_eq!(
            assess_semantic_eot(Some("Check the")),
            EotDecision::WaitForContinuation
        );
        assert_eq!(
            assess_semantic_eot(Some("Apri il file di")),
            EotDecision::WaitForContinuation
        );
        assert_eq!(
            assess_semantic_eot(Some("Verifica os arquivos na")),
            EotDecision::WaitForContinuation
        );
        assert_eq!(
            target_hangover_frames(MIN_HANGOVER_FRAMES, Some("Check the")),
            MAX_HANGOVER_FRAMES
        );
    }
}
