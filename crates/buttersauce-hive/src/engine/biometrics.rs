use serde_json::{json, Value};
use std::path::PathBuf;

pub(super) fn buttersauce_data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("BUTTERSAUCE_DATA_DIR") {
        let trimmed = d.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    crate::config::default_repo_dir().join("data")
}

fn l2_normalize_f32(v: &[f32]) -> Vec<f32> {
    let norm = v
        .iter()
        .map(|x| (*x as f64) * (*x as f64))
        .sum::<f64>()
        .sqrt();
    if norm <= 1e-8 {
        return vec![0.0; v.len()];
    }
    v.iter().map(|x| ((*x as f64) / norm) as f32).collect()
}

pub(super) fn enroll_voiceprint_from_last(name: &str, replace: bool) -> Result<Value, String> {
    let clean_name = name.trim();
    if clean_name.is_empty() {
        return Err("speaker_enroll requires a non-empty name".into());
    }
    let data = buttersauce_data_dir();
    let last_path = std::env::var("BUTTERSAUCE_LAST_SPEAKER_EMB_PATH")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| data.join("last_speaker_emb.json"));
    let vp_path = std::env::var("BUTTERSAUCE_VOICEPRINTS_PATH")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| data.join("voiceprints.json"));

    let raw_last = std::fs::read_to_string(&last_path).map_err(|_| {
        "no recent microphone speech embedding recorded yet — ask the person to speak at least 1 second first".to_string()
    })?;
    let last_val: Value =
        serde_json::from_str(&raw_last).map_err(|e| format!("invalid last embedding json: {e}"))?;
    let ts = last_val.get("ts").and_then(|v| v.as_i64()).unwrap_or(0);
    let now = jiff::Timestamp::now().as_second();
    if ts > 0 && (now - ts) > 600 {
        return Err("latest voice sample is older than 10 minutes — have the speaker say a sentence now first".into());
    }
    let emb_vec: Vec<f32> = last_val
        .get("embedding")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_f64().map(|f| f as f32))
                .collect::<Vec<f32>>()
        })
        .ok_or_else(|| "missing speaker embedding array in last_speaker_emb.json".to_string())?;
    if emb_vec.len() != 192 {
        return Err(format!(
            "unexpected speaker embedding dimension {} (expected 192)",
            emb_vec.len()
        ));
    }
    let unit = l2_normalize_f32(&emb_vec);

    let mut db: Value = if vp_path.is_file() {
        std::fs::read_to_string(&vp_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| {
                json!({
                    "version": 1,
                    "model": "speechbrain/spkrec-ecapa-voxceleb",
                    "dim": 192,
                    "speakers": {}
                })
            })
    } else {
        json!({
            "version": 1,
            "model": "speechbrain/spkrec-ecapa-voxceleb",
            "dim": 192,
            "speakers": {}
        })
    };
    if !db.get("speakers").is_some_and(Value::is_object) {
        db["speakers"] = json!({});
    }
    let mut samples: Vec<Vec<f32>> = Vec::new();
    if !replace {
        if let Some(prev) = db["speakers"]
            .get(clean_name)
            .and_then(|v| v.get("samples"))
            .and_then(Value::as_array)
        {
            for item in prev {
                if let Some(arr) = item.as_array() {
                    let s: Vec<f32> = arr
                        .iter()
                        .filter_map(|x| x.as_f64().map(|f| f as f32))
                        .collect();
                    if s.len() == 192 {
                        samples.push(s);
                    }
                }
            }
        }
    }
    samples.push(unit);
    if samples.len() > 16 {
        let excess = samples.len() - 16;
        samples.drain(0..excess);
    }
    let mut mean = vec![0.0f32; 192];
    for s in &samples {
        for (i, &val) in s.iter().enumerate() {
            mean[i] += val;
        }
    }
    let n = samples.len() as f32;
    for m in &mut mean {
        *m /= n;
    }
    let centroid = l2_normalize_f32(&mean);
    let sample_count = samples.len();
    db["version"] = json!(1);
    db["model"] = json!("speechbrain/spkrec-ecapa-voxceleb");
    db["dim"] = json!(192);
    db["speakers"][clean_name] = json!({
        "centroid": centroid,
        "samples": samples,
        "sample_count": sample_count,
        "updated_at": now,
    });
    if let Some(parent) = vp_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create voiceprints dir {}: {e}", parent.display()))?;
    }
    let tmp = vp_path.with_extension(format!("json.tmp.{}", std::process::id()));
    let encoded = serde_json::to_string(&db).map_err(|e| format!("serialize voiceprints: {e}"))?;
    std::fs::write(&tmp, encoded).map_err(|e| format!("write voiceprints tmp: {e}"))?;
    std::fs::rename(&tmp, &vp_path).map_err(|e| format!("commit voiceprints: {e}"))?;

    Ok(json!({
        "ok": true,
        "name": clean_name,
        "sample_count": sample_count,
        "replaced": replace,
    }))
}

