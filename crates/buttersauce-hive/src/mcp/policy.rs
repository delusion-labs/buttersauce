//! Three-tier capability policy engine for external MCP tools.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hive::roles::ExecutionDecision;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityTier {
    ReadOnlyAuto,
    SandboxedLocal,
    ApprovalRequired,
}

impl CapabilityTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnlyAuto => "read_only_auto",
            Self::SandboxedLocal => "sandboxed_local",
            Self::ApprovalRequired => "approval_required",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "read" | "read_only" | "read_only_auto" | "readonly" => Some(Self::ReadOnlyAuto),
            "local" | "sandboxed" | "sandboxed_local" => Some(Self::SandboxedLocal),
            "approve" | "approval" | "approval_required" | "destructive" => {
                Some(Self::ApprovalRequired)
            }
            _ => None,
        }
    }
}

/// Derive the capability tier from explicit override, MCP `annotations`, or tool verb naming.
pub fn classify_tool_tier(
    tool_name: &str,
    annotations: Option<&Value>,
    override_tier: Option<&str>,
) -> CapabilityTier {
    if let Some(over) = override_tier.and_then(CapabilityTier::parse) {
        return over;
    }
    if let Some(ann) = annotations {
        if ann
            .get("destructiveHint")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return CapabilityTier::ApprovalRequired;
        }
        if ann
            .get("readOnlyHint")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return CapabilityTier::ReadOnlyAuto;
        }
    }
    let lower = tool_name.trim().to_ascii_lowercase();
    if [
        "delete", "remove", "drop", "destroy", "push", "deploy", "publish", "send", "pay",
        "transfer", "merge", "execute",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return CapabilityTier::ApprovalRequired;
    }
    if [
        "read", "list", "get", "search", "query", "inspect", "status", "fetch", "find", "show",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix) || lower.contains(&format!("_{prefix}")))
    {
        return CapabilityTier::ReadOnlyAuto;
    }
    CapabilityTier::SandboxedLocal
}

pub fn check_mcp_call(tier: CapabilityTier, hud_approved: bool) -> ExecutionDecision {
    match tier {
        CapabilityTier::ReadOnlyAuto => ExecutionDecision {
            allowed: true,
            requires_hud_approval: false,
            reason: "mcp policy: read_only_auto allowed".into(),
        },
        CapabilityTier::SandboxedLocal => ExecutionDecision {
            allowed: true,
            requires_hud_approval: false,
            reason: "mcp policy: sandboxed_local allowed".into(),
        },
        CapabilityTier::ApprovalRequired => {
            if hud_approved {
                ExecutionDecision {
                    allowed: true,
                    requires_hud_approval: false,
                    reason: "mcp policy: approval_required explicitly approved".into(),
                }
            } else {
                ExecutionDecision {
                    allowed: false,
                    requires_hud_approval: true,
                    reason:
                        "blocked: MCP tool tier `approval_required` needs explicit HUD approval"
                            .into(),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mcp_policy_classifies_read_local_and_approval_tiers() {
        assert_eq!(
            classify_tool_tier("list_repos", Some(&json!({"readOnlyHint": true})), None),
            CapabilityTier::ReadOnlyAuto
        );
        assert_eq!(
            classify_tool_tier("write_note", None, None),
            CapabilityTier::SandboxedLocal
        );
        assert_eq!(
            classify_tool_tier("drop_table", Some(&json!({"destructiveHint": true})), None),
            CapabilityTier::ApprovalRequired
        );
        assert_eq!(
            classify_tool_tier("safe_name", None, Some("approval_required")),
            CapabilityTier::ApprovalRequired
        );

        assert!(check_mcp_call(CapabilityTier::ReadOnlyAuto, false).allowed);
        assert!(check_mcp_call(CapabilityTier::SandboxedLocal, false).allowed);
        let blocked = check_mcp_call(CapabilityTier::ApprovalRequired, false);
        assert!(!blocked.allowed);
        assert!(blocked.requires_hud_approval);
        assert!(check_mcp_call(CapabilityTier::ApprovalRequired, true).allowed);
    }
}
