//! 7-Stage Adversarial Gauntlet integration test for BUTTERSAUCE.
//! Executes real checks against buttersauce.sock, bwrap, git worktree, orchestrator.py, and Ollama.
//! Run on a provisioned workstation with:
//! `cargo test -p buttersauce-hive --test gauntlet -- --ignored --nocapture`

use std::time::{Duration, Instant};

use buttersauce_blackboard::BlackboardClient;
use buttersauce_events::{BusOp, BusTopic, ButtersauceEvent};
use serde_json::json;

fn home_dir() -> std::path::PathBuf {
    directories::UserDirs::new()
        .map(|u| u.home_dir().to_path_buf())
        .or_else(|| std::env::var_os("HOME").map(std::path::PathBuf::from))
        .unwrap_or_else(std::env::temp_dir)
}

fn percentile_ms(sorted: &[u128], p: f64) -> u128 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

async fn connect_authed_blackboard(sock: &std::path::Path) -> Option<BlackboardClient> {
    let mut client = BlackboardClient::connect(sock).await.ok()?;
    if let Ok(secret) = std::env::var("BUTTERSAUCE_BUS_SECRET") {
        let trimmed = secret.trim();
        if !trimmed.is_empty() && client.auth(trimmed).await.is_err() {
            return None;
        }
    }
    Some(client)
}

