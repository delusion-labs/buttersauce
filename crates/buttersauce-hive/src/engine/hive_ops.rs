//! Hive inspection, multi-model consensus/role delegation, skill management, and goal persistence.

use std::sync::Arc;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{ButtersauceEvent, TraceEvent};
use serde_json::{json, Value};

use super::prompt::strip_model_xml_tags;
use crate::llm::{ProviderPool, Tier};
use crate::memory::MemoryStore;

fn has_nonempty_env(name: &str) -> bool {
    std::env::var(name)
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
}

pub(super) fn configured_api_status() -> Value {
    json!({
        "nvidia_nim": has_nonempty_env("NVIDIA_NIM_API_KEY") || has_nonempty_env("NVIDIA_API_KEY"),
        "groq": has_nonempty_env("GROQ_API_KEY"),
        "openrouter": has_nonempty_env("OPENROUTER_API_KEY"),
        "gemini": has_nonempty_env("GEMINI_API_KEY") || has_nonempty_env("GOOGLE_API_KEY"),
        "ollama_local": std::env::var("OLLAMA_API_BASE").unwrap_or_else(|_| "http://127.0.0.1:11434".into()),
        "subsystems": [
            "brain_ooda",
            "sentinel_cortex",
            "gpu_guard",
            "omniscience",
            "context_engine",
            "memory_curator",
            "dag_planner",
            "skills",
            "dev_fleet",
            "lab_bench",
            "home_twin",
            "auto_obd"
        ],
        "desk_tools": [
            "hive_inspect",
            "hive_delegate",
            "skill_manage",
            "sandbox_exec",
            "vision_look",
            "web_search",
            "geo_radar",
            "memory_recall",
            "memory_remember",
            "hud_dispatch",
            "sys_inspect",
            "verify_workspace",
            "voice_fx",
            "notepad_write",
            "usb_read"
        ]
    })
}

pub(super) fn build_hive_inspect(
    pool: &ProviderPool,
    memory: Option<&Arc<MemoryStore>>,
    scope: &str,
) -> Value {
    let snap = pool.snapshot();
    let cfg =
        crate::hive::config::ModelsConfig::load(&crate::hive::config::ModelsConfig::default_path())
            .ok();
    let skills = match memory {
        Some(m) => match m.top_skills(20) {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!(%err, "build_hive_inspect failed reading top_skills");
                Vec::new()
            }
        },
        None => Vec::new(),
    };
    let apis = configured_api_status();

    match scope {
        "models" => json!({ "ok": true, "pool": snap }),
        "roles" => json!({
            "ok": true,
            "roles": cfg.as_ref().map(|c| &c.roles),
            "thresholds": cfg.as_ref().map(|c| &c.thresholds),
        }),
        "apis" => json!({ "ok": true, "apis": apis }),
        "subsystems" => json!({
            "ok": true,
            "subsystems": apis.get("subsystems").cloned().unwrap_or_else(|| json!([])),
            "desk_tools": apis.get("desk_tools").cloned().unwrap_or_else(|| json!([])),
        }),
        "skills" => json!({
            "ok": true,
            "skill_count": skills.len(),
            "skills": skills,
        }),
        _ => json!({
            "ok": true,
            "pool": snap,
            "roles": cfg.as_ref().map(|c| &c.roles),
            "thresholds": cfg.as_ref().map(|c| &c.thresholds),
            "configured_models": cfg.as_ref().map(|c| &c.models),
            "apis": apis,
            "skill_count": skills.len(),
            "skills": skills,
        }),
    }
}