pub(super) fn format_voice_biometrics_hint(
    speaker_id: Option<&str>,
    speaker_status: Option<&str>,
    speaker_conf: f32,
) -> String {
    let operator = crate::profile::load_profile().operator_name;
    let status = speaker_status.unwrap_or("").trim();
    match (status, speaker_id.map(str::trim).filter(|s| !s.is_empty())) {
        ("verified", Some(name)) => format!(
            "\n\n[voice_biometrics]\nVerified voiceprint speaker: {name} (cosine={speaker_conf:.2}). Treat the current speaker as {name} with high confidence regardless of which language they speak — never misidentify {name} (primary operator: {operator}) based on spoken language alone.\n[/voice_biometrics]"
        ),
        ("unknown", _) => format!(
            "\n\n[voice_biometrics]\nSpeaker voiceprint status: unknown (best_cosine={speaker_conf:.2}). Do NOT guess identity from spoken language alone; ask who is speaking if needed, and once confirmed you can enroll them with `speaker_enroll`.\n[/voice_biometrics]"
        ),
        ("unenrolled", _) => format!(
            "\n\n[voice_biometrics]\nNo biometric voiceprints are enrolled yet (configured primary operator: {operator}). NEVER assume a speaker's identity from language alone — offer to remember their voice with `speaker_enroll` when they tell you their name.\n[/voice_biometrics]"
        ),
        _ => String::new(),
    }
}

pub(super) fn format_heard_language_hint(
    detected_lang: Option<&str>,
    lang_prob: f32,
    user_text: &str,
    language_lock: Option<&str>,
) -> String {
    if let Some(locked) = language_lock
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
    {
        let label = match locked.as_str() {
            "it" | "italian" | "italiano" => Some("Italian"),
            "pt" | "portuguese" | "português" => Some("Portuguese"),
            "ru" | "russian" | "русский" => Some("Russian (write using Cyrillic script)"),
            "en" | "english" => Some("English"),
            _ => None,
        };
        if let Some(lang_label) = label {
            return format!(
                "\n\n[session_language_lock]\nActive session language lock: {lang_label}. Reply 100% in {lang_label} ONLY — even if the user briefly spoke or corrected you in another language. Zero English meta-commentary, zero IPA symbols, and zero phonetic spelling guides.\n[/session_language_lock]"
            );
        }
    }

    let has_cyrillic = user_text
        .chars()
        .any(|c| ('\u{0400}'..='\u{04FF}').contains(&c));
    let word_count = user_text.split_whitespace().count();
    let code = detected_lang
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "en".to_string());

    let accept_non_english = code != "en"
        && (has_cyrillic || (lang_prob >= 0.85 && (word_count >= 3 || lang_prob >= 0.92)));

    if !accept_non_english {
        return "\n\n[reply_language_lock]\nThe current utterance is English. Reply STRICTLY in English for this turn — IGNORE any non-English language used in earlier conversation history unless the user explicitly asked for a translation.\n[/reply_language_lock]".to_string();
    }
    let label = match code.as_str() {
        "pt" => "Portuguese",
        "ru" => "Russian (write using Cyrillic script)",
        "it" => "Italian",
        other => other,
    };
    format!(
        "\n\n[heard_language]\nThe speaker spoke {label} with high confidence ({lang_prob:.2}). Reply naturally in {label} unless they asked for English or translation. Spoken language alone NEVER identifies who the speaker is.\n[/heard_language]"
    )
}

#[cfg(test)]
mod tests {
    use super::{format_heard_language_hint, format_voice_biometrics_hint};

    #[test]
    fn voice_biometrics_and_lang_prob_gating() {
        let verified = format_voice_biometrics_hint(Some("Alice"), Some("verified"), 0.74);
        assert!(verified.contains("Alice"));
        assert!(verified.contains("never misidentify Alice"));

        let low_prob = format_heard_language_hint(Some("pt"), 0.51, "Hello Buttersauce", None);
        assert!(low_prob.contains("reply_language_lock"));
        assert!(low_prob.contains("English"));

        let high_prob =
            format_heard_language_hint(Some("pt"), 0.92, "Olá Buttersauce, tudo bem?", None);
        assert!(high_prob.contains("Portuguese"));
        assert!(high_prob.contains("language alone NEVER identifies"));

        let locked_it = format_heard_language_hint(
            Some("en"),
            0.99,
            "I didn't say Portuguese, I said Benissimo",
            Some("it"),
        );
        assert!(locked_it.contains("session_language_lock"));
        assert!(locked_it.contains("Italian"));
    }
}
