//! Dev fleet — cargo audit / deny on watched repos, morning summary, docker/systemd probes.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use buttersauce_blackboard::Blackboard;
use buttersauce_events::{BusTopic, ButtersauceEvent, HudSlot, UiDirective};
use tracing::{info, warn};

fn watched_repos() -> Vec<PathBuf> {
    if let Ok(raw) = std::env::var("BUTTERSAUCE_WATCH_DIRS") {
        return raw
            .split(':')
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect();
    }
    let home = crate::config::default_home_dir();
    vec![
        crate::config::default_repo_dir(),
        home.join("Products/CANONE"),
        home.join("Armagedoom/armagedoom-tma"),
    ]
    .into_iter()
    .filter(|p| p.exists())
    .collect()
}

pub fn audit_report_has_findings(rep: &serde_json::Value) -> bool {
    if rep.get("ok") == Some(&serde_json::Value::Bool(false)) {
        return true;
    }
    match rep.get("vulnerabilities") {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::Number(n)) => n.as_u64().is_some_and(|cnt| cnt > 0),
        _ => false,
    }
}

pub fn cargo_audit_repo(repo: &Path) -> serde_json::Value {
    if !repo.join("Cargo.toml").exists() && !repo.join("Cargo.lock").exists() {
        // maybe nested
        if !repo.exists() {
            return serde_json::json!({"ok": false, "repo": repo.display().to_string(), "error": "missing"});
        }
    }
    let audit = which::which("cargo-audit");
    if audit.is_err() {
        return serde_json::json!({
            "ok": false,
            "repo": repo.display().to_string(),
            "error": "cargo-audit not installed",
        });
    }
    let out = buttersauce_sandbox::run_in("cargo", &["audit", "--json"], Some(repo));
    match out {
        Ok(o) => {
            let stdout = o.stdout.as_str().to_string();
            let stderr = o.stderr.as_str().to_string();
            let parsed: serde_json::Value =
                serde_json::from_str(&stdout).unwrap_or(serde_json::json!({}));
            let vulns = parsed
                .pointer("/vulnerabilities/found")
                .or_else(|| parsed.pointer("/vulnerabilities/count"))
                .cloned();
            serde_json::json!({
                "ok": o.success,
                "repo": repo.display().to_string(),
                "vulnerabilities": vulns,
                "json": parsed,
                "stderr": stderr.chars().take(800).collect::<String>(),
                "status_code": o.code,
            })
        }
        Err(e) => serde_json::json!({
            "ok": false,
            "repo": repo.display().to_string(),
            "error": e.to_string(),
        }),
    }
}

pub fn systemd_user_snapshot(units: &[&str]) -> serde_json::Value {
    let mut rows = Vec::new();
    for u in units {
        let out = buttersauce_sandbox::run("systemctl", &["--user", "is-active", u]);
        let state = out
            .ok()
            .map(|o| o.stdout.as_str().trim().to_string())
            .unwrap_or_else(|| "unknown".into());
        rows.push(serde_json::json!({"unit": u, "state": state}));
    }
    serde_json::json!({"ok": true, "units": rows})
}

pub fn docker_ps() -> serde_json::Value {
    if which::which("docker").is_err() {
        return serde_json::json!({"ok": false, "error": "docker not installed"});
    }
    match buttersauce_sandbox::run(
        "docker",
        &["ps", "--format", "{{.Names}}\t{{.Status}}\t{{.Image}}"],
    ) {
        Ok(o) => {
            let lines: Vec<_> = o
                .stdout
                .as_str()
                .lines()
                .filter(|l| !l.is_empty())
                .map(|l| {
                    let mut p = l.split('\t');
                    serde_json::json!({
                        "name": p.next().unwrap_or(""),
                        "status": p.next().unwrap_or(""),
                        "image": p.next().unwrap_or(""),
                    })
                })
                .collect();
            serde_json::json!({"ok": o.success, "containers": lines})
        }
        Err(e) => serde_json::json!({"ok": false, "error": e.to_string()}),
    }
}

