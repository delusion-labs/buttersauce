//! Proactive qwen critic for watched project file changes (Stage 6 zero-prompt).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{BusTopic, ButtersauceEvent};
use tracing::{info, warn};

use crate::llm::{ProviderPool, Tier};

pub async fn run_proactive_critic(bb: Arc<Blackboard>, pool: Arc<ProviderPool>) {
    let mut rx = bb.subscribe();
    let mut last = Instant::now() - Duration::from_secs(60);
    while let Ok(ev) = rx.recv().await {
        let auto_watch = std::env::var("BUTTERSAUCE_CRITIC_AUTO").as_deref() == Ok("1");
        let (path, kind) = match ev {
            ButtersauceEvent::OsTrigger { kind, path, .. }
                if auto_watch && (kind == "fs_modify" || kind == "fs_create") =>
            {
                (path, kind)
            }
            ButtersauceEvent::Publish { kind, payload, .. }
                if BusTopic::parse(&kind) == Some(BusTopic::CriticRequest) =>
            {
                let p = payload
                    .get("path")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                (p, "request".into())
            }
            _ => continue,
        };
        if path.is_empty() {
            continue;
        }
        let lower = path.to_lowercase();
        if !(lower.ends_with(".rs")
            || lower.ends_with(".py")
            || lower.ends_with(".ts")
            || lower.ends_with(".tsx"))
        {
            continue;
        }
        if path.contains("/target/") || path.contains("/.git/") || path.contains("node_modules") {
            continue;
        }
        // debounce
        if last.elapsed() < Duration::from_millis(800) {
            continue;
        }
        last = Instant::now();
        let bb2 = Arc::clone(&bb);
        let pool2 = Arc::clone(&pool);
        tokio::spawn(async move {
            match diagnose_file(&path, &pool2).await {
                Ok(diag) => {
                    info!(%path, "proactive critic diagnosis");
                    bb2.emit(ButtersauceEvent::publish_topic(
                        BusTopic::DeckPatch,
                        serde_json::json!({
                            "surface": "critic",
                            "path": path,
                            "kind": kind,
                            "diagnosis": diag.get("summary"),
                            "diff": diag.get("diff"),
                            "one_click": true,
                        }),
                        Some("critic".into()),
                    ))
                    .await;
                    bb2.emit(ButtersauceEvent::publish_topic(
                        BusTopic::CriticResult,
                        diag,
                        Some("critic".into()),
                    ))
                    .await;
                }
                Err(e) => warn!(error = %e, %path, "critic failed"),
            }
        });
    }
}

async fn diagnose_file(path: &str, pool: &ProviderPool) -> Result<serde_json::Value, String> {
    let p = Path::new(path);
    if !p.exists() {
        return Err("missing file".into());
    }
    let src = tokio::fs::read_to_string(p)
        .await
        .map_err(|e| e.to_string())?;
    let snippet: String = src.chars().take(4000).collect();

    // Prefer rustc --crate-type lib -o /dev/null for .rs syntax/type quick check
    let mut compiler_err = String::new();
    if path.ends_with(".rs") {
        let tmp =
            std::env::temp_dir().join(format!("buttersauce-critic-{}.rs", uuid::Uuid::new_v4()));
        tokio::fs::write(&tmp, &src)
            .await
            .map_err(|e| format!("write critic temp file: {e}"))?;
        let rlib =
            std::env::temp_dir().join(format!("buttersauce-critic-{}.rlib", uuid::Uuid::new_v4()));
        let rlib_s = rlib.display().to_string();
        let tmp_s = tmp.display().to_string();
        let out_res = buttersauce_sandbox::run_async(
            "rustc",
            &[
                "--edition",
                "2021",
                "--crate-type",
                "lib",
                "-o",
                &rlib_s,
                &tmp_s,
            ],
        )
        .await
        .map_err(|e| e.to_string());
        for artifact in [&tmp, &rlib] {
            if let Err(err) = tokio::fs::remove_file(artifact).await {
                if err.kind() != std::io::ErrorKind::NotFound {
                    warn!(%err, path = %artifact.display(), "critic temp file cleanup failed");
                }
            }
        }
        let out = out_res?;
        if !out.success {
            compiler_err = out.stderr.chars().take(1200).collect();
        } else {
            return Ok(serde_json::json!({
                "path": path,
                "summary": "rustc clean — no action",
                "diff": null,
                "ok": true,
            }));
        }
    }

    // DeepReasoning cascade (Gemini/NIM/local) — no raw Ollama bypass.
    let prompt = format!(
        "You are a code critic. Given this compiler/linter error and source, reply JSON only: {{\"summary\":\"...\",\"diff\":\"unified diff or null\"}}.\nERROR:\n{compiler_err}\nSOURCE:\n{snippet}"
    );
    let cr = pool
        .chat(
            Tier::DeepReasoning,
            &prompt,
            Some("Reply JSON only. No markdown."),
            800,
            true,
        )
        .await?;
    let text = cr.text.trim().to_string();
    let parsed = serde_json::from_str::<serde_json::Value>(&text).unwrap_or(serde_json::json!({
        "summary": text.chars().take(400).collect::<String>(),
        "diff": null,
    }));
    Ok(serde_json::json!({
        "path": path,
        "compiler_error": compiler_err,
        "summary": parsed.get("summary"),
        "diff": parsed.get("diff"),
        "ok": false,
        "provider": cr.provider,
        "model": cr.model,
    }))
}
