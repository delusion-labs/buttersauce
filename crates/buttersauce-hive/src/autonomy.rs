//! 5-Mode Siri-like Autonomy Engine (R-02.5).
//!
//! Strictly orthogonal to Privacy (`BUTTERSAUCE_LOCAL_ONLY`):
//! - `standby`: ambient listener off (or local wake-word only), zero LLM triggers, zero interruptions.
//! - `observer`: silent passive transcription + memory logging, zero speech, zero proposal cards.
//! - `ask_first` (default): max 1 compact proposal card; waits for explicit `accept` / `later` / `dismiss`;
//!   quietly expires after TTL; enforces per-topic dismiss cooldowns and adaptive threshold raising.
//! - `interactive`: wake-word / push-to-talk turn-taking with ~8s follow-up tail and barge-in cancel.
//! - `proactive`: hands-busy co-pilot honoring cooldowns + automatic downgrade to quiet `ask_first`
//!   when another app holds an active call/mic stream.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const DEFAULT_PROPOSAL_TTL_SECS: u64 = 75;
pub const DEFAULT_DISMISS_COOLDOWN_SECS: u64 = 600;
pub const DEFAULT_CONFIDENCE_THRESHOLD: f64 = 0.65;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutonomyMode {
    Standby,
    Observer,
    #[default]
    AskFirst,
    Interactive,
    Proactive,
}

