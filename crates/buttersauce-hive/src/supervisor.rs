//! Hive supervisor — health, budgets, role workers, S-tier layers.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{BusTopic, ButtersauceEvent, ProcessCommand};
use buttersauce_omniscience::SemanticWorkspace;
use tracing::{info, warn};

use crate::auto_obd;
use crate::brain;
use crate::bridge;
use crate::cancel::CancelRegistry;
use crate::config::{self, ButtersauceConfig, SharedConfig};
use crate::context::{self, SharedSnapshot};
use crate::critic;
use crate::dev_fleet;
use crate::geo;
use crate::gpu_guard;
use crate::home_twin;
use crate::lab_bench;
use crate::ledger::LifeLedger;
use crate::llm::ProviderPool;
use crate::llm_bus;
use crate::location;
use crate::memory::{self, MemoryStore};
use crate::mobile;
use crate::omniscience;
use crate::planner;
use crate::researcher;
use crate::sandbox;
use crate::skills;
use crate::triggers::{self, ThrottleState};
use crate::vision;
use crate::worker::CliWorkerPool;
use crate::worktree::{self, WorktreeRunner};

pub struct Supervisor {
    pub bb: Arc<Blackboard>,
    pub workers: Arc<CliWorkerPool>,
    pub health_every: Duration,
    pub budget_every: Duration,
    pub sse_bind: SocketAddr,
    pub cfg: SharedConfig,
    pub snap: SharedSnapshot,
}