pub fn git_dirty_summary(repo: &Path) -> serde_json::Value {
    if !repo.join(".git").exists()
        && !buttersauce_sandbox::status_ok(
            "git",
            &[
                "-C",
                &repo.display().to_string(),
                "rev-parse",
                "--is-inside-work-tree",
            ],
        )
    {
        return serde_json::json!({"ok": false, "repo": repo.display().to_string(), "error": "not a git repo"});
    }
    let status =
        buttersauce_sandbox::run("git", &["-C", &repo.display().to_string(), "status", "-sb"]);
    let branch = buttersauce_sandbox::run(
        "git",
        &[
            "-C",
            &repo.display().to_string(),
            "rev-parse",
            "--abbrev-ref",
            "HEAD",
        ],
    )
    .ok()
    .map(|o| o.stdout.as_str().trim().to_string());
    match status {
        Ok(o) => serde_json::json!({
            "ok": true,
            "repo": repo.display().to_string(),
            "branch": branch,
            "status": o.stdout.as_str().chars().take(1200).collect::<String>(),
        }),
        Err(e) => serde_json::json!({"ok": false, "error": e.to_string()}),
    }
}

pub async fn run_dev_fleet(bb: Arc<Blackboard>) {
    bb.emit(ButtersauceEvent::heartbeat("dev_fleet", true))
        .await;
    info!("dev_fleet online");

    // Immediate morning-style snapshot (life proof)
    let repos = watched_repos();
    let mut audits = Vec::new();
    for r in &repos {
        if r.join("Cargo.toml").exists() || r.join("Cargo.lock").exists() {
            let repo = r.clone();
            let report = tokio::task::spawn_blocking(move || cargo_audit_repo(&repo))
                .await
                .unwrap_or_else(|e| serde_json::json!({"error": e.to_string()}));
            audits.push(report);
        }
    }
    let services = systemd_user_snapshot(&[
        "buttersauce-hive.service",
        "buttersauce-audio.service",
        "desk-voice.service",
    ]);
    let docker = docker_ps();
    let dirty: Vec<_> = repos.iter().map(|r| git_dirty_summary(r)).collect();

    let summary = serde_json::json!({
        "ok": true,
        "audits": audits,
        "systemd_user": services,
        "docker": docker,
        "git": dirty,
        "at": jiff::Timestamp::now().to_string(),
    });
    // Startup snapshot stays on the bus — no auto HUD.
    bb.emit(ButtersauceEvent::publish_topic(
        BusTopic::DevFleetSummary,
        summary,
        Some("dev_fleet".into()),
    ))
    .await;

    let mut rx = bb.subscribe();
    // Overnight-ish cadence for idle audits (30 min while hive runs; life proof already ran once)
    let mut tick = tokio::time::interval(Duration::from_secs(1800));
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let mut audits = Vec::new();
                for r in watched_repos() {
                    if !(r.join("Cargo.toml").exists() || r.join("Cargo.lock").exists()) {
                        continue;
                    }
                    let repo = r.clone();
                    match tokio::task::spawn_blocking(move || cargo_audit_repo(&repo)).await {
                        Ok(rep) => {
                            if audit_report_has_findings(&rep) {
                                warn!(repo = %r.display(), "cargo audit findings");
                            }
                            audits.push(rep);
                        }
                        Err(e) => audits.push(serde_json::json!({"error": e.to_string()})),
                    }
                }
                bb.emit(ButtersauceEvent::publish_topic(
                    BusTopic::DevFleetAudit,
                    serde_json::json!({"audits": audits}),
                    Some("dev_fleet".into()),
                )).await;
            }
            ev = rx.recv() => {
                let Ok(ev) = ev else { continue };
                match ev {
                    ButtersauceEvent::Publish { kind, payload, .. } if matches!(BusTopic::parse(&kind), Some(BusTopic::DevFleetScan | BusTopic::DevMorning)) => {
                        let mut audits = Vec::new();
                        for r in watched_repos() {
                            if r.join("Cargo.toml").exists() || r.join("Cargo.lock").exists() {
                                let repo = r.clone();
                                let rep = tokio::task::spawn_blocking(move || cargo_audit_repo(&repo))
                                    .await
                                    .unwrap_or_else(|e| serde_json::json!({"error": e.to_string()}));
                                audits.push(rep);
                            }
                        }
                        let summary = serde_json::json!({
                            "audits": audits,
                            "systemd_user": systemd_user_snapshot(&["buttersauce-hive.service","buttersauce-audio.service","desk-voice.service"]),
                            "docker": docker_ps(),
                            "git": watched_repos().iter().map(|r| git_dirty_summary(r)).collect::<Vec<_>>(),
                            "focus": payload.get("focus").cloned(),
                        });
                        // Explicit ctl/voice `dev_morning` — user asked.
                        bb.emit(ButtersauceEvent::ui(UiDirective::OpenModule {
                            window_id: "dev-fleet".into(),
                            route: "activity.html".into(),
                            title: "BUTTERSAUCE · Dev Fleet".into(),
                            monitor_slot: HudSlot::BottomDiffDrawer,
                            payload: summary.clone(),
                            always_on_top: Some(false),
                            dismiss_ms: Some(240_000),
                            ttl_secs: None,
            user_initiated: None,
                        })).await;
                        bb.emit(ButtersauceEvent::publish_topic(
                            BusTopic::DevFleetSummary,
                            summary,
                            Some("dev_fleet".into()),
                        )).await;
                    }
                    ButtersauceEvent::Publish { kind, payload, .. } if BusTopic::parse(&kind) == Some(BusTopic::DevAuditRepo) => {
                        let repo = payload.get("path").and_then(|v| v.as_str()).map(PathBuf::from)
                            .unwrap_or_else(crate::config::default_repo_dir);
                        let rep = tokio::task::spawn_blocking(move || cargo_audit_repo(&repo))
                            .await
                            .unwrap_or_else(|e| serde_json::json!({"error": e.to_string()}));
                        bb.emit(ButtersauceEvent::publish_topic(
                            BusTopic::DevAuditResult,
                            rep,
                            Some("dev_fleet".into()),
                        )).await;
                    }
                    ButtersauceEvent::Publish { kind, payload, .. } if BusTopic::parse(&kind) == Some(BusTopic::DevDocker) => {
                        let action = payload.get("action").and_then(|v| v.as_str()).unwrap_or("ps");
                        if action == "ps" {
                            bb.emit(ButtersauceEvent::publish_topic(
                                BusTopic::DevDockerResult,
                                docker_ps(),
                                Some("dev_fleet".into()),
                            )).await;
                        } else if action == "restart" {
                            let name = payload.get("name").and_then(|v| v.as_str()).unwrap_or("");
                            if name.is_empty() {
                                continue;
                            }
                            // Safety: only allow restart of explicitly named containers, no shell
                            let out = buttersauce_sandbox::run("docker", &["restart", name]);
                            let res = match out {
                                Ok(o) => serde_json::json!({
                                    "ok": o.success,
                                    "stdout": o.stdout.as_str(),
                                    "stderr": o.stderr.as_str(),
                                }),
                                Err(e) => serde_json::json!({"ok": false, "error": e.to_string()}),
                            };
                            bb.emit(ButtersauceEvent::publish_topic(
                                BusTopic::DevDockerResult,
                                res,
                                Some("dev_fleet".into()),
                            )).await;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::audit_report_has_findings;

    #[test]
    fn audit_report_has_findings_ignores_false_or_zero_vulns() {
        assert!(!audit_report_has_findings(&json!({
            "ok": true,
            "vulnerabilities": false,
        })));
        assert!(!audit_report_has_findings(&json!({
            "ok": true,
            "vulnerabilities": 0,
        })));
        assert!(!audit_report_has_findings(&json!({
            "ok": true,
            "vulnerabilities": null,
        })));
        assert!(audit_report_has_findings(&json!({
            "ok": true,
            "vulnerabilities": true,
        })));
        assert!(audit_report_has_findings(&json!({
            "ok": true,
            "vulnerabilities": 2,
        })));
        assert!(audit_report_has_findings(&json!({
            "ok": false,
            "error": "cargo-audit failed",
        })));
    }
}
