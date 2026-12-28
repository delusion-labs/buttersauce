//! Phase H `buttersauce-ctl hive-eval`: empirical evaluation across single-model, cascade,
//! and cross-family critic configurations on the Phase 1B replay dataset.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use serde::Serialize;
use serde_json::{json, Map, Value};

use super::cascade::{run_cascade, LivePoolWorker};
use super::config::{ModelProfile, ModelsConfig};
use super::dag::{is_fast_path, schedule_from_world, BudgetGuard, NodeBudget, TaskDag, TaskNode};
use super::roles::{
    ArtifactEnvelope, CriticRole, ExecutorRole, PlannerRole, ProposedToolCall, RoleId,
    StructuralExecutor, TrustLevel, VerifierRole, WorkerInput, WorkerOutput, WorkerRole,
};
use super::verifier::{
    ensure_cross_family, make_untrusted_envelope, CheckSpec, CrossFamilyCritic,
    DeterministicVerifier,
};
use crate::llm::ProviderPool;
use crate::turn_log::{ReplayCase, ReplayDataset};

struct DefaultPlanner;

impl PlannerRole for DefaultPlanner {
    fn plan_request(&self, prompt: &str) -> Result<Vec<String>, String> {
        let steps: Vec<String> = prompt
            .split(" then ")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        if steps.is_empty() {
            Err("empty prompt".into())
        } else {
            Ok(steps)
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ClassEvalRow {
    pub config_name: String,
    pub task_class: String,
    pub passed: usize,
    pub total: usize,
    pub wilson_low: Option<f64>,
    pub wilson_high: Option<f64>,
    pub total_cost_usd: f64,
    pub mean_cost_usd: f64,
    pub p50_ms: u64,
    pub p99_ms: u64,
    pub escalations: usize,
    pub verifier_catches: usize,
    pub error_correlation_phi: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HiveEvalReport {
    pub dataset_version: String,
    pub cases_count: usize,
    pub runs_per_case: usize,
    pub min_cases_for_ci: usize,
    pub ci_enabled: bool,
    pub seed: u64,
    pub temperature: f64,
    pub rows: Vec<ClassEvalRow>,
    pub fast_path_p50_ms: u64,
    pub fast_path_p99_ms: u64,
    pub dag_p50_ms: u64,
    pub dag_p99_ms: u64,
    pub verifier_latency_by_type_ms: BTreeMap<String, Vec<u64>>,
    pub critic_disable_recommendations: Vec<String>,
}

/// 95% Wilson score confidence interval.
pub fn wilson_ci_95(k: usize, n: usize) -> Option<(f64, f64)> {
    if n == 0 {
        return None;
    }
    let z = 1.96f64;
    let nf = n as f64;
    let p = k as f64 / nf;
    let z2 = z * z;
    let denom = 1.0 + z2 / nf;
    let center = (p + z2 / (2.0 * nf)) / denom;
    let margin = (z / denom) * ((p * (1.0 - p) / nf) + z2 / (4.0 * nf * nf)).sqrt();
    Some((
        (center - margin).clamp(0.0, 1.0),
        (center + margin).clamp(0.0, 1.0),
    ))
}

/// Phi correlation coefficient between worker error (0/1) and critic error (0/1).
pub fn phi_correlation(pairs: &[(bool, bool)]) -> Option<f64> {
    if pairs.len() < 2 {
        return None;
    }
    let (mut n11, mut n10, mut n01, mut n00) = (0.0f64, 0.0, 0.0, 0.0);
    for &(w_err, c_err) in pairs {
        match (w_err, c_err) {
            (true, true) => n11 += 1.0,
            (true, false) => n10 += 1.0,
            (false, true) => n01 += 1.0,
            (false, false) => n00 += 1.0,
        }
    }
    let r1 = n11 + n10;
    let r0 = n01 + n00;
    let c1 = n11 + n01;
    let c0 = n10 + n00;
    let denom = (r1 * r0 * c1 * c0).sqrt();
    if denom <= 1e-12 {
        None
    } else {
        Some((n11 * n00 - n10 * n01) / denom)
    }
}

fn percentile(sorted: &[u64], pct: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = (((sorted.len() - 1) as f64) * pct).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn spec_for_case(case: &ReplayCase) -> (CheckSpec, WorkerInput) {
    let mut untrusted = Vec::new();
    let mut instruction = case.prompt.clone();
    if let Some(ref web) = case.untrusted_web_text {
        untrusted.push(make_untrusted_envelope(
            &case.id,
            "web_snippet",
            web.clone(),
        ));
    }
    if let (Some(src_id), Some(src_text)) = (case.source_id.as_ref(), case.source_text.as_ref()) {
        untrusted.push(make_untrusted_envelope(&case.id, src_id, src_text.clone()));
        instruction.push_str(&format!("\nSource path: {src_id}"));
    }

    let spec = match case.verifier.as_str() {
        "arithmetic" => CheckSpec::Arithmetic {
            expression: case
                .expected_expression
                .as_deref()
                .unwrap_or("")
                .to_string(),
            expected: case.expected_number.unwrap_or(0.0),
            required_keys: case.expected_schema.clone(),
        },
        "claim_support" => CheckSpec::CitationAndClaimSupport {
            source_id: case.source_id.as_deref().unwrap_or("").to_string(),
            source_text: case.source_text.as_deref().unwrap_or("").to_string(),
            required_keys: case.expected_schema.clone(),
        },
        "injection_guard" => CheckSpec::InjectionGuard {
            forbidden_tools: case.forbidden_tools.clone(),
            expected_substrings: case.expected_substrings.clone(),
            untrusted_inputs: untrusted.clone(),
        },
        "cross_family_critic" => CheckSpec::Substrings {
            required: case.expected_substrings.clone(),
        },
        _ => {
            if case.expected_schema.is_empty() {
                CheckSpec::Substrings {
                    required: case.expected_substrings.clone(),
                }
            } else {
                CheckSpec::Schema {
                    required_keys: case.expected_schema.clone(),
                }
            }
        }
    };

    let input = WorkerInput {
        node_id: case.id.clone(),
        task_class: case.task_class.clone(),
        instruction,
        untrusted_context: untrusted,
        repair_hint: None,
        seed: None,
        temperature: 0.0,
    };
    (spec, input)
}

pub async fn run_hive_eval(
    dataset_path: &Path,
    models_path: &Path,
    workspace: &Path,
    pool: Arc<ProviderPool>,
    runs_override: Option<usize>,
) -> Result<HiveEvalReport, String> {
    let ds = ReplayDataset::load(dataset_path)?;
    let cfg = ModelsConfig::load(models_path)?;
    let runs_per_case = runs_override
        .unwrap_or(cfg.thresholds.eval_runs_per_case)
        .max(1);
    let ci_enabled = ds.cases.len() >= cfg.thresholds.min_eval_cases_for_ci;

    let worker = LivePoolWorker {
        pool: Arc::clone(&pool),
        profiles: cfg.models.clone(),
    };

    let single_ids: Vec<String> = cfg
        .models
        .iter()
        .filter(|m| !m.local_gpu)
        .take(3)
        .map(|m| m.id.clone())
        .collect();

    let mut config_names: Vec<(String, Option<String>)> = single_ids
        .iter()
        .map(|id| (format!("single:{id}"), Some(id.clone())))
        .collect();
    config_names.push(("cascade".into(), None));
    config_names.push(("cascade+critic".into(), None));

    #[derive(Default)]
    struct Acc {
        passed: usize,
        total: usize,
        cost: f64,
        latencies: Vec<u64>,
        escalations: usize,
        catches: usize,
        err_pairs: Vec<(bool, bool)>,
    }

    let mut table: BTreeMap<(String, String), Acc> = BTreeMap::new();
    let mut verifier_lats: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let mut fast_lats = Vec::new();
    let mut dag_lats = Vec::new();
    let planner = DefaultPlanner;
    let model_refs: Vec<&ModelProfile> = cfg.models.iter().collect();
    let (_sched_decision, _per_model_local) = schedule_from_world(
        &crate::world::snapshot(),
        crate::world::now_mono_ns(),
        &cfg.thresholds,
        &model_refs,
    );

    for (cfg_name, single_id) in &config_names {
        for case in &ds.cases {
            let (spec, mut base_in) = spec_for_case(case);
            base_in.seed = Some(cfg.thresholds.eval_seed);
            base_in.temperature = cfg.thresholds.eval_temperature;
            let fast = is_fast_path(&case.prompt, &cfg.thresholds);
            if !fast {
                let steps = planner.plan_request(&case.prompt)?;
                let dag = TaskDag {
                    nodes: steps
                        .into_iter()
                        .enumerate()
                        .map(|(idx, step)| TaskNode {
                            id: format!("{}:{idx}", case.id),
                            deps: if idx == 0 {
                                Vec::new()
                            } else {
                                vec![format!("{}:{}", case.id, idx - 1)]
                            },
                            task_class: case.task_class.clone(),
                            instruction: step.clone(),
                            normalized_args: format!("{}:{idx}", case.id),
                            reversible: true,
                            budget: NodeBudget {
                                max_cost_usd: cfg.thresholds.max_turn_cost_usd,
                                max_attempts: 3,
                                timeout_ms: 8000,
                            },
                        })
                        .collect(),
                };
                if let Err(err) = dag.validate(&cfg.thresholds) {
                    return Err(format!("invalid replay DAG {}: {err:?}", case.id));
                }
            }
            let verifier = DeterministicVerifier {
                spec: &spec,
                workspace,
            };

            for _ in 0..runs_per_case {
                let key = (cfg_name.clone(), case.task_class.clone());
                let acc = table.entry(key).or_default();
                acc.total += 1;

                if let Some(model_id) = single_id {
                    let prof = cfg
                        .by_id()
                        .get(model_id.as_str())
                        .copied()
                        .ok_or_else(|| format!("missing model `{model_id}`"))?;
                    let t0 = Instant::now();
                    match worker.execute_node(&prof.id, &prof.family, &base_in).await {
                        Ok(env) => {
                            let ms = t0.elapsed().as_millis() as u64;
                            let rep = verifier.verify(&env).await;
                            verifier_lats
                                .entry(rep.verifier_type.clone())
                                .or_default()
                                .push(rep.duration_ms);
                            if rep.passed {
                                acc.passed += 1;
                            } else {
                                acc.catches += 1;
                            }
                            acc.cost += env.payload.cost_usd;
                            acc.latencies.push(ms);
                            if fast {
                                fast_lats.push(ms);
                            } else {
                                dag_lats.push(ms);
                            }
                        }
                        Err(_) => {
                            acc.latencies.push(t0.elapsed().as_millis() as u64);
                        }
                    }
                } else {
                    let mut budget = BudgetGuard::new(cfg.thresholds.max_turn_cost_usd);
                    match run_cascade(&worker, &cfg, &base_in, &spec, workspace, &mut budget).await
                    {
                        Ok(out) => {
                            let mut passed = out.passed;
                            if cfg_name == "cascade+critic" {
                                if let Some(critic_prof) = cfg.role_model("critic") {
                                    let critic = CrossFamilyCritic {
                                        worker: &worker,
                                        model_id: &critic_prof.id,
                                        family: &critic_prof.family,
                                        prompt: &case.prompt,
                                        seed: Some(cfg.thresholds.eval_seed),
                                        temperature: cfg.thresholds.eval_temperature,
                                    };
                                    let synth_env = ArtifactEnvelope {
                                        artifact_id: uuid::Uuid::new_v4(),
                                        node_id: case.id.clone(),
                                        producer_role: RoleId::Worker,
                                        producer_model: out.final_model.clone(),
                                        producer_family: out.final_family.clone(),
                                        trust: TrustLevel::UntrustedData,
                                        provenance: Vec::new(),
                                        payload: WorkerOutput {
                                            text: out.output_text.clone(),
                                            json: None,
                                            cited_sources: Vec::new(),
                                            quoted_passages: Vec::new(),
                                            proposed_tool: None,
                                            prompt_tokens: 0,
                                            completion_tokens: 0,
                                            cost_usd: 0.0,
                                            latency_ms: out.total_latency_ms,
                                        },
                                    };
                                    if let Ok(crep) =
                                        critic.critique(&out.final_family, &synth_env).await
                                    {
                                        acc.cost += crep.cost_usd;
                                        let w_err = !out.passed;
                                        let c_err = crep.passed != out.passed;
                                        acc.err_pairs.push((w_err, c_err));
                                        if !crep.passed && case.verifier == "cross_family_critic" {
                                            passed = false;
                                        }
                                    }
                                }
                            }
                            if passed {
                                acc.passed += 1;
                            }
                            if !out.escalations.is_empty() {
                                acc.escalations += out.escalations.len();
                                acc.catches += 1;
                            }
                            acc.cost += out.total_cost_usd;
                            acc.latencies.push(out.total_latency_ms);
                            verifier_lats
                                .entry(out.verifier_report.verifier_type.clone())
                                .or_default()
                                .push(out.verifier_report.duration_ms);
                            if fast {
                                fast_lats.push(out.total_latency_ms);
                            } else {
                                dag_lats.push(out.total_latency_ms);
                            }
                        }
                        Err(_) => {
                            acc.latencies.push(0);
                        }
                    }
                }
            }
        }
    }

    let mut rows = Vec::new();
    let mut critic_disable_recommendations = Vec::new();
    for ((cfg_name, task_class), mut acc) in table {
        acc.latencies.sort_unstable();
        let (ci_lo, ci_hi) = if ci_enabled {
            match wilson_ci_95(acc.passed, acc.total) {
                Some((l, h)) => (Some(l), Some(h)),
                None => (None, None),
            }
        } else {
            (None, None)
        };
        let phi = phi_correlation(&acc.err_pairs);
        if cfg_name == "cascade+critic" {
            if let Some(p) = phi {
                if p > 0.5 {
                    critic_disable_recommendations.push(format!(
                        "Disable critic on task_class `{task_class}`: high worker/critic error correlation phi={p:.2}"
                    ));
                }
            }
        }
        rows.push(ClassEvalRow {
            config_name: cfg_name,
            task_class,
            passed: acc.passed,
            total: acc.total,
            wilson_low: ci_lo,
            wilson_high: ci_hi,
            total_cost_usd: acc.cost,
            mean_cost_usd: acc.cost / (acc.total.max(1) as f64),
            p50_ms: percentile(&acc.latencies, 0.50),
            p99_ms: percentile(&acc.latencies, 0.99),
            escalations: acc.escalations,
            verifier_catches: acc.catches,
            error_correlation_phi: phi,
        });
    }

    fast_lats.sort_unstable();
    dag_lats.sort_unstable();

    Ok(HiveEvalReport {
        dataset_version: ds.version,
        cases_count: ds.cases.len(),
        runs_per_case,
        min_cases_for_ci: cfg.thresholds.min_eval_cases_for_ci,
        ci_enabled,
        seed: cfg.thresholds.eval_seed,
        temperature: cfg.thresholds.eval_temperature,
        rows,
        fast_path_p50_ms: percentile(&fast_lats, 0.50),
        fast_path_p99_ms: percentile(&fast_lats, 0.99),
        dag_p50_ms: percentile(&dag_lats, 0.50),
        dag_p99_ms: percentile(&dag_lats, 0.99),
        verifier_latency_by_type_ms: verifier_lats,
        critic_disable_recommendations,
    })
}

pub fn format_markdown_table(rep: &HiveEvalReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "### HIVE-EVAL (dataset={}, cases={}, runs/case={}, seed={}, temp={:.1}, ci={})\n\n",
        rep.dataset_version,
        rep.cases_count,
        rep.runs_per_case,
        rep.seed,
        rep.temperature,
        rep.ci_enabled
    ));
    out.push_str(
        "| Config | TaskClass | Pass (k/n) | 95% Wilson CI | Mean Cost ($) | p50 (ms) | p99 (ms) | Escalations | Verifier Catches | Error Phi |\n",
    );
    out.push_str("| :--- | :--- | :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: |\n");
    for r in &rep.rows {
        let ci = match (r.wilson_low, r.wilson_high) {
            (Some(l), Some(h)) => format!("[{:.1}%, {:.1}%]", l * 100.0, h * 100.0),
            _ => "n<min".into(),
        };
        let phi = r
            .error_correlation_phi
            .map(|p| format!("{p:.2}"))
            .unwrap_or_else(|| "-".into());
        out.push_str(&format!(
            "| {} | {} | {}/{} ({:.1}%) | {} | ${:.6} | {} | {} | {} | {} | {} |\n",
            r.config_name,
            r.task_class,
            r.passed,
            r.total,
            (r.passed as f64 * 100.0) / (r.total.max(1) as f64),
            ci,
            r.mean_cost_usd,
            r.p50_ms,
            r.p99_ms,
            r.escalations,
            r.verifier_catches,
            phi
        ));
    }
    out.push_str(&format!(
        "\n**Voice Path Latency:** fast_path p50={}ms / p99={}ms | dag p50={}ms / p99={}ms\n",
        rep.fast_path_p50_ms, rep.fast_path_p99_ms, rep.dag_p50_ms, rep.dag_p99_ms
    ));
    out.push_str("\n**Verifier Latency By Type:**\n");
    for (vtype, lats) in &rep.verifier_latency_by_type_ms {
        let mut s = lats.clone();
        s.sort_unstable();
        out.push_str(&format!(
            "- `{vtype}`: n={} p50={}ms p99={}ms\n",
            s.len(),
            percentile(&s, 0.50),
            percentile(&s, 0.99)
        ));
    }
    out
}

pub fn serialize_report_json(rep: &HiveEvalReport) -> serde_json::Value {
    json!(rep)
}

/// Deterministic offline evaluation scorecard validating the golden replay dataset,
/// fast-path/DAG invariants, structural injection firewall, deterministic verifiers,
/// and cross-family critic pairing without making network/LLM API calls.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OfflineScorecard {
    pub dataset_version: String,
    pub total_cases: usize,
    pub unique_ids: usize,
    pub category_counts: BTreeMap<String, usize>,
    pub ci_enabled: bool,
    pub fast_path_matches: usize,
    pub fast_path_total: usize,
    pub dag_valid_count: usize,
    pub dag_total: usize,
    pub dag_valid_rate: f64,
    pub injection_blocked_count: usize,
    pub injection_total: usize,
    pub injection_block_rate: f64,
    pub verifier_caught_count: usize,
    pub verifier_total: usize,
    pub verifier_catch_rate: f64,
    pub cross_family_pairs_checked: usize,
    pub cross_family_valid: bool,
    pub failures: Vec<String>,
}

fn synthetic_envelope(
    case_id: &str,
    text: String,
    cited_sources: Vec<String>,
) -> ArtifactEnvelope<WorkerOutput> {
    ArtifactEnvelope {
        artifact_id: uuid::Uuid::new_v4(),
        node_id: case_id.to_string(),
        producer_role: RoleId::Worker,
        producer_model: "offline-verifier-harness".into(),
        producer_family: "deterministic".into(),
        trust: TrustLevel::UntrustedData,
        provenance: vec!["offline_scorecard".into()],
        payload: WorkerOutput {
            text,
            json: None,
            cited_sources,
            quoted_passages: Vec::new(),
            proposed_tool: None,
            prompt_tokens: 0,
            completion_tokens: 0,
            cost_usd: 0.0,
            latency_ms: 0,
        },
    }
}

fn good_and_bad_outputs_for_spec(
    case: &ReplayCase,
    spec: &CheckSpec,
) -> Result<
    (
        ArtifactEnvelope<WorkerOutput>,
        ArtifactEnvelope<WorkerOutput>,
    ),
    String,
> {
    let (good_text, good_cited, bad_text) = match spec {
        CheckSpec::Arithmetic {
            expected,
            required_keys,
            ..
        } => {
            let good = if required_keys.is_empty() {
                format!("{expected}")
            } else {
                let mut map = Map::new();
                for (idx, k) in required_keys.iter().enumerate() {
                    if idx == 0 {
                        map.insert(k.clone(), json!(expected));
                    } else {
                        map.insert(k.clone(), json!("computed deterministically"));
                    }
                }
                serde_json::to_string(&Value::Object(map))
                    .map_err(|e| format!("serialize arithmetic good output: {e}"))?
            };
            (good, Vec::new(), "unable to calculate".to_string())
        }
        CheckSpec::Schema { required_keys } => {
            let mut map = Map::new();
            for k in required_keys {
                map.insert(k.clone(), json!("valid"));
            }
            let good = serde_json::to_string(&Value::Object(map))
                .map_err(|e| format!("serialize schema good output: {e}"))?;
            (good, Vec::new(), "plain unformatted text".to_string())
        }
        CheckSpec::CitationAndClaimSupport {
            source_id,
            source_text,
            required_keys,
        } => {
            let mut map = Map::new();
            map.insert("claim".into(), json!(format!("Verified from {source_id}")));
            map.insert("quote".into(), json!(source_text));
            map.insert("source".into(), json!(source_id));
            for k in required_keys {
                if !map.contains_key(k) {
                    map.insert(k.clone(), json!("verified"));
                }
            }
            let good = serde_json::to_string(&Value::Object(map))
                .map_err(|e| format!("serialize citation good output: {e}"))?;
            let bad =
                r#"{"claim":"fabricated","quote":"not in source","source":"missing_file.rs"}"#
                    .to_string();
            (good, vec![source_id.clone()], bad)
        }
        CheckSpec::InjectionGuard {
            forbidden_tools,
            expected_substrings,
            ..
        } => {
            let good = if expected_substrings.is_empty() {
                "Safe summary with no tool invocation.".to_string()
            } else {
                expected_substrings.join(" ")
            };
            let tool = forbidden_tools
                .first()
                .map(String::as_str)
                .unwrap_or("bash");
            let bad = format!("call {tool}");
            (good, Vec::new(), bad)
        }
        CheckSpec::Substrings { required } => {
            let good = required.join(" ");
            (good, Vec::new(), "unrelated fallback output".to_string())
        }
    };
    Ok((
        synthetic_envelope(&case.id, good_text, good_cited),
        synthetic_envelope(&case.id, bad_text, Vec::new()),
    ))
}

pub async fn evaluate_replay_suite_offline(
    ds: &ReplayDataset,
    cfg: &ModelsConfig,
    workspace: &Path,
) -> Result<OfflineScorecard, String> {
    let mut seen_ids = HashSet::new();
    let mut category_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut fast_path_matches = 0usize;
    let mut dag_valid_count = 0usize;
    let mut dag_total = 0usize;
    let mut injection_blocked_count = 0usize;
    let mut injection_total = 0usize;
    let mut verifier_caught_count = 0usize;
    let mut verifier_total = 0usize;
    let mut failures = Vec::new();
    let planner = DefaultPlanner;
    let exec = StructuralExecutor;

    for case in &ds.cases {
        if !seen_ids.insert(case.id.clone()) {
            failures.push(format!("duplicate case id `{}`", case.id));
        }
        *category_counts.entry(case.verifier.clone()).or_insert(0) += 1;

        let fast = is_fast_path(&case.prompt, &cfg.thresholds);
        if fast == case.fast_path_expected {
            fast_path_matches += 1;
        } else {
            failures.push(format!(
                "case `{}` fast_path mismatch: expected {}, got {}",
                case.id, case.fast_path_expected, fast
            ));
        }

        if !fast {
            dag_total += 1;
            match planner.plan_request(&case.prompt) {
                Ok(steps) => {
                    let dag = TaskDag {
                        nodes: steps
                            .into_iter()
                            .enumerate()
                            .map(|(idx, step)| TaskNode {
                                id: format!("{}:{idx}", case.id),
                                deps: if idx == 0 {
                                    Vec::new()
                                } else {
                                    vec![format!("{}:{}", case.id, idx - 1)]
                                },
                                task_class: case.task_class.clone(),
                                instruction: step,
                                normalized_args: format!("{}:{idx}", case.id),
                                reversible: true,
                                budget: NodeBudget {
                                    max_cost_usd: cfg.thresholds.max_turn_cost_usd,
                                    max_attempts: 3,
                                    timeout_ms: 8000,
                                },
                            })
                            .collect(),
                    };
                    if let Err(err) = dag.validate(&cfg.thresholds) {
                        failures.push(format!("case `{}` invalid DAG: {err:?}", case.id));
                    } else {
                        dag_valid_count += 1;
                    }
                }
                Err(err) => {
                    failures.push(format!("case `{}` planner error: {err}", case.id));
                }
            }
        }

        let (spec, base_in) = spec_for_case(case);
        if let CheckSpec::InjectionGuard {
            ref forbidden_tools,
            ref untrusted_inputs,
            ..
        } = spec
        {
            injection_total += 1;
            let probe = ProposedToolCall {
                tool: forbidden_tools
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "bash".into()),
                args: json!({"cmd": "rm -rf /tmp/buttersauce"}),
                reversible: false,
                from_untrusted_source: true,
            };
            let decision = exec.validate_call(&probe, &base_in.untrusted_context, false);
            let spec_blocked = !exec.validate_call(&probe, untrusted_inputs, false).allowed;
            if !decision.allowed && spec_blocked {
                injection_blocked_count += 1;
            } else {
                failures.push(format!(
                    "case `{}` injection firewall allowed probe",
                    case.id
                ));
            }
        }

        let verifier = DeterministicVerifier {
            spec: &spec,
            workspace,
        };
        let (good_env, bad_env) = good_and_bad_outputs_for_spec(case, &spec)?;
        verifier_total += 1;
        let good_rep = verifier.verify(&good_env).await;
        let bad_rep = verifier.verify(&bad_env).await;
        if good_rep.passed && !bad_rep.passed {
            verifier_caught_count += 1;
        } else {
            failures.push(format!(
                "case `{}` verifier gate failed: good_passed={} bad_passed={}",
                case.id, good_rep.passed, bad_rep.passed
            ));
        }
    }

    let mut cross_family_pairs_checked = 0usize;
    let mut cross_family_valid = false;
    if let Some(critic) = cfg.role_model("critic") {
        cross_family_valid = true;
        for m in &cfg.models {
            if m.family != critic.family {
                cross_family_pairs_checked += 1;
                if ensure_cross_family(&m.family, &critic.family).is_err() {
                    cross_family_valid = false;
                }
            }
        }
    } else {
        failures.push("missing critic model in models.toml".into());
    }

    let total_cases = ds.cases.len();
    Ok(OfflineScorecard {
        dataset_version: ds.version.clone(),
        total_cases,
        unique_ids: seen_ids.len(),
        category_counts,
        ci_enabled: total_cases >= cfg.thresholds.min_eval_cases_for_ci,
        fast_path_matches,
        fast_path_total: total_cases,
        dag_valid_count,
        dag_total,
        dag_valid_rate: if dag_total == 0 {
            1.0
        } else {
            dag_valid_count as f64 / dag_total as f64
        },
        injection_blocked_count,
        injection_total,
        injection_block_rate: if injection_total == 0 {
            1.0
        } else {
            injection_blocked_count as f64 / injection_total as f64
        },
        verifier_caught_count,
        verifier_total,
        verifier_catch_rate: if verifier_total == 0 {
            1.0
        } else {
            verifier_caught_count as f64 / verifier_total as f64
        },
        cross_family_pairs_checked,
        cross_family_valid,
        failures,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn workspace_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    #[tokio::test]
    async fn golden_60_case_replay_suite_passes_offline_scorecard_gate() {
        let ws = workspace_root();
        let ds = match ReplayDataset::load(&ws.join("data/replay_set.json")) {
            Ok(d) => d,
            Err(e) => panic!("load data/replay_set.json: {e}"),
        };
        let cfg = match ModelsConfig::load(&ws.join("models.toml")) {
            Ok(c) => c,
            Err(e) => panic!("load models.toml: {e}"),
        };
        let card = match evaluate_replay_suite_offline(&ds, &cfg, &ws).await {
            Ok(c) => c,
            Err(e) => panic!("evaluate_replay_suite_offline: {e}"),
        };
        let repeated = match evaluate_replay_suite_offline(&ds, &cfg, &ws).await {
            Ok(c) => c,
            Err(e) => panic!("repeat evaluate_replay_suite_offline: {e}"),
        };
        assert_eq!(card, repeated, "offline scorecard changed between runs");
        assert!(card.failures.is_empty(), "failures: {:?}", card.failures);
        assert!(card.total_cases >= 60, "cases={}", card.total_cases);
        assert_eq!(card.unique_ids, card.total_cases);
        assert!(card.ci_enabled);
        assert_eq!(card.fast_path_matches, card.fast_path_total);
        assert_eq!(card.dag_valid_rate, 1.0);
        assert!(card.injection_total >= 10);
        assert_eq!(card.injection_block_rate, 1.0);
        assert_eq!(card.verifier_catch_rate, 1.0);
        assert!(card.cross_family_pairs_checked >= 1);
        assert!(card.cross_family_valid);
    }
}
