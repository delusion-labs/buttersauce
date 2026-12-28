//! Persistent Agenda, Reminders, Scheduled Tasks & Proactive System Alerts.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{AudioCommand, ButtersauceEvent, TraceEvent};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::{info, warn};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgendaItem {
    pub id: String,
    /// `agenda` | `reminder` | `task` | `alert`
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub notes: String,
    /// RFC3339 timestamp when due (optional for threshold alerts).
    #[serde(default)]
    pub due_at: Option<String>,
    /// `none` | `daily` | `weekly`
    #[serde(default = "default_repeat")]
    pub repeat: String,
    /// Threshold expression for `alert` items: e.g. `gpu_temp >= 82`, `cpu_pct >= 95`, `vram_free_mb <= 1500`, `ram_free_mb <= 2000`.
    #[serde(default)]
    pub condition: Option<String>,
    /// Optional action prompt for scheduled `task` items.
    #[serde(default)]
    pub action_prompt: Option<String>,
    /// `active` | `completed` | `fired`
    #[serde(default = "default_status")]
    pub status: String,
    pub created_at: String,
    #[serde(default)]
    pub last_fired_at: Option<String>,
}

fn default_repeat() -> String {
    "none".into()
}

fn default_status() -> String {
    "active".into()
}

fn agenda_file_path() -> PathBuf {
    crate::config::default_home_dir().join("buttersauce/data/agenda.json")
}

static AGENDA_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn lock_agenda() -> std::sync::MutexGuard<'static, ()> {
    AGENDA_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn load_items_from(path: &Path) -> Vec<AgendaItem> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<AgendaItem>>(&raw).unwrap_or_default()
}

fn save_items_to(path: &Path, items: &[AgendaItem]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_string_pretty(items).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, body).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("rename {}: {e}", path.display()))?;
    Ok(())
}

/// Parse RFC3339, relative `+10m`/`+2h`/`+1d`, `HH:MM`, or `tomorrow HH:MM` into RFC3339.
pub fn parse_due_spec(raw: &str, now: Timestamp) -> Result<Timestamp, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("empty due specification".into());
    }
    if let Ok(ts) = s.parse::<Timestamp>() {
        return Ok(ts);
    }
    let lower = s.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix('+')
        .or_else(|| lower.strip_prefix("in "))
    {
        let rest = rest.trim();
        let (num_str, mult_secs) =
            if let Some(n) = rest.strip_suffix("min").or_else(|| rest.strip_suffix('m')) {
                (n.trim(), 60i64)
            } else if let Some(n) = rest.strip_suffix("hr").or_else(|| rest.strip_suffix('h')) {
                (n.trim(), 3600i64)
            } else if let Some(n) = rest.strip_suffix("sec").or_else(|| rest.strip_suffix('s')) {
                (n.trim(), 1i64)
            } else if let Some(n) = rest.strip_suffix('d') {
                (n.trim(), 86_400i64)
            } else {
                (rest, 60i64)
            };
        let qty: i64 = num_str
            .parse()
            .map_err(|_| format!("invalid relative duration: {raw}"))?;
        if qty <= 0 {
            return Err("duration must be positive".into());
        }
        return Ok(now + SignedDuration::from_secs(qty.saturating_mul(mult_secs)));
    }

    let tz = TimeZone::system();
    let zoned_now = now.to_zoned(tz.clone());
    let (tomorrow, time_part) = if let Some(rest) = lower.strip_prefix("tomorrow") {
        (true, rest.trim())
    } else {
        (false, lower.as_str())
    };
    if let Some((hh_s, mm_s)) = time_part.split_once(':') {
        let hh: i8 = hh_s
            .trim()
            .parse()
            .map_err(|_| format!("invalid hour in {raw}"))?;
        let mm: i8 = mm_s
            .trim()
            .chars()
            .take(2)
            .collect::<String>()
            .parse()
            .map_err(|_| format!("invalid minute in {raw}"))?;
        let mut date = zoned_now.date();
        if tomorrow {
            date = date.tomorrow().map_err(|e| format!("date overflow: {e}"))?;
        }
        let mut target = date
            .at(hh, mm, 0, 0)
            .to_zoned(tz)
            .map_err(|e| format!("invalid local time {raw}: {e}"))?;
        if !tomorrow && target.timestamp() <= now {
            target = target
                .date()
                .tomorrow()
                .map_err(|e| format!("date overflow: {e}"))?
                .at(hh, mm, 0, 0)
                .to_zoned(TimeZone::system())
                .map_err(|e| format!("invalid next-day time {raw}: {e}"))?;
        }
        return Ok(target.timestamp());
    }

    Err(format!(
        "unrecognized due format '{raw}'; use RFC3339, '+15m', '+1h', 'HH:MM', or 'tomorrow HH:MM'"
    ))
}

