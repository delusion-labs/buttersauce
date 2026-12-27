//! Phase H Task DAG, Fast-Path Bypass, and WorldState-Aware Scheduler.

use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use super::config::{ModelProfile, ThresholdsCfg};
use crate::world::{SensorHealth, Snapshot};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeBudget {
    pub max_cost_usd: f64,
    pub max_attempts: usize,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskNode {
    pub id: String,
    pub deps: Vec<String>,
    pub task_class: String,
    pub instruction: String,
    pub normalized_args: String,
    pub reversible: bool,
    pub budget: NodeBudget,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskDag {
    pub nodes: Vec<TaskNode>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScheduleDecision {
    pub fast_path: bool,
    pub max_concurrency: usize,
    pub allow_local_models: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub enum DagValidationError {
    EmptyDag,
    ExceedsMaxNodes { count: usize, cap: usize },
    ExceedsMaxDepth { depth: usize, cap: usize },
    CycleDetected,
    UnknownDependency { node: String, dep: String },
    LoopDetected { signature: String },
}

/// Fast-path gate: simple, single-step voice/status queries skip the DAG completely
/// to protect voice p50/p99 latency.
pub fn is_fast_path(prompt: &str, thresholds: &ThresholdsCfg) -> bool {
    let trimmed = prompt.trim();
    if trimmed.len() > thresholds.fast_path_max_chars {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let complex_markers = [
        "refactor",
        "json",
        "calculate",
        "compute",
        "quote",
        "source",
        "compare",
        "steps",
        " and ",
        "then ",
        "verify",
        "compile",
        "plan",
    ];
    !complex_markers.iter().any(|m| lower.contains(m))
}

/// Compute scheduler concurrency and local-model allowance strictly from central config thresholds
/// plus age-gated WorldState Snapshot verdicts, checking `can_load_model` per candidate model.
pub fn schedule_from_world(
    snap: &Snapshot,
    now_ns: u64,
    thresholds: &ThresholdsCfg,
    candidate_models: &[&ModelProfile],
) -> (ScheduleDecision, HashMap<String, bool>) {
    let (defer, defer_reason) = snap.should_defer_heavy_work(now_ns);
    let gpu_ok = snap.gpu_health() == SensorHealth::Ok;
    let psi_high =
        snap.sys_health() == SensorHealth::Ok && snap.psi_mem_avg10 >= thresholds.psi_mem_defer_pct;

    let mut per_model_local_ok = HashMap::new();
    let mut any_local_fit = false;
    for m in candidate_models {
        if !m.local_gpu {
            per_model_local_ok.insert(m.id.clone(), true);
        } else {
            let verdict = snap.can_load_model(m.vram_bytes, now_ns);
            let headroom_mb = verdict.headroom_bytes.unwrap_or(0) / (1024 * 1024);
            let ok = verdict.ok
                && gpu_ok
                && !defer
                && !psi_high
                && headroom_mb >= i64::from(thresholds.vram_headroom_for_local_mb);
            if ok {
                any_local_fit = true;
            }
            per_model_local_ok.insert(m.id.clone(), ok);
        }
    }

    let max_concurrency = if defer || psi_high {
        1
    } else if any_local_fit {
        thresholds.max_parallel_local.max(1)
    } else {
        thresholds.max_parallel_cloud.max(1)
    };

    let reason = if defer {
        format!("world_defer:{defer_reason}")
    } else if psi_high {
        format!("psi_mem_pressure:{:.1}%", snap.psi_mem_avg10)
    } else {
        "world_nominal".into()
    };

    (
        ScheduleDecision {
            fast_path: false,
            max_concurrency,
            allow_local_models: any_local_fit,
            reason,
        },
        per_model_local_ok,
    )
}

impl TaskDag {
    /// Validate DAG caps, dependencies, loop repeats, depth, and topological order.
    pub fn validate(&self, thresholds: &ThresholdsCfg) -> Result<Vec<String>, DagValidationError> {
        if self.nodes.is_empty() {
            return Err(DagValidationError::EmptyDag);
        }
        if self.nodes.len() > thresholds.max_nodes_per_dag {
            return Err(DagValidationError::ExceedsMaxNodes {
                count: self.nodes.len(),
                cap: thresholds.max_nodes_per_dag,
            });
        }

        let mut seen_sigs = HashSet::new();
        let mut by_id = HashMap::new();
        for n in &self.nodes {
            let sig = format!("{}:{}", n.task_class, n.normalized_args.trim());
            if !n.normalized_args.trim().is_empty() && !seen_sigs.insert(sig.clone()) {
                return Err(DagValidationError::LoopDetected { signature: sig });
            }
            by_id.insert(n.id.as_str(), n);
        }

        let mut indegree: HashMap<&str, usize> = HashMap::new();
        let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
        for n in &self.nodes {
            indegree.entry(n.id.as_str()).or_insert(0);
            for d in &n.deps {
                if !by_id.contains_key(d.as_str()) {
                    return Err(DagValidationError::UnknownDependency {
                        node: n.id.clone(),
                        dep: d.clone(),
                    });
                }
                adj.entry(d.as_str()).or_default().push(n.id.as_str());
                *indegree.entry(n.id.as_str()).or_insert(0) += 1;
            }
        }

        let mut q: VecDeque<(&str, usize)> = VecDeque::new();
        for (&id, &deg) in &indegree {
            if deg == 0 {
                q.push_back((id, 1));
            }
        }

        let mut order = Vec::with_capacity(self.nodes.len());
        let mut max_depth = 0usize;
        while let Some((u, depth)) = q.pop_front() {
            if depth > thresholds.max_dag_depth {
                return Err(DagValidationError::ExceedsMaxDepth {
                    depth,
                    cap: thresholds.max_dag_depth,
                });
            }
            max_depth = max_depth.max(depth);
            order.push(u.to_string());
            if let Some(nbrs) = adj.get(u) {
                for &v in nbrs {
                    if let Some(deg) = indegree.get_mut(v) {
                        *deg = deg.saturating_sub(1);
                        if *deg == 0 {
                            q.push_back((v, depth + 1));
                        }
                    }
                }
            }
        }

        if order.len() != self.nodes.len() {
            return Err(DagValidationError::CycleDetected);
        }
        Ok(order)
    }
}

/// Budget Guard tracking live turn spend and enforcing `max_turn_cost_usd`.
pub struct BudgetGuard {
    pub spent_usd: f64,
    pub cap_usd: f64,
}

impl BudgetGuard {
    pub fn new(cap_usd: f64) -> Self {
        Self {
            spent_usd: 0.0,
            cap_usd,
        }
    }

    pub fn charge(&mut self, delta_usd: f64) -> Result<(), String> {
        self.spent_usd += delta_usd.max(0.0);
        if self.spent_usd > self.cap_usd {
            Err(format!(
                "budget_cut: spent ${:.6} exceeds cap ${:.6}",
                self.spent_usd, self.cap_usd
            ))
        } else {
            Ok(())
        }
    }
}
