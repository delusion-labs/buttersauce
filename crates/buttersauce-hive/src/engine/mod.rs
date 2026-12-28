//! Modular Cognitive Engine facade — native tool-calling, router, prompt, worktrees, learning, and web research.

mod agent_guard;
mod biometrics;
mod coder_tools;
mod desk_tools;
mod hive_ops;
mod learning;
mod prompt;
mod research;
mod router;
mod tools;
mod turn;
mod worktree_ops;

#[cfg(test)]
mod tests;

pub use research::direct_research;
pub(crate) use research::quarantine_untrusted_research_text;
pub use turn::{run_cognitive_turn, TurnContext, CRITIC_OVERRIDE};
pub(crate) use agent_guard::{issue_destructive_challenge, verify_destructive_challenge};
pub(crate) use coder_tools::{confirm_gui_launch, gui_launch_status, kill_active_command};

pub(crate) fn agent_guard_self_window(title: &str, class: &str) -> bool {
    agent_guard::is_buttersauce_window(title, class)
}

pub(crate) fn agent_guard_self_window_note() -> &'static str {
    agent_guard::self_window_note()
}

pub(crate) fn desk_list_for_context(folder: &str) -> String {
    let path = if folder.eq_ignore_ascii_case("desktop") {
        "~/Desktop"
    } else {
        folder
    };
    coder_tools::list_dir_op(path, 40).to_string()
}

pub(crate) fn latest_diagnostics_for_context() -> String {
    coder_tools::inspect_diagnostics_op().to_string()
}
pub(crate) use worktree_ops::verify_in_worktree_with_diff;

pub fn enroll_speaker_from_latest(name: &str, replace: bool) -> Result<serde_json::Value, String> {
    biometrics::enroll_voiceprint_from_last(name, replace)
}
