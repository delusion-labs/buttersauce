//! FloorOwner state machine + barge-in timing.

use std::time::Instant;

use buttersauce_events::FloorOwner;

#[derive(Debug, Clone)]
pub struct FloorMachine {
    pub owner: FloorOwner,
    pub turn_id: Option<String>,
    pub speaking_started: Option<Instant>,
    /// When TTS last stopped — used for post-speak mic mute (echo tail).
    pub speaking_ended: Option<Instant>,
    pub last_barge_ms: Option<u64>,
}

impl Default for FloorMachine {
    fn default() -> Self {
        Self {
            owner: FloorOwner::Idle,
            turn_id: None,
            speaking_started: None,
            speaking_ended: None,
            last_barge_ms: None,
        }
    }
}

impl FloorMachine {
    pub fn enter_listening(&mut self, turn_id: String) -> FloorOwner {
        self.owner = FloorOwner::Listening;
        self.turn_id = Some(turn_id);
        self.speaking_started = None;
        self.owner
    }

    pub fn enter_thinking(&mut self, turn_id: String) -> FloorOwner {
        self.owner = FloorOwner::Thinking;
        self.turn_id = Some(turn_id);
        self.speaking_started = None;
        self.owner
    }

    pub fn enter_speaking(&mut self, turn_id: String) -> FloorOwner {
        self.owner = FloorOwner::Speaking;
        self.turn_id = Some(turn_id);
        self.speaking_started = Some(Instant::now());
        self.speaking_ended = None;
        self.owner
    }

    pub fn enter_idle(&mut self) -> FloorOwner {
        if self.owner == FloorOwner::Speaking {
            self.speaking_ended = Some(Instant::now());
        }
        self.owner = FloorOwner::Idle;
        self.turn_id = None;
        self.speaking_started = None;
        self.owner
    }

    /// Transition Speaking → Idle only if `turn_id` still owns the floor.
    /// Prevents a cancelled/draining TTS task from clobbering a barged-in Listening turn.
    pub fn finish_speaking(&mut self, turn_id: &str) -> Option<FloorOwner> {
        if self.owner == FloorOwner::Speaking && self.turn_id.as_deref() == Some(turn_id) {
            Some(self.enter_idle())
        } else {
            None
        }
    }

    /// True while TTS is playing or within `tail_ms` after it ends (speaker→mic bleed).
    pub fn mic_muted_for_echo(&self, tail_ms: u64) -> bool {
        if self.owner == FloorOwner::Speaking {
            return true;
        }
        self.speaking_ended
            .map(|t| (t.elapsed().as_millis() as u64) < tail_ms)
            .unwrap_or(false)
    }

    pub fn gate_pcm_for_echo(&self, pcm: &mut [i16], tail_ms: u64) -> bool {
        let muted = self.mic_muted_for_echo(tail_ms);
        if muted {
            pcm.fill(0);
        }
        muted
    }

    /// If currently Speaking and speech detected, interrupt. Returns Some(latency_ms) on barge.
    pub fn maybe_barge(&mut self, speech: bool) -> Option<(String, u64)> {
        if self.owner != FloorOwner::Speaking || !speech {
            return None;
        }
        let latency = self
            .speaking_started
            .map(|t| t.elapsed().as_millis() as u64)
            .unwrap_or(0);
        // Barge detect latency from last speak-frame perspective measured by caller;
        // here we record detection instant relative to speak start for telemetry.
        let turn = self.turn_id.clone().unwrap_or_else(|| "unknown".into());
        self.owner = FloorOwner::Interrupted;
        self.speaking_ended = Some(Instant::now());
        self.speaking_started = None;
        self.last_barge_ms = Some(latency);
        Some((turn, latency))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn captured_frame(frequency_hz: f32, amplitude: f32) -> Vec<i16> {
        (0..512)
            .map(|index| {
                let phase = 2.0 * std::f32::consts::PI * frequency_hz * index as f32 / 16_000.0;
                (phase.sin() * amplitude * i16::MAX as f32) as i16
            })
            .collect()
    }

    #[test]
    fn speaking_and_echo_tail_zero_captured_pcm_before_vad() {
        let mut floor = FloorMachine::default();
        let mut echo = captured_frame(880.0, 0.2);
        let mut user_speech = captured_frame(220.0, 0.3);

        floor.enter_speaking("turn".into());
        assert!(floor.gate_pcm_for_echo(&mut echo, 0));
        assert!(floor.gate_pcm_for_echo(&mut user_speech, 0));
        assert!(echo.iter().all(|sample| *sample == 0));
        assert!(user_speech.iter().all(|sample| *sample == 0));

        floor.enter_idle();
        let mut echo_tail = captured_frame(880.0, 0.2);
        assert!(floor.gate_pcm_for_echo(&mut echo_tail, u64::MAX));
        assert!(echo_tail.iter().all(|sample| *sample == 0));

        std::thread::sleep(std::time::Duration::from_millis(1));
        let mut post_tail_speech = captured_frame(220.0, 0.3);
        assert!(!floor.gate_pcm_for_echo(&mut post_tail_speech, 0));
        assert!(post_tail_speech.iter().any(|sample| *sample != 0));
    }

    #[test]
    fn cancelled_speech_keeps_echo_gate_closed_until_tail_expires() {
        let mut floor = FloorMachine::default();
        floor.enter_speaking("turn".into());
        assert!(floor.maybe_barge(true).is_some());

        let mut cancelled_echo = captured_frame(880.0, 0.2);
        let mut cancelled_user_speech = captured_frame(220.0, 0.3);
        assert!(floor.gate_pcm_for_echo(&mut cancelled_echo, 250));
        assert!(floor.gate_pcm_for_echo(&mut cancelled_user_speech, 250));
        assert!(cancelled_echo.iter().all(|sample| *sample == 0));
        assert!(cancelled_user_speech.iter().all(|sample| *sample == 0));

        floor.speaking_ended = Some(Instant::now() - std::time::Duration::from_millis(251));
        let mut post_tail_speech = captured_frame(220.0, 0.3);
        assert!(!floor.gate_pcm_for_echo(&mut post_tail_speech, 250));
        assert!(post_tail_speech.iter().any(|sample| *sample != 0));
    }

    #[test]
    fn echo_gate_stays_closed_for_captured_frames_after_source_rebind() {
        let mut floor = FloorMachine::default();
        floor.enter_speaking("turn".into());

        let captured_from_source = [
            ("brio", captured_frame(880.0, 0.2)),
            ("rebound-source", captured_frame(880.0, 0.2)),
        ];
        let mut previous_source = captured_from_source[0].0;
        for (source, mut captured_echo) in captured_from_source {
            let source_rebound = source != previous_source;
            assert_eq!(source_rebound, source == "rebound-source");
            let mut captured_user_speech = captured_frame(220.0, 0.3);
            assert!(floor.gate_pcm_for_echo(&mut captured_echo, 120));
            assert!(floor.gate_pcm_for_echo(&mut captured_user_speech, 120));
            assert!(captured_echo.iter().all(|sample| *sample == 0));
            assert!(captured_user_speech.iter().all(|sample| *sample == 0));
            previous_source = source;
        }
    }

    #[test]
    fn finish_speaking_does_not_clobber_barged_turn() {
        let mut floor = FloorMachine::default();
        floor.enter_speaking("turn-old".into());
        assert!(floor.maybe_barge(true).is_some());
        floor.enter_listening("turn-new".into());
        assert!(floor.finish_speaking("turn-old").is_none());
        assert_eq!(floor.owner, FloorOwner::Listening);
        assert_eq!(floor.turn_id.as_deref(), Some("turn-new"));
    }
}