impl Supervisor {
    pub fn new(bb: Arc<Blackboard>) -> Self {
        let cfg_file = ButtersauceConfig::load_or_default();
        let sse_bind: SocketAddr = std::env::var("BUTTERSAUCE_SSE_BIND")
            .ok()
            .and_then(|s| s.parse().ok())
            .or_else(|| cfg_file.sock.sse_bind.parse().ok())
            .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 7855)));
        let cancel = CancelRegistry::new();
        let workers = Arc::new(CliWorkerPool::with_cancel(
            Arc::clone(&bb),
            cfg_file.workers.max_concurrent.max(1),
            Duration::from_secs(cfg_file.workers.timeout_secs.max(1)),
            Arc::clone(&cancel),
        ));
        Self {
            bb,
            workers,
            health_every: Duration::from_secs(15),
            budget_every: Duration::from_secs(60),
            sse_bind,
            cfg: config::shared(cfg_file),
            snap: context::shared_snapshot(),
        }
    }

    pub async fn boot(&self) {
        self.bb
            .emit(ButtersauceEvent::publish_topic(
                BusTopic::Status,
                serde_json::json!({
                    "mode": "idle",
                    "status": "online",
                    "runtime": "rust-hive",
                    "phase": "2",
                    "python": "legacy-mic-only-until-barge-proof",
                    "features": [
                        "pubsub", "leases", "budgets", "health", "ring-replay",
                        "peercred", "shared_secret",
                        "worktrees", "memory", "triggers", "sandbox",
                        "researcher", "vision", "sse_bridge", "planner",
                        "live_context", "dag_engine", "skill_distill", "buttersauce_toml",
                        "omniscience_graph", "code_twin", "sense_clipboard", "mesh_lan",
                        "live_gps", "location_update", "mobile_gateway", "iphone_air",
                        "home_twin", "auto_obd", "lab_bench", "dev_fleet", "cognition"
                    ],
                    "sse": self.sse_bind.to_string(),
                }),
                Some("buttersauce-hive boot".into()),
            ))
            .await;
        self.bb
            .emit(ButtersauceEvent::heartbeat("supervisor", true))
            .await;
        self.bb
            .emit(ButtersauceEvent::publish_topic(
                BusTopic::PlannerRoles,
                serde_json::json!({
                    "researcher": {"lease":"llm","max_jobs":2},
                    "memory": {"lease":"llm","max_jobs":2},
                    "vision": {"lease":"camera","max_jobs":1},
                    "worktree": {"lease":"cpu_heavy","max_jobs":2},
                    "sandbox": {"lease":"sandbox","max_jobs":2},
                    "audio": {"lease":"mic","max_jobs":1}
                }),
                Some("planner".into()),
            ))
            .await;
        let session_on = crate::screen_session::load();
        crate::screen_session::ensure_pump();
        self.bb
            .emit(ButtersauceEvent::audio(
                buttersauce_events::AudioCommand::SetSession { on: session_on },
            ))
            .await;
        crate::screen_session::sync_camera().await;
        info!(session_on, "supervisor boot events emitted (Phase B)");
    }

    pub async fn run_loops(self: Arc<Self>) {
        let bb_h = Arc::clone(&self.bb);
        let every_h = self.health_every;
        let health = tokio::spawn(async move {
            let mut tick = tokio::time::interval(every_h);
            loop {
                tick.tick().await;
                let st = bb_h.status_reply().await;
                let detail = match st {
                    buttersauce_events::BusOp::StatusReply {
                        peers,
                        ring,
                        leases,
                        budgets,
                        uptime_ms,
                        ..
                    } => serde_json::json!({
                        "peers": peers,
                        "ring": ring,
                        "leases": leases,
                        "budgets": budgets,
                        "uptime_ms": uptime_ms,
                    }),
                    _ => serde_json::json!({}),
                };
                bb_h.emit(ButtersauceEvent::health("supervisor", true, detail))
                    .await;
                bb_h.emit(ButtersauceEvent::heartbeat("supervisor", true))
                    .await;
            }
        });

        let bb_b = Arc::clone(&self.bb);
        let every_b = self.budget_every;
        let budgets = tokio::spawn(async move {
            let mut tick = tokio::time::interval(every_b);
            loop {
                tick.tick().await;
                bb_b.emit(ButtersauceEvent::budget("llm_calls_per_min", 0, 30))
                    .await;
                bb_b.emit(ButtersauceEvent::budget("pubsub_events_per_min", 0, 2_000))
                    .await;
            }
        });

        let bb_w = Arc::clone(&self.bb);
        let pool_w = Arc::clone(&self.workers);

        let bb_c = Arc::clone(&self.bb);
        let reg_c = self.workers.cancel_registry();
        let cancel_bus = tokio::spawn(async move {
            let mut rx = bb_c.subscribe();
            while let Ok(ev) = rx.recv().await {
                if let ButtersauceEvent::ProcessCommand {
                    command: ProcessCommand::CancelTask { task_id },
                    ..
                } = ev
                {
                    let ok = reg_c.cancel(&task_id).await;
                    let path = format!("/tmp/buttersauce-wt-{task_id}");
                    let removed = tokio::fs::remove_dir_all(&path).await.is_ok();
                    bb_c.emit(ButtersauceEvent::job(
                        task_id,
                        "worker",
                        "cancelled",
                        Some(serde_json::json!({"ok": ok, "worktree_removed": removed})),
                    ))
                    .await;
                }
            }
        });

        let wt_for_agy = Arc::new(WorktreeRunner::new(Arc::clone(&self.bb)));
        let worker_bus = tokio::spawn(async move {
            let mut rx = bb_w.subscribe();
            while let Ok(ev) = rx.recv().await {
                if let ButtersauceEvent::ProcessCommand {
                    command:
                        ProcessCommand::StartAgyTask {
                            task_id,
                            prompt,
                            worktree,
                        },
                    ..
                } = ev
                {
                    let pool = Arc::clone(&pool_w);
                    let wt = Arc::clone(&wt_for_agy);
                    tokio::spawn(async move {
                        if worktree {
                            if let Err(err) = wt.run_agy_canary(&task_id, &prompt).await {
                                warn!(%task_id, %err, "agy worktree canary task failed");
                            }
                        } else if let Err(err) = pool.run_agy(&task_id, &prompt).await {
                            warn!(%task_id, %err, "agy worker task failed");
                        }
                    });
                }
            }
        });

        let (mem_db, vec_so) = {
            let config = self.cfg.read();
            (config.paths.memory_db.clone(), config.paths.vec_so.clone())
        };
        let legacy_mem_db = mem_db
            .parent()
            .map(|data| data.join("memory/episodes.sqlite"));
        let extension = (!vec_so.as_os_str().is_empty()).then_some(vec_so.as_path());
        let workspace = SemanticWorkspace::open_with_vector_extension(&mem_db, extension).and_then(
            |workspace| {
                if let Some(legacy_db) = legacy_mem_db.as_deref() {
                    workspace.import_legacy_episodes(legacy_db)?;
                }
                let workspace = Arc::new(workspace);
                buttersauce_omniscience::install_shared_workspace(Arc::clone(&workspace))?;
                Ok(workspace)
            },
        );
        let memory_store = match workspace {
            Ok(workspace) => Some(Arc::new(
                MemoryStore::from_workspace(workspace).with_blackboard(Arc::clone(&self.bb)),
            )),
            Err(error) => {
                tracing::error!(%error, "semantic workspace initialization failed");
                None
            }
        };

        let wt = Arc::new(WorktreeRunner::new(Arc::clone(&self.bb)));
        let throttle = Arc::new(ThrottleState::default());
        let llm_pool = ProviderPool::from_env();
        {
            let pool_hc = Arc::clone(&llm_pool);
            tokio::spawn(async move {
                pool_hc.startup_health_check().await;
            });
        }

        let t_worktree = {
            let bb = Arc::clone(&self.bb);
            let wt = Arc::clone(&wt);
            tokio::spawn(async move { worktree::run_worktree_bus(bb, wt).await })
        };
        let t_sandbox = {
            let bb = Arc::clone(&self.bb);
            tokio::spawn(async move { sandbox::run_sandbox_bus(bb).await })
        };
        let t_triggers = {
            let bb = Arc::clone(&self.bb);
            tokio::spawn(async move { triggers::run_fs_watcher(bb).await })
        };
        let t_aware = {
            let bb = Arc::clone(&self.bb);
            let th = Arc::clone(&throttle);
            let pool = Arc::clone(&llm_pool);
            tokio::spawn(async move { triggers::run_awareness(bb, th, pool).await })
        };
        let t_research = {
            let bb = Arc::clone(&self.bb);
            tokio::spawn(async move { researcher::run_researcher(bb).await })
        };
        let t_vision = {
            let bb = Arc::clone(&self.bb);
            tokio::spawn(async move { vision::run_vision_watcher(bb).await })
        };
        let t_planner = {
            let bb = Arc::clone(&self.bb);
            tokio::spawn(async move { planner::run_planner(bb).await })
        };
        let live_loc = location::shared_empty();
        let t_location = {
            let bb = Arc::clone(&self.bb);
            let loc = Arc::clone(&live_loc);
            tokio::spawn(async move { location::run_location_worker(bb, loc).await })
        };
        let _t_phone = {
            let bb = Arc::clone(&self.bb);
            let loc = Arc::clone(&live_loc);
            tokio::spawn(async move { crate::phone_link::run_phone_link(bb, loc).await })
        };
        let t_geo = {
            let bb = Arc::clone(&self.bb);
            let loc = Arc::clone(&live_loc);
            Some(tokio::spawn(
                async move { geo::run_geo_finder(bb, loc).await },
            ))
        };

        let life_ledger = match LifeLedger::open(crate::ledger::default_db_path()) {
            Ok(l) => Some(Arc::new(parking_lot::Mutex::new(l))),
            Err(e) => {
                tracing::warn!(error = %e, "life ledger open failed");
                None
            }
        };
        let t_home = life_ledger.as_ref().map(|lg| {
            let bb = Arc::clone(&self.bb);
            let lg = Arc::clone(lg);
            tokio::spawn(async move { home_twin::run_home_twin(bb, lg).await })
        });
        let t_auto = life_ledger.as_ref().map(|lg| {
            let bb = Arc::clone(&self.bb);
            let lg = Arc::clone(lg);
            tokio::spawn(async move { auto_obd::run_auto_obd(bb, lg).await })
        });
        let t_lab = life_ledger.as_ref().map(|lg| {
            let bb = Arc::clone(&self.bb);
            let lg = Arc::clone(lg);
            tokio::spawn(async move { lab_bench::run_lab_bench(bb, lg).await })
        });
        let t_fleet = {
            let bb = Arc::clone(&self.bb);
            tokio::spawn(async move { dev_fleet::run_dev_fleet(bb).await })
        };

        let t_critic = {
            let bb = Arc::clone(&self.bb);
            let pool = Arc::clone(&llm_pool);
            tokio::spawn(async move { critic::run_proactive_critic(bb, pool).await })
        };
        let t_skills = memory_store.as_ref().map(|store| {
            let bb = Arc::clone(&self.bb);
            let store = Arc::clone(store);
            let pool = Arc::clone(&llm_pool);
            tokio::spawn(async move { skills::run_skill_distiller(bb, store, pool).await })
        });
        let t_memory = memory_store.as_ref().map(|store| {
            let bb = Arc::clone(&self.bb);
            let store = Arc::clone(store);
            tokio::spawn(async move { memory::run_memory_curator(bb, store).await })
        });
        // OODA brain owns live turns (cognition.rs retained for reference, not dual-spawned).
        let t_cognition = {
            let bb = Arc::clone(&self.bb);
            let pool = Arc::clone(&llm_pool);
            let snap = Arc::clone(&self.snap);
            let mem = memory_store.clone();
            let loc = Arc::clone(&live_loc);
            tokio::spawn(async move { brain::run_brain(bb, pool, snap, mem, loc).await })
        };
        let t_bridge = {
            let bind = self.sse_bind;
            let deps = bridge::BridgeDeps {
                bb: Arc::clone(&self.bb),
                loc: Arc::clone(&live_loc),
                pool: Arc::clone(&llm_pool),
                snap: Arc::clone(&self.snap),
                memory: memory_store.clone(),
                semantic_db: mem_db.clone(),
            };
            tokio::spawn(async move { bridge::run_sse_bridge(bind, deps).await })
        };
        let t_mobile_push = {
            let bb = Arc::clone(&self.bb);
            tokio::spawn(async move { mobile::run_mobile_push(bb).await })
        };

        let t_llm = {
            let bb = Arc::clone(&self.bb);
            let pool = Arc::clone(&llm_pool);
            let snap = Arc::clone(&self.snap);
            tokio::spawn(async move { llm_bus::run_llm_bus(bb, pool, snap).await })
        };
        let t_gpu_guard = {
            let bb = Arc::clone(&self.bb);
            let pool = Arc::clone(&llm_pool);
            tokio::spawn(async move { gpu_guard::run_gpu_guard(bb, pool).await })
        };
        let t_telemetry = {
            let bb = Arc::clone(&self.bb);
            let pool = Arc::clone(&llm_pool);
            let mem = memory_store.clone();
            tokio::spawn(async move { crate::telemetry::run_telemetry(bb, pool, mem).await })
        };
        let _t_agenda = {
            let bb = Arc::clone(&self.bb);
            tokio::spawn(async move { crate::agenda::run_agenda_daemon(bb).await })
        };
        let t_context = {
            let bb = Arc::clone(&self.bb);
            let snap = Arc::clone(&self.snap);
            let cfg = Arc::clone(&self.cfg);
            tokio::spawn(async move { context::run_context_engine(bb, snap, cfg).await })
        };
        let _t_sentinel = {
            let bb = Arc::clone(&self.bb);
            let snap = Arc::clone(&self.snap);
            tokio::spawn(async move { crate::sentinel::run_sentinel(bb, snap).await })
        };
        let t_config = {
            let bb = Arc::clone(&self.bb);
            let cfg = Arc::clone(&self.cfg);
            let path = ButtersauceConfig::discover();
            tokio::spawn(async move { config::run_config_watcher(bb, cfg, path).await })
        };
        let t_dag = {
            let bb = Arc::clone(&self.bb);
            let pool = Arc::clone(&llm_pool);
            let wt = Arc::clone(&wt);
            let snap = Arc::clone(&self.snap);
            let cfg = Arc::clone(&self.cfg);
            tokio::spawn(async move { planner::run_dag_engine(bb, pool, wt, snap, cfg).await })
        };
        let t_mission = crate::mission::MissionStore::global().map(|store| {
            let bb = Arc::clone(&self.bb);
            let store = Arc::clone(store);
            let pool = Arc::clone(&llm_pool);
            let snap = Arc::clone(&self.snap);
            let cfg = Arc::clone(&self.cfg);
            tokio::spawn(async move {
                crate::mission::run_mission_engine(bb, store, pool, snap, cfg).await
            })
        });
        let t_mcp = tokio::spawn(async {
            let status = crate::mcp::McpRegistry::global().refresh().await;
            info!(%status, "initial MCP registry refresh complete");
        });
        let t_omni = {
            let bb = Arc::clone(&self.bb);
            let cfg = Arc::clone(&self.cfg);
            omniscience::spawn_omniscience(bb, cfg)
        };
        let t_llm_throttle_bridge = {
            let bb = Arc::clone(&self.bb);
            let pool = Arc::clone(&llm_pool);
            tokio::spawn(async move {
                let mut rx = bb.subscribe();
                while let Ok(ev) = rx.recv().await {
                    if let buttersauce_events::ButtersauceEvent::OsTrigger { kind, path, .. } = ev {
                        let reason = match path.as_str() {
                            "gpu_guard" => crate::llm::pool::GpuThrottleReason::GpuGuard,
                            "system" => crate::llm::pool::GpuThrottleReason::Awareness,
                            _ => crate::llm::pool::GpuThrottleReason::External,
                        };
                        if kind == "throttle_on" {
                            let state = pool.set_gpu_throttle_reason(reason, true).await;
                            tracing::debug!(?reason, %state, "GPU throttle enabled");
                        } else if kind == "throttle_off" {
                            let state = pool.set_gpu_throttle_reason(reason, false).await;
                            tracing::debug!(?reason, %state, "GPU throttle cleared");
                        }
                    }
                }
            })
        };

        tokio::join!(
            await_subsystem("health", health),
            await_subsystem("budgets", budgets),
            await_subsystem("worker_bus", worker_bus),
            await_subsystem("cancel_bus", cancel_bus),
            await_subsystem("worktree", t_worktree),
            await_subsystem("sandbox", t_sandbox),
            await_subsystem("triggers", t_triggers),
            await_subsystem("critic", t_critic),
            await_subsystem("aware", t_aware),
            await_subsystem("research", t_research),
            await_subsystem("vision", t_vision),
            await_subsystem("planner", t_planner),
            await_subsystem("bridge", t_bridge),
            await_subsystem("mobile_push", t_mobile_push),
            await_subsystem("location", t_location),
            await_subsystem("cognition", t_cognition),
            await_subsystem("llm", t_llm),
            await_subsystem("gpu_guard", t_gpu_guard),
            await_subsystem("telemetry", t_telemetry),
            await_subsystem("llm_throttle_bridge", t_llm_throttle_bridge),
            await_subsystem("context", t_context),
            await_subsystem("config", t_config),
            await_subsystem("dag", t_dag),
            await_subsystem("fleet", t_fleet),
            await_subsystem("mcp_refresh", t_mcp),
            await_subsystem("omniscience", t_omni),
            await_opt_subsystem("geo", t_geo),
            await_opt_subsystem("home", t_home),
            await_opt_subsystem("auto", t_auto),
            await_opt_subsystem("lab", t_lab),
            await_opt_subsystem("memory", t_memory),
            await_opt_subsystem("skills", t_skills),
            await_opt_subsystem("mission", t_mission),
        );
    }
}

async fn await_subsystem(name: &'static str, handle: tokio::task::JoinHandle<()>) -> bool {
    match handle.await {
        Ok(()) => true,
        Err(err) => {
            tracing::error!(subsystem = name, %err, "supervisor subsystem task failed");
            false
        }
    }
}

async fn await_opt_subsystem(
    name: &'static str,
    handle: Option<tokio::task::JoinHandle<()>>,
) -> bool {
    match handle {
        Some(task) => await_subsystem(name, task).await,
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn await_subsystem_reports_panic_without_swallowing_silently() {
        let ok_task = tokio::spawn(async {});
        assert!(await_subsystem("ok_test", ok_task).await);

        let panicked = tokio::spawn(async {
            panic!("simulated subsystem panic");
        });
        assert!(!await_subsystem("panic_test", panicked).await);
        assert!(await_opt_subsystem("none_test", None).await);
    }
}
