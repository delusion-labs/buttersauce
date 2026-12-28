//! Bounded async CLI worker pool (`agy`) with kill-on-drop, cancel registry, timeout, semaphore.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use buttersauce_blackboard::Blackboard;
use buttersauce_events::ButtersauceEvent;
use tokio::sync::Semaphore;
use tracing::{info, warn};

use crate::cancel::CancelRegistry;

#[derive(Clone)]
pub struct CliWorkerPool {
    bb: Arc<Blackboard>,
    semaphore: Arc<Semaphore>,
    timeout: Duration,
    agy_bin: PathBuf,
    cancel: Arc<CancelRegistry>,
}

#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    #[error("semaphore closed")]
    Closed,
    #[error("spawn failed: {0}")]
    Spawn(String),
    #[error("worker timed out after {0:?}")]
    Timeout(Duration),
    #[error("worker cancelled")]
    Cancelled,
    #[error("worker exited with {code:?}: {stderr}")]
    Exit { code: Option<i32>, stderr: String },
}

impl CliWorkerPool {
    #[cfg(test)]
    pub fn new(bb: Arc<Blackboard>, max_concurrent: usize, timeout: Duration) -> Self {
        Self::with_cancel(bb, max_concurrent, timeout, CancelRegistry::new())
    }

    pub fn with_cancel(
        bb: Arc<Blackboard>,
        max_concurrent: usize,
        timeout: Duration,
        cancel: Arc<CancelRegistry>,
    ) -> Self {
        let agy_bin = std::env::var_os("BUTTERSAUCE_AGY_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                directories::UserDirs::new()
                    .map(|u| u.home_dir().join(".local/bin/agy"))
                    .filter(|p| p.exists())
                    .unwrap_or_else(|| PathBuf::from("agy"))
            });
        Self {
            bb,
            semaphore: Arc::new(Semaphore::new(max_concurrent.max(1))),
            timeout,
            agy_bin,
            cancel,
        }
    }

    pub fn cancel_registry(&self) -> Arc<CancelRegistry> {
        Arc::clone(&self.cancel)
    }

    #[cfg(test)]
    pub fn available_permits(&self) -> usize {
        self.semaphore.available_permits()
    }

    pub async fn run_agy(&self, task_id: &str, prompt: &str) -> Result<String, WorkerError> {
        self.run_command_with_net(task_id, &self.agy_bin, &["-p", prompt], true)
            .await
    }

    #[cfg(test)]
    pub async fn run_command(
        &self,
        task_id: &str,
        bin: &std::path::Path,
        args: &[&str],
    ) -> Result<String, WorkerError> {
        self.run_command_with_net(task_id, bin, args, false).await
    }

    async fn run_command_with_net(
        &self,
        task_id: &str,
        bin: &std::path::Path,
        args: &[&str],
        allow_net: bool,
    ) -> Result<String, WorkerError> {
        let _permit = self
            .semaphore
            .acquire()
            .await
            .map_err(|_| WorkerError::Closed)?;

        let started = Instant::now();
        self.bb
            .emit(ButtersauceEvent::job(
                task_id,
                "cli-worker",
                "started",
                Some(serde_json::json!({
                    "bin": bin.to_string_lossy(),
                    "bwrap": true,
                    "allow_net": allow_net,
                })),
            ))
            .await;

        let cancel_rx = self.cancel.register(task_id).await;

        let bin_s = bin.display().to_string();
        let arg_owned: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let arg_refs: Vec<&str> = arg_owned.iter().map(|s| s.as_str()).collect();
        let limits = buttersauce_sandbox::WorkerLimits {
            max_nofile: 512,
            max_cpu_secs: self.timeout.as_secs().clamp(10, 600),
        };
        let child = buttersauce_sandbox::spawn_bwrap_async(
            &bin_s,
            &arg_refs,
            buttersauce_sandbox::BwrapSpawnSpec {
                allow_net,
                limits,
                ..Default::default()
            },
        )
        .await
        .map_err(WorkerError::Spawn)?;
        // Own child inside a task so abort/drop triggers kill_on_drop(true).
        let mut join = tokio::spawn(async move { child.wait_with_output().await });
        let res = tokio::select! {
            r = tokio::time::timeout(self.timeout, &mut join) => r,
            _ = cancel_rx => {
                join.abort();
                if let Err(err) = join.await {
                    if !err.is_cancelled() {
                        warn!(task_id, %err, "cancelled worker task join error");
                    }
                }
                self.cancel.done(task_id).await;
                let elapsed_ms = started.elapsed().as_millis() as u64;
                self.bb
                    .emit(ButtersauceEvent::job(
                        task_id,
                        "cli-worker",
                        "cancelled",
                        Some(serde_json::json!({"duration_ms": elapsed_ms})),
                    ))
                    .await;
                return Err(WorkerError::Cancelled);
            }
        };
        self.cancel.done(task_id).await;
        let elapsed_ms = started.elapsed().as_millis() as u64;

        match res {
            Err(_) => {
                join.abort();
                if let Err(err) = join.await {
                    if !err.is_cancelled() {
                        warn!(task_id, %err, "timed-out worker task join error");
                    }
                }
                warn!(task_id, ?self.timeout, "worker timed out; child killed on drop");
                self.bb
                    .emit(ButtersauceEvent::job(
                        task_id,
                        "cli-worker",
                        "error",
                        Some(serde_json::json!({
                            "error": "timeout",
                            "duration_ms": elapsed_ms
                        })),
                    ))
                    .await;
                Err(WorkerError::Timeout(self.timeout))
            }
            Ok(join_res) => {
                let out = match join_res {
                    Ok(Ok(o)) => o,
                    Ok(Err(e)) => {
                        self.bb
                            .emit(ButtersauceEvent::job(
                                task_id,
                                "cli-worker",
                                "error",
                                Some(serde_json::json!({
                                    "error": e.to_string(),
                                    "duration_ms": elapsed_ms
                                })),
                            ))
                            .await;
                        return Err(WorkerError::Spawn(e.to_string()));
                    }
                    Err(e) => {
                        self.bb
                            .emit(ButtersauceEvent::job(
                                task_id,
                                "cli-worker",
                                "error",
                                Some(serde_json::json!({
                                    "error": e.to_string(),
                                    "duration_ms": elapsed_ms
                                })),
                            ))
                            .await;
                        return Err(WorkerError::Spawn(e.to_string()));
                    }
                };
                if !out.status.success() {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    self.bb
                        .emit(ButtersauceEvent::job(
                            task_id,
                            "cli-worker",
                            "error",
                            Some(serde_json::json!({
                                "code": out.status.code(),
                                "stderr": stderr.chars().take(400).collect::<String>(),
                                "duration_ms": elapsed_ms
                            })),
                        ))
                        .await;
                    return Err(WorkerError::Exit {
                        code: out.status.code(),
                        stderr,
                    });
                }
                let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                info!(task_id, elapsed_ms, chars = text.len(), "worker completed");
                self.bb
                    .emit(ButtersauceEvent::job(
                        task_id,
                        "cli-worker",
                        "done",
                        Some(serde_json::json!({
                            "chars": text.len(),
                            "duration_ms": elapsed_ms,
                            "preview": text.chars().take(280).collect::<String>()
                        })),
                    ))
                    .await;
                Ok(text)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn test_pool(max_concurrent: usize, timeout_ms: u64) -> CliWorkerPool {
        let sock = std::env::temp_dir().join(format!(
            "buttersauce-worker-test-{}.sock",
            uuid::Uuid::new_v4()
        ));
        let bb = Arc::new(Blackboard::new(sock));
        CliWorkerPool::new(bb, max_concurrent, Duration::from_millis(timeout_ms))
    }

    #[tokio::test]
    async fn timeout_kills_child_and_emits_error() {
        let pool = test_pool(2, 120);
        let err = pool
            .run_command("t-timeout", Path::new("sleep"), &["5"])
            .await
            .unwrap_err();
        assert!(matches!(err, WorkerError::Timeout(_)));
        assert_eq!(pool.available_permits(), 2);
        let recent = pool.bb.recent(10).await;
        assert!(recent.iter().any(
            |event| matches!(event, ButtersauceEvent::Job { status, .. } if status == "error")
        ));
    }

    #[tokio::test]
    async fn cancel_kills_within_window() {
        let pool = Arc::new(test_pool(2, 10_000));
        let p2 = Arc::clone(&pool);
        let reg = pool.cancel_registry();
        let h =
            tokio::spawn(
                async move { p2.run_command("t-cancel", Path::new("sleep"), &["8"]).await },
            );
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(reg.cancel("t-cancel").await);
        let err = h.await.unwrap().unwrap_err();
        assert!(matches!(err, WorkerError::Cancelled));
    }

    #[tokio::test]
    async fn semaphore_caps_concurrency_and_emits_done() {
        let pool = Arc::new(test_pool(2, 2000));
        let p1 = Arc::clone(&pool);
        let p2 = Arc::clone(&pool);
        let p3 = Arc::clone(&pool);
        let started = std::time::Instant::now();
        let (r1, r2, r3) = tokio::join!(
            p1.run_command("t1", Path::new("sleep"), &["0.2"]),
            p2.run_command("t2", Path::new("sleep"), &["0.2"]),
            p3.run_command("t3", Path::new("sleep"), &["0.2"]),
        );
        assert!(r1.unwrap().is_empty());
        assert!(r2.unwrap().is_empty());
        assert!(r3.unwrap().is_empty());
        assert!(
            started.elapsed() >= Duration::from_millis(350),
            "three 200ms workers completed too quickly for a two-permit pool"
        );
        assert_eq!(pool.available_permits(), 2);
        let completed = pool
            .bb
            .recent(10)
            .await
            .into_iter()
            .filter(
                |event| matches!(event, ButtersauceEvent::Job { status, .. } if status == "done"),
            )
            .count();
        assert_eq!(completed, 3);
    }

    #[tokio::test]
    async fn bwrap_worker_blocks_ssh_and_host_writes() {
        let pool = test_pool(1, 5000);
        let home = std::env::var_os("HOME")
            .and_then(|v| v.into_string().map(Some).unwrap_or(None))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/home/nonexistent".into());
        let ssh_key = format!("{home}/.ssh/id_ed25519");
        let ssh_res = pool
            .run_command("t-ssh", Path::new("cat"), &[ssh_key.as_str()])
            .await;
        assert!(
            matches!(ssh_res, Err(WorkerError::Exit { .. })),
            "expected bwrap worker to fail reading ~/.ssh, got {ssh_res:?}"
        );

        let usr_res = pool
            .run_command(
                "t-usr",
                Path::new("mkdir"),
                &["/usr/buttersauce_worker_forbidden"],
            )
            .await;
        assert!(
            matches!(usr_res, Err(WorkerError::Exit { .. })),
            "expected bwrap worker to fail writing to /usr, got {usr_res:?}"
        );
    }
}
