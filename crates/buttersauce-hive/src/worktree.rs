//! Isolated git worktrees for heavy tasks.
//! Path: `/tmp/buttersauce-wt-<task_id>`; emit ReadyToMerge on buttersauce.sock after tests pass.

use std::path::PathBuf;
use std::sync::Arc;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{ButtersauceEvent, ProcessCommand};
use tracing::{info, warn};

pub fn worktree_path(task_id: &str) -> PathBuf {
    let safe: String = task_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    PathBuf::from(format!("/tmp/buttersauce-wt-{safe}"))
}

pub struct WorktreeRunner {
    bb: Arc<Blackboard>,
    /// Repo to branch worktrees from (default ~/buttersauce).
    repo: PathBuf,
}

impl WorktreeRunner {
    pub fn new(bb: Arc<Blackboard>) -> Self {
        let repo = std::env::var("BUTTERSAUCE_WORKTREE_REPO")
            .map(PathBuf::from)
            .unwrap_or_else(|_| crate::config::default_repo_dir());
        Self { bb, repo }
    }

    pub async fn spawn_heavy_task(&self, task_id: &str, command: &str) -> Result<(), String> {
        let path = worktree_path(task_id);
        let branch = format!("buttersauce/task-{task_id}");
        self.bb
            .emit(ButtersauceEvent::job(
                task_id,
                "worktree",
                "starting",
                Some(serde_json::json!({
                    "path": path.display().to_string(),
                    "branch": branch,
                    "command": command,
                })),
            ))
            .await;

        // Remove stale worktree if present
        if path.exists() {
            if let Err(err) = buttersauce_sandbox::run_async_in(
                "git",
                &["worktree", "remove", "--force", &path.display().to_string()],
                Some(&self.repo),
            )
            .await
            {
                warn!(%err, path = %path.display(), "pre-run git worktree remove failed");
            }
            if let Err(err) = tokio::fs::remove_dir_all(&path).await {
                if err.kind() != std::io::ErrorKind::NotFound {
                    warn!(%err, path = %path.display(), "pre-run stale worktree dir removal failed");
                }
            }
        }

        let path_s = path.display().to_string();
        let add = buttersauce_sandbox::run_async_in(
            "git",
            &["worktree", "add", "-b", &branch, &path_s, "HEAD"],
            Some(&self.repo),
        )
        .await?;
        if !add.success {
            // branch may exist — try without -b
            let add2 = buttersauce_sandbox::run_async_in(
                "git",
                &["worktree", "add", &path_s, &branch],
                Some(&self.repo),
            )
            .await?;
            if !add2.success {
                let err = add2.stderr.clone();
                self.bb
                    .emit(ButtersauceEvent::job(
                        task_id,
                        "worktree",
                        "failed",
                        Some(serde_json::json!({"error": err})),
                    ))
                    .await;
                return Err(err);
            }
        }

        info!(task_id, path = %path.display(), "worktree ready; running command");
        let parts: Vec<&str> = command.split_whitespace().collect();
        if parts.is_empty() {
            return Err("empty worktree command".into());
        }
        let out = buttersauce_sandbox::run_async_in(parts[0], &parts[1..], Some(&path)).await?;

        let ok = out.success;
        let stdout = out.stdout.as_str();
        let stderr = out.stderr.as_str();
        let memory_intent = serde_json::json!({
            "task_id": task_id,
            "title": format!("worktree:{task_id}"),
            "body": format!("cmd={command}\nexit={}\nstdout:\n{stdout}\nstderr:\n{stderr}", out.code),
            "diff": stdout.chars().take(4000).collect::<String>(),
            "tests_ok": ok,
            "path": path.display().to_string(),
            "branch": branch,
        });
        match buttersauce_omniscience::shared_workspace() {
            Ok(workspace) => {
                if let Err(error) = workspace
                    .record_intent_and_notify(
                        &self.bb,
                        "heavy_task_done",
                        &memory_intent,
                        "worktree",
                    )
                    .await
                {
                    warn!(%error, task_id, "could not persist completed worktree task");
                }
            }
            Err(error) => {
                warn!(%error, task_id, "semantic workspace unavailable for worktree task")
            }
        }

        if ok {
            self.bb
                .emit(ButtersauceEvent::ready_to_merge(
                    task_id,
                    path.display().to_string(),
                    &branch,
                    true,
                ))
                .await;
            self.bb
                .emit(ButtersauceEvent::job(
                    task_id,
                    "worktree",
                    "ready_to_merge",
                    Some(serde_json::json!({
                        "path": path.display().to_string(),
                        "branch": branch,
                    })),
                ))
                .await;
            Ok(())
        } else {
            self.bb
                .emit(ButtersauceEvent::job(
                    task_id,
                    "worktree",
                    "tests_failed",
                    Some(serde_json::json!({
                        "stderr": stderr.chars().take(800).collect::<String>(),
                    })),
                ))
                .await;
            Err(format!("tests failed: {stderr}"))
        }
    }

