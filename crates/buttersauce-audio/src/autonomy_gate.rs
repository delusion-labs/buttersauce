//! End-to-end 5-Mode Autonomy Gate for `buttersauce-audio` (R-02.5b).
//!
//! Reads the persisted `<BUTTERSAUCE_DATA_DIR>/autonomy_state.json` maintained by `buttersauce-hive`
//! and fails safe to `Standby` whenever `buttersauce-hive`'s heartbeat is stale or unreadable.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AudioAutonomyMode {
    Standby,
    Observer,
    #[default]
    AskFirst,
    Interactive,
    Proactive,
}

impl AudioAutonomyMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "standby" => Self::Standby,
            "observer" => Self::Observer,
            "interactive" => Self::Interactive,
            "proactive" => Self::Proactive,
            _ => Self::AskFirst,
        }
    }
}

pub fn autonomy_state_path() -> PathBuf {
    if let Ok(dir) = std::env::var("BUTTERSAUCE_DATA_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("autonomy_state.json");
        }
    }
    if let Ok(root) = std::env::var("BUTTERSAUCE_ROOT") {
        let trimmed = root.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("data").join("autonomy_state.json");
        }
    }
    PathBuf::from("data/autonomy_state.json")
}

pub fn read_mode_from_path(path: &Path) -> AudioAutonomyMode {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return AudioAutonomyMode::AskFirst;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return AudioAutonomyMode::AskFirst;
    };
    val.get("mode")
        .and_then(|v| v.as_str())
        .map(AudioAutonomyMode::parse)
        .unwrap_or(AudioAutonomyMode::AskFirst)
}

pub fn current_mode(heartbeat_fresh: bool) -> AudioAutonomyMode {
    if !heartbeat_fresh {
        return AudioAutonomyMode::Standby;
    }
    read_mode_from_path(&autonomy_state_path())
}

/// Whether the physical mic pipeline should actively capture and run ASR.
pub fn should_capture_mic(mode: AudioAutonomyMode, heartbeat_fresh: bool) -> bool {
    heartbeat_fresh && mode != AudioAutonomyMode::Standby
}

/// Whether `buttersauce-audio` may play spoken TTS.
/// - `Standby` & `Observer`: NEVER speak (zero interruptions).
/// - `AskFirst`: ONLY speak when replying to an explicit user/accepted turn (`explicit_reply=true`).
/// - `Interactive` & `Proactive`: allowed when heartbeat is fresh.
pub fn should_speak_tts(
    mode: AudioAutonomyMode,
    heartbeat_fresh: bool,
    explicit_reply: bool,
) -> bool {
    if !heartbeat_fresh {
        return false;
    }
    match mode {
        AudioAutonomyMode::Standby | AudioAutonomyMode::Observer => false,
        AudioAutonomyMode::AskFirst => explicit_reply,
        AudioAutonomyMode::Interactive | AudioAutonomyMode::Proactive => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autonomy_gate_enforces_standby_observer_ask_first_and_stale_failsafe() {
        // Stale heartbeat always fails safe to Standby + zero capture + zero TTS
        assert_eq!(current_mode(false), AudioAutonomyMode::Standby);
        assert!(!should_capture_mic(AudioAutonomyMode::Interactive, false));
        assert!(!should_speak_tts(AudioAutonomyMode::Interactive, false, true));

        // Standby: no mic, no TTS
        assert!(!should_capture_mic(AudioAutonomyMode::Standby, true));
        assert!(!should_speak_tts(AudioAutonomyMode::Standby, true, true));

        // Observer: captures silently, NEVER speaks
        assert!(should_capture_mic(AudioAutonomyMode::Observer, true));
        assert!(!should_speak_tts(AudioAutonomyMode::Observer, true, false));
        assert!(!should_speak_tts(AudioAutonomyMode::Observer, true, true));

        // Ask-First: captures, blocks unsolicited TTS, allows explicit accepted reply
        assert!(should_capture_mic(AudioAutonomyMode::AskFirst, true));
        assert!(!should_speak_tts(AudioAutonomyMode::AskFirst, true, false));
        assert!(should_speak_tts(AudioAutonomyMode::AskFirst, true, true));

        // Interactive & Proactive: capture + TTS allowed when fresh
        assert!(should_speak_tts(AudioAutonomyMode::Interactive, true, true));
        assert!(should_speak_tts(AudioAutonomyMode::Proactive, true, false));
    }
}