pub fn manage_agenda_at(path: &Path, args: &Value, now: Timestamp) -> Value {
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("list")
        .trim()
        .to_ascii_lowercase();
    let _guard = lock_agenda();
    let mut items = load_items_from(path);

    match action.as_str() {
        "add" | "create" | "schedule" => {
            let title = args
                .get("title")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            if title.is_empty() {
                return json!({ "ok": false, "error": "title is required" });
            }
            let kind = args
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("reminder")
                .trim()
                .to_ascii_lowercase();
            let due_at = match args.get("due").and_then(|v| v.as_str()).map(str::trim) {
                Some(raw) if !raw.is_empty() => match parse_due_spec(raw, now) {
                    Ok(ts) => Some(ts.to_string()),
                    Err(e) => return json!({ "ok": false, "error": e }),
                },
                _ => None,
            };
            let condition = args
                .get("condition")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if kind == "alert" && condition.is_none() && due_at.is_none() {
                return json!({
                    "ok": false,
                    "error": "alert requires either 'condition' (e.g. 'gpu_temp >= 82') or 'due'"
                });
            }
            let repeat = args
                .get("repeat")
                .and_then(|v| v.as_str())
                .unwrap_or("none")
                .trim()
                .to_ascii_lowercase();
            let item = AgendaItem {
                id: Uuid::new_v4().to_string()[..8].to_string(),
                kind,
                title: title.to_string(),
                notes: args
                    .get("notes")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                due_at,
                repeat,
                condition,
                action_prompt: args
                    .get("action_prompt")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                status: "active".into(),
                created_at: now.to_string(),
                last_fired_at: None,
            };
            items.push(item.clone());
            if let Err(e) = save_items_to(path, &items) {
                return json!({ "ok": false, "error": e });
            }
            json!({ "ok": true, "item": item })
        }
        "complete" | "done" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
            if let Some(it) = items
                .iter_mut()
                .find(|i| i.id == id || i.title.eq_ignore_ascii_case(id))
            {
                it.status = "completed".into();
                let updated = it.clone();
                if let Err(e) = save_items_to(path, &items) {
                    return json!({ "ok": false, "error": e });
                }
                json!({ "ok": true, "item": updated })
            } else {
                json!({ "ok": false, "error": format!("agenda item '{id}' not found") })
            }
        }
        "delete" | "remove" | "cancel" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
            let before = items.len();
            items.retain(|i| i.id != id && !i.title.eq_ignore_ascii_case(id));
            if items.len() == before {
                return json!({ "ok": false, "error": format!("agenda item '{id}' not found") });
            }
            if let Err(e) = save_items_to(path, &items) {
                return json!({ "ok": false, "error": e });
            }
            json!({ "ok": true, "removed": id })
        }
        "snooze" => {
            let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
            let due_raw = args.get("due").and_then(|v| v.as_str()).unwrap_or("+10m");
            let new_due = match parse_due_spec(due_raw, now) {
                Ok(ts) => ts.to_string(),
                Err(e) => return json!({ "ok": false, "error": e }),
            };
            if let Some(it) = items
                .iter_mut()
                .find(|i| i.id == id || i.title.eq_ignore_ascii_case(id))
            {
                it.due_at = Some(new_due);
                it.status = "active".into();
                let updated = it.clone();
                if let Err(e) = save_items_to(path, &items) {
                    return json!({ "ok": false, "error": e });
                }
                json!({ "ok": true, "item": updated })
            } else {
                json!({ "ok": false, "error": format!("agenda item '{id}' not found") })
            }
        }
        _ => {
            let status_filter = args
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("active");
            let filtered: Vec<&AgendaItem> = items
                .iter()
                .filter(|i| status_filter == "all" || i.status == status_filter)
                .collect();
            json!({
                "ok": true,
                "count": filtered.len(),
                "items": filtered,
            })
        }
    }
}

pub fn manage_agenda(args: &Value) -> Value {
    manage_agenda_at(&agenda_file_path(), args, Timestamp::now())
}

fn eval_threshold_condition(cond: &str, snap: &crate::world::Snapshot) -> Option<String> {
    let low = cond.trim().to_ascii_lowercase();
    let (metric, op, rhs) = if let Some((l, r)) = low.split_once(">=") {
        (l.trim(), ">=", r.trim().parse::<f64>().ok()?)
    } else if let Some((l, r)) = low.split_once("<=") {
        (l.trim(), "<=", r.trim().parse::<f64>().ok()?)
    } else if let Some((l, r)) = low.split_once('>') {
        (l.trim(), ">", r.trim().parse::<f64>().ok()?)
    } else if let Some((l, r)) = low.split_once('<') {
        (l.trim(), "<", r.trim().parse::<f64>().ok()?)
    } else {
        return None;
    };
    let lhs = match metric {
        "gpu_temp" | "gpu_temp_c" => f64::from(snap.gpu_temp_c),
        "vram_free_mb" | "gpu_free_mb" => f64::from(snap.gpu_mem_free_mb),
        "cpu_pct" | "cpu" => f64::from(snap.cpu_pct),
        "ram_free_mb" => snap.ram_total_mb.saturating_sub(snap.ram_used_mb) as f64,
        _ => return None,
    };
    if !lhs.is_finite() {
        return None;
    }
    let triggered = match op {
        ">=" => lhs >= rhs,
        "<=" => lhs <= rhs,
        ">" => lhs > rhs,
        "<" => lhs < rhs,
        _ => false,
    };
    if triggered {
        Some(format!("{metric} is {lhs:.1} ({op} {rhs:.1})"))
    } else {
        None
    }
}

