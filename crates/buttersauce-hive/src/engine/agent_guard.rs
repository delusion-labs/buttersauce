//! Bounded agent-loop guards: promise continuation, duplicate calls, GUI detection,
//! self-window capture, and explicit turn status.

use serde_json::{json, Value};

pub(super) const MAX_AGENT_STEPS: usize = 18;
pub(super) const MAX_PROMISE_NUDGES: u8 = 3;

const ACTION_VERBS: &[&str] = &[
    "find", "read", "fix", "run", "build", "test", "open", "launch", "write", "create", "edit",
    "check", "compile", "install", "search", "grep", "list",
];

const PROMISE_MARKERS: &[&str] = &[
    "let me ",
    "i will ",
    "i'll ",
    "i am going to ",
    "i'm going to ",
    "next i ",
    "then i ",
    "going to read",
    "going to run",
    "going to check",
    "going to fix",
    "let me read",
    "let me run",
    "let me check",
    "let me find",
    "let me fix",
];

const GUI_MARKERS: &[&str] = &[
    "tkinter",
    "pygame",
    "turtle",
    "pyqt",
    "pyside",
    "gtk",
    "gi.repository",
    "wxpython",
    "wx.",
    "sdl",
    "pyglet",
    "arcade",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TurnStatus {
    Done,
    NeedsApproval,
    Blocked,
}

impl TurnStatus {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Done => "Done",
            Self::NeedsApproval => "Needs Approval",
            Self::Blocked => "Blocked",
        }
    }
}

pub(super) fn user_asked_for_action(user_text: &str) -> bool {
    let lower = user_text.to_ascii_lowercase();
    ACTION_VERBS.iter().any(|verb| {
        lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word == *verb)
    })
}

pub(super) fn promises_next_action(speech: &str) -> bool {
    let lower = speech.to_ascii_lowercase();
    PROMISE_MARKERS.iter().any(|marker| lower.contains(marker))
}

pub(super) fn should_force_continuation(
    user_text: &str,
    speech: &str,
    tool_calls_empty: bool,
    nudges_used: u8,
) -> bool {
    tool_calls_empty
        && nudges_used < MAX_PROMISE_NUDGES
        && user_asked_for_action(user_text)
        && (promises_next_action(speech) || user_asked_for_action(user_text))
}

pub(super) fn continuation_nudge(user_text: &str, speech: &str) -> String {
    format!(
        "CONTINUE: the operator asked for an action and you replied with a promise instead of a tool call. \
Do not stop. Call the next concrete tool now (glob_files, list_dir, read_file_range, edit_file, write_file, run_command, or desktop_open). \
Operator request: {user_text}\nYour unfinished reply: {speech}"
    )
}

pub(super) fn duplicate_call_hint(tool: &str, cached_summary: &str) -> Value {
    json!({
        "ok": false,
        "loop_detected": true,
        "cached_summary": cached_summary,
        "error": format!(
            "LOOP_DETECTED: `{tool}` already succeeded with these exact arguments. Cached result: {cached_summary}. Do not repeat it; use the cached result or change the arguments."
        )
    })
}

pub(super) fn detect_gui_script(source: &str) -> bool {
    let lower = source.to_ascii_lowercase();
    GUI_MARKERS.iter().any(|marker| lower.contains(marker))
}

pub(super) fn is_buttersauce_window(title: &str, class: &str) -> bool {
    let hay = format!("{title} {class}").to_ascii_lowercase();
    hay.contains("buttersauce") || hay.contains("aiden-desk") || hay.contains("aiden desk")
}

pub(super) fn self_window_note() -> &'static str {
    "Buttersauce is focused — switch to or name the target window/file"
}

pub(super) fn classify_turn_status(
    needs_approval: bool,
    blocked_reason: Option<&str>,
    action_requested: bool,
    action_succeeded: bool,
) -> TurnStatus {
    if needs_approval {
        TurnStatus::NeedsApproval
    } else if blocked_reason.is_some() || (action_requested && !action_succeeded) {
        TurnStatus::Blocked
    } else {
        TurnStatus::Done
    }
}

