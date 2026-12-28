//! Role budgets + autonomous DAG planner with verify/self-heal loop.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::ButtersauceEvent;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};
use uuid::Uuid;

use crate::config::SharedConfig;
use crate::context::SharedSnapshot;
use crate::llm::{ProviderPool, Tier};
use crate::worktree::WorktreeRunner;

#[derive(Debug, Clone)]
pub struct RoleBudget {
    pub role: String,
    pub lease_resource: Option<String>,
    pub max_jobs: u64,
    pub llm_per_min: u64,
}

pub fn phase_b_roles() -> Vec<RoleBudget> {
    vec![
        RoleBudget {
            role: "researcher".into(),
            lease_resource: Some("llm".into()),
            max_jobs: 2,
            llm_per_min: 10,
        },
        RoleBudget {
            role: "memory".into(),
            lease_resource: Some("llm".into()),
            max_jobs: 2,
            llm_per_min: 8,
        },
        RoleBudget {
            role: "vision".into(),
            lease_resource: Some("camera".into()),
            max_jobs: 1,
            llm_per_min: 2,
        },
        RoleBudget {
            role: "worktree".into(),
            lease_resource: Some("cpu_heavy".into()),
            max_jobs: 2,
            llm_per_min: 0,
        },
        RoleBudget {
            role: "sandbox".into(),
            lease_resource: Some("sandbox".into()),
            max_jobs: 2,
            llm_per_min: 0,
        },
        RoleBudget {
            role: "audio".into(),
            lease_resource: Some("mic".into()),
            max_jobs: 1,
            llm_per_min: 0,
        },
        RoleBudget {
            role: "planner".into(),
            lease_resource: Some("llm".into()),
            max_jobs: 2,
            llm_per_min: 12,
        },
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DagNode {
    pub id: String,
    pub title: String,
    pub command: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DagPlan {
    pub goal_id: String,
    pub nodes: Vec<DagNode>,
}

pub async fn run_planner(bb: Arc<Blackboard>) {
    let workspace = match crate::semantic_bus::workspace() {
        Ok(workspace) => workspace,
        Err(error) => {
            warn!(%error, "planner semantic workspace unavailable");
            return;
        }
    };
    let roles = phase_b_roles();
    publish_roles(&bb, &workspace, &roles).await;
    info!(roles = roles.len(), "planner role budgets published");

    let mut tick = tokio::time::interval(Duration::from_secs(30));
    loop {
        tick.tick().await;
        publish_roles(&bb, &workspace, &roles).await;
        for r in &roles {
            bb.emit(ButtersauceEvent::budget(
                format!("role:{}:jobs", r.role),
                0,
                r.max_jobs,
            ))
            .await;
            if r.llm_per_min > 0 {
                bb.emit(ButtersauceEvent::budget(
                    format!("role:{}:llm", r.role),
                    0,
                    r.llm_per_min,
                ))
                .await;
            }
        }
        bb.emit(ButtersauceEvent::heartbeat("planner", true)).await;
    }
}

async fn publish_roles(
    bb: &Blackboard,
    workspace: &buttersauce_omniscience::SemanticWorkspace,
    roles: &[RoleBudget],
) {
    let map: HashMap<String, serde_json::Value> = roles
        .iter()
        .map(|r| {
            (
                r.role.clone(),
                serde_json::json!({
                    "lease": r.lease_resource,
                    "max_jobs": r.max_jobs,
                    "llm_per_min": r.llm_per_min,
                }),
            )
        })
        .collect();
    let payload = serde_json::json!(map);
    if let Err(error) =
        crate::semantic_bus::record(bb, workspace, "planner_roles", &payload, "planner", None).await
    {
        warn!(%error, "could not persist planner role budgets");
    }
}

/// Durable `dag_goal` intents are claimed before execution to avoid replaying shell tasks.
pub async fn run_dag_engine(
    bb: Arc<Blackboard>,
    pool: Arc<ProviderPool>,
    wt: Arc<WorktreeRunner>,
    snap: SharedSnapshot,
    cfg: SharedConfig,
) {
    let workspace = match crate::semantic_bus::workspace() {
        Ok(workspace) => workspace,
        Err(error) => {
            warn!(%error, "DAG semantic workspace unavailable");
            return;
        }
    };
    info!("DAG engine online");
    let mut poll = tokio::time::interval(Duration::from_millis(100));
    loop {
        poll.tick().await;
        let changes = match workspace.pending_changes("dag_engine", 100) {
            Ok(changes) => changes,
            Err(error) => {
                warn!(%error, "DAG consumer could not read semantic changes");
                continue;
            }
        };
        for change in changes {
            let domain = change.record.domain.strip_prefix("intent/");
            let Some(domain @ ("dag_goal" | "autonomous_goal")) = domain else {
                if let Err(error) = workspace.advance_consumer_cursor("dag_engine", change.cursor) {
                    warn!(%error, cursor = change.cursor, "DAG consumer cursor advance failed");
                    break;
                }
                continue;
            };
            let payload = &change.record.metadata;
            let goal = payload
                .get("goal")
                .or_else(|| payload.get("prompt"))
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_owned();
            let goal_id = payload
                .get("goal_id")
                .and_then(|value| value.as_str())
                .map(str::to_owned)
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            if goal.trim().is_empty() {
                let result = crate::semantic_bus::record(
                    &bb,
                    &workspace,
                    "dag_goal_failed",
                    &serde_json::json!({
                        "goal_id": goal_id,
                        "ok": false,
                        "error": "goal required"
                    }),
                    "planner",
                    Some(change.cursor),
                )
                .await;
                if let Err(error) = result {
                    warn!(%error, cursor = change.cursor, "could not persist invalid DAG goal result");
                    break;
                }
                if let Err(error) = workspace.advance_consumer_cursor("dag_engine", change.cursor) {
                    warn!(%error, cursor = change.cursor, "DAG consumer cursor advance failed");
                    break;
                }
                continue;
            }
            let accepted = workspace.claim_change(
                "dag_engine",
                change.cursor,
                "dag_goal_accepted",
                &goal,
                "planner",
                &serde_json::json!({
                    "goal_id": goal_id,
                    "request_cursor": change.cursor,
                    "intent_kind": domain,
                    "goal": goal
                }),
            );
            let accepted = match accepted {
                Ok(record) => record,
                Err(error) => {
                    warn!(%error, cursor = change.cursor, "DAG goal could not be claimed");
                    break;
                }
            };
            bb.emit(ButtersauceEvent::workspace_changed(accepted.cursor))
                .await;
            let bb = Arc::clone(&bb);
            let workspace = Arc::clone(&workspace);
            let pool = Arc::clone(&pool);
            let wt = Arc::clone(&wt);
            let snap = Arc::clone(&snap);
            let cfg = Arc::clone(&cfg);
            tokio::spawn(async move {
                let goal_req = GoalRequest {
                    id: goal_id.clone(),
                    text: goal,
                    request_cursor: change.cursor,
                };
                if let Err(error) = execute_goal(
                    GoalExecCtx {
                        bb: Arc::clone(&bb),
                        workspace: Arc::clone(&workspace),
                        pool,
                        wt,
                        snap,
                        cfg,
                    },
                    goal_req,
                )
                .await
                {
                    warn!(%error, goal_id, "DAG goal failed");
                    if let Err(record_error) = crate::semantic_bus::record(
                        &bb,
                        &workspace,
                        "dag_goal_failed",
                        &serde_json::json!({
                            "goal_id": goal_id,
                            "ok": false,
                            "error": error
                        }),
                        "planner",
                        Some(change.cursor),
                    )
                    .await
                    {
                        warn!(%record_error, "could not persist DAG goal failure");
                    }
                }
            });
        }
    }
}

struct GoalExecCtx {
    bb: Arc<Blackboard>,
    workspace: Arc<buttersauce_omniscience::SemanticWorkspace>,
    pool: Arc<ProviderPool>,
    wt: Arc<WorktreeRunner>,
    snap: SharedSnapshot,
    cfg: SharedConfig,
}

struct GoalRequest {
    id: String,
    text: String,
    request_cursor: i64,
}

async fn execute_goal(exec: GoalExecCtx, req: GoalRequest) -> Result<(), String> {
    let GoalExecCtx {
        bb,
        workspace,
        pool,
        wt,
        snap,
        cfg,
    } = exec;
    let GoalRequest {
        id: goal_id,
        text: goal,
        request_cursor,
    } = req;
    let ctx = snap.read().await.prompt_block();
    let plan = decompose(&pool, &goal_id, &goal, &ctx).await?;
    let plan_val =
        serde_json::to_value(&plan).map_err(|error| format!("serialize DAG plan: {error}"))?;
    crate::semantic_bus::record(
        &bb,
        &workspace,
        "dag_plan",
        &plan_val,
        "planner",
        Some(request_cursor),
    )
    .await
    .map_err(|error| error.to_string())?;

    let (max_retries, verify, max_parallel) = {
        let c = cfg.read();
        (
            c.planner.max_retries,
            c.planner.verify_cmd.clone(),
            c.planner.max_parallel.max(1),
        )
    };
    let mut remaining: HashMap<String, DagNode> = plan
        .nodes
        .iter()
        .cloned()
        .map(|n| (n.id.clone(), n))
        .collect();
    let mut done: HashSet<String> = HashSet::new();
    let mut live_cmds: HashMap<String, String> = HashMap::new();

    while !remaining.is_empty() {
        let mut ready: Vec<DagNode> = remaining
            .values()
            .filter(|n| n.depends_on.iter().all(|d| done.contains(d)))
            .cloned()
            .collect();
        if ready.is_empty() {
            return Err("DAG deadlock — no ready nodes".into());
        }
        ready.truncate(max_parallel);

        let mut handles = Vec::new();
        for node in ready {
            remaining.remove(&node.id);
            let bb = Arc::clone(&bb);
            let workspace = Arc::clone(&workspace);
            let pool = Arc::clone(&pool);
            let wt = Arc::clone(&wt);
            let verify = verify.clone();
            let goal_id = goal_id.clone();
            let ctx = ctx.clone();
            let mut cmd = live_cmds
                .get(&node.id)
                .cloned()
                .unwrap_or_else(|| node.command.clone());
            handles.push(tokio::spawn(async move {
                let mut attempt = 0u32;
                let mut working = node;
                loop {
                    attempt += 1;
                    let task_id = format!("{goal_id}-{}", working.id);
                    crate::semantic_bus::record(
                        &bb,
                        &workspace,
                        "dag_task_start",
                        &serde_json::json!({
                            "goal_id": goal_id,
                            "node": working.id,
                            "attempt": attempt,
                            "command": cmd,
                        }),
                        "planner",
                        Some(request_cursor),
                    )
                    .await
                    .map_err(|error| error.to_string())?;

                    let run = wt.spawn_heavy_task(&task_id, &cmd).await;
                    let wt_path = PathBuf::from(format!("/tmp/buttersauce-wt-{task_id}"));
                    let verify_out = run_verify_with_cargo(&verify, &wt_path).await;

                    match (&run, &verify_out) {
                        (Ok(()), Ok(_)) => {
                            crate::semantic_bus::record(
                                &bb,
                                &workspace,
                                "dag_task_done",
                                &serde_json::json!({
                                    "goal_id": goal_id,
                                    "node": working.id,
                                    "ok": true,
                                    "attempt": attempt,
                                    "title": working.title,
                                    "body": format!("cmd={cmd} verify=ok"),
                                }),
                                "planner",
                                Some(request_cursor),
                            )
                            .await
                            .map_err(|error| error.to_string())?;
                            return Ok::<(String, String), String>((working.id, cmd));
                        }
                        _ if attempt >= max_retries => {
                            let err = format!(
                                "node {} failed after {attempt} attempts: run={run:?} verify={verify_out:?}",
                                working.id
                            );
                            crate::semantic_bus::record(
                                &bb,
                                &workspace,
                                "dag_task_failed",
                                &serde_json::json!({
                                    "goal_id": goal_id,
                                    "node": working.id,
                                    "error": err,
                                }),
                                "planner",
                                Some(request_cursor),
                            )
                            .await
                            .map_err(|error| error.to_string())?;
                            return Err(err);
                        }
                        _ => {
                            let err_blob = format!("run={run:?}\nverify={verify_out:?}");
                            match heal_command(&pool, &working, &err_blob, &ctx).await {
                                Ok(new_cmd) if !new_cmd.is_empty() && new_cmd != cmd => {
                                    cmd = new_cmd.clone();
                                    working.command = new_cmd;
                                    crate::semantic_bus::record(
                                        &bb,
                                        &workspace,
                                        "self_heal_attempt",
                                        &serde_json::json!({
                                            "goal_id": goal_id,
                                            "node": working.id,
                                            "attempt": attempt,
                                            "healed_command": cmd,
                                            "stderr": err_blob.chars().take(500).collect::<String>(),
                                        }),
                                        "planner",
                                        Some(request_cursor),
                                    )
                                    .await
                                    .map_err(|error| error.to_string())?;
                                }
                                _ => {
                                    crate::semantic_bus::record(
                                        &bb,
                                        &workspace,
                                        "self_heal_attempt",
                                        &serde_json::json!({
                                            "goal_id": goal_id,
                                            "node": working.id,
                                            "attempt": attempt,
                                            "healed_command": null,
                                            "stderr": err_blob.chars().take(500).collect::<String>(),
                                        }),
                                        "planner",
                                        Some(request_cursor),
                                    )
                                    .await
                                    .map_err(|error| error.to_string())?;
                                }
                            }
                        }
                    }
                }
            }));
        }

        for h in handles {
            let (id, cmd) = h.await.map_err(|e| e.to_string())??;
            done.insert(id.clone());
            live_cmds.insert(id, cmd);
        }
    }

    crate::semantic_bus::record(
        &bb,
        &workspace,
        "dag_goal_done",
        &serde_json::json!({
            "goal_id": goal_id,
            "ok": true,
            "nodes_done": done.len(),
            "cost_usd": 0.0,
        }),
        "planner",
        Some(request_cursor),
    )
    .await
    .map_err(|error| error.to_string())?;
    crate::semantic_bus::record(
        &bb,
        &workspace,
        "self_heal_success",
        &serde_json::json!({
            "goal_id": goal_id,
            "title": goal.chars().take(80).collect::<String>(),
            "body": format!("completed {} nodes", done.len()),
            "ok": true,
        }),
        "planner",
        Some(request_cursor),
    )
    .await
    .map_err(|error| error.to_string())?;
    Ok(())
}

const DECOMPOSE_SYSTEM: &str = "You plan dependency DAGs as valid raw JSON ONLY matching {\"nodes\":[{\"id\":\"a\",\"title\":\"...\",\"argv\":[\"cargo\",\"check\",\"--workspace\"],\"depends_on\":[]}]}. Every node MUST provide an allowlisted typed `argv` array (for example [\"git\",\"status\",\"--short\"] or [\"cargo\",\"check\",\"--workspace\"]). Never emit bash -c, sh -c, shell chaining (&&, |, ;), or dry-run/no-op commands like true or echo ok.";

fn build_decompose_prompt(ctx: &str, goal: &str) -> String {
    format!(
        "{ctx}\n\nDecompose this goal into 2-4 subtasks as valid JSON:\n{{\"nodes\":[{{\"id\":\"a\",\"title\":\"...\",\"argv\":[\"git\",\"status\",\"--short\"],\"depends_on\":[]}}]}}\nGoal: {goal}\nRules: use allowlisted typed `argv` arrays only (matching `buttersauce-sandbox` and `mission.rs`); never emit `bash -c`, `sh -c`, or shell chaining (`&&`, `|`, `;`); for Rust/code changes include `[\"cargo\",\"check\",\"--workspace\"]` and `[\"cargo\",\"test\",\"--workspace\",\"--lib\"]` (or targeted equivalents); never use dry-run or no-op commands like `[\"true\"]` or `[\"echo\",\"ok\"]`."
    )
}

fn parse_dag_nodes(raw_text: &str) -> Result<Vec<DagNode>, String> {
    let cleaned = raw_text
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let parsed: serde_json::Value =
        serde_json::from_str(cleaned).map_err(|e| format!("invalid DAG JSON: {e}"))?;
    let arr = parsed
        .get("nodes")
        .and_then(|v| v.as_array())
        .or_else(|| parsed.as_array())
        .ok_or_else(|| "DAG JSON must contain a `nodes` array".to_string())?;
    if arr.is_empty() {
        return Err("DAG JSON contains zero nodes".into());
    }
    let mut nodes = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let argv = crate::mission::extract_argv_from_spec(item)?;
        let id = item
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("n{}", idx + 1));
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| id.clone());
        let depends_on = item
            .get("depends_on")
            .and_then(|v| v.as_array())
            .map(|deps| {
                deps.iter()
                    .filter_map(|d| d.as_str().map(str::trim))
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_else(Vec::new);
        nodes.push(DagNode {
            id,
            title,
            command: argv.join(" "),
            depends_on,
        });
    }
    Ok(nodes)
}

async fn decompose(
    pool: &ProviderPool,
    goal_id: &str,
    goal: &str,
    ctx: &str,
) -> Result<DagPlan, String> {
    let prompt = build_decompose_prompt(ctx, goal);
    let r = pool
        .chat(
            Tier::DeepReasoning,
            &prompt,
            Some(DECOMPOSE_SYSTEM),
            700,
            true,
        )
        .await?;
    let nodes = parse_dag_nodes(&r.text)
        .map_err(|err| format!("DAG decompose output failed argv validation: {err}"))?;
    Ok(DagPlan {
        goal_id: goal_id.into(),
        nodes,
    })
}

async fn run_verify_with_cargo(cmd: &str, cwd: &std::path::Path) -> Result<(), String> {
    if !cwd.exists() {
        return Err(format!("worktree missing: {}", cwd.display()));
    }
    let codeish = cmd.contains("cargo ")
        || cmd.contains("rustc")
        || cmd.contains(".rs")
        || cmd.contains("clippy");
    if codeish && !cwd.join("Cargo.toml").exists() {
        return Err("cargo/rust command but Cargo.toml missing in worktree".into());
    }
    if !(cwd.join("Cargo.toml").exists() && codeish) {
        // Non-code DAG node: task exit status is the proof.
        return Ok(());
    }
    let check =
        buttersauce_sandbox::run_async_in("cargo", &["check", "--quiet"], Some(cwd)).await?;
    if !check.success {
        return Err(format!(
            "{}
{}",
            check.stderr, check.stdout
        ));
    }
    let test = buttersauce_sandbox::run_async_in("cargo", &["test", "--lib", "--quiet"], Some(cwd))
        .await?;
    if test.success {
        Ok(())
    } else {
        Err(format!(
            "{}
{}",
            test.stderr, test.stdout
        ))
    }
}

async fn heal_command(
    pool: &ProviderPool,
    node: &DagNode,
    err: &str,
    ctx: &str,
) -> Result<String, String> {
    let prompt = format!(
        r#"{ctx}

Subtask `{title}` failed.
Command: {cmd}
Error:
{err}
Reply with a single improved allowlisted argv as JSON array ["bin","arg",...] only."#,
        title = node.title,
        cmd = node.command,
        err = err.chars().take(800).collect::<String>()
    );
    let r = pool
        .chat(
            Tier::DeepReasoning,
            &prompt,
            Some(r#"You repair failing build commands. Reply with one JSON argv array only, e.g. ["cargo","check"]. Never emit shell -c."#),
            120,
            false,
        )
        .await?;
    let line = r.text.lines().next().unwrap_or(&r.text).trim().to_string();
    let bad = [
        "tokio::",
        "fn ",
        "async move",
        "pub fn",
        "```",
        "def ",
        "import ",
    ];
    if line.is_empty() || bad.iter().any(|b| line.contains(b)) {
        return Err(format!("heal produced non-shell: {line}"));
    }
    Ok(line.trim_matches('`').trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decompose_prompt_requires_typed_argv_and_forbids_bash_one_liners() {
        let prompt = build_decompose_prompt("ctx", "check workspace health");
        assert!(
            !prompt.to_ascii_lowercase().contains("bash one-liners"),
            "prompt must not instruct bash one-liners: {prompt}"
        );
        assert!(prompt.contains("`argv`"));
        assert!(prompt.contains("bash -c"));
        assert!(prompt.contains("sh -c"));
        assert!(DECOMPOSE_SYSTEM.contains("`argv`"));
        assert!(DECOMPOSE_SYSTEM.contains("bash -c"));
    }

    #[test]
    fn parse_dag_nodes_accepts_typed_argv_and_rejects_shell_c_and_noop() {
        let ok_json = r#"{"nodes":[
            {"id":"a","title":"status","argv":["git","status","--short"],"depends_on":[]},
            {"id":"b","title":"check","argv":["cargo","check","--workspace"],"depends_on":["a"]}
        ]}"#;
        let nodes = match parse_dag_nodes(ok_json) {
            Ok(n) => n,
            Err(e) => panic!("valid typed argv DAG rejected: {e}"),
        };
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].command, "git status --short");
        assert_eq!(nodes[1].command, "cargo check --workspace");
        assert_eq!(nodes[1].depends_on, vec!["a".to_string()]);

        let bash_c = r#"{"nodes":[{"id":"a","title":"bad","argv":["bash","-c","echo hi"],"depends_on":[]}]}"#;
        assert!(parse_dag_nodes(bash_c).is_err());

        let sh_c = r#"{"nodes":[{"id":"a","title":"bad","argv":["sh","-c","git status"],"depends_on":[]}]}"#;
        assert!(parse_dag_nodes(sh_c).is_err());

        let noop = r#"{"nodes":[{"id":"a","title":"noop","argv":["true"],"depends_on":[]}]}"#;
        assert!(parse_dag_nodes(noop).is_err());

        let garbage = "not json at all";
        assert!(parse_dag_nodes(garbage).is_err());
    }
}
