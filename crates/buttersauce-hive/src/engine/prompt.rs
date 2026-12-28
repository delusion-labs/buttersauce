//! System prompt construction, memory/profile/skill formatting, and speech sanitization.

use std::sync::Arc;

use serde_json::Value;

use crate::llm::{ProviderPool, Tier};
use crate::memory::MemoryStore;

struct CapabilitySnippet {
    id: &'static str,
    tools: &'static [&'static str],
    cues: &'static [&'static str],
    guidance: &'static str,
}

const CAPABILITY_SNIPPETS: &[CapabilitySnippet] = &[
    CapabilitySnippet {
        id: "sys_inspect",
        tools: &["sys_inspect"],
        cues: &["gpu", "cpu", "ram", "git branch", "git status", "active window"],
        guidance: "Call `sys_inspect` for live GPU, CPU/RAM, git branch/status, clock, or active window instead of repeating older turns.",
    },
    CapabilitySnippet {
        id: "hive_dev",
        tools: &[
            "hive_inspect",
            "hive_delegate",
            "workspace_write",
            "verify_workspace",
            "mission_manage",
        ],
        cues: &["models.toml", "hive", "workspace", "cargo check", "mission"],
        guidance: "Use `hive_inspect` (never leak secret keys), `workspace_write`, worktree `verify_workspace`, `mission_manage`, and `hive_delegate` for repo/orchestration tasks.",
    },
    CapabilitySnippet {
        id: "vision",
        tools: &["vision_look"],
        cues: &["camera", "screen", "webcam", "photo", "looking"],
        guidance: "Call `vision_look` (`look` captures fresh frames; `open` alone does not) before describing camera or screen contents.",
    },
    CapabilitySnippet {
        id: "sky",
        tools: &["sky_observe"],
        cues: &["weather", "forecast", "cloud", "sunset", "kp", "iss"],
        guidance: "Call `sky_observe` for weather, clouds, sunset, Kp index, or ISS queries.",
    },
    CapabilitySnippet {
        id: "geo",
        tools: &["geo_radar"],
        cues: &["nearby", "near me", "restaurant", "coffee", "map", "route"],
        guidance: "Use `geo_radar` for nearby places, businesses, or routes.",
    },
    CapabilitySnippet {
        id: "desk_voice",
        tools: &["notepad_write", "usb_read", "voice_fx"],
        cues: &["notepad", "poem", "usb", "daft punk", "vocoder", "natural voice"],
        guidance: "Call `notepad_write` for notes/poems, `usb_read` for external drives, and `voice_fx` for voice mode switches (never `[voice_fx]` tags).",
    },
    CapabilitySnippet {
        id: "fs_nav",
        tools: &[
            "fs_list",
            "fs_read",
            "fs_recent",
            "glob_files",
            "grep_content",
            "list_dir",
            "read_file_range",
            "symbols_outline",
            "inspect_diagnostics",
            "edit_file",
            "write_file",
            "run_command",
            "desktop_open",
        ],
        cues: &["folder", "directory", "recent", "modified", "navigate", "files", "find", "run", "fix", "desktop"],
        guidance: "Call `glob_files` before guessing a filename, then `list_dir` / `read_file_range` / `fs_read`. To change code use `edit_file` or `write_file`, then read `post_edit_check`. Headless scripts use `run_command`. GUI scripts return a Launch card — do not claim the window is open until the launch stays alive.",
    },
    CapabilitySnippet {
        id: "agenda",
        tools: &["agenda_manage"],
        cues: &["agenda", "remind", "reminder", "schedule", "alert", "timer", "alarm"],
        guidance: "Call `agenda_manage` (action='add', kind='reminder'|'agenda'|'task'|'alert') for reminders, schedules, and threshold alerts (e.g. 'gpu_temp >= 82'). Never emit bracketed tag text.",
    },
    CapabilitySnippet {
        id: "goals_skills",
        tools: &["goal_manage", "skill_manage"],
        cues: &["goal", "skill", "procedure"],
        guidance: "Track persistent objectives via `goal_manage` and reusable procedures via `skill_manage`.",
    },
    CapabilitySnippet {
        id: "memory_people",
        tools: &["memory_remember", "person_remember", "speaker_enroll"],
        cues: &["remember", "my name is", "voiceprint", "enroll"],
        guidance: "Use `[relevant_memory]` or `memory_recall` for stored facts; never call `person_remember` or `speaker_enroll` on guesses without confirmation.",
    },
];

