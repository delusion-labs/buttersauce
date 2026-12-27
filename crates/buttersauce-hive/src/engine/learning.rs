//! Background skill distillation candidate queueing, correction lessons, and post-turn durable fact learning.

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::{json, Value};
use tracing::warn;

use crate::llm::{ProviderPool, Tier};
use crate::memory::MemoryStore;

pub(super) fn is_user_correction(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.len() > 260 {
        return false;
    }
    [
        "you lied",
        "hallucinat",
        "invented",
        "inventing",
        "that's wrong",
        "that is wrong",
        "that's not true",
        "doesn't work",
        "didn't look",
        "didn't close",
        "still not",
        "bullshit",
        "messed up",
        "not visible",
        "wrong answer",
        "not what i asked",
        "you failed",
        "still failing",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

pub(super) fn record_correction_lesson(
    memory: Option<&Arc<MemoryStore>>,
    user_text: &str,
    prev_input: Option<&str>,
    prev_reply: Option<&str>,
) {
    let Some(mem) = memory else {
        return;
    };
    let title: String = prev_input
        .map(|s| format!("correction: {}", s.chars().take(48).collect::<String>()))
        .unwrap_or_else(|| "correction: live_turn".to_string());
    let body = format!(
        "Operator correction: {} | Prior ask: {} | Prior reply: {}",
        user_text.chars().take(160).collect::<String>(),
        prev_input
            .unwrap_or("")
            .chars()
            .take(120)
            .collect::<String>(),
        prev_reply
            .unwrap_or("")
            .chars()
            .take(160)
            .collect::<String>()
    );
    let mem_c = Arc::clone(mem);
    tokio::task::spawn_blocking(move || {
        if let Err(err) = mem_c.remember(
            "failure",
            &title,
            &body,
            json!({ "source": "user_correction" }),
        ) {
            warn!(%err, "failed storing correction failure lesson");
        }
    });
}

pub(super) fn build_skill_distill_payload(
    user_text: &str,
    used_tools: &[String],
    speech: &str,
    verifier_passed: bool,
) -> Option<(String, Value)> {
    if !verifier_passed || is_user_correction(user_text) {
        return None;
    }
    let repeated_sandbox = used_tools.len() >= 4 && used_tools.iter().all(|t| t == "sandbox_exec");
    if repeated_sandbox
        || speech.trim().len() < 40
        || speech.contains("<tool_call")
        || speech.contains("<parameter=")
        || used_tools.iter().any(|t| t == "skill_manage")
    {
        return None;
    }
    let mut distinct_reusable: HashSet<&str> = HashSet::new();
    for tool in used_tools {
        if !matches!(
            tool.as_str(),
            "notepad_write" | "voice_fx" | "desktop_open" | "person_remember" | "speaker_enroll"
        ) {
            distinct_reusable.insert(tool.as_str());
        }
    }
    let has_verify = used_tools.iter().any(|t| t == "verify_workspace");
    if !has_verify && distinct_reusable.len() < 2 {
        return None;
    }
    let title: String = user_text.chars().take(60).collect();
    let body = format!(
        "User ask: {}\nTools used: {}\nVerified outcome: {}",
        user_text.chars().take(200).collect::<String>(),
        used_tools.join(" -> "),
        speech.chars().take(500).collect::<String>()
    );
    let payload = json!({
        "title": title,
        "body": body,
        "verifier_passed": true,
        "tests_ok": has_verify,
        "ok": true
    });
    Some((title, payload))
}

pub(super) fn maybe_queue_skill_distill(
    memory: Option<&Arc<MemoryStore>>,
    user_text: &str,
    used_tools: &[String],
    speech: &str,
    verifier_passed: bool,
) {
    let Some((title, payload)) =
        build_skill_distill_payload(user_text, used_tools, speech, verifier_passed)
    else {
        return;
    };
    let Some(mem) = memory else {
        return;
    };
    let ws = mem.workspace();
    tokio::task::spawn_blocking(move || {
        if let Err(err) = ws.insert_record("skill_distill_candidate", &title, "engine", &payload) {
            warn!(%err, "failed queueing skill distill candidate");
        }
    });
}

pub(super) fn maybe_learn_from_turn(
    pool: &Arc<ProviderPool>,
    memory: Option<&Arc<MemoryStore>>,
    user_text: &str,
    used_tools: &[String],
    speech: &str,
) {
    if user_text.trim().len() < 24
        || used_tools
            .iter()
            .any(|t| t == "memory_remember" || t == "person_remember")
    {
        return;
    }
    let Some(mem) = memory else {
        return;
    };
    let pool_c = Arc::clone(pool);
    let mem_c = Arc::clone(mem);
    let u = user_text.chars().take(400).collect::<String>();
    let a = speech.chars().take(400).collect::<String>();
    tokio::spawn(async move {
        let prompt = format!(
            "Analyze this interaction ONLY for any NEW durable personal preference, workflow rule, or workstation goal worth saving long-term.\n\
            NEVER invent or modify people profiles from background guessing or ambiguous/noisy speech; output {{}} on greetings, casual chat, or uncertain transcripts.\n\
            If a clear durable fact or preference was explicitly stated, output {{\"fact\":{{\"title\":\"...\",\"body\":\"...\"}}}}.\n\
            User: {u}\nAssistant: {a}"
        );
        let Ok(resp) = pool_c
            .chat(
                Tier::FastVoice,
                &prompt,
                Some("Extract durable non-person facts only when explicitly stated with high certainty. Output raw JSON only."),
                180,
                true,
            )
            .await
        else {
            return;
        };
        let clean = resp
            .text
            .trim()
            .trim_start_matches("```json")
            .trim_start_matches("```")
            .trim_end_matches("```")
            .trim()
            .to_string();
        let Ok(val) = serde_json::from_str::<Value>(&clean) else {
            return;
        };
        if let Err(err) = tokio::task::spawn_blocking(move || {
            if let Some(f) = val.get("fact").and_then(|v| v.as_object()) {
                let title = f.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
                let body = f.get("body").and_then(|v| v.as_str()).unwrap_or("").trim();
                let combined_low = format!(
                    "{} {}",
                    title.to_ascii_lowercase(),
                    body.to_ascii_lowercase()
                );
                let is_ephemeral_noise = [
                    "camera status",
                    "environment description",
                    "camera environment",
                    "room layout",
                    "hard rock cafe",
                    "smartwatch",
                    "user request",
                    "user asks",
                    "poem saved",
                ]
                .iter()
                .any(|k| combined_low.contains(k));
                let matching_facts: Vec<Value> = if title.is_empty() {
                    Vec::new()
                } else {
                    match mem_c.search_like(title, 5) {
                        Ok(hits) => hits
                            .into_iter()
                            .filter(|h| {
                                h.get("kind").and_then(|v| v.as_str()) == Some("fact")
                                    && h.get("title")
                                        .and_then(|v| v.as_str())
                                        .is_some_and(|t| t.eq_ignore_ascii_case(title))
                            })
                            .collect(),
                        Err(err) => {
                            warn!(%err, title, "background fact dedup search failed");
                            Vec::new()
                        }
                    }
                };
                let exact_exists = matching_facts.iter().any(|h| {
                    h.get("body")
                        .and_then(|v| v.as_str())
                        .is_some_and(|b| b.trim().eq_ignore_ascii_case(body.trim()))
                });
                if !title.is_empty() && body.len() >= 12 && !is_ephemeral_noise && !exact_exists {
                    let meta = if matching_facts.is_empty() {
                        json!({ "source": "auto_learn" })
                    } else {
                        json!({ "source": "auto_learn", "supersedes": title })
                    };
                    if let Err(err) = mem_c.remember_with_embed("fact", title, body, meta) {
                        warn!(%err, title, "background fact learning failed");
                    }
                }
            }
        })
        .await
        {
            warn!(%err, "background fact learning worker task failed");
        }
    });
}
