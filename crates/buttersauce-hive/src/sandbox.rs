//! Hive-facing sandbox bus — process spawn is solely via `buttersauce_sandbox`.
//! No bash -lc. Bus jobs must supply typed `argv: [bin, ...]`.

use std::path::Path;
use std::sync::Arc;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{ButtersauceEvent, BusTopic};
use tracing::{info, warn};

/// Run typed argv inside bwrap (no shell).
pub async fn run_sandboxed_argv(
    argv: &[String],
    allow_net: bool,
    cwd_bind: Option<&Path>,
) -> Result<(i32, String, String), String> {
    let out = buttersauce_sandbox::run_bwrap_argv(argv, allow_net, cwd_bind).await?;
    Ok((out.code, out.stdout, out.stderr))
}

fn parse_argv(payload: &serde_json::Value) -> Result<Vec<String>, String> {
    if let Some(arr) = payload.get("argv").and_then(|v| v.as_array()) {
        let argv: Vec<String> = arr
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect();
        if argv.is_empty() {
            return Err("sandbox argv empty".into());
        }
        return Ok(argv);
    }
    Err("sandbox_exec requires typed argv:[bin,...] — shell command strings rejected".into())
}

pub async fn run_sandbox_bus(bb: Arc<Blackboard>) {
    let mut rx = bb.subscribe();
    while let Ok(ev) = rx.recv().await {
        if let ButtersauceEvent::Publish { kind, payload, .. } = ev {
            if matches!(
                BusTopic::parse(&kind),
                Some(BusTopic::SandboxExec | BusTopic::SafeExec)
            ) {
                let job_id = payload
                    .get("job_id")
                    .or_else(|| payload.get("task_id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("sandbox")
                    .to_string();
                let allow_net = payload
                    .get("allow_net")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let argv = match parse_argv(&payload) {
                    Ok(a) => a,
                    Err(e) => {
                        warn!(%e, "sandbox rejected");
                        bb.emit(ButtersauceEvent::job(
                            &job_id,
                            "sandbox",
                            "error",
                            Some(serde_json::json!({"error": e})),
                        ))
                        .await;
                        continue;
                    }
                };
                let bb2 = Arc::clone(&bb);
                tokio::spawn(async move {
                    bb2.emit(ButtersauceEvent::job(&job_id, "sandbox", "running", None))
                        .await;
                    info!(?argv, "sandbox typed argv");
                    match run_sandboxed_argv(&argv, allow_net, None).await {
                        Ok((code, stdout, stderr)) => {
                            bb2.emit(ButtersauceEvent::job(
                                &job_id,
                                "sandbox",
                                if code == 0 { "ok" } else { "failed" },
                                Some(serde_json::json!({
                                    "code": code,
                                    "stdout": stdout.chars().take(2000).collect::<String>(),
                                    "stderr": stderr.chars().take(800).collect::<String>(),
                                    "argv": argv,
                                })),
                            ))
                            .await;
                        }
                        Err(e) => {
                            warn!(error = %e, "sandbox failed");
                            bb2.emit(ButtersauceEvent::job(
                                &job_id,
                                "sandbox",
                                "error",
                                Some(serde_json::json!({"error": e})),
                            ))
                            .await;
                        }
                    }
                });
            }
        }
    }
}