pub(super) fn retrieve_capability_snippets(
    user_text: &str,
    tool_names: &[&str],
) -> Vec<(&'static str, &'static str)> {
    if tool_names.is_empty() {
        return Vec::new();
    }
    let lower = user_text.trim().to_ascii_lowercase();
    CAPABILITY_SNIPPETS
        .iter()
        .filter(|s| {
            s.tools.iter().any(|t| tool_names.contains(t))
                || s.cues.iter().any(|c| !c.is_empty() && lower.contains(c))
        })
        .map(|s| (s.id, s.guidance))
        .collect()
}

pub(super) fn build_system_prompt_for_turn(
    profile: &crate::profile::OperatorProfile,
    user_text: &str,
    tool_names: &[&str],
) -> String {
    let operator = profile.operator_name.trim();
    let city = profile.city.trim();
    let langs = if profile.languages.is_empty() {
        "English".to_string()
    } else {
        profile.languages.join(", ")
    };
    let mut prompt = format!(
        "You are BUTTERSAUCE (your name is always BUTTERSAUCE — never identify as Nemotron, GPT, Claude, Gemini, Qwen, or Llama), a composed sovereign AI entity on Linux ({city}, operator: {operator}, languages: {langs}). \
Reply in the user's language (English, Portuguese, Russian in Cyrillic script, or Italian); keep `[voice_biometrics]` speaker ID separate from language. \
Strictly truthful: state only facts directly observed in context or tool outputs; never invent sight, print raw JSON unless asked, or run destructive commands."
    );
    let snippets = retrieve_capability_snippets(user_text, tool_names);
    if !snippets.is_empty() {
        let mut lines = Vec::with_capacity(snippets.len());
        for (_, guidance) in snippets {
            lines.push(guidance);
        }
        prompt.push(' ');
        prompt.push_str(&lines.join(" "));
    }
    prompt
}

#[cfg(test)]
pub(super) fn build_system_prompt_for_tools(
    profile: &crate::profile::OperatorProfile,
    tool_names: &[&str],
) -> String {
    build_system_prompt_for_turn(profile, "", tool_names)
}

pub(super) fn strip_model_xml_tags(text: &str) -> String {
    let mut s = text.to_string();
    for tag in ["tool_call", "think", "function", "parameter"] {
        let close = format!("</{tag}>");
        loop {
            let exact_open = format!("<{tag}>");
            let attr_open = format!("<{tag}=");
            let start = match (s.find(&exact_open), s.find(&attr_open)) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            if let Some(start) = start {
                if let Some(rel_end) = s[start..].find(&close) {
                    let end = start + rel_end + close.len();
                    s.replace_range(start..end, " ");
                    continue;
                }
                s.truncate(start);
                continue;
            }
            if let Some(end_idx) = s.find(&close) {
                let prefix = &s[..end_idx];
                let looks_like_xml_tail = prefix.contains("[\"/")
                    || prefix.contains("{\"")
                    || prefix.trim_start().starts_with('[')
                    || prefix.trim_start().starts_with('{')
                    || prefix.split_whitespace().count() <= 3;
                if looks_like_xml_tail {
                    s.replace_range(..end_idx + close.len(), " ");
                } else {
                    s.replace_range(end_idx..end_idx + close.len(), " ");
                }
                continue;
            }
            break;
        }
    }
    for (open, close) in [("[voice_fx]", "[/voice_fx]")] {
        while let Some(start) = s.find(open) {
            if let Some(rel_end) = s[start + open.len()..].find(close) {
                s.replace_range(start..start + open.len() + rel_end + close.len(), " ");
            } else {
                s.truncate(start);
                break;
            }
        }
    }
    s.trim().to_string()
}