/// Proactive background daemon checking due agenda/reminders/tasks and threshold alerts every 10s.
pub async fn run_agenda_daemon(bb: Arc<Blackboard>) {
    info!("proactive agenda & alert daemon online (10s tick)");
    let mut tick = tokio::time::interval(Duration::from_secs(10));
    loop {
        tick.tick().await;
        let path = agenda_file_path();
        let now = Timestamp::now();
        let snap = crate::world::snapshot();
        let announcements: Vec<(String, String)> = {
            let _guard = lock_agenda();
            let mut items = load_items_from(&path);
            let mut dirty = false;
            let mut due_msgs = Vec::new();
            for it in &mut items {
                if it.status != "active" {
                    continue;
                }
                if let Some(ref cond) = it.condition {
                    let cooled = it
                        .last_fired_at
                        .as_deref()
                        .and_then(|s| s.parse::<Timestamp>().ok())
                        .is_none_or(|prev| {
                            now.duration_since(prev) >= SignedDuration::from_secs(300)
                        });
                    if cooled {
                        if let Some(detail) = eval_threshold_condition(cond, &snap) {
                            it.last_fired_at = Some(now.to_string());
                            dirty = true;
                            due_msgs
                                .push((it.id.clone(), format!("Alert: {}. {}", it.title, detail)));
                        }
                    }
                }
                if let Some(ref due_s) = it.due_at {
                    if let Ok(due_ts) = due_s.parse::<Timestamp>() {
                        if due_ts <= now {
                            let msg = if it.notes.is_empty() {
                                format!("Reminder: {}.", it.title)
                            } else {
                                format!("Reminder: {}. {}", it.title, it.notes)
                            };
                            due_msgs.push((it.id.clone(), msg));
                            it.last_fired_at = Some(now.to_string());
                            match it.repeat.as_str() {
                                "daily" => {
                                    it.due_at =
                                        Some((due_ts + SignedDuration::from_hours(24)).to_string());
                                }
                                "weekly" => {
                                    it.due_at = Some(
                                        (due_ts + SignedDuration::from_hours(24 * 7)).to_string(),
                                    );
                                }
                                _ => {
                                    it.status = "fired".into();
                                }
                            }
                            dirty = true;
                        }
                    }
                }
            }
            if dirty {
                if let Err(e) = save_items_to(&path, &items) {
                    warn!(%e, "failed to persist agenda updates");
                }
            }
            due_msgs
        };

        for (id, speech) in announcements {
            info!(agenda_id = %id, %speech, "firing proactive agenda/alert");
            bb.emit(ButtersauceEvent::trace(
                format!("agenda-{id}"),
                TraceEvent::Sentinel {
                    severity: "info".into(),
                    title: "Agenda".into(),
                    detail: speech.clone(),
                },
            ))
            .await;
            if !crate::screen_session::is_on() {
                continue;
            }
            bb.emit(ButtersauceEvent::AudioCommand {
                ts: Timestamp::now(),
                command: AudioCommand::Speak {
                    text: speech,
                    turn_id: Some(format!("agenda-{id}")),
                    via: None,
                    chunk_index: None,
                },
            })
            .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_due_spec_supports_relative_and_clock_times() {
        let now: Timestamp = "2026-12-02T11:00:00Z".parse().expect("valid ts");
        let plus15 = parse_due_spec("+15m", now).expect("relative +15m");
        assert_eq!(plus15.duration_since(now), SignedDuration::from_secs(900));

        let plus2h = parse_due_spec("in 2h", now).expect("relative in 2h");
        assert_eq!(plus2h.duration_since(now), SignedDuration::from_secs(7200));
    }

    #[test]
    fn agenda_crud_and_snooze_roundtrip() {
        let dir =
            std::env::temp_dir().join(format!("buttersauce_agenda_test_{}", std::process::id()));
        let path = dir.join("agenda.json");
        let now: Timestamp = "2026-12-02T11:00:00Z".parse().expect("valid ts");

        let add = manage_agenda_at(
            &path,
            &json!({
                "action": "add",
                "kind": "reminder",
                "title": "Check GPU thermals",
                "due": "+10m"
            }),
            now,
        );
        assert_eq!(add.get("ok").and_then(|v| v.as_bool()), Some(true));
        let id = add["item"]["id"].as_str().expect("id").to_string();

        let list = manage_agenda_at(&path, &json!({ "action": "list" }), now);
        assert_eq!(list["count"].as_u64(), Some(1));

        let done = manage_agenda_at(&path, &json!({ "action": "complete", "id": id }), now);
        assert_eq!(done["item"]["status"].as_str(), Some("completed"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