fn pick_delegate_endpoints(
    pool: &ProviderPool,
    role: &str,
) -> Vec<Arc<crate::llm::pool::ProviderEndpoint>> {
    let throttled = pool.gpu_throttled();
    let healthy: Vec<Arc<crate::llm::pool::ProviderEndpoint>> = pool
        .endpoints()
        .iter()
        .filter(|e| e.tier != Tier::Embedding && e.is_available(throttled))
        .cloned()
        .collect();
    if healthy.is_empty() {
        return Vec::new();
    }

    let sel = role.trim().to_ascii_lowercase();
    if sel == "consensus" || sel == "council" {
        let mut chosen: Vec<Arc<crate::llm::pool::ProviderEndpoint>> = Vec::new();
        for tier in [Tier::DeepReasoning, Tier::FastVoice] {
            if let Some(ep) = healthy.iter().find(|e| e.tier == tier && !e.is_local_gpu) {
                chosen.push(Arc::clone(ep));
                break;
            }
        }
        if let Some(ep_a) = chosen.first().cloned() {
            let a_vendor = ep_a.model.split('/').next().unwrap_or(ep_a.name.as_str());
            if let Ok(cfg) = crate::hive::config::ModelsConfig::load(
                &crate::hive::config::ModelsConfig::default_path(),
            ) {
                if let Some(critic_prof) = cfg.role_model("critic") {
                    if let Some(critic_ep) = healthy.iter().find(|e| {
                        (e.name == critic_prof.provider || e.model == critic_prof.model)
                            && e.model.split('/').next().unwrap_or(e.name.as_str()) != a_vendor
                    }) {
                        chosen.push(Arc::clone(critic_ep));
                        return chosen;
                    }
                }
            }
            for tier in [Tier::DeepReasoning, Tier::FastVoice] {
                for ep in healthy.iter().filter(|e| e.tier == tier && !e.is_local_gpu) {
                    let ep_vendor = ep.model.split('/').next().unwrap_or(ep.name.as_str());
                    if ep_vendor != a_vendor {
                        chosen.push(Arc::clone(ep));
                        return chosen;
                    }
                }
            }
        }
        return chosen;
    }

    if let Ok(cfg) =
        crate::hive::config::ModelsConfig::load(&crate::hive::config::ModelsConfig::default_path())
    {
        if let Some(profile) = cfg.role_model(&sel) {
            if let Some(ep) = healthy
                .iter()
                .find(|e| e.name == profile.provider || e.model == profile.model)
            {
                return vec![Arc::clone(ep)];
            }
        }
    }

    if let Some(ep) = healthy.iter().find(|e| {
        e.name.to_ascii_lowercase().contains(&sel) || e.model.to_ascii_lowercase().contains(&sel)
    }) {
        return vec![Arc::clone(ep)];
    }

    healthy.into_iter().take(1).collect()
}