impl AutonomyMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "standby" => Some(Self::Standby),
            "observer" => Some(Self::Observer),
            "ask_first" | "askfirst" | "ask" => Some(Self::AskFirst),
            "interactive" => Some(Self::Interactive),
            "proactive" => Some(Self::Proactive),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standby => "standby",
            Self::Observer => "observer",
            Self::AskFirst => "ask_first",
            Self::Interactive => "interactive",
            Self::Proactive => "proactive",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutonomyProposal {
    pub id: String,
    pub topic: String,
    pub title: String,
    pub offer: String,
    pub confidence: f64,
    pub source: String,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutonomyEventRecord {
    pub ts_ms: u64,
    pub event: String,
    pub mode: AutonomyMode,
    pub topic: String,
    pub confidence: f64,
    pub reason: String,
    pub proposal_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutonomyCandidate {
    pub topic: String,
    pub title: String,
    pub offer: String,
    pub confidence: f64,
    pub source: String,
    #[serde(default)]
    pub call_active: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutonomyState {
    pub mode: AutonomyMode,
    pub confidence_threshold: f64,
    pub active_proposal: Option<AutonomyProposal>,
    pub topic_cooldowns_ms: HashMap<String, u64>,
    pub dismiss_counts: HashMap<String, u32>,
    pub recent_events: Vec<AutonomyEventRecord>,
}

impl Default for AutonomyState {
    fn default() -> Self {
        Self {
            mode: AutonomyMode::AskFirst,
            confidence_threshold: DEFAULT_CONFIDENCE_THRESHOLD,
            active_proposal: None,
            topic_cooldowns_ms: HashMap::new(),
            dismiss_counts: HashMap::new(),
            recent_events: Vec::new(),
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn normalize_topic(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("_")
}

pub fn state_file_path() -> PathBuf {
    let base = std::env::var("BUTTERSAUCE_DATA_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::config::default_repo_dir().join("data"));
    base.join("autonomy_state.json")
}

pub fn configured_fast_voice_model() -> String {
    if let Ok(v) = std::env::var("BUTTERSAUCE_FAST_VOICE_MODEL") {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let cfg_path = std::env::var("BUTTERSAUCE_CONFIG")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::config::default_repo_dir().join("buttersauce.toml"));
    if let Ok(raw) = std::fs::read_to_string(&cfg_path) {
        for line in raw.lines() {
            let trimmed = line.split('#').next().unwrap_or("").trim();
            if let Some((k, v)) = trimmed.split_once('=') {
                if k.trim() == "fast_voice_model" {
                    let val = v.trim().trim_matches('"').trim_matches('\'');
                    if !val.is_empty() {
                        return val.to_string();
                    }
                }
            }
        }
    }
    "llama3.2:latest".to_string()
}

/// Best-effort non-blocking PipeWire/PulseAudio check for another app holding a mic/call stream.
pub fn detect_active_call_stream() -> bool {
    let Ok(out) = buttersauce_sandbox::run_in("pactl", &["list", "short", "source-outputs"], None)
    else {
        return false;
    };
    if !out.success {
        return false;
    }
    out.stdout.lines().any(|line| {
        let low = line.to_ascii_lowercase();
        !low.trim().is_empty()
            && !low.contains("buttersauce-audio")
            && !low.contains("buttersauce_audio")
    })
}

impl AutonomyState {
    pub fn load_from(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str::<Self>(&raw).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create autonomy state dir: {e}"))?;
        }
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| format!("serialize autonomy state: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, body).map_err(|e| format!("write autonomy tmp: {e}"))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("rename autonomy state: {e}"))?;
        Ok(())
    }

    fn push_event(
        &mut self,
        ts_ms: u64,
        event: &str,
        topic: &str,
        confidence: f64,
        reason: &str,
        proposal_id: Option<String>,
    ) {
        self.recent_events.push(AutonomyEventRecord {
            ts_ms,
            event: event.to_string(),
            mode: self.mode,
            topic: topic.to_string(),
            confidence,
            reason: reason.to_string(),
            proposal_id,
        });
        if self.recent_events.len() > 40 {
            let drain = self.recent_events.len() - 40;
            self.recent_events.drain(0..drain);
        }
    }

    pub fn expire_stale_at(&mut self, ts_ms: u64) -> Option<AutonomyProposal> {
        let expired = self
            .active_proposal
            .as_ref()
            .is_some_and(|p| ts_ms >= p.expires_at_ms);
        if expired {
            if let Some(mut prop) = self.active_proposal.take() {
                prop.status = "expired".into();
                self.push_event(
                    ts_ms,
                    "expired",
                    &prop.topic,
                    prop.confidence,
                    "proposal TTL elapsed without response",
                    Some(prop.id.clone()),
                );
                return Some(prop);
            }
        }
        None
    }

    pub fn set_mode_at(&mut self, mode: AutonomyMode, ts_ms: u64) {
        self.expire_stale_at(ts_ms);
        self.mode = mode;
        if matches!(mode, AutonomyMode::Standby | AutonomyMode::Observer) {
            self.active_proposal = None;
        }
        self.push_event(
            ts_ms,
            "mode_changed",
            "autonomy_mode",
            1.0,
            &format!("switched to {}", mode.as_str()),
            None,
        );
    }

    pub fn evaluate_candidate_at(
        &mut self,
        cand: AutonomyCandidate,
        ts_ms: u64,
        call_active: bool,
    ) -> Value {
        self.expire_stale_at(ts_ms);
        let norm_topic = normalize_topic(&cand.topic);
        if norm_topic.is_empty() {
            return json!({"ok": false, "error": "topic required"});
        }

        match self.mode {
            AutonomyMode::Standby => {
                self.push_event(
                    ts_ms,
                    "ignored_standby",
                    &norm_topic,
                    cand.confidence,
                    "standby mode ignores ambient candidates",
                    None,
                );
                return json!({
                    "ok": true,
                    "outcome": "ignored_standby",
                    "spoken": false,
                    "proposal": null,
                });
            }
            AutonomyMode::Observer => {
                self.push_event(
                    ts_ms,
                    "silent_logged",
                    &norm_topic,
                    cand.confidence,
                    "observer mode logs silently without interruptions",
                    None,
                );
                return json!({
                    "ok": true,
                    "outcome": "silent_logged",
                    "spoken": false,
                    "proposal": null,
                });
            }
            AutonomyMode::Interactive => {
                self.push_event(
                    ts_ms,
                    "ignored_interactive",
                    &norm_topic,
                    cand.confidence,
                    "interactive mode only responds to wake-word or direct turns",
                    None,
                );
                return json!({
                    "ok": true,
                    "outcome": "ignored_interactive",
                    "spoken": false,
                    "proposal": null,
                });
            }
            AutonomyMode::AskFirst | AutonomyMode::Proactive => {}
        }

        if let Some(until_ms) = self.topic_cooldowns_ms.get(&norm_topic).copied() {
            if ts_ms < until_ms {
                let remaining_s = (until_ms - ts_ms) / 1000;
                self.push_event(
                    ts_ms,
                    "suppressed_cooldown",
                    &norm_topic,
                    cand.confidence,
                    &format!("topic suppressed for {remaining_s}s after prior dismissal"),
                    None,
                );
                return json!({
                    "ok": true,
                    "outcome": "suppressed_cooldown",
                    "remaining_secs": remaining_s,
                    "spoken": false,
                    "proposal": self.active_proposal,
                });
            }
        }

        if cand.confidence < self.confidence_threshold {
            self.push_event(
                ts_ms,
                "suppressed_threshold",
                &norm_topic,
                cand.confidence,
                &format!(
                    "confidence {:.2} below threshold {:.2}",
                    cand.confidence, self.confidence_threshold
                ),
                None,
            );
            return json!({
                "ok": true,
                "outcome": "suppressed_threshold",
                "spoken": false,
                "proposal": self.active_proposal,
            });
        }

        // Max 1 active proposal: replace only if higher confidence
        if let Some(existing) = self.active_proposal.as_ref() {
            if cand.confidence <= existing.confidence {
                return json!({
                    "ok": true,
                    "outcome": "kept_existing_proposal",
                    "spoken": false,
                    "proposal": existing,
                });
            }
        }

        let downgraded_call = self.mode == AutonomyMode::Proactive && call_active;
        let spoken = self.mode == AutonomyMode::Proactive && !call_active;
        let prop = AutonomyProposal {
            id: Uuid::new_v4().to_string(),
            topic: norm_topic.clone(),
            title: cand.title.trim().to_string(),
            offer: cand.offer.trim().to_string(),
            confidence: cand.confidence,
            source: cand.source.trim().to_string(),
            created_at_ms: ts_ms,
            expires_at_ms: ts_ms + DEFAULT_PROPOSAL_TTL_SECS * 1000,
            status: "asking".into(),
        };

        let outcome = if downgraded_call {
            self.push_event(
                ts_ms,
                "suppressed_call",
                &norm_topic,
                cand.confidence,
                "active call detected: downgraded proactive speech to quiet ask_first card",
                Some(prop.id.clone()),
            );
            "downgraded_call_ask_first"
        } else if spoken {
            self.push_event(
                ts_ms,
                "asked",
                &norm_topic,
                cand.confidence,
                "proactive hands-busy alert issued",
                Some(prop.id.clone()),
            );
            "spoken_proactive"
        } else {
            self.push_event(
                ts_ms,
                "asked",
                &norm_topic,
                cand.confidence,
                "ask_first proposal card queued awaiting user confirmation",
                Some(prop.id.clone()),
            );
            "asked"
        };

        self.active_proposal = Some(prop.clone());
        json!({
            "ok": true,
            "outcome": outcome,
            "spoken": spoken,
            "proposal": prop,
        })
    }

    pub fn handle_proposal_action_at(
        &mut self,
        action: &str,
        proposal_id: Option<&str>,
        ts_ms: u64,
    ) -> Value {
        self.expire_stale_at(ts_ms);
        let Some(mut prop) = self.active_proposal.take() else {
            return json!({"ok": false, "error": "no active proposal"});
        };
        if let Some(pid) = proposal_id {
            if !pid.trim().is_empty() && pid.trim() != prop.id {
                self.active_proposal = Some(prop);
                return json!({"ok": false, "error": "proposal_id mismatch"});
            }
        }
        match action.trim().to_ascii_lowercase().as_str() {
            "accept" | "yes" => {
                prop.status = "accepted".into();
                self.push_event(
                    ts_ms,
                    "accepted",
                    &prop.topic,
                    prop.confidence,
                    "user accepted proposal",
                    Some(prop.id.clone()),
                );
                json!({"ok": true, "outcome": "accepted", "proposal": prop})
            }
            "later" | "snooze" => {
                prop.status = "snoozed".into();
                self.topic_cooldowns_ms
                    .insert(prop.topic.clone(), ts_ms + 300_000);
                self.push_event(
                    ts_ms,
                    "snoozed",
                    &prop.topic,
                    prop.confidence,
                    "user deferred proposal to Activity/Inbox",
                    Some(prop.id.clone()),
                );
                json!({"ok": true, "outcome": "snoozed", "proposal": prop})
            }
            "dismiss" | "no" => {
                prop.status = "dismissed".into();
                self.topic_cooldowns_ms.insert(
                    prop.topic.clone(),
                    ts_ms + DEFAULT_DISMISS_COOLDOWN_SECS * 1000,
                );
                let count = {
                    let entry = self.dismiss_counts.entry(prop.topic.clone()).or_insert(0);
                    *entry += 1;
                    *entry
                };
                if count >= 2 {
                    self.confidence_threshold = (self.confidence_threshold + 0.10).min(0.95);
                }
                self.push_event(
                    ts_ms,
                    "dismissed",
                    &prop.topic,
                    prop.confidence,
                    &format!(
                        "user dismissed proposal (topic cooldown {}s, dismissals={})",
                        DEFAULT_DISMISS_COOLDOWN_SECS, count
                    ),
                    Some(prop.id.clone()),
                );
                json!({
                    "ok": true,
                    "outcome": "dismissed",
                    "proposal": prop,
                    "confidence_threshold": self.confidence_threshold,
                })
            }
            other => {
                self.active_proposal = Some(prop);
                json!({"ok": false, "error": format!("unsupported proposal action '{other}'")})
            }
        }
    }
}

static ENGINE: OnceLock<Mutex<AutonomyState>> = OnceLock::new();

fn engine() -> &'static Mutex<AutonomyState> {
    ENGINE.get_or_init(|| Mutex::new(AutonomyState::load_from(&state_file_path())))
}

pub fn current_mode() -> AutonomyMode {
    let guard = match engine().lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.mode
}

pub fn snapshot_json() -> Value {
    let ts = now_ms();
    let call_active = detect_active_call_stream();
    let mut guard = match engine().lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let expired = guard.expire_stale_at(ts);
    if expired.is_some() {
        if let Err(err) = guard.save_to(&state_file_path()) {
            tracing::warn!(%err, "failed saving autonomy state after expiry");
        }
    }
    json!({
        "ok": true,
        "mode": guard.mode,
        "confidence_threshold": guard.confidence_threshold,
        "active_proposal": guard.active_proposal,
        "call_active": call_active,
        "fast_voice_model": configured_fast_voice_model(),
        "recent_events": guard.recent_events,
    })
}

pub fn set_mode(mode: AutonomyMode) -> Result<Value, String> {
    let ts = now_ms();
    let mut guard = match engine().lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.set_mode_at(mode, ts);
    guard.save_to(&state_file_path())?;
    record_autonomy_turn_log(
        "mode_changed",
        mode.as_str(),
        &format!("Autonomy mode set to {}", mode.as_str()),
    );
    Ok(json!({
        "ok": true,
        "mode": guard.mode,
        "active_proposal": guard.active_proposal,
        "confidence_threshold": guard.confidence_threshold,
    }))
}

pub fn evaluate_candidate(cand: AutonomyCandidate) -> Result<Value, String> {
    let ts = now_ms();
    let call_active = cand.call_active.unwrap_or_else(detect_active_call_stream);
    let topic_copy = cand.topic.clone();
    let mut guard = match engine().lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let res = guard.evaluate_candidate_at(cand, ts, call_active);
    guard.save_to(&state_file_path())?;
    let outcome = res
        .get("outcome")
        .and_then(Value::as_str)
        .unwrap_or("evaluated");
    record_autonomy_turn_log(outcome, &topic_copy, &res.to_string());
    Ok(res)
}

pub fn act_on_proposal(action: &str, proposal_id: Option<&str>) -> Result<Value, String> {
    let ts = now_ms();
    let mut guard = match engine().lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let res = guard.handle_proposal_action_at(action, proposal_id, ts);
    guard.save_to(&state_file_path())?;
    let outcome = res.get("outcome").and_then(Value::as_str).unwrap_or(action);
    record_autonomy_turn_log(outcome, proposal_id.unwrap_or("active"), &res.to_string());
    Ok(res)
}

fn record_autonomy_turn_log(event: &str, topic: &str, detail: &str) {
    let path = crate::turn_log::TurnLogStore::default_path();
    if let Ok(store) = crate::turn_log::TurnLogStore::open(&path) {
        let rec = crate::turn_log::TurnRecord {
            turn_id: Uuid::new_v4().to_string(),
            ts: now_ms().to_string(),
            source: "autonomy".into(),
            input_text: format!("autonomy:{event} ({topic})"),
            task_class: "autonomy".into(),
            route: format!("autonomy:{event}"),
            fast_path: true,
            role_model: "autonomy_engine".into(),
            family: "local".into(),
            verifier_type: "policy".into(),
            verifier_passed: true,
            escalated: false,
            cost_usd: 0.0,
            elapsed_ms: 0,
            speech: detail.chars().take(400).collect(),
        };
        if let Err(err) = store.record(&rec) {
            tracing::warn!(%err, "failed to log autonomy event to turn_log");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_cand(topic: &str, conf: f64) -> AutonomyCandidate {
        AutonomyCandidate {
            topic: topic.into(),
            title: "Carburetor main jet".into(),
            offer: "Want cleaning & jetting steps?".into(),
            confidence: conf,
            source: "ambient_transcript".into(),
            call_active: None,
        }
    }

    #[test]
    fn ask_first_waits_expires_and_enforces_dismiss_cooldown() {
        let mut st = AutonomyState::default();
        assert_eq!(st.mode, AutonomyMode::AskFirst);

        // 1. Candidate creates 1 proposal and does NOT speak unsolicited
        let r1 = st.evaluate_candidate_at(sample_cand("carb jet", 0.85), 1_000, false);
        assert_eq!(r1["outcome"], "asked");
        assert_eq!(r1["spoken"], false);
        assert!(st.active_proposal.is_some());

        // 2. Dismiss suppresses repeat within cooldown
        let pid = st.active_proposal.as_ref().map(|p| p.id.clone());
        let d1 = st.handle_proposal_action_at("dismiss", pid.as_deref(), 5_000);
        assert_eq!(d1["outcome"], "dismissed");
        assert!(st.active_proposal.is_none());

        let r2 = st.evaluate_candidate_at(sample_cand("carb jet", 0.90), 60_000, false);
        assert_eq!(r2["outcome"], "suppressed_cooldown");
        assert!(st.active_proposal.is_none());

        // 3. After cooldown expires, second dismissal raises confidence threshold
        let after_cd = 5_000 + DEFAULT_DISMISS_COOLDOWN_SECS * 1000 + 1000;
        let r3 = st.evaluate_candidate_at(sample_cand("carb jet", 0.88), after_cd, false);
        assert_eq!(r3["outcome"], "asked");
        let pid3 = st.active_proposal.as_ref().map(|p| p.id.clone());
        let d2 = st.handle_proposal_action_at("dismiss", pid3.as_deref(), after_cd + 1000);
        assert_eq!(d2["outcome"], "dismissed");
        assert!(st.confidence_threshold > DEFAULT_CONFIDENCE_THRESHOLD);

        // 4. TTL expiration clears active proposal cleanly
        let r4 = st.evaluate_candidate_at(sample_cand("new topic", 0.92), after_cd + 2000, false);
        assert_eq!(r4["outcome"], "asked");
        let expired = st.expire_stale_at(after_cd + 2000 + DEFAULT_PROPOSAL_TTL_SECS * 1000 + 1);
        assert!(expired.is_some());
        assert!(st.active_proposal.is_none());
    }

    #[test]
    fn standby_observer_and_proactive_call_suppression_behave_truthfully() {
        let mut st = AutonomyState::default();

        // Standby ignores completely
        st.set_mode_at(AutonomyMode::Standby, 1_000);
        let rs = st.evaluate_candidate_at(sample_cand("topic a", 0.95), 2_000, false);
        assert_eq!(rs["outcome"], "ignored_standby");
        assert!(st.active_proposal.is_none());

        // Observer logs silently with zero proposal/speech
        st.set_mode_at(AutonomyMode::Observer, 3_000);
        let ro = st.evaluate_candidate_at(sample_cand("topic b", 0.95), 4_000, false);
        assert_eq!(ro["outcome"], "silent_logged");
        assert_eq!(ro["spoken"], false);
        assert!(st.active_proposal.is_none());

        // Proactive downgrades to quiet ask_first when active call is detected
        st.set_mode_at(AutonomyMode::Proactive, 5_000);
        let rp_call = st.evaluate_candidate_at(sample_cand("topic c", 0.92), 6_000, true);
        assert_eq!(rp_call["outcome"], "downgraded_call_ask_first");
        assert_eq!(rp_call["spoken"], false);
        assert!(st.active_proposal.is_some());
    }

    #[test]
    fn autonomy_state_persists_across_reload() {
        let dir = std::env::temp_dir().join(format!("buttersauce-autonomy-{}", Uuid::new_v4()));
        let path = dir.join("autonomy_state.json");
        let mut st = AutonomyState::default();
        st.set_mode_at(AutonomyMode::Observer, 1000);
        st.save_to(&path).expect("save autonomy state");
        let loaded = AutonomyState::load_from(&path);
        assert_eq!(loaded.mode, AutonomyMode::Observer);
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!("autonomy test cleanup failed: {err}");
        }
    }
}