fn is_ipa_char(c: char) -> bool {
    ('\u{0250}'..='\u{02AF}').contains(&c)
        || ('\u{02B0}'..='\u{02FF}').contains(&c)
        || matches!(
            c,
            'ˈ' | 'ˌ'
                | 'ː'
                | 'θ'
                | 'ð'
                | 'ŋ'
                | 'æ'
                | 'ɛ'
                | 'ɔ'
                | 'ɪ'
                | 'ʊ'
                | 'ʌ'
                | 'ə'
                | 'ʃ'
                | 'ʒ'
                | 'ɲ'
                | 'ʎ'
                | 'ɾ'
                | 'ʔ'
        )
}

fn looks_like_phonetic_paren(inner: &str) -> bool {
    if inner.chars().any(is_ipa_char) {
        return true;
    }
    let hyphen_syllables = inner
        .split_whitespace()
        .filter(|tok| {
            let parts = tok
                .trim_matches(|c: char| !c.is_alphabetic() && c != '-')
                .split('-')
                .filter(|seg| !seg.is_empty() && seg.chars().all(char::is_alphabetic))
                .count();
            parts >= 2
        })
        .count();
    hyphen_syllables >= 2
}

fn strip_ipa_and_phonetic_guides(input: &str) -> String {
    let mut no_parens = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open) = rest.find('(') {
        no_parens.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find(')') {
            let inner = &after_open[..close];
            if looks_like_phonetic_paren(inner) {
                no_parens.push(' ');
            } else {
                no_parens.push('(');
                no_parens.push_str(inner);
                no_parens.push(')');
            }
            rest = &after_open[close + 1..];
        } else {
            no_parens.push('(');
            rest = after_open;
            break;
        }
    }
    no_parens.push_str(rest);

    let mut no_dash_ipa = String::with_capacity(no_parens.len());
    let chars: Vec<(usize, char)> = no_parens.char_indices().collect();
    let mut idx = 0usize;
    while idx < no_parens.len() {
        let rest_slice = &no_parens[idx..];
        let sep_len = if rest_slice.starts_with(" – ") || rest_slice.starts_with(" — ") {
            Some(" – ".len())
        } else if rest_slice.starts_with(" - ") {
            Some(" - ".len())
        } else {
            None
        };
        if let Some(slen) = sep_len {
            let after_sep = &rest_slice[slen..];
            let end_rel = after_sep
                .find(['.', '!', '?', '\n'])
                .unwrap_or(after_sep.len());
            let gloss = &after_sep[..end_rel];
            if gloss.chars().any(is_ipa_char) {
                if let Some(p) = after_sep[end_rel..].chars().next().filter(|c| *c != '\n') {
                    let already_punct = no_dash_ipa
                        .trim_end()
                        .ends_with(['.', '!', '?', ',', ';', ':']);
                    if !already_punct {
                        no_dash_ipa.push(p);
                    }
                    idx += slen + end_rel + p.len_utf8();
                } else {
                    idx += slen + end_rel;
                }
                continue;
            }
        }
        if let Some((_, ch)) = chars.iter().find(|&&(pos, _)| pos == idx) {
            no_dash_ipa.push(*ch);
            idx += ch.len_utf8();
        } else {
            break;
        }
    }

    let mut out_tokens: Vec<String> = Vec::new();
    for tok in no_dash_ipa.split_whitespace() {
        if tok.chars().any(is_ipa_char) {
            if out_tokens
                .last()
                .is_some_and(|prev| matches!(prev.as_str(), "–" | "—" | "-"))
            {
                out_tokens.pop();
            }
            if let Some(punct) = tok
                .chars()
                .last()
                .filter(|c| matches!(c, '.' | '!' | '?' | ',' | ';'))
            {
                if let Some(last) = out_tokens.last_mut() {
                    if !last.ends_with(['.', '!', '?', ',', ';', ':']) {
                        last.push(punct);
                    }
                }
            }
            continue;
        }
        out_tokens.push(tok.to_string());
    }
    out_tokens.join(" ")
}