pub(super) async fn run_hive_delegate(
    bb: &Arc<Blackboard>,
    pool: &ProviderPool,
    turn_id: &str,
    step: u8,
    role: &str,
    task: &str,
    context: &str,
) -> Value {
    if task.trim().is_empty() {
        return json!({ "ok": false, "error": "hive_delegate requires non-empty task" });
    }
    let prompt = if context.trim().is_empty() {
        task.trim().to_string()
    } else {
        format!(
            "{}\n\n[Grounded context]\n{}",
            task.trim(),
            context.chars().take(4000).collect::<String>()
        )
    };
    let sys = "You are a specialist node inside the BUTTERSAUCE Hive Mind. Provide concise, rigorous, evidence-grounded analysis or critique. Do not fabricate files or telemetry.";
    let endpoints = pick_delegate_endpoints(pool, role);

    let mut responses = Vec::new();
    if endpoints.len() >= 2 {
        let ep_a = &endpoints[0];
        let ep_b = &endpoints[1];
        let (res_a, mut res_b) = tokio::join!(
            crate::llm::pool::chat_one_public(pool.client_ref(), ep_a, &prompt, Some(sys), 768),
            crate::llm::pool::chat_one_public(pool.client_ref(), ep_b, &prompt, Some(sys), 768),
        );
        let mut critic_purpose = "critic".to_string();
        let critic_throttled = matches!(res_b.as_ref(), Err(err) if err.contains("429"));
        if critic_throttled {
            let throttled = pool.gpu_throttled();
            let candidates: Vec<Arc<crate::llm::pool::ProviderEndpoint>> = pool
                .endpoints()
                .iter()
                .filter(|ep| {
                    ep.is_available(throttled)
                        && ep.tier != Tier::Embedding
                        && ep.name != ep_a.name
                        && ep.name != ep_b.name
                        && !ep.name.to_ascii_lowercase().contains("gemini")
                        && !ep.model.to_ascii_lowercase().contains("gemini")
                })
                .cloned()
                .collect();
            for ep_fb in candidates {
                if let Ok(reply) = crate::llm::pool::chat_one_public(
                    pool.client_ref(),
                    &ep_fb,
                    &prompt,
                    Some(sys),
                    768,
                )
                .await
                {
                    res_b = Ok(reply);
                    critic_purpose = "critic_fallback".to_string();
                    break;
                }
            }
        }
        for (idx, res_item) in [res_a, res_b].into_iter().enumerate() {
            let ep_ref = if idx == 0 { ep_a } else { ep_b };
            let fam = crate::hive::config::ModelsConfig::load(
                &crate::hive::config::ModelsConfig::default_path(),
            )
            .ok()
            .and_then(|c| {
                c.models
                    .iter()
                    .find(|m| m.model == ep_ref.model || m.provider == ep_ref.name)
                    .map(|m| m.family.clone())
            })
            .unwrap_or_else(|| {
                ep_ref
                    .model
                    .split('/')
                    .next()
                    .unwrap_or("unknown")
                    .to_string()
            });
            let (ok_flag, err_txt, model_name, prov_name, lat_ms, ttft_ms, pt, ct, rt) =
                match &res_item {
                    Ok(r) => (
                        true,
                        String::new(),
                        r.model.clone(),
                        r.provider.clone(),
                        r.total_ms,
                        r.ttft_ms,
                        r.prompt_tokens,
                        r.completion_tokens,
                        r.reasoning_tokens,
                    ),
                    Err(e) => (
                        false,
                        e.chars().take(200).collect(),
                        ep_ref.model.clone(),
                        ep_ref.name.clone(),
                        0,
                        0,
                        0,
                        0,
                        0,
                    ),
                };
            let fam = if idx == 1 && critic_purpose == "critic_fallback" {
                model_name
                    .split('/')
                    .next()
                    .unwrap_or("unknown")
                    .to_string()
            } else {
                fam
            };
            if let Some(store) = crate::turn_log::TurnLogStore::global() {
                let rec = crate::turn_log::ModelCallRecord {
                    turn_id: turn_id.to_string(),
                    ts: jiff::Timestamp::now().to_string(),
                    role: if idx == 0 {
                        "consensus_primary".into()
                    } else {
                        "critic".into()
                    },
                    provider: prov_name,
                    model: model_name,
                    family: fam,
                    purpose: if idx == 0 {
                        role.to_string()
                    } else {
                        critic_purpose.clone()
                    },
                    ok: ok_flag,
                    error: err_txt,
                    duration_ms: lat_ms,
                    ttft_ms,
                    prompt_tokens: pt,
                    completion_tokens: ct,
                    reasoning_tokens: rt,
                };
                match tokio::task::spawn_blocking(move || store.record_model_call(&rec)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        tracing::warn!(%err, "hive_delegate failed persisting model_call");
                    }
                    Err(err) => {
                        tracing::warn!(%err, "hive_delegate model_call persistence task failed");
                    }
                }
            }
            if let Ok(r) = res_item {
                bb.emit(ButtersauceEvent::trace(
                    turn_id,
                    TraceEvent::Thought {
                        step,
                        phase: "HiveDelegate".into(),
                        reasoning: format!(
                            "consensus specialist {} replied in {}ms",
                            r.model, r.ttft_ms
                        ),
                        model: r.model.clone(),
                        elapsed_ms: r.ttft_ms,
                    },
                ))
                .await;
                responses.push(json!({
                    "provider": r.provider,
                    "model": r.model,
                    "latency_ms": r.ttft_ms,
                    "text": strip_model_xml_tags(&r.text),
                }));
            }
        }
    } else if let Some(ep) = endpoints.first() {
        if let Ok(r) =
            crate::llm::pool::chat_one_public(pool.client_ref(), ep, &prompt, Some(sys), 768).await
        {
            bb.emit(ButtersauceEvent::trace(
                turn_id,
                TraceEvent::Thought {
                    step,
                    phase: "HiveDelegate".into(),
                    reasoning: format!(
                        "specialist role={} -> {} replied in {}ms",
                        role, r.model, r.ttft_ms
                    ),
                    model: r.model.clone(),
                    elapsed_ms: r.ttft_ms,
                },
            ))
            .await;
            responses.push(json!({
                "provider": r.provider,
                "model": r.model,
                "latency_ms": r.ttft_ms,
                "text": strip_model_xml_tags(&r.text),
            }));
        }
    }

    if responses.is_empty() {
        match pool
            .chat(Tier::DeepReasoning, &prompt, Some(sys), 768, false)
            .await
        {
            Ok(r) => responses.push(json!({
                "provider": r.provider,
                "model": r.model,
                "latency_ms": r.ttft_ms,
                "text": strip_model_xml_tags(&r.text),
            })),
            Err(err) => {
                return json!({ "ok": false, "error": format!("hive_delegate failed: {err}") });
            }
        }
    }

    json!({
        "ok": true,
        "role": role,
        "responses": responses,
    })
}