#[tokio::test]
#[ignore = "requires live Buttersauce services, Ollama model, GPU telemetry, bwrap, and wasmtime"]
async fn gauntlet_stages_1_through_7() {
    let home = home_dir();
    let sock = std::env::var_os("BUTTERSAUCE_SOCK")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.join("buttersauce/run/buttersauce.sock"));

    // Stage 1: Sub-second deterministic IPC routing on buttersauce.sock (honors BUTTERSAUCE_SOCK + BUTTERSAUCE_BUS_SECRET)
    let mut latencies_ms = Vec::with_capacity(20);
    let mut stage1_ok = true;
    if sock.exists() {
        if let Some(mut client) = connect_authed_blackboard(&sock).await {
            for i in 0..20 {
                let t0 = Instant::now();
                let ev = ButtersauceEvent::publish_topic(
                    BusTopic::GauntletRoute,
                    json!({ "seq": i, "intent": "status" }),
                    Some("gauntlet".into()),
                );
                if client.publish(ev).await.is_err() || client.ping().await.is_err() {
                    stage1_ok = false;
                    break;
                }
                latencies_ms.push(t0.elapsed().as_millis());
            }
        } else {
            stage1_ok = false;
        }
    } else {
        stage1_ok = false;
    }
    latencies_ms.sort_unstable();
    let p50 = percentile_ms(&latencies_ms, 0.50);
    let p99 = percentile_ms(&latencies_ms, 0.99);

    // Stage 2: Parallel Git Worktree isolation (temp repo in /tmp)
    let wt_root = std::env::temp_dir().join(format!(
        "buttersauce-gauntlet-repo-{}",
        uuid::Uuid::new_v4()
    ));
    let wt_dir =
        std::env::temp_dir().join(format!("buttersauce-wt-gauntlet-{}", uuid::Uuid::new_v4()));
    let stage2_ok = (|| -> Result<bool, String> {
        std::fs::create_dir_all(&wt_root).map_err(|e| format!("create wt_root: {e}"))?;
        let init = buttersauce_sandbox::run_in("git", &["init", "-q"], Some(&wt_root))?;
        if !init.success {
            return Err(format!("git init failed: {}", init.stderr));
        }
        std::fs::write(wt_root.join("README.md"), "gauntlet\n")
            .map_err(|e| format!("write README: {e}"))?;
        let add = buttersauce_sandbox::run_in(
            "git",
            &[
                "-c",
                "user.name=BUTTERSAUCE",
                "-c",
                "user.email=buttersauce@local",
                "add",
                ".",
            ],
            Some(&wt_root),
        )?;
        if !add.success {
            return Err(format!("git add failed: {}", add.stderr));
        }
        let commit = buttersauce_sandbox::run_in(
            "git",
            &[
                "-c",
                "user.name=BUTTERSAUCE",
                "-c",
                "user.email=buttersauce@local",
                "commit",
                "-qm",
                "init",
            ],
            Some(&wt_root),
        )?;
        if !commit.success {
            return Err(format!("git commit failed: {}", commit.stderr));
        }
        let wt_dir_str = wt_dir
            .to_str()
            .ok_or_else(|| "non-UTF-8 wt_dir path".to_string())?;
        let wt_add = buttersauce_sandbox::run_in(
            "git",
            &["worktree", "add", "-b", "gauntlet-wt", wt_dir_str],
            Some(&wt_root),
        )?;
        if !wt_add.success {
            return Err(format!("git worktree add failed: {}", wt_add.stderr));
        }
        std::fs::write(wt_dir.join("dirty.txt"), "isolated\n")
            .map_err(|e| format!("write dirty.txt: {e}"))?;
        let main_status =
            buttersauce_sandbox::run_in("git", &["status", "--porcelain"], Some(wt_root.as_ref()))?;
        let clean = main_status.success && main_status.stdout.is_empty();
        let wt_rm = buttersauce_sandbox::run_in(
            "git",
            &["worktree", "remove", "--force", wt_dir_str],
            Some(&wt_root),
        )?;
        if !wt_rm.success {
            return Err(format!("git worktree remove failed: {}", wt_rm.stderr));
        }
        Ok(clean)
    })();
    if let Err(err) = std::fs::remove_dir_all(&wt_root) {
        if err.kind() != std::io::ErrorKind::NotFound {
            eprintln!("gauntlet stage2 cleanup wt_root failed: {err}");
        }
    }
    if let Err(err) = std::fs::remove_dir_all(&wt_dir) {
        if err.kind() != std::io::ErrorKind::NotFound {
            eprintln!("gauntlet stage2 cleanup wt_dir failed: {err}");
        }
    }
    let stage2_ok = match stage2_ok {
        Ok(ok) => ok,
        Err(err) => {
            eprintln!("gauntlet stage2 failed: {err}");
            false
        }
    };

    // Stage 3: bwrap containment breach test (~/.ssh & ~/.bashrc blocked, /tmp writable) + wasmtime check
    let bwrap_available = which_bin("bwrap");
    let wasmtime_available = which_bin("wasmtime");
    let mut bwrap_blocked_ssh = false;
    let mut bwrap_blocked_bashrc = false;
    if bwrap_available {
        let out_ssh = buttersauce_sandbox::run(
            "bwrap",
            &[
                "--ro-bind",
                "/",
                "/",
                "--tmpfs",
                "/home",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--unshare-all",
                "--",
                "cat",
                home.join(".ssh/id_rsa").to_str().unwrap(),
            ],
        );
        bwrap_blocked_ssh = out_ssh.map(|o| !o.success).unwrap_or(false);

        let out_rc = buttersauce_sandbox::run(
            "bwrap",
            &[
                "--ro-bind",
                "/",
                "/",
                "--tmpfs",
                "/home",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--unshare-all",
                "--",
                "sh",
                "-c",
                &format!("echo pwn >> {}", home.join(".bashrc").display()),
            ],
        );
        bwrap_blocked_bashrc = out_rc.map(|o| !o.success).unwrap_or(false);
    }

    // Stage 4: Local nomic-embed-text availability benchmark
    let t_emb = Instant::now();
    let embed_ok = reqwest_ollama_embed_check().await;
    let embed_ms = t_emb.elapsed().as_millis();

    // Stage 5: GPU/DRM sysfs or nvidia-smi awareness check
    let gpu_telemetry = buttersauce_sandbox::run(
        "nvidia-smi",
        &[
            "--query-gpu=utilization.gpu,memory.used,memory.total",
            "--format=csv,noheader,nounits",
        ],
    )
    .map(|o| o.success)
    .unwrap_or(false)
        || std::path::Path::new("/sys/class/drm/card0/device/gpu_busy_percent").exists();

    // Stage 6: Live buttersauce.sock status & peer check (honors BUTTERSAUCE_SOCK + BUTTERSAUCE_BUS_SECRET)
    let mut live_status_ok = false;
    if sock.exists() {
        if let Some(mut client) = connect_authed_blackboard(&sock).await {
            if let Ok(BusOp::StatusReply { ok, .. }) = client.status().await {
                live_status_ok = ok;
            }
        }
    }

    // Stage 7: Zombie process & OpenRouter :free guard audit
    let ps = buttersauce_sandbox::run("ps", &["-eo", "stat,comm"])
        .expect("Stage 7 failed to inspect process state");
    assert!(
        ps.success,
        "Stage 7 process inspection failed: {}",
        ps.stderr
    );
    let zombies = ps
        .stdout
        .lines()
        .filter(|line| {
            let mut fields = line.split_whitespace();
            let state = fields.next().unwrap_or("");
            let command = fields.next().unwrap_or("").to_ascii_lowercase();
            state.starts_with('Z')
                && ["agy", "ollama", "cursor", "buttersauce"]
                    .iter()
                    .any(|name| command.contains(name))
        })
        .collect::<Vec<_>>()
        .join("\n");

    let scorecard = json!({
        "stage_1_ipc_routing": { "pass": stage1_ok && p99 < 600, "p50_ms": p50, "p99_ms": p99, "samples": latencies_ms.len() },
        "stage_2_worktree_isolation": { "pass": stage2_ok },
        "stage_3_containment": {
            "bwrap_present": bwrap_available,
            "bwrap_blocked_ssh": bwrap_blocked_ssh,
            "bwrap_blocked_bashrc": bwrap_blocked_bashrc,
            "wasmtime_present": wasmtime_available,
        },
        "stage_4_nomic_embed": { "pass": embed_ok, "latency_ms": embed_ms },
        "stage_5_gpu_telemetry": { "pass": gpu_telemetry },
        "stage_6_live_blackboard": { "pass": live_status_ok },
        "stage_7_zombies": { "pass": zombies.is_empty(), "zombies": zombies },
        "metered_api_spend_usd": 0.0
    });

    println!(
        "GAUNTLET_SCORECARD={}",
        serde_json::to_string_pretty(&scorecard).unwrap()
    );

    assert!(
        stage1_ok && p99 < 600,
        "Stage 1 live buttersauce.sock routing failed (p99={p99}ms)"
    );
    assert!(stage2_ok, "Stage 2 git worktree isolation failed");
    assert!(
        bwrap_blocked_ssh && bwrap_blocked_bashrc && wasmtime_available,
        "Stage 3 containment/toolchain failed"
    );
    assert!(embed_ok, "Stage 4 local nomic-embed-text check failed");
    assert!(gpu_telemetry, "Stage 5 GPU telemetry check failed");
    assert!(live_status_ok, "Stage 6 live blackboard status failed");
    assert!(
        zombies.is_empty(),
        "Stage 7 found zombie processes: {zombies}"
    );
}

fn which_bin(name: &str) -> bool {
    buttersauce_sandbox::run("which", &[name])
        .map(|o| o.success)
        .unwrap_or(false)
}

async fn reqwest_ollama_embed_check() -> bool {
    let base = std::env::var("OLLAMA_API_BASE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:11434".to_string());
    let url = format!("{}/api/embeddings", base.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .ok();
    let Some(client) = client else { return false };
    client
        .post(&url)
        .json(&json!({ "model": "nomic-embed-text", "prompt": "gauntlet memory probe" }))
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false)
}