/// Strip XML tool leakage, markdown, tables, links, URLs, and code fences before speech synthesis.
pub(super) fn sanitize_for_speech(text: &str) -> String {
    let text = strip_model_xml_tags(text);
    let mut no_fences = String::with_capacity(text.len());
    let mut in_fence = false;
    for part in text.split("```") {
        if !in_fence {
            no_fences.push_str(part);
        } else {
            let trimmed = part.trim();
            let looks_like_code = trimmed.starts_with("rust")
                || trimmed.starts_with("python")
                || trimmed.starts_with("bash")
                || trimmed.starts_with("json")
                || trimmed.contains("fn ")
                || trimmed.contains("();");
            if !looks_like_code && !trimmed.is_empty() && trimmed.len() <= 280 {
                no_fences.push('\n');
                no_fences.push_str(&trimmed.replace("===", " "));
                no_fences.push('\n');
            } else {
                no_fences.push(' ');
            }
        }
        in_fence = !in_fence;
    }

    let mut unlinked = String::with_capacity(no_fences.len());
    let mut rest = no_fences.as_str();
    while let Some(open_b) = rest.find('[') {
        unlinked.push_str(&rest[..open_b]);
        let after_open = &rest[open_b + 1..];
        if let Some(close_b) = after_open.find("](") {
            let label = &after_open[..close_b];
            let after_paren = &after_open[close_b + 2..];
            if let Some(close_p) = after_paren.find(')') {
                unlinked.push_str(label);
                rest = &after_paren[close_p + 1..];
                continue;
            }
        }
        unlinked.push('[');
        rest = after_open;
    }
    unlinked.push_str(rest);

    let mut sentences = Vec::new();
    for raw_line in unlinked.lines() {
        let mut line = raw_line.trim().to_string();
        if line.is_empty() {
            continue;
        }
        let non_rule = line
            .chars()
            .filter(|c| !matches!(c, '|' | '-' | ':' | '=' | '_' | ' '))
            .count();
        if non_rule == 0 {
            continue;
        }
        if (line.starts_with('{') && line.ends_with('}') && line.contains("\":"))
            || (line.starts_with('[') && line.ends_with(']') && line.contains("\":"))
        {
            continue;
        }
        loop {
            let before = line.len();
            line = line.trim_start_matches(['>', '#', ' ', '\t']).to_string();
            if let Some(s) = line
                .strip_prefix("- ")
                .or_else(|| line.strip_prefix("* "))
                .or_else(|| line.strip_prefix("+ "))
                .or_else(|| line.strip_prefix("• "))
            {
                line = s.trim_start().to_string();
            }
            if line.len() == before {
                break;
            }
        }
        if line.is_empty() {
            continue;
        }
        if line.contains('|') {
            line = line
                .split('|')
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
        }
        let mut words = Vec::new();
        for tok in line.split_whitespace() {
            if tok.starts_with("http://") || tok.starts_with("https://") {
                continue;
            }
            let cleaned = tok
                .replace("**", "")
                .replace("__", "")
                .replace(['`', '*', '~', '#'], "");
            let cleaned = cleaned.trim();
            if !cleaned.is_empty() {
                words.push(cleaned.to_string());
            }
        }
        let mut prose = strip_ipa_and_phonetic_guides(&words.join(" "));
        prose = prose
            .replace(" .", ".")
            .replace(" ,", ",")
            .replace(" ?", "?")
            .replace(" !", "!")
            .trim()
            .trim_end_matches(['–', '—', '-'])
            .trim()
            .to_string();
        if prose.is_empty() {
            continue;
        }
        if !prose.ends_with(['.', '!', '?', ':', ';']) {
            prose.push('.');
        }
        sentences.push(prose);
    }
    sentences.join(" ")
}

pub(super) fn build_hive_identity_block(pool: &ProviderPool, tier: Tier) -> String {
    let throttled = pool.gpu_throttled();
    let healthy: Vec<String> = pool
        .endpoints()
        .iter()
        .filter(|e| e.tier != Tier::Embedding && e.is_available(throttled))
        .map(|e| format!("{}({})", e.name, e.model))
        .take(10)
        .collect();
    let roles_line =
        crate::hive::config::ModelsConfig::load(&crate::hive::config::ModelsConfig::default_path())
            .map(|c| {
                format!(
            "planner={} worker_fast={} worker_alt={} worker_strong={} critic={} executor={}",
            c.roles.planner,
            c.roles.worker_fast,
            c.roles.worker_alt,
            c.roles.worker_strong,
            c.roles.critic,
            c.roles.executor
        )
            })
            .unwrap_or_else(|_| "models.toml_unavailable".into());
    format!(
        "[hive_identity]\ncoordinator_tier={tier:?} healthy_endpoints={}/{}\nroles: {roles_line}\nactive_nodes: {}\n[/hive_identity]",
        healthy.len(),
        pool.endpoints().len(),
        healthy.join(", ")
    )
}