pub(super) fn human_tool_summary(tool: &str, args: &Value, result: &Value, duration_ms: u64) -> String {
    let ok = result.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    if !ok {
        let err = result
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("failed");
        return format!("{tool} · {err}");
    }
    match tool {
        "glob_files" => {
            let n = result
                .get("matches")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            let first = result
                .get("matches")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .and_then(|v| v.get("path").or_else(|| v.get("name")))
                .and_then(|v| v.as_str())
                .unwrap_or("none");
            format!("glob_files · {n} match(es) · {first}")
        }
        "grep_content" => {
            let n = result
                .get("hits")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            format!("grep_content · {n} hit(s)")
        }
        "list_dir" | "fs_list" => {
            let n = result.get("count").and_then(|v| v.as_u64()).unwrap_or(0);
            let path = result
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            format!("{tool} · {n} entries · {path}")
        }
        "read_file_range" | "fs_read" => {
            let lines = result
                .get("content")
                .and_then(|v| v.as_str())
                .map(|s| s.lines().count())
                .unwrap_or(0);
            let path = result
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            format!("{tool} · {lines} lines · {path}")
        }
        "edit_file" | "write_file" | "workspace_write" => {
            let path = result
                .get("path")
                .and_then(|v| v.as_str())
                .or_else(|| args.get("path").and_then(|v| v.as_str()))
                .unwrap_or("");
            format!("{tool} · wrote {path}")
        }
        "run_command" => {
            let code = result
                .get("exit_code")
                .and_then(|v| v.as_i64())
                .unwrap_or(-1);
            format!("run_command · exit {code} · {duration_ms} ms")
        }
        "desktop_open" => {
            if result.get("needs_approval").and_then(|v| v.as_bool()) == Some(true) {
                let name = result
                    .get("filename")
                    .and_then(|v| v.as_str())
                    .unwrap_or("script");
                format!("desktop_open · Launch {name}")
            } else if let Some(path) = result.get("launched_python").and_then(|v| v.as_str()) {
                format!("desktop_open · launched {path}")
            } else if let Some(path) = result.get("opened").and_then(|v| v.as_str()) {
                format!("desktop_open · opened {path}")
            } else {
                format!("desktop_open · {duration_ms} ms")
            }
        }
        "inspect_diagnostics" => {
            let n = result
                .get("diagnostics")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            format!("inspect_diagnostics · {n} item(s)")
        }
        "symbols_outline" => {
            let n = result
                .get("symbols")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            format!("symbols_outline · {n} symbol(s)")
        }
        _ => format!("{tool} · {duration_ms} ms"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promise_without_tools_forces_continuation() {
        assert!(should_force_continuation(
            "find the mini game and run it",
            "Found it. Let me read it and then run it.",
            true,
            0
        ));
        assert!(should_force_continuation(
            "find the mini game and run it",
            "The file is mini_game.py.",
            true,
            0
        ));
        assert!(should_force_continuation(
            "Create a tiny Python script and run it",
            "{\"name\": \"write_file\", \"path\": \"/tmp/x.py\"}",
            true,
            0
        ));
        assert!(!should_force_continuation(
            "hello",
            "Let me read that.",
            true,
            0
        ));
    }

    #[test]
    fn gui_script_detection_catches_tkinter() {
        assert!(detect_gui_script("import tkinter as tk\n"));
        assert!(detect_gui_script("import pygame\n"));
        assert!(!detect_gui_script("print(sum(i*i for i in range(1,11)))\n"));
    }

    #[test]
    fn self_window_filter_matches_buttersauce() {
        assert!(is_buttersauce_window("Buttersauce", "buttersauce-deck"));
        assert!(!is_buttersauce_window("Catch the Circle", "Tk"));
        assert_eq!(
            self_window_note(),
            "Buttersauce is focused — switch to or name the target window/file"
        );
    }

    #[test]
    fn duplicate_hint_includes_cached_summary() {
        let hint = duplicate_call_hint("fs_recent", "fs_recent · 12 entries");
        assert_eq!(hint["loop_detected"], true);
        assert!(hint["error"]
            .as_str()
            .unwrap_or("")
            .contains("fs_recent · 12 entries"));
    }

    #[test]
    fn turn_status_prefers_approval_then_blocked() {
        assert_eq!(
            classify_turn_status(true, None, true, false),
            TurnStatus::NeedsApproval
        );
        assert_eq!(
            classify_turn_status(false, Some("missing file"), true, false),
            TurnStatus::Blocked
        );
        assert_eq!(
            classify_turn_status(false, None, true, true),
            TurnStatus::Done
        );
    }

    #[test]
    fn destructive_spoken_challenge_verifies_once_and_blocks_replays() {
        let ch = issue_destructive_challenge("delete workspace branch");
        assert_eq!(ch.phrase.split_whitespace().count(), 2);
        assert!(verify_destructive_challenge(&ch.id, "wrong words").is_err());
        assert!(verify_destructive_challenge(&ch.id, &format!("confirm {} now", ch.phrase)).is_ok());
        // Replay of the exact same spoken phrase must fail closed
        assert!(verify_destructive_challenge(&ch.id, &ch.phrase).is_err());
    }
}

const CHALLENGE_WORDS: &[&str] = &[
    "amber", "anvil", "cedar", "cobalt", "copper", "falcon", "granite", "harbor",
    "indigo", "lantern", "maple", "nickel", "osprey", "quartz", "river", "summit",
    "timber", "velvet", "walnut", "zenith",
];

#[derive(Debug, Clone, serde::Serialize)]
pub struct DestructiveChallenge {
    pub id: String,
    pub phrase: String,
    pub action: String,
    pub expires_at_epoch_s: u64,
}

static ACTIVE_CHALLENGES: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, DestructiveChallenge>>,
> = std::sync::OnceLock::new();

fn challenge_store() -> &'static std::sync::Mutex<std::collections::HashMap<String, DestructiveChallenge>> {
    ACTIVE_CHALLENGES.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn now_epoch_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Issue a single-use 2-word randomized spoken challenge (60s TTL) to defeat audio replay
/// attacks on destructive commands (`rm`, host exec, branch delete).
pub fn issue_destructive_challenge(action: &str) -> DestructiveChallenge {
    let raw = uuid::Uuid::new_v4();
    let bytes = raw.as_bytes();
    let w1 = CHALLENGE_WORDS[(bytes[0] as usize) % CHALLENGE_WORDS.len()];
    let mut i2 = (bytes[1] as usize) % CHALLENGE_WORDS.len();
    if CHALLENGE_WORDS[i2] == w1 {
        i2 = (i2 + 1) % CHALLENGE_WORDS.len();
    }
    let w2 = CHALLENGE_WORDS[i2];
    let ch = DestructiveChallenge {
        id: raw.to_string(),
        phrase: format!("{w1} {w2}"),
        action: action.trim().to_string(),
        expires_at_epoch_s: now_epoch_s().saturating_add(60),
    };
    let mut guard = match challenge_store().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let now = now_epoch_s();
    guard.retain(|_, v| v.expires_at_epoch_s > now);
    guard.insert(ch.id.clone(), ch.clone());
    ch
}

/// Verify and consume a single-use 2-word spoken challenge. Rejects expired, mismatched,
/// or replayed phrases.
pub fn verify_destructive_challenge(challenge_id: &str, spoken_text: &str) -> Result<(), String> {
    let now = now_epoch_s();
    let mut guard = match challenge_store().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let Some(entry) = guard.get(challenge_id).cloned() else {
        return Err("challenge not found or already consumed (replay blocked)".into());
    };
    if now > entry.expires_at_epoch_s {
        guard.remove(challenge_id);
        return Err("destructive-action spoken challenge expired".into());
    }
    let norm_spoken: String = spoken_text
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if norm_spoken.contains(&entry.phrase) {
        guard.remove(challenge_id);
        Ok(())
    } else {
        Err("spoken challenge phrase did not match".into())
    }
}