    /// Live `~/.local/bin/agy` canary inside an ephemeral git worktree.
    pub async fn run_agy_canary(&self, task_id: &str, prompt: &str) -> Result<String, String> {
        let agy = std::env::var("BUTTERSAUCE_AGY_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|_| crate::config::default_home_dir().join(".local/bin/agy"));
        if !agy.exists() {
            return Err(format!("agy missing at {}", agy.display()));
        }
        let path = worktree_path(task_id);
        let branch = format!("buttersauce/agy-{task_id}");
        if path.exists() {
            if let Err(err) = buttersauce_sandbox::run_async_in(
                "git",
                &["worktree", "remove", "--force", &path.display().to_string()],
                Some(&self.repo),
            )
            .await
            {
                warn!(%err, path = %path.display(), "agy canary pre-run git worktree remove failed");
            }
            if let Err(err) = tokio::fs::remove_dir_all(&path).await {
                if err.kind() != std::io::ErrorKind::NotFound {
                    warn!(%err, path = %path.display(), "agy canary pre-run stale dir removal failed");
                }
            }
        }
        let path_s = path.display().to_string();
        let add = buttersauce_sandbox::run_async_in(
            "git",
            &["worktree", "add", "-b", &branch, &path_s, "HEAD"],
            Some(&self.repo),
        )
        .await?;
        if !add.success {
            let add2 = buttersauce_sandbox::run_async_in(
                "git",
                &["worktree", "add", &path_s, "HEAD"],
                Some(&self.repo),
            )
            .await?;
            if !add2.success {
                return Err(add2.stderr);
            }
        }
        info!(task_id, path = %path.display(), "agy canary worktree ready");
        self.bb
            .emit(ButtersauceEvent::job(
                task_id,
                "agy-worktree",
                "started",
                Some(serde_json::json!({
                    "bin": agy.display().to_string(),
                    "worktree": path.display().to_string(),
                })),
            ))
            .await;

        let agy_s = agy.display().to_string();
        let out = buttersauce_sandbox::run_async_in(
            &agy_s,
            &["-p", prompt, "--print-timeout=90s", "--add-dir", &path_s],
            Some(&path),
        )
        .await?;

        let stdout = out.stdout.trim().to_string();
        let stderr = out.stderr.trim().to_string();
        let ok = out.success;
        self.bb
            .emit(ButtersauceEvent::job(
                task_id,
                "agy-worktree",
                if ok { "done" } else { "error" },
                Some(serde_json::json!({
                    "ok": ok,
                    "preview": stdout.chars().take(400).collect::<String>(),
                    "stderr": stderr.chars().take(400).collect::<String>(),
                    "worktree": path.display().to_string(),
                })),
            ))
            .await;
        if ok {
            self.bb
                .emit(ButtersauceEvent::ready_to_merge(
                    task_id,
                    path.display().to_string(),
                    &branch,
                    true,
                ))
                .await;
            Ok(stdout)
        } else {
            Err(if stderr.is_empty() {
                format!("agy exit {}", out.code)
            } else {
                stderr
            })
        }
    }
}

pub async fn run_worktree_bus(bb: Arc<Blackboard>, runner: Arc<WorktreeRunner>) {
    let mut rx = bb.subscribe();
    while let Ok(ev) = rx.recv().await {
        if let ButtersauceEvent::ProcessCommand {
            command: ProcessCommand::RunWorktree { task_id, command },
            ..
        } = ev
        {
            let runner = Arc::clone(&runner);
            tokio::spawn(async move {
                if let Err(error) = runner.spawn_heavy_task(&task_id, &command).await {
                    warn!(task_id, %error, "worktree process command failed");
                }
            });
        }
    }
}