pub(super) fn format_skill_recipe_prose(recipe: &str) -> String {
    let trimmed = recipe.trim();
    if trimmed.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            let when = v
                .get("when_to_use")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .trim();
            let steps: Vec<&str> = match v.get("steps").and_then(|a| a.as_array()) {
                Some(arr) => arr.iter().filter_map(|x| x.as_str()).collect(),
                None => Vec::new(),
            };
            let mut parts = Vec::new();
            if !when.is_empty() {
                parts.push(when.to_string());
            }
            if !steps.is_empty() {
                parts.push(steps.join("; "));
            }
            if !parts.is_empty() {
                return parts.join(" — ").chars().take(240).collect();
            }
        }
    }
    trimmed.chars().take(220).collect()
}

pub(super) fn build_active_skills_block(
    memory: Option<&Arc<MemoryStore>>,
    user_text: &str,
) -> (String, Vec<String>) {
    let Some(mem) = memory else {
        return (String::new(), Vec::new());
    };
    let skills = crate::skills::match_relevant_skills(mem, user_text, 3);
    if skills.is_empty() {
        return (String::new(), Vec::new());
    }
    let mut matched_names = Vec::new();
    let lines: Vec<String> = skills
        .into_iter()
        .filter_map(|s| {
            let name = s.get("name")?.as_str()?;
            let recipe = s.get("recipe")?.as_str()?;
            let prose = format_skill_recipe_prose(recipe);
            if prose.is_empty() {
                None
            } else {
                matched_names.push(name.to_string());
                Some(format!("- {name}: {prose}"))
            }
        })
        .collect();
    if lines.is_empty() {
        (String::new(), Vec::new())
    } else {
        (
            format!(
                "\n\n[active_skills]\n{}\n[/active_skills]",
                lines.join("\n")
            ),
            matched_names,
        )
    }
}

pub(super) fn build_active_goals_block(memory: Option<&Arc<MemoryStore>>) -> String {
    let Some(mem) = memory else {
        return String::new();
    };
    let Ok(recs) = mem.workspace().list_domain("goal", 20) else {
        return String::new();
    };
    let lines: Vec<String> = recs
        .into_iter()
        .filter(|r| r.metadata.get("status").and_then(|s| s.as_str()) != Some("completed"))
        .take(6)
        .map(|r| {
            let prio = r
                .metadata
                .get("priority")
                .and_then(|s| s.as_str())
                .unwrap_or("normal");
            let notes: String = r.content.trim().chars().take(120).collect();
            if notes.is_empty() {
                format!("- [id:{}] {} ({prio})", r.id, r.title)
            } else {
                format!("- [id:{}] {} ({prio}): {notes}", r.id, r.title)
            }
        })
        .collect();
    if lines.is_empty() {
        String::new()
    } else {
        format!("\n\n[active_goals]\n{}\n[/active_goals]", lines.join("\n"))
    }
}

pub(super) fn build_known_people_block(memory: Option<&Arc<MemoryStore>>) -> String {
    let Some(mem) = memory else {
        return String::new();
    };
    let people = match mem.list_people(16) {
        Ok(list) => list,
        Err(err) => {
            tracing::warn!(%err, "failed listing known people for prompt context");
            return String::new();
        }
    };
    if people.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = people
        .into_iter()
        .filter_map(|p| {
            let title = p.get("title").and_then(|v| v.as_str()).unwrap_or("");
            if crate::face_id::is_placeholder_person_name(title) {
                return None;
            }
            let body = p.get("body")?.as_str()?;
            Some(format!("- {}", body.chars().take(240).collect::<String>()))
        })
        .collect();
    if lines.is_empty() {
        String::new()
    } else {
        format!("\n\n[known_people]\n{}\n[/known_people]", lines.join("\n"))
    }
}
