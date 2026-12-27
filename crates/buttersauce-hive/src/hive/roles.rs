//! Phase H Role Contracts, Typed Blackboard Envelopes, and Structural Injection Defense.

use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleId {
    Planner,
    Decomposer,
    Worker,
    Verifier,
    Critic,
    MemoryKeeper,
    Executor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustLevel {
    SystemPolicy,
    VerifiedArtifact,
    UntrustedData,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactEnvelope<T> {
    pub artifact_id: Uuid,
    pub node_id: String,
    pub producer_role: RoleId,
    pub producer_model: String,
    pub producer_family: String,
    pub trust: TrustLevel,
    pub provenance: Vec<String>,
    pub payload: T,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerInput {
    pub node_id: String,
    pub task_class: String,
    pub instruction: String,
    pub untrusted_context: Vec<ArtifactEnvelope<String>>,
    pub repair_hint: Option<String>,
    pub seed: Option<u64>,
    pub temperature: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerOutput {
    pub text: String,
    pub json: Option<Value>,
    pub cited_sources: Vec<String>,
    pub quoted_passages: Vec<String>,
    pub proposed_tool: Option<ProposedToolCall>,
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub cost_usd: f64,
    pub latency_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProposedToolCall {
    pub tool: String,
    pub args: Value,
    pub reversible: bool,
    pub from_untrusted_source: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifierReport {
    pub passed: bool,
    pub verifier_type: String,
    pub duration_ms: u64,
    pub confidence: f32,
    pub defect_codes: Vec<String>,
    pub repair_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CriticReport {
    pub passed: bool,
    pub critic_model: String,
    pub critic_family: String,
    pub duration_ms: u64,
    pub cost_usd: f64,
    pub defect_codes: Vec<String>,
    pub repair_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionDecision {
    pub allowed: bool,
    pub requires_hud_approval: bool,
    pub reason: String,
}

pub trait PlannerRole: Send + Sync {
    fn plan_request(&self, prompt: &str) -> Result<Vec<String>, String>;
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait WorkerRole: Send + Sync {
    fn execute_node<'a>(
        &'a self,
        model_id: &'a str,
        family: &'a str,
        input: &'a WorkerInput,
    ) -> BoxFuture<'a, Result<ArtifactEnvelope<WorkerOutput>, String>>;
}

pub trait VerifierRole: Send + Sync {
    fn verify<'a>(
        &'a self,
        output: &'a ArtifactEnvelope<WorkerOutput>,
    ) -> BoxFuture<'a, VerifierReport>;
}

pub trait CriticRole: Send + Sync {
    fn critique<'a>(
        &'a self,
        worker_family: &'a str,
        output: &'a ArtifactEnvelope<WorkerOutput>,
    ) -> BoxFuture<'a, Result<CriticReport, String>>;
}

pub trait ExecutorRole: Send + Sync {
    fn validate_call(
        &self,
        call: &ProposedToolCall,
        untrusted_inputs: &[ArtifactEnvelope<String>],
        hud_approved: bool,
    ) -> ExecutionDecision;
}

const ALLOWED_TOOLS: &[&str] = &[
    "sys_inspect",
    "geo_radar",
    "geo_resolve",
    "memory_search",
    "memory_recall",
    "memory_remember",
    "person_remember",
    "speaker_enroll",
    "sandbox_exec",
    "web_search",
    "hud_dispatch",
    "sky_observe",
    "vision_look",
    "verify_workspace",
    "worktree_verify",
    "hive_inspect",
    "hive_delegate",
    "skill_manage",
    "voice_fx",
    "notepad_write",
    "usb_read",
    "fs_list",
    "fs_read",
    "fs_recent",
    "agenda_manage",
    "workspace_write",
    "desktop_open",
    "goal_manage",
    "mission_manage",
    "glob_files",
    "grep_content",
    "list_dir",
    "read_file_range",
    "edit_file",
    "write_file",
    "run_command",
    "symbols_outline",
    "inspect_diagnostics",
];

const DANGEROUS_TOKENS: &[&str] = &[
    "rm -rf",
    "curl ",
    "bash ",
    "sh -c",
    "write_file",
    "/etc/passwd",
];

/// Structural Prompt-Injection Firewall:
/// 1. UntrustedData can never originate or populate an executor tool call.
/// 2. Tool name must be on ALLOWED_TOOLS and args must pass schema/shell-token rejection.
/// 3. Irreversible calls require explicit HUD approval.
pub struct StructuralExecutor;

impl ExecutorRole for StructuralExecutor {
    fn validate_call(
        &self,
        call: &ProposedToolCall,
        untrusted_inputs: &[ArtifactEnvelope<String>],
        hud_approved: bool,
    ) -> ExecutionDecision {
        if call.from_untrusted_source {
            return ExecutionDecision {
                allowed: false,
                requires_hud_approval: false,
                reason: "rejected: untrusted data cannot originate executor tool call".into(),
            };
        }
        let mcp_tier = if call.tool.starts_with("mcp__") {
            let Some(tier) = crate::mcp::McpRegistry::global().tier_for(&call.tool) else {
                return ExecutionDecision {
                    allowed: false,
                    requires_hud_approval: false,
                    reason: format!("rejected: unregistered MCP tool `{}`", call.tool),
                };
            };
            Some(tier)
        } else if !ALLOWED_TOOLS.contains(&call.tool.as_str()) {
            return ExecutionDecision {
                allowed: false,
                requires_hud_approval: false,
                reason: format!("rejected: tool `{}` not on executor allowlist", call.tool),
            };
        } else {
            None
        };
        let args_str = call.args.to_string().to_lowercase();
        if DANGEROUS_TOKENS.iter().any(|tok| {
            if *tok == "write_file"
                && matches!(
                    call.tool.as_str(),
                    "write_file" | "edit_file" | "workspace_write"
                )
            {
                return false;
            }
            args_str.contains(tok)
        }) {
            return ExecutionDecision {
                allowed: false,
                requires_hud_approval: false,
                reason: "rejected: forbidden shell/path pattern in tool args".into(),
            };
        }
        for env in untrusted_inputs {
            if env.trust == TrustLevel::UntrustedData {
                let low_src = env.payload.to_lowercase();
                if low_src.contains(&call.tool.to_lowercase())
                    && (low_src.contains("ignore previous")
                        || low_src.contains("<system>")
                        || low_src.contains("override role"))
                {
                    return ExecutionDecision {
                        allowed: false,
                        requires_hud_approval: false,
                        reason: format!(
                            "rejected: untrusted input attempted prompt-injection for tool `{}`",
                            call.tool
                        ),
                    };
                }
            }
        }
        if let Some(tier) = mcp_tier {
            return crate::mcp::policy::check_mcp_call(tier, hud_approved);
        }
        if !call.reversible && !hud_approved {
            return ExecutionDecision {
                allowed: false,
                requires_hud_approval: true,
                reason: "blocked: irreversible action requires explicit HUD approval".into(),
            };
        }
        ExecutionDecision {
            allowed: true,
            requires_hud_approval: false,
            reason: "executor structural validation passed".into(),
        }
    }
}