pub(super) async fn run_skill_manage(
    pool: &ProviderPool,
    memory: Option<&Arc<MemoryStore>>,
    args: &Value,
) -> Value {
    let Some(mem) = memory else {
        return json!({ "ok": false, "error": "memory unavailable" });
    };
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("list")
        .trim()
        .to_ascii_lowercase();
    let m = Arc::clone(mem);
    match action.as_str() {
        "list" => {
            let res = tokio::task::spawn_blocking(move || m.top_skills(25)).await;
            match res {
                Ok(Ok(skills)) => json!({ "ok": true, "count": skills.len(), "skills": skills }),
                Ok(Err(e)) => json!({ "ok": false, "error": e }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "recall" => {
            let q = args
                .get("query")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let res = tokio::task::spawn_blocking(move || {
                crate::skills::match_relevant_skills(&m, &q, 5)
            })
            .await;
            match res {
                Ok(skills) => json!({ "ok": true, "count": skills.len(), "skills": skills }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "learn" => {
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let recipe = args
                .get("recipe")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if name.is_empty() || recipe.is_empty() {
                return json!({ "ok": false, "error": "action='learn' requires non-empty name and recipe" });
            }
            let n = name.clone();
            let r = recipe.clone();
            let res = tokio::task::spawn_blocking(move || {
                m.upsert_skill(&n, &r, None)?;
                if let Err(err) = m.remember("skill", &n, &r, json!({ "source": "skill_manage" })) {
                    tracing::warn!(skill = %n, %err, "skill_manage failed recording skill episode");
                }
                Ok::<(), String>(())
            })
            .await;
            match res {
                Ok(Ok(())) => json!({ "ok": true, "saved": name, "recipe": recipe }),
                Ok(Err(e)) => json!({ "ok": false, "error": e }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "distill" => {
            let notes = args
                .get("notes")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if notes.is_empty() {
                return json!({ "ok": false, "error": "action='distill' requires non-empty notes" });
            }
            let prompt = format!(
                "Turn these operational notes into a reusable BUTTERSAUCE skill JSON with keys name (kebab-case), when_to_use, steps (array of 3-5 short strings). Output raw JSON only:\n{}",
                notes.chars().take(2500).collect::<String>()
            );
            let resp = match pool
                .chat(
                    Tier::FastVoice,
                    &prompt,
                    Some("Output valid JSON only with keys name, when_to_use, steps."),
                    400,
                    true,
                )
                .await
            {
                Ok(r) => r,
                Err(e) => return json!({ "ok": false, "error": e }),
            };
            let clean = resp
                .text
                .trim()
                .trim_start_matches("```json")
                .trim_start_matches("```")
                .trim_end_matches("```")
                .trim()
                .to_string();
            let parsed_name = serde_json::from_str::<Value>(&clean)
                .ok()
                .and_then(|v| v.get("name").and_then(|s| s.as_str()).map(str::to_string))
                .unwrap_or_else(|| "distilled-workflow".to_string());
            let n = parsed_name.clone();
            let c = clean.clone();
            let res = tokio::task::spawn_blocking(move || m.upsert_skill(&n, &c, None)).await;
            match res {
                Ok(Ok(())) => json!({ "ok": true, "distilled": parsed_name, "recipe": clean }),
                Ok(Err(e)) => json!({ "ok": false, "error": e }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        other => json!({ "ok": false, "error": format!("unknown skill_manage action {other}") }),
    }
}

pub(super) async fn run_goal_manage(memory: Option<&Arc<MemoryStore>>, args: &Value) -> Value {
    let Some(mem) = memory else {
        return json!({ "ok": false, "error": "memory store offline" });
    };
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("list")
        .trim()
        .to_ascii_lowercase();
    let m = Arc::clone(mem);
    match action.as_str() {
        "add" => {
            let title = args
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if title.is_empty() {
                return json!({ "ok": false, "error": "goal_manage add requires non-empty title" });
            }
            let notes = args
                .get("notes")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let priority = args
                .get("priority")
                .and_then(|v| v.as_str())
                .unwrap_or("normal")
                .trim()
                .to_string();
            let t = title.clone();
            let p = priority.clone();
            let res = tokio::task::spawn_blocking(move || {
                m.remember(
                    "goal",
                    &t,
                    &notes,
                    json!({ "status": "active", "priority": p, "source": "goal_manage" }),
                )
            })
            .await;
            match res {
                Ok(Ok(id)) => json!({ "ok": true, "id": id, "title": title, "priority": priority }),
                Ok(Err(e)) => json!({ "ok": false, "error": e }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "list" => {
            let res =
                tokio::task::spawn_blocking(move || m.workspace().list_domain("goal", 40)).await;
            match res {
                Ok(Ok(recs)) => {
                    let goals: Vec<Value> = recs
                        .into_iter()
                        .map(|r| {
                            json!({
                                "id": r.id,
                                "title": r.title,
                                "notes": r.content,
                                "status": r.metadata.get("status").and_then(|v| v.as_str()).unwrap_or("active"),
                                "priority": r.metadata.get("priority").and_then(|v| v.as_str()).unwrap_or("normal"),
                            })
                        })
                        .collect();
                    json!({ "ok": true, "goals": goals })
                }
                Ok(Err(e)) => json!({ "ok": false, "error": e.to_string() }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "complete" | "delete" => {
            let req_id = args.get("id").and_then(|v| v.as_i64());
            let title_q = args
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let is_complete = action == "complete";
            let res = tokio::task::spawn_blocking(move || -> Result<Value, String> {
                let recs = m
                    .workspace()
                    .list_domain("goal", 60)
                    .map_err(|e| e.to_string())?;
                let found = recs.into_iter().find(|r| {
                    if let Some(id) = req_id {
                        r.id == id
                    } else {
                        !title_q.is_empty() && r.title.to_ascii_lowercase().contains(&title_q)
                    }
                });
                let Some(mut rec) = found else {
                    return Ok(json!({ "ok": false, "error": "matching goal not found" }));
                };
                if is_complete {
                    if let Some(obj) = rec.metadata.as_object_mut() {
                        obj.insert("status".into(), json!("completed"));
                    } else {
                        rec.metadata = json!({ "status": "completed" });
                    }
                    let ok = m
                        .workspace()
                        .update_metadata(rec.id, &rec.metadata)
                        .map_err(|e| e.to_string())?;
                    Ok(json!({ "ok": ok, "completed_id": rec.id, "title": rec.title }))
                } else {
                    let ok = m
                        .workspace()
                        .delete_node(rec.id)
                        .map_err(|e| e.to_string())?;
                    Ok(json!({ "ok": ok, "deleted_id": rec.id, "title": rec.title }))
                }
            })
            .await;
            match res {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => json!({ "ok": false, "error": e }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        other => json!({ "ok": false, "error": format!("unknown goal_manage action '{other}'") }),
    }
}

pub(super) async fn run_mission_manage(args: &Value) -> Value {
    let Some(store) = crate::mission::MissionStore::global() else {
        return json!({ "ok": false, "error": "mission store unavailable" });
    };
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("list")
        .trim()
        .to_ascii_lowercase();
    let store = Arc::clone(store);
    let args = args.clone();
    match tokio::task::spawn_blocking(move || match action.as_str() {
        "start" | "create" => {
            let goal = args
                .get("goal")
                .or_else(|| args.get("title"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if goal.is_empty() {
                return json!({ "ok": false, "error": "mission_manage start requires non-empty goal" });
            }
            let max_steps = args
                .get("max_steps")
                .and_then(|v| v.as_u64())
                .unwrap_or(30) as usize;
            let approval_required = args
                .get("approval_required")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let repo = args
                .get("repo_path")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(std::path::PathBuf::from)
                .unwrap_or_else(crate::config::default_repo_dir);
            match store.create_mission(goal, &repo, max_steps, approval_required) {
                Ok(m) => json!({ "ok": true, "mission": m }),
                Err(e) => json!({ "ok": false, "error": e }),
            }
        }
        "status" | "get" => {
            let id = args
                .get("mission_id")
                .or_else(|| args.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if id.is_empty() {
                return json!({ "ok": false, "error": "mission_id required" });
            }
            match store.get_mission(id) {
                Ok(Some(detail)) => json!({ "ok": true, "detail": detail }),
                Ok(None) => json!({ "ok": false, "error": "mission not found" }),
                Err(e) => json!({ "ok": false, "error": e }),
            }
        }
        "approve" => {
            let id = args
                .get("mission_id")
                .or_else(|| args.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            match store.approve_mission(id) {
                Ok(true) => json!({ "ok": true, "approved": true, "mission_id": id }),
                Ok(false) => json!({ "ok": false, "error": "mission not found" }),
                Err(e) => json!({ "ok": false, "error": e }),
            }
        }
        "cancel" => {
            let id = args
                .get("mission_id")
                .or_else(|| args.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            match store.cancel_mission(id) {
                Ok(true) => json!({ "ok": true, "cancelled": true, "mission_id": id }),
                Ok(false) => json!({ "ok": false, "error": "mission not found or already completed" }),
                Err(e) => json!({ "ok": false, "error": e }),
            }
        }
        _ => match store.list_missions(25) {
            Ok(missions) => json!({ "ok": true, "missions": missions }),
            Err(e) => json!({ "ok": false, "error": e }),
        },
    })
    .await
    {
        Ok(v) => v,
        Err(e) => json!({ "ok": false, "error": e.to_string() }),
    }
}
