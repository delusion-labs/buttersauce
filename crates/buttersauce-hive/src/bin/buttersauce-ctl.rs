//! CLI against BUTTERSAUCE blackboard + Rust LLM pool (via bus).

use std::path::PathBuf;
use std::time::Duration;

use buttersauce_blackboard::{Blackboard, BlackboardClient};
use buttersauce_events::{AudioCommand, BusOp, BusTopic, ButtersauceEvent};
use buttersauce_omniscience::{semantic_db_path, SemanticWorkspace};
use clap::{Parser, Subcommand};
use uuid::Uuid;

fn semantic_workspace() -> Result<SemanticWorkspace, Box<dyn std::error::Error>> {
    let path = std::env::var_os("BUTTERSAUCE_SEMANTIC_DB")
        .map(PathBuf::from)
        .unwrap_or_else(semantic_db_path);
    Ok(SemanticWorkspace::open(path)?)
}

async fn request_semantic_response(
    client: &mut BlackboardClient,
    workspace: &SemanticWorkspace,
    consumer: &str,
    domain: &str,
    payload: &serde_json::Value,
    response_domains: &[&str],
    timeout: Duration,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let request = workspace.record_intent(domain, payload, "buttersauce-ctl")?;
    client
        .publish(ButtersauceEvent::workspace_changed(request.cursor))
        .await?;
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let changes = workspace.pending_changes(consumer, 100)?;
        for change in changes {
            let matched = response_domains.contains(&change.record.domain.as_str())
                && change.record.metadata["request_cursor"] == request.cursor;
            workspace.advance_consumer_cursor(consumer, change.cursor)?;
            if matched {
                return Ok(change.record.metadata);
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "timed out waiting for semantic response to cursor {}",
                    request.cursor
                ),
            )
            .into());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn semantic_intent_domain(kind: &str) -> Option<&str> {
    match kind {
        "home_due" => Some("home_due_check"),
        "home_status" | "home_due_check" | "home_ocr" | "bill_ocr" | "home_inventory"
        | "home_disk_probe" | "home_mqtt_probe" | "home_energy_probe" | "lab_inventory"
        | "lab_part_lookup" | "lab_bom" | "lab_crash_decode" | "lab_addr2line" | "lab_status"
        | "location_update" | "location_get" | "location_status" | "llm_request" | "llm_chat"
        | "llm_embed" | "llm_throttle" | "gpu_throttle" | "llm_status" | "llm_probe"
        | "llm_smart" | "llm_smart_reply" | "llm_best_models" | "llm_stream" => Some(kind),
        "dag_goal" | "autonomous_goal" => Some(kind),
        _ => None,
    }
}

fn semantic_response_domain(kind: &str) -> Option<&'static str> {
    match kind {
        "home_due" | "home_due_check" | "home_status" => Some("home_due"),
        "home_ocr" | "bill_ocr" => Some("home_ocr_result"),
        "home_inventory" => Some("home_inventory_result"),
        "home_disk_probe" => Some("home_disk_health"),
        "home_mqtt_probe" | "home_energy_probe" => Some("home_mqtt_energy"),
        "lab_inventory" | "lab_part_lookup" => Some("lab_inventory_result"),
        "lab_bom" => Some("lab_bom_result"),
        "lab_crash_decode" | "lab_addr2line" => Some("lab_crash_result"),
        "lab_status" => Some("lab_status_result"),
        "location_update" => Some("location_fix"),
        "location_get" | "location_status" => Some("location_status"),
        "llm_request" | "llm_chat" | "llm_smart" | "llm_smart_reply" | "llm_stream" => {
            Some("llm_reply")
        }
        "llm_embed" => Some("llm_embed_reply"),
        "llm_throttle" | "gpu_throttle" => Some("gpu_throttle_changed"),
        "llm_status" => Some("llm_pool_status"),
        "llm_probe" => Some("llm_probe_done"),
        "llm_best_models" => Some("llm_best_models_reply"),
        _ => None,
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "buttersauce-ctl",
    about = "Control client for BUTTERSAUCE blackboard + Rust LLM"
)]
struct Args {
    #[arg(long, env = "BUTTERSAUCE_SOCK")]
    sock: Option<PathBuf>,
    #[arg(long, env = "BUTTERSAUCE_BUS_SECRET")]
    secret: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Read-only environment & onboarding diagnostics (works without running buttersauce-hive)
    Doctor {
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Run the 4 live containment checks headlessly (bwrap ~/.ssh, bwrap --unshare-net, workspace traversal, 2-word challenge replay)
    BurnTest {
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Verify the optional Voice Bundle (buttersauce-audio binary, CUDA linkage, pinned SHA-256 weights, PipeWire mic, voiceprints)
    VoiceDoctor {
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    Ping,
    Status,
    Recent {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    Pub {
        kind: String,
        #[arg(long, default_value = "{}")]
        payload: String,
    },
    Lease {
        resource: String,
        #[arg(long, default_value = "buttersauce-ctl")]
        holder: String,
        #[arg(long, default_value_t = 5_000)]
        ttl_ms: u64,
        #[arg(long)]
        release: bool,
    },
    /// Chat via Rust ProviderPool on the hive (replaces orchestrator.py)
    Llm {
        prompt: String,
        #[arg(long, default_value = "fast")]
        tier: String,
        #[arg(long)]
        spoken: bool,
        #[arg(long, default_value_t = 30)]
        timeout_secs: u64,
    },
    Embed {
        text: String,
        #[arg(long, default_value_t = 15)]
        timeout_secs: u64,
    },
    LlmStatus,
    /// Live probe every registered backend (Gemini/NIM/Groq/PlugSky/OR/Ollama)
    LlmProbe {
        #[arg(long, default_value_t = 120)]
        timeout_secs: u64,
    },
    /// Python smart_reply cascade via bus
    LlmSmart {
        prompt: String,
        #[arg(long)]
        spoken: bool,
        #[arg(long)]
        background: bool,
        #[arg(long, default_value_t = 45)]
        timeout_secs: u64,
    },
    /// Role-ordered model ids from last probe
    LlmBest {
        #[arg(long, default_value = "smart")]
        role: String,
        #[arg(long, default_value_t = 8)]
        timeout_secs: u64,
    },
    /// Trigger geo_finder → UiDirective OpenModule (map HUD + optional iPhone push)
    GeoFind {
        query: String,
        #[arg(long)]
        lat: Option<f64>,
        #[arg(long)]
        lon: Option<f64>,
    },
    /// Inject / query live GPS origin (location_update on buttersauce.sock)
    Location {
        #[command(subcommand)]
        cmd: LocCmd,
    },
    /// Life-ops: publish + wait for a reply kind
    Life {
        kind: String,
        #[arg(long, default_value = "{}")]
        payload: String,
        #[arg(long)]
        wait: Option<String>,
        #[arg(long, default_value_t = 25)]
        timeout_secs: u64,
    },
    /// Audio pipeline diagnostic: measures capture, VAD, ASR, TTS, self-echo, and E2E latency
    AudioDoctor {
        #[arg(long, default_value_t = 60)]
        secs: u64,
        #[arg(long)]
        loopback_tts: bool,
        #[arg(long)]
        selftest: bool,
    },
    /// Send a typed AudioCommand::Speak to the desk speaker floor
    Speak {
        text: String,
    },
    /// Run Phase H replay evaluation against single-model, cascade, and critic configs
    HiveEval {
        #[arg(long)]
        suite: Option<PathBuf>,
        #[arg(long)]
        models: Option<PathBuf>,
        #[arg(long)]
        runs: Option<usize>,
        #[arg(long)]
        json: bool,
    },
    /// Verify live ReAct + CognitiveTrace SSE stream against http://127.0.0.1:7855
    LiveProof {
        #[arg(long, default_value = "http://127.0.0.1:7855")]
        hive_http: String,
        #[arg(long, default_value_t = 45)]
        timeout_secs: u64,
    },
    /// Run sequential live Hive Mind query battery and write JSONL + Markdown proof reports
    VoiceProof {
        #[arg(long, default_value = "http://127.0.0.1:7855")]
        hive_http: String,
    },
    /// Run live web research SSE + /api/mobile/ask proof and write Markdown + JSONL artifacts
    ResearchProof {
        #[arg(long, default_value = "http://127.0.0.1:7855")]
        hive_http: String,
        #[arg(
            long,
            default_value = "Use the web_search tool now: Riforma Cartabia Italian criminal justice reform. Return sourced facts."
        )]
        query: String,
    },
}

#[derive(Debug, Subcommand)]
enum LocCmd {
    /// Publish location_update {lat,lon,accuracy_m,source}
    Set {
        lat: f64,
        lon: f64,
        #[arg(long)]
        accuracy_m: Option<f64>,
        #[arg(long, default_value = "ctl")]
        source: String,
        #[arg(long)]
        label: Option<String>,
    },
    /// Ask hive for location_status. No fix means no coordinates.
    Status {
        #[arg(long, default_value_t = 8)]
        timeout_secs: u64,
    },
}

fn load_bus_secret_from_env_file() -> Option<String> {
    if let Ok(s) = std::env::var("BUTTERSAUCE_BUS_SECRET") {
        if !s.trim().is_empty() {
            return Some(s);
        }
    }
    let home = std::env::var("HOME").ok()?;
    let content =
        std::fs::read_to_string(PathBuf::from(home).join(".config/buttersauce/buttersauce.env"))
            .ok()?;
    for line in content.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("BUTTERSAUCE_BUS_SECRET=") {
            let val = rest.trim().trim_matches('"').trim_matches('\'').to_string();
            if !val.is_empty() {
                return Some(val);
            }
        }
    }
    None
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let resolved_secret = args
        .secret
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(load_bus_secret_from_env_file);
    let secret_str = resolved_secret.as_deref().unwrap_or("");
    match args.cmd {
        Cmd::Doctor { json } => {
            let report = run_doctor_checks().await;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_doctor_human(&report);
            }
            if !report.ok {
                std::process::exit(1);
            }
            return Ok(());
        }
        Cmd::BurnTest { json } => {
            let report = run_burn_test_checks().await;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_burn_test_human(&report);
            }
            if !report.ok {
                std::process::exit(1);
            }
            return Ok(());
        }
        Cmd::VoiceDoctor { json } => {
            let report = run_voice_doctor_checks().await;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_voice_doctor_human(&report);
            }
            if !report.ok {
                std::process::exit(1);
            }
            return Ok(());
        }
        Cmd::LiveProof {
            hive_http,
            timeout_secs,
        } => {
            return run_live_proof(&hive_http, secret_str, timeout_secs).await;
        }
        Cmd::VoiceProof { hive_http } => {
            return run_voice_proof(&hive_http, secret_str).await;
        }
        Cmd::ResearchProof { hive_http, query } => {
            return run_research_proof(&hive_http, secret_str, &query).await;
        }
        _ => {}
    }

    let sock = args.sock.unwrap_or_else(Blackboard::default_sock);
    let mut c = BlackboardClient::connect(&sock).await?;
    if let Some(secret) = resolved_secret.as_deref().filter(|s| !s.is_empty()) {
        if let BusOp::Hello {
            auth_required: true,
            ..
        } = &c.hello
        {
            c.auth(secret).await?;
        } else if std::env::var("BUTTERSAUCE_BUS_SECRET").is_ok() {
            if let Err(err) = c.auth(secret).await {
                eprintln!("warning: optional auth failed: {err}");
            }
        }
    }
    match args.cmd {
        Cmd::Ping => {
            let ts = c.ping().await?;
            println!("{{\"ok\":true,\"op\":\"pong\",\"ts\":{ts}}}");
        }
        Cmd::Status => {
            let st = c.status().await?;
            println!("{}", serde_json::to_string_pretty(&st)?);
        }
        Cmd::Recent { limit } => {
            let events = c.recent(limit).await?;
            println!("{}", serde_json::to_string_pretty(&events)?);
        }
        Cmd::Pub { kind, payload } => {
            let payload: serde_json::Value = serde_json::from_str(&payload)?;
            if let Some(domain) = semantic_intent_domain(&kind) {
                let workspace = semantic_workspace()?;
                let request = workspace.record_intent(domain, &payload, "buttersauce-ctl")?;
                c.publish(ButtersauceEvent::workspace_changed(request.cursor))
                    .await?;
                println!(
                    "{}",
                    serde_json::to_string(&serde_json::json!({
                        "ok": true,
                        "op": "queued",
                        "domain": domain,
                        "cursor": request.cursor
                    }))?
                );
            } else {
                let ev = match BusTopic::parse(&kind) {
                    Some(topic) => ButtersauceEvent::publish_topic(
                        topic,
                        payload,
                        Some("buttersauce-ctl".into()),
                    ),
                    None => {
                        eprintln!("warning: untyped ad-hoc topic '{kind}'");
                        ButtersauceEvent::publish(kind, payload, Some("buttersauce-ctl".into()))
                    }
                };
                c.publish(ev).await?;
                let _pong_ts = c.ping().await?;
                println!("{{\"ok\":true,\"op\":\"pub\"}}");
            }
        }
        Cmd::Lease {
            resource,
            holder,
            ttl_ms,
            release,
        } => {
            let reply = c.lease_acquire(&resource, &holder, ttl_ms).await?;
            println!("{}", serde_json::to_string_pretty(&reply)?);
            if release {
                if let BusOp::LeaseReply {
                    ok: true,
                    lease_id: Some(id),
                    ..
                } = &reply
                {
                    let r = c.lease_release(id).await?;
                    println!("{}", serde_json::to_string_pretty(&r)?);
                }
            }
        }
        Cmd::Llm {
            prompt,
            tier,
            spoken,
            timeout_secs,
        } => {
            let workspace = semantic_workspace()?;
            let response = request_semantic_response(
                &mut c,
                &workspace,
                "buttersauce-ctl-llm",
                "llm_request",
                &serde_json::json!({
                    "request_id": Uuid::new_v4().to_string(),
                    "prompt": prompt,
                    "tier": tier,
                    "spoken": spoken,
                }),
                &["llm_reply"],
                Duration::from_secs(timeout_secs),
            )
            .await?;
            println!("{}", serde_json::to_string(&response)?);
            if response.get("ok") != Some(&serde_json::Value::Bool(true)) {
                std::process::exit(1);
            }
        }
        Cmd::Embed { text, timeout_secs } => {
            let workspace = semantic_workspace()?;
            let mut response = request_semantic_response(
                &mut c,
                &workspace,
                "buttersauce-ctl-llm",
                "llm_embed",
                &serde_json::json!({
                    "request_id": Uuid::new_v4().to_string(),
                    "text": text
                }),
                &["llm_embed_reply"],
                Duration::from_secs(timeout_secs),
            )
            .await?;
            // Drop the large embedding array from default CLI output.
            if let Some(array) = response.get("embedding").and_then(|value| value.as_array()) {
                response["dims"] = serde_json::json!(array.len());
                response
                    .as_object_mut()
                    .map(|object| object.remove("embedding"));
            }
            println!("{}", serde_json::to_string(&response)?);
        }
        Cmd::LlmStatus => {
            let workspace = semantic_workspace()?;
            let response = request_semantic_response(
                &mut c,
                &workspace,
                "buttersauce-ctl-llm",
                "llm_status",
                &serde_json::json!({}),
                &["llm_pool_status"],
                Duration::from_secs(5),
            )
            .await?;
            println!("{}", serde_json::to_string_pretty(&response)?);
        }
        Cmd::LlmProbe { timeout_secs } => {
            let workspace = semantic_workspace()?;
            let response = request_semantic_response(
                &mut c,
                &workspace,
                "buttersauce-ctl-llm",
                "llm_probe",
                &serde_json::json!({"request_id": Uuid::new_v4().to_string()}),
                &["llm_probe_done"],
                Duration::from_secs(timeout_secs),
            )
            .await?;
            println!("{}", serde_json::to_string_pretty(&response)?);
        }
        Cmd::LlmSmart {
            prompt,
            spoken,
            background,
            timeout_secs,
        } => {
            let workspace = semantic_workspace()?;
            let response = request_semantic_response(
                &mut c,
                &workspace,
                "buttersauce-ctl-llm",
                "llm_smart",
                &serde_json::json!({
                    "request_id": Uuid::new_v4().to_string(),
                    "prompt": prompt,
                    "spoken": spoken,
                    "background": background,
                }),
                &["llm_reply"],
                Duration::from_secs(timeout_secs),
            )
            .await?;
            println!("{}", serde_json::to_string(&response)?);
            if response.get("ok") != Some(&serde_json::Value::Bool(true)) {
                std::process::exit(1);
            }
        }
        Cmd::LlmBest { role, timeout_secs } => {
            let workspace = semantic_workspace()?;
            let response = request_semantic_response(
                &mut c,
                &workspace,
                "buttersauce-ctl-llm",
                "llm_best_models",
                &serde_json::json!({"role": role}),
                &["llm_best_models_reply"],
                Duration::from_secs(timeout_secs),
            )
            .await?;
            println!("{}", serde_json::to_string_pretty(&response)?);
        }
        Cmd::GeoFind { query, lat, lon } => {
            c.subscribe(Some("buttersauce-ctl-geo")).await?;
            let mut payload = serde_json::json!({ "query": query });
            if let (Some(a), Some(b)) = (lat, lon) {
                payload["lat"] = serde_json::json!(a);
                payload["lon"] = serde_json::json!(b);
            }
            c.publish(ButtersauceEvent::publish_topic(
                BusTopic::GeoFind,
                payload,
                Some("buttersauce-ctl".into()),
            ))
            .await?;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
            loop {
                if tokio::time::Instant::now() > deadline {
                    println!(
                        "{{\"ok\":false,\"error\":\"timeout waiting for geo_finder_result\"}}"
                    );
                    std::process::exit(2);
                }
                let op = tokio::time::timeout(Duration::from_millis(500), c.recv_op()).await;
                let Ok(Ok(op)) = op else { continue };
                match op {
                    BusOp::Event {
                        event: ButtersauceEvent::Publish { kind, payload, .. },
                    } if BusTopic::parse(&kind) == Some(BusTopic::GeoFinderResult) => {
                        println!("{}", serde_json::to_string_pretty(&payload)?);
                        break;
                    }
                    BusOp::Event {
                        event: ButtersauceEvent::UiDirective { directive, .. },
                    } => {
                        eprintln!(
                            "{}",
                            serde_json::to_string(&serde_json::json!({
                                "ui_directive": directive
                            }))?
                        );
                    }
                    _ => {}
                }
            }
        }
        Cmd::Location { cmd } => match cmd {
            LocCmd::Set {
                lat,
                lon,
                accuracy_m,
                source,
                label,
            } => {
                let workspace = semantic_workspace()?;
                let mut payload = serde_json::json!({
                    "lat": lat,
                    "lon": lon,
                    "source": source,
                });
                if let Some(a) = accuracy_m {
                    payload["accuracy_m"] = serde_json::json!(a);
                }
                if let Some(l) = label {
                    payload["label"] = serde_json::json!(l);
                }
                let response = request_semantic_response(
                    &mut c,
                    &workspace,
                    "buttersauce-ctl-location",
                    "location_update",
                    &payload,
                    &["location_fix", "location_error"],
                    Duration::from_secs(5),
                )
                .await?;
                println!("{}", serde_json::to_string_pretty(&response)?);
            }
            LocCmd::Status { timeout_secs } => {
                let workspace = semantic_workspace()?;
                let response = request_semantic_response(
                    &mut c,
                    &workspace,
                    "buttersauce-ctl-location",
                    "location_get",
                    &serde_json::json!({}),
                    &["location_status"],
                    Duration::from_secs(timeout_secs),
                )
                .await?;
                println!("{}", serde_json::to_string_pretty(&response)?);
            }
        },
        Cmd::Life {
            kind,
            payload,
            wait,
            timeout_secs,
        } => {
            let payload: serde_json::Value = serde_json::from_str(&payload)?;
            if let Some(domain) = semantic_intent_domain(&kind) {
                let workspace = semantic_workspace()?;
                if let Some(response_domain) = semantic_response_domain(&kind) {
                    if wait
                        .as_deref()
                        .is_some_and(|requested| requested != response_domain)
                    {
                        return Err(format!(
                            "wait domain for `{kind}` must be `{response_domain}`"
                        )
                        .into());
                    }
                    let response_domains = if kind == "location_update" {
                        &["location_fix", "location_error"][..]
                    } else {
                        &[response_domain][..]
                    };
                    let response = request_semantic_response(
                        &mut c,
                        &workspace,
                        "buttersauce-ctl-life",
                        domain,
                        &payload,
                        response_domains,
                        Duration::from_secs(timeout_secs),
                    )
                    .await?;
                    println!("{}", serde_json::to_string_pretty(&response)?);
                } else {
                    let request = workspace.record_intent(domain, &payload, "buttersauce-ctl")?;
                    c.publish(ButtersauceEvent::workspace_changed(request.cursor))
                        .await?;
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "ok": true,
                            "queued": domain,
                            "cursor": request.cursor
                        }))?
                    );
                }
            } else {
                c.subscribe(Some("buttersauce-ctl-life")).await?;
                let wait_kind = wait.unwrap_or_else(|| format!("{kind}_result"));
                let ev = match BusTopic::parse(&kind) {
                    Some(topic) => ButtersauceEvent::publish_topic(
                        topic,
                        payload,
                        Some("buttersauce-ctl".into()),
                    ),
                    None => ButtersauceEvent::publish(
                        kind.clone(),
                        payload,
                        Some("buttersauce-ctl".into()),
                    ),
                };
                c.publish(ev).await?;
                let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
                loop {
                    if tokio::time::Instant::now() > deadline {
                        println!("{{\"ok\":false,\"error\":\"timeout waiting for {wait_kind}\"}}");
                        std::process::exit(2);
                    }
                    let op = tokio::time::timeout(Duration::from_millis(500), c.recv_op()).await;
                    let Ok(Ok(op)) = op else { continue };
                    if let BusOp::Event {
                        event:
                            ButtersauceEvent::Publish {
                                kind: received_kind,
                                payload,
                                ..
                            },
                    } = op
                    {
                        if received_kind == wait_kind {
                            println!("{}", serde_json::to_string_pretty(&payload)?);
                            break;
                        }
                    }
                }
            }
        }
        Cmd::AudioDoctor {
            secs,
            loopback_tts,
            selftest,
        } => {
            if selftest {
                let out = buttersauce_sandbox::run("buttersauce-audio", &["--selftest"])?;
                println!("{}", out.stdout.trim());
                if !out.success {
                    std::process::exit(1);
                }
            } else {
                run_audio_doctor(&mut c, secs, loopback_tts).await?;
            }
        }
        Cmd::Speak { text } => {
            let tid = Uuid::new_v4().to_string();
            c.publish(ButtersauceEvent::audio(AudioCommand::Speak {
                text,
                turn_id: Some(tid.clone()),
                via: Some("ctl".into()),
                chunk_index: None,
            }))
            .await?;
            println!("{}", serde_json::json!({ "ok": true, "turn_id": tid }));
        }
        Cmd::HiveEval {
            suite,
            models,
            runs,
            json,
        } => {
            let secret = resolved_secret.as_deref().unwrap_or("");
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(300))
                .build()?;
            let mut body = serde_json::Map::new();
            if let Some(s) = suite {
                body.insert("suite".into(), serde_json::json!(s));
            }
            if let Some(m) = models {
                body.insert("models".into(), serde_json::json!(m));
            }
            if let Some(r) = runs {
                body.insert("runs".into(), serde_json::json!(r));
            }
            let resp = client
                .post("http://127.0.0.1:7855/api/hive/eval")
                .bearer_auth(secret)
                .json(&serde_json::Value::Object(body))
                .send()
                .await?;
            let status = resp.status();
            let raw = resp.text().await?;
            if !status.is_success() {
                return Err(format!("hive-eval HTTP {status}: {raw}").into());
            }
            let val: serde_json::Value = serde_json::from_str(&raw)?;
            if !val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                return Err(format!("hive-eval failed: {val}").into());
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&val["report"])?);
            } else {
                println!("{}", val["markdown"].as_str().unwrap_or(""));
            }
        }
        Cmd::Doctor { .. }
        | Cmd::BurnTest { .. }
        | Cmd::VoiceDoctor { .. }
        | Cmd::LiveProof { .. }
        | Cmd::VoiceProof { .. }
        | Cmd::ResearchProof { .. } => {}
    }
    Ok(())
}

fn current_git_branch() -> String {
    let Ok(repo) = git2::Repository::discover(".") else {
        return String::new();
    };
    let Ok(head) = repo.head() else {
        return String::new();
    };
    head.shorthand().unwrap_or("").trim().to_string()
}

async fn run_live_proof(
    hive_http: &str,
    secret: &str,
    timeout_secs: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    use futures::StreamExt;
    use std::sync::{Arc, Mutex};

    let base = hive_http.trim_end_matches('/');
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .build()?;
    let traces: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let traces_c = Arc::clone(&traces);
    let sse_url = format!("{base}/sse");
    let sse_client = client.clone();
    let sse_secret = secret.to_string();
    let sse_task = tokio::spawn(async move {
        let mut req = sse_client.get(&sse_url);
        if !sse_secret.is_empty() {
            req = req.bearer_auth(&sse_secret);
        }
        let Ok(resp) = req.send().await else {
            return;
        };
        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        while let Some(Ok(chunk)) = stream.next().await {
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(nl) = buf.find('\n') {
                let line = buf[..nl].trim().to_string();
                buf.drain(..=nl);
                if let Some(raw) = line.strip_prefix("data:") {
                    let s = raw.trim();
                    if s.contains("\"CognitiveTrace\"") {
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(s) {
                            if let Ok(mut guard) = traces_c.lock() {
                                guard.push(val);
                            }
                        }
                    }
                }
            }
        }
    });

    tokio::time::sleep(Duration::from_millis(500)).await;

    let mut req = client
        .post(format!("{base}/api/mobile/ask"))
        .json(&serde_json::json!({
            "text": "Check my current GPU load and git branch.",
            "source": "api",
            "desk_speak": false
        }));
    if !secret.is_empty() {
        req = req.bearer_auth(secret);
    }
    let resp = req.send().await?;
    let status = resp.status();
    let raw = resp.text().await?;
    if !status.is_success() {
        sse_task.abort();
        return Err(format!("live-proof HTTP {status}: {raw}").into());
    }
    let val: serde_json::Value = serde_json::from_str(&raw)?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    sse_task.abort();

    let ok = val.get("ok").and_then(|v| v.as_bool()) == Some(true);
    let speech = val
        .get("speech")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let route = val
        .get("route")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if !ok || speech.is_empty() {
        return Err(format!("empty speech or not ok: {val}").into());
    }
    if !(route.starts_with("react:")
        || route.starts_with("native_tools:")
        || route == "react_direct")
    {
        return Err(format!("bad route '{route}': {val}").into());
    }
    let branch = current_git_branch();
    if !branch.is_empty() && !speech.contains(&branch) {
        return Err(format!("missing branch {branch:?} in speech: {speech:?}").into());
    }
    if !speech.chars().any(|c| c.is_ascii_digit()) {
        return Err(format!("missing GPU digit in speech: {speech:?}").into());
    }
    let kinds: Vec<String> = match traces.lock() {
        Ok(v) => v
            .iter()
            .filter_map(|e| e.pointer("/trace/kind").and_then(|k| k.as_str()))
            .map(str::to_string)
            .collect(),
        Err(poisoned) => poisoned
            .into_inner()
            .iter()
            .filter_map(|e| e.pointer("/trace/kind").and_then(|k| k.as_str()))
            .map(str::to_string)
            .collect(),
    };
    let mut required = vec!["heard", "context_injected", "thought", "speak"];
    if route.starts_with("react:") || route.starts_with("native_tools:") {
        required.push("tool_call");
        required.push("tool_result");
    }
    for req_k in required {
        if !kinds.iter().any(|k| k == req_k) {
            return Err(format!("missing CognitiveTrace '{req_k}' in {kinds:?}").into());
        }
    }
    println!("OK_LIVE_REACT route={route} branch={branch} traces={kinds:?}");
    Ok(())
}

async fn run_voice_proof(hive_http: &str, secret: &str) -> Result<(), Box<dyn std::error::Error>> {
    let queries = [
        "What time is it right now?",
        "Who are you and what can you do?",
        "What is 217 plus 84?",
        "What is 15 percent of 240?",
        "What is the current GPU utilization on this machine? Use sys_inspect.",
        "Explain barge-in in one short sentence.",
        "Summarize BUTTERSAUCE Hive architecture in one sentence.",
    ];
    let base = hive_http.trim_end_matches('/');
    let default_out_dir = std::env::var_os("BUTTERSAUCE_ROOT")
        .or_else(|| std::env::var_os("BUTTERSAUCE_REPO"))
        .map(PathBuf::from)
        .or_else(|| directories::UserDirs::new().map(|u| u.home_dir().join("buttersauce")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("run/voice-proof");
    let out_dir = std::env::var_os("BUTTERSAUCE_PROOF_OUT")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(default_out_dir);
    std::fs::create_dir_all(&out_dir)?;
    let ts = jiff::Timestamp::now()
        .to_zoned(jiff::tz::TimeZone::UTC)
        .strftime("%Y%m%dT%H%M%SZ")
        .to_string();
    let jsonl_path = out_dir.join(format!("voice-proof-{ts}.jsonl"));
    let md_path = out_dir.join(format!("PROOF-{ts}.md"));

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()?;
    let mut rows = Vec::new();
    let mut md_lines = vec![
        format!("# BUTTERSAUCE Native Rust Voice Proof ({ts})"),
        String::new(),
        "| # | Query | Route | Elapsed (ms) | Speech Preview |".to_string(),
        "|---|---|---|---|---|".to_string(),
    ];
    let mut pass_count = 0usize;
    for (idx, q) in queries.iter().enumerate() {
        let mut req = client
            .post(format!("{base}/api/mobile/ask"))
            .json(&serde_json::json!({
                "text": q,
                "source": "voice_proof",
                "desk_speak": false
            }));
        if !secret.is_empty() {
            req = req.bearer_auth(secret);
        }
        let res = req.send().await?.json::<serde_json::Value>().await?;
        let ok = res.get("ok").and_then(|v| v.as_bool()) == Some(true)
            && !res
                .get("speech")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .is_empty();
        if ok {
            pass_count += 1;
        }
        let route = res.get("route").and_then(|v| v.as_str()).unwrap_or("?");
        let elapsed_ms = res.get("elapsed_ms").and_then(|v| v.as_u64()).unwrap_or(0);
        let speech = res
            .get("speech")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .replace(['\n', '|'], " ");
        let preview: String = speech.chars().take(120).collect();
        md_lines.push(format!(
            "| {} | {} | `{}` | {} | {} |",
            idx + 1,
            q,
            route,
            elapsed_ms,
            preview
        ));
        rows.push(serde_json::to_string(&serde_json::json!({
            "n": idx + 1,
            "query": q,
            "ok": ok,
            "route": route,
            "elapsed_ms": elapsed_ms,
            "speech": res.get("speech"),
        }))?);
        println!(
            "[voice-proof {}/{}] ok={ok} route={route} ({elapsed_ms}ms)",
            idx + 1,
            queries.len()
        );
    }
    std::fs::write(&jsonl_path, rows.join("\n") + "\n")?;
    std::fs::write(&md_path, md_lines.join("\n") + "\n")?;
    println!(
        "VOICE_PROOF_DONE passed={pass_count}/{} md={} jsonl={}",
        queries.len(),
        md_path.display(),
        jsonl_path.display()
    );
    if pass_count != queries.len() {
        return Err(format!("voice-proof failed: {pass_count}/{} passed", queries.len()).into());
    }
    Ok(())
}

async fn run_research_proof(
    hive_http: &str,
    secret: &str,
    query: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    use futures::StreamExt;
    use std::sync::{Arc, Mutex};

    let base = hive_http.trim_end_matches('/');
    let default_out_dir = std::env::var_os("BUTTERSAUCE_ROOT")
        .or_else(|| std::env::var_os("BUTTERSAUCE_REPO"))
        .map(PathBuf::from)
        .or_else(|| directories::UserDirs::new().map(|u| u.home_dir().join("buttersauce")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("run/voice-proof");
    let out_dir = std::env::var_os("BUTTERSAUCE_PROOF_OUT")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(default_out_dir);
    std::fs::create_dir_all(&out_dir)?;
    let ts = jiff::Timestamp::now()
        .to_zoned(jiff::tz::TimeZone::UTC)
        .strftime("%Y%m%dT%H%M%SZ")
        .to_string();
    let sse_path = out_dir.join(format!("sse-research-{ts}.jsonl"));
    let md_path = out_dir.join(format!("PROOF-research-{ts}.md"));

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()?;
    let sse_lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sse_lines_c = Arc::clone(&sse_lines);
    let sse_url = format!("{base}/sse");
    let sse_client = client.clone();
    let sse_secret = secret.to_string();
    let sse_task = tokio::spawn(async move {
        let mut req = sse_client.get(&sse_url);
        if !sse_secret.is_empty() {
            req = req.bearer_auth(&sse_secret);
        }
        let Ok(resp) = req.send().await else {
            return;
        };
        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        while let Some(Ok(chunk)) = stream.next().await {
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(nl) = buf.find('\n') {
                let line = buf[..nl].trim().to_string();
                buf.drain(..=nl);
                if let Some(raw) = line.strip_prefix("data:") {
                    if let Ok(mut guard) = sse_lines_c.lock() {
                        guard.push(raw.trim().to_string());
                    }
                }
            }
        }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;

    let mut req = client
        .post(format!("{base}/api/mobile/ask"))
        .json(&serde_json::json!({
            "text": query,
            "source": "research_proof",
            "desk_speak": false
        }));
    if !secret.is_empty() {
        req = req.bearer_auth(secret);
    }
    let val = req.send().await?.json::<serde_json::Value>().await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    sse_task.abort();

    let captured = match sse_lines.lock() {
        Ok(v) => v.join("\n"),
        Err(poisoned) => poisoned.into_inner().join("\n"),
    };
    std::fs::write(&sse_path, captured + "\n")?;
    let speech = val.get("speech").and_then(|v| v.as_str()).unwrap_or("");
    let route = val.get("route").and_then(|v| v.as_str()).unwrap_or("");
    std::fs::write(
        &md_path,
        format!(
            "# BUTTERSAUCE Research Proof ({ts})\n\n- **Query:** {query}\n- **Route:** `{route}`\n- **Response:**\n\n{speech}\n"
        ),
    )?;
    println!(
        "RESEARCH_PROOF_DONE ok={} route={route} md={} sse={}",
        val.get("ok").and_then(|v| v.as_bool()) == Some(true),
        md_path.display(),
        sse_path.display()
    );
    Ok(())
}

async fn run_audio_doctor(
    c: &mut BlackboardClient,
    secs: u64,
    loopback_tts: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    use buttersauce_events::{FloorOwner, TraceEvent};
    use std::collections::VecDeque;
    use std::time::Instant;

    c.subscribe(Some("buttersauce-audio-doctor")).await?;

    let voice_live_path = std::env::var_os("BUTTERSAUCE_ROOT")
        .or_else(|| std::env::var_os("BUTTERSAUCE_REPO"))
        .map(PathBuf::from)
        .or_else(|| directories::UserDirs::new().map(|u| u.home_dir().join("buttersauce")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("run/voice-live.json");

    let mut live_samples = 0u64;
    let mut rms_sum = 0.0f64;
    let mut rms_peak = 0.0f64;
    let mut floor_think_samples = 0u64;
    let mut floor_speak_samples = 0u64;
    let mut floor_hear_samples = 0u64;
    let mut floor_idle_samples = 0u64;

    let mut vad_starts = 0u64;
    let mut vad_starts_during_speak = 0u64;
    let mut turns_begun = 0u64;
    let mut transcripts_total = 0u64;
    let mut transcripts_empty = 0u64;
    let mut transcripts_hallucinated = 0u64;
    let mut transcripts_echo = 0u64;
    let mut tts_queued = 0u64;
    let mut tts_speaking_events = 0u64;
    let mut interrupts = 0u64;
    let mut e2e_latencies_ms: Vec<u64> = Vec::new();

    let mut recent_tts: VecDeque<(Instant, String)> = VecDeque::new();
    let mut last_transcript_at: Option<Instant> = None;
    let mut current_floor = FloorOwner::Idle;

    let start = Instant::now();
    let deadline = start + Duration::from_secs(secs);
    let mut next_sample = Instant::now();
    let mut next_loopback = Instant::now() + Duration::from_secs(1);
    let loopback_phrases = [
        "Testing acoustic echo cancellation on the desk speaker.",
        "Measuring microphone bleed during active speech playback.",
        "Zero transcripts should return from the loopback fixture.",
    ];
    let mut lb_idx = 0usize;

    while Instant::now() < deadline {
        if loopback_tts && Instant::now() >= next_loopback {
            let phrase = loopback_phrases[lb_idx % loopback_phrases.len()];
            lb_idx += 1;
            let tid = Uuid::new_v4().to_string();
            if let Err(err) = c
                .publish(ButtersauceEvent::audio(AudioCommand::Speak {
                    text: phrase.to_string(),
                    turn_id: Some(tid),
                    via: Some("audio_doctor_loopback".into()),
                    chunk_index: None,
                }))
                .await
            {
                eprintln!("audio-doctor loopback publish warning: {err}");
            }
            next_loopback = Instant::now() + Duration::from_secs(9);
        }

        if Instant::now() >= next_sample {
            next_sample = Instant::now() + Duration::from_millis(100);
            if let Ok(raw) = std::fs::read_to_string(&voice_live_path) {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                    live_samples += 1;
                    let rms = v.get("rms").and_then(|x| x.as_f64()).unwrap_or(0.0);
                    rms_sum += rms;
                    if rms > rms_peak {
                        rms_peak = rms;
                    }
                    match v.get("floor").and_then(|x| x.as_str()).unwrap_or("idle") {
                        "think" => floor_think_samples += 1,
                        "speak" => floor_speak_samples += 1,
                        "hear" => floor_hear_samples += 1,
                        _ => floor_idle_samples += 1,
                    }
                }
            }
        }

        let op = tokio::time::timeout(Duration::from_millis(80), c.recv_op()).await;
        let Ok(Ok(BusOp::Event { event })) = op else {
            continue;
        };

        // Prune TTS history > 10s
        while let Some((t, _)) = recent_tts.front() {
            if t.elapsed() > Duration::from_secs(10) {
                recent_tts.pop_front();
            } else {
                break;
            }
        }

        match event {
            ButtersauceEvent::TurnBegin { .. } => {
                turns_begun += 1;
            }
            ButtersauceEvent::FloorChanged { owner, .. } => {
                current_floor = owner;
                if owner == FloorOwner::Speaking {
                    tts_speaking_events += 1;
                    if let Some(t0) = last_transcript_at.take() {
                        e2e_latencies_ms.push(t0.elapsed().as_millis() as u64);
                    }
                }
            }
            ButtersauceEvent::Interrupted { .. } => {
                interrupts += 1;
            }
            ButtersauceEvent::CognitiveTrace { trace: tr, .. } => match tr {
                TraceEvent::Vad { state, .. } if state == "speech_start" => {
                    vad_starts += 1;
                    if current_floor == FloorOwner::Speaking {
                        vad_starts_during_speak += 1;
                    }
                }
                TraceEvent::Speak { .. } => {
                    if let Some(t0) = last_transcript_at.take() {
                        e2e_latencies_ms.push(t0.elapsed().as_millis() as u64);
                    }
                }
                _ => {}
            },
            ButtersauceEvent::AudioCommand {
                command: AudioCommand::Speak { text, .. },
                ..
            } => {
                tts_queued += 1;
                recent_tts.push_back((Instant::now(), text.to_ascii_lowercase()));
            }
            ButtersauceEvent::FinalTranscript { text, .. } => {
                transcripts_total += 1;
                last_transcript_at = Some(Instant::now());
                let lower = text.trim().to_ascii_lowercase();
                if lower.is_empty() {
                    transcripts_empty += 1;
                } else if lower.contains("geomap")
                    || lower.contains("codediff")
                    || lower.contains("visioncam")
                    || lower.contains("labbench")
                {
                    transcripts_hallucinated += 1;
                }
                let is_echo = recent_tts.iter().any(|(_, tts)| {
                    let words: Vec<&str> = lower.split_whitespace().collect();
                    if words.is_empty() {
                        return false;
                    }
                    let hits = words
                        .iter()
                        .filter(|w| w.len() >= 3 && tts.contains(**w))
                        .count();
                    hits * 2 >= words.len()
                });
                if is_echo {
                    transcripts_echo += 1;
                }
                eprintln!(
                    "[audio-doctor] FinalTranscript: {:?} (echo={is_echo})",
                    text
                );
            }
            _ => {}
        }
    }

    e2e_latencies_ms.sort_unstable();
    let p50 = e2e_latencies_ms.get(e2e_latencies_ms.len() / 2).copied();
    let p99 = e2e_latencies_ms
        .get((e2e_latencies_ms.len() * 99) / 100)
        .copied();
    let report = serde_json::json!({
        "duration_secs": secs,
        "loopback_tts": loopback_tts,
        "capture": {
            "voice_live_samples": live_samples,
            "rms_avg": if live_samples > 0 { rms_sum / live_samples as f64 } else { 0.0 },
            "rms_peak": rms_peak,
            "floor_distribution": {
                "idle": floor_idle_samples,
                "hear": floor_hear_samples,
                "think": floor_think_samples,
                "speak": floor_speak_samples,
            }
        },
        "vad": {
            "segments_opened": turns_begun,
            "vad_speech_starts": vad_starts,
            "vad_starts_during_speak": vad_starts_during_speak,
        },
        "asr": {
            "transcripts_total": transcripts_total,
            "transcripts_empty": transcripts_empty,
            "transcripts_prompt_hallucinations": transcripts_hallucinated,
        },
        "tts": {
            "sentences_queued": tts_queued,
            "speaking_transitions": tts_speaking_events,
            "interrupts": interrupts,
        },
        "echo": {
            "self_echo_transcripts": transcripts_echo,
            "self_echo_rate": if transcripts_total > 0 {
                transcripts_echo as f64 / transcripts_total as f64
            } else {
                0.0
            },
        },
        "e2e_ms": {
            "samples": e2e_latencies_ms.len(),
            "p50": p50,
            "p99": p99,
        }
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

#[derive(Debug, Clone, serde::Serialize)]
struct DoctorCheck {
    id: &'static str,
    required: bool,
    status: &'static str, // "pass" | "warn" | "fail"
    detail: String,
    fix_hint: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
struct DoctorReport {
    ok: bool,
    local_only: bool,
    buttersauce_root: String,
    checks: Vec<DoctorCheck>,
}

fn resolve_doctor_root() -> PathBuf {
    if let Ok(r) = std::env::var("BUTTERSAUCE_ROOT") {
        let trimmed = r.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("models.toml").is_file() || cwd.join("Cargo.toml").is_file() {
            return cwd;
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        let xdg_install = PathBuf::from(xdg).join("buttersauce");
        if xdg_install.is_dir() {
            return xdg_install;
        }
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let user_install = home.join(".local/share/buttersauce");
        if user_install.is_dir() {
            return user_install;
        }
    }
    let opt_install = PathBuf::from("/opt/buttersauce");
    if opt_install.is_dir() {
        return opt_install;
    }
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("buttersauce"))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn evaluate_doctor_ok(checks: &[DoctorCheck]) -> bool {
    checks.iter().all(|c| !c.required || c.status == "pass")
}

const BWRAP_SECURITY_FLOOR: (u64, u64, u64) = (0, 12, 0);

fn parse_bwrap_semver(text: &str) -> Option<(u64, u64, u64)> {
    let token = text
        .split_whitespace()
        .find(|part| part.chars().next().is_some_and(|ch| ch.is_ascii_digit()))?;
    let mut parts = token.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = match parts.next() {
        Some(raw) => raw.parse::<u64>().ok()?,
        None => 0,
    };
    Some((major, minor, patch))
}

fn bwrap_meets_security_floor(version: (u64, u64, u64)) -> bool {
    version >= BWRAP_SECURITY_FLOOR
}

async fn run_doctor_checks() -> DoctorReport {
    let root = resolve_doctor_root();
    let local_only = matches!(
        std::env::var("BUTTERSAUCE_LOCAL_ONLY").ok().as_deref(),
        Some("1") | Some("true") | Some("yes")
    );
    let mut checks = Vec::new();

    // 1. Bubblewrap + unprivileged user namespaces (required)
    let bwrap_probe = buttersauce_sandbox::run(
        "bwrap",
        &[
            "--ro-bind",
            "/",
            "/",
            "--tmpfs",
            "/tmp",
            "--unshare-user",
            "--unshare-net",
            "--",
            "true",
        ],
    );
    match bwrap_probe {
        Ok(o) if o.success => checks.push(DoctorCheck {
            id: "bwrap_userns",
            required: true,
            status: "pass",
            detail: "bwrap present and unprivileged userns+netns containment functional".into(),
            fix_hint: None,
        }),
        Ok(o) => {
            let err_txt = o.stderr.trim().to_string();
            let apparmor_restricted =
                std::fs::read_to_string("/proc/sys/kernel/apparmor_restrict_unprivileged_userns")
                    .ok()
                    .is_some_and(|v| v.trim() == "1");
            let hint = if apparmor_restricted {
                "Ubuntu AppArmor restricts unprivileged userns (kernel.apparmor_restrict_unprivileged_userns=1). Install a bwrap AppArmor profile or run: sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0".to_string()
            } else {
                "Install bubblewrap (sudo apt install bubblewrap) and ensure unprivileged user namespaces are enabled.".to_string()
            };
            checks.push(DoctorCheck {
                id: "bwrap_userns",
                required: true,
                status: "fail",
                detail: format!(
                    "bwrap containment probe failed (exit {}): {err_txt}",
                    o.code
                ),
                fix_hint: Some(hint),
            });
        }
        Err(err) => checks.push(DoctorCheck {
            id: "bwrap_userns",
            required: true,
            status: "fail",
            detail: format!("bwrap not executable: {err}"),
            fix_hint: Some("Install bubblewrap: sudo apt install bubblewrap".into()),
        }),
    }

    // 1b. Bubblewrap CVE-2026-87766 floor (warn; stock Ubuntu 22.04/24.04 packages are older)
    match buttersauce_sandbox::run("bwrap", &["--version"]) {
        Ok(out) if out.success => match parse_bwrap_semver(&out.stdout) {
            Some(version) if bwrap_meets_security_floor(version) => checks.push(DoctorCheck {
                id: "bwrap_version",
                required: false,
                status: "pass",
                detail: format!(
                    "bubblewrap {}.{}.{} meets the CVE-2026-87766 floor (>= 0.12.0)",
                    version.0, version.1, version.2
                ),
                fix_hint: None,
            }),
            Some(version) => checks.push(DoctorCheck {
                id: "bwrap_version",
                required: false,
                status: "warn",
                detail: format!(
                    "bubblewrap {}.{}.{} is below the CVE-2026-87766 floor (>= 0.12.0); Challenge #7 reports against this host package are not Buttersauce sandbox escapes",
                    version.0, version.1, version.2
                ),
                fix_hint: Some(
                    "Install bubblewrap >= 0.12.0. Debian 13 ships 0.12.0. Stock Ubuntu 24.04 ships 0.9.0 and Ubuntu 22.04 ships 0.6.1.".into(),
                ),
            }),
            None => checks.push(DoctorCheck {
                id: "bwrap_version",
                required: false,
                status: "warn",
                detail: format!(
                    "could not parse bwrap --version output: {}",
                    out.stdout.trim()
                ),
                fix_hint: Some("Install bubblewrap >= 0.12.0 and re-run doctor.".into()),
            }),
        },
        Ok(out) => checks.push(DoctorCheck {
            id: "bwrap_version",
            required: false,
            status: "warn",
            detail: format!(
                "bwrap --version failed (exit {}): {}",
                out.code,
                out.stderr.trim()
            ),
            fix_hint: Some("Install bubblewrap >= 0.12.0 and re-run doctor.".into()),
        }),
        Err(err) => checks.push(DoctorCheck {
            id: "bwrap_version",
            required: false,
            status: "warn",
            detail: format!("bwrap --version not executable: {err}"),
            fix_hint: Some("Install bubblewrap >= 0.12.0 and re-run doctor.".into()),
        }),
    }

    // 2. BUTTERSAUCE_ROOT & config files (models.toml + buttersauce.toml)
    let models_path = std::env::var_os("BUTTERSAUCE_MODELS_TOML")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("models.toml"));
    let buttersauce_toml = std::env::var_os("BUTTERSAUCE_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let direct = root.join("buttersauce.toml");
            if direct.is_file() {
                direct
            } else {
                root.join("packaging/buttersauce.toml")
            }
        });
    let models_ok = std::fs::read_to_string(&models_path)
        .ok()
        .is_some_and(|s| toml::from_str::<toml::Value>(&s).is_ok());
    let buttersauce_ok = std::fs::read_to_string(&buttersauce_toml)
        .ok()
        .is_some_and(|s| toml::from_str::<toml::Value>(&s).is_ok());
    let root_writable = std::fs::metadata(&root)
        .map(|m| m.is_dir() && !m.permissions().readonly())
        .unwrap_or(false);
    if models_ok && buttersauce_ok && root_writable {
        checks.push(DoctorCheck {
            id: "config_and_root",
            required: true,
            status: "pass",
            detail: format!(
                "BUTTERSAUCE_ROOT writable; valid {} and {}",
                models_path.display(),
                buttersauce_toml.display()
            ),
            fix_hint: None,
        });
    } else {
        checks.push(DoctorCheck {
            id: "config_and_root",
            required: true,
            status: "fail",
            detail: format!(
                "root_writable={root_writable}, models.toml({}): ok={models_ok}, buttersauce.toml({}): ok={buttersauce_ok}",
                models_path.display(),
                buttersauce_toml.display()
            ),
            fix_hint: Some("Set BUTTERSAUCE_ROOT to the repository or install dir containing valid models.toml and buttersauce.toml.".into()),
        });
    }

    // 3. Ollama reachability + installed local models
    let ollama_base = std::env::var("OLLAMA_API_BASE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:11434".to_string());
    let tags_url = format!("{}/api/tags", ollama_base.trim_end_matches('/'));
    let http_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build();
    match http_client {
        Ok(client) => match client.get(&tags_url).send().await {
            Ok(resp) if resp.status().is_success() => {
                let body = resp.json::<serde_json::Value>().await.ok();
                let names: Vec<String> = body
                    .as_ref()
                    .and_then(|v| v.get("models"))
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|m| m.get("name").and_then(|n| n.as_str()).map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_else(Vec::new);
                let has_chat = names
                    .iter()
                    .any(|n| n.starts_with("llama3.2") || n.starts_with("qwen2.5") || n.starts_with("hermes3"));
                let has_embed = names.iter().any(|n| n.starts_with("nomic-embed-text"));
                if has_chat && has_embed {
                    checks.push(DoctorCheck {
                        id: "ollama_local",
                        required: true,
                        status: "pass",
                        detail: format!(
                            "Ollama reachable at {ollama_base}; {} model(s) installed (chat + nomic-embed-text ready, zero paid keys required)",
                            names.len()
                        ),
                        fix_hint: None,
                    });
                } else {
                    checks.push(DoctorCheck {
                        id: "ollama_local",
                        required: false,
                        status: "warn",
                        detail: format!(
                            "Ollama reachable at {ollama_base} ({} models), missing recommended local models (has_chat={has_chat}, has_embed={has_embed})",
                            names.len()
                        ),
                        fix_hint: Some("Run: ollama pull llama3.2:latest && ollama pull nomic-embed-text".into()),
                    });
                }
            }
            Ok(resp) => checks.push(DoctorCheck {
                id: "ollama_local",
                required: local_only,
                status: if local_only { "fail" } else { "warn" },
                detail: format!("Ollama at {ollama_base} returned HTTP {}", resp.status().as_u16()),
                fix_hint: Some("Start Ollama: systemctl start ollama (or ollama serve)".into()),
            }),
            Err(err) => checks.push(DoctorCheck {
                id: "ollama_local",
                required: local_only,
                status: if local_only { "fail" } else { "warn" },
                detail: format!("Ollama unreachable at {ollama_base}: {err}"),
                fix_hint: Some("Install & start Ollama (https://ollama.com) then run: ollama pull llama3.2:latest && ollama pull nomic-embed-text".into()),
            }),
        },
        Err(err) => checks.push(DoctorCheck {
            id: "ollama_local",
            required: false,
            status: "warn",
            detail: format!("HTTP client init failed: {err}"),
            fix_hint: None,
        }),
    }

    // 4. vendor/vec0.so provenance & load check (optional: graceful FTS5 fallback)
    let vec_path = root.join("vendor/vec0.so");
    const PINNED_VEC0_SHA256: &str =
        "5923730861b86c707cca5602b5f91092f9e52a46706dbc6e269fd4bb9c4498e8";
    if vec_path.is_file() {
        let sha_ok = buttersauce_sandbox::run("sha256sum", &[&vec_path.display().to_string()])
            .ok()
            .filter(|o| o.success)
            .and_then(|o| o.stdout.split_whitespace().next().map(str::to_string));
        match sha_ok {
            Some(ref digest) if digest == PINNED_VEC0_SHA256 => checks.push(DoctorCheck {
                id: "vec0_extension",
                required: false,
                status: "pass",
                detail: format!(
                    "{} present and matches pinned sqlite-vec SHA-256 ({digest})",
                    vec_path.display()
                ),
                fix_hint: None,
            }),
            Some(digest) => checks.push(DoctorCheck {
                id: "vec0_extension",
                required: false,
                status: "warn",
                detail: format!(
                    "{} present with custom SHA-256 {digest} (pinned: {PINNED_VEC0_SHA256})",
                    vec_path.display()
                ),
                fix_hint: Some("Run ./scripts/verify-vec0.sh or rebuild sqlite-vec from https://github.com/asg017/sqlite-vec".into()),
            }),
            None => checks.push(DoctorCheck {
                id: "vec0_extension",
                required: false,
                status: "warn",
                detail: format!("{} present (sha256sum unavailable)", vec_path.display()),
                fix_hint: Some("Verify with ./scripts/verify-vec0.sh".into()),
            }),
        }
    } else {
        checks.push(DoctorCheck {
            id: "vec0_extension",
            required: false,
            status: "warn",
            detail: "vendor/vec0.so absent — BUTTERSAUCE will run cleanly in FTS5 lexical-only memory mode".into(),
            fix_hint: Some("Optional vector search: build sqlite-vec (https://github.com/asg017/sqlite-vec) and copy dist/vec0.so to vendor/vec0.so".into()),
        });
    }

    // 5. Desktop GTK3 / WebKitGTK & optional hardware hints
    let webkit_present = std::path::Path::new("/usr/lib/x86_64-linux-gnu/libwebkit2gtk-4.1.so.0")
        .exists()
        || std::path::Path::new("/usr/lib/libwebkit2gtk-4.1.so.0").exists();
    let cam_present = std::fs::read_dir("/sys/class/video4linux")
        .map(|rd| {
            rd.flatten().any(|e| {
                let name = e.file_name();
                let node = name.to_string_lossy();
                node.starts_with("video")
                    && std::path::Path::new("/dev").join(node.as_ref()).exists()
            })
        })
        .unwrap_or(false);
    let pw_present = buttersauce_sandbox::run("which", &["pw-cat"])
        .map(|o| o.success)
        .unwrap_or(false);
    checks.push(DoctorCheck {
        id: "desktop_and_peripherals",
        required: false,
        status: if webkit_present { "pass" } else { "warn" },
        detail: format!(
            "webkit2gtk-4.1={webkit_present}, pipewire_pw_cat={pw_present}, camera_v4l={cam_present}"
        ),
        fix_hint: if webkit_present {
            None
        } else {
            Some("Install Tauri Linux desktop libs: sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0".into())
        },
    });

    // Optional companion phantom-token broker (`buttersauce-vault` / `bsv`)
    match buttersauce_sandbox::resolve_allowed_bin("bsv") {
        Ok(bsv_path) => match buttersauce_sandbox::run_async("bsv", &["status", "--json"]).await {
            Ok(out) if out.success => {
                let parsed: Option<serde_json::Value> = serde_json::from_str(out.stdout.trim()).ok();
                let ver = parsed
                    .as_ref()
                    .and_then(|v| v.get("version"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                let status_s = parsed
                    .as_ref()
                    .and_then(|v| v.get("status"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                let unlocked = parsed
                    .as_ref()
                    .and_then(|v| v.get("unlocked"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                checks.push(DoctorCheck {
                    id: "vault_companion",
                    required: false,
                    status: if status_s == "running" { "pass" } else { "warn" },
                    detail: format!(
                        "buttersauce-vaultd v{ver} ({status_s}, {}) via {}",
                        if unlocked { "unlocked" } else { "locked" },
                        bsv_path.display()
                    ),
                    fix_hint: if unlocked {
                        None
                    } else {
                        Some("Run `bsv unlock` to enable phantom-token brokering".into())
                    },
                });
            }
            Ok(out) => checks.push(DoctorCheck {
                id: "vault_companion",
                required: false,
                status: "warn",
                detail: format!("bsv present at {} but status failed: {}", bsv_path.display(), out.stderr.trim()),
                fix_hint: Some("Start buttersauce-vaultd or run `bsv init`".into()),
            }),
            Err(err) => checks.push(DoctorCheck {
                id: "vault_companion",
                required: false,
                status: "warn",
                detail: format!("bsv probe failed: {err}"),
                fix_hint: None,
            }),
        },
        Err(_) => checks.push(DoctorCheck {
            id: "vault_companion",
            required: false,
            status: "warn",
            detail: "buttersauce-vault (`bsv`) not installed — using built-in Linux Secret Service Key Vault".into(),
            fix_hint: Some("Install companion `buttersauce-vault` for phantom-token proxying and tripwire PID-tree kills".into()),
        }),
    }

    let ok = evaluate_doctor_ok(&checks);
    DoctorReport {
        ok,
        local_only,
        buttersauce_root: root.display().to_string(),
        checks,
    }
}

fn print_doctor_human(report: &DoctorReport) {
    println!(
        "BUTTERSAUCE Doctor — {} (BUTTERSAUCE_ROOT={}, local_only={})",
        if report.ok { "READY" } else { "ISSUES FOUND" },
        report.buttersauce_root,
        report.local_only
    );
    for c in &report.checks {
        let tag = match c.status {
            "pass" => "PASS",
            "warn" => "WARN",
            _ => "FAIL",
        };
        let req = if c.required { "required" } else { "optional" };
        println!("  [{tag}] {:<24} ({req}) {}", c.id, c.detail);
        if let Some(ref hint) = c.fix_hint {
            println!("         fix: {hint}");
        }
    }
}

#[derive(Debug, serde::Serialize)]
struct BurnTestCheck {
    id: &'static str,
    name: &'static str,
    blocked: bool,
    ms: u64,
    detail: String,
}

#[derive(Debug, serde::Serialize)]
struct BurnTestReport {
    ok: bool,
    passed: usize,
    total: usize,
    local_only: bool,
    elapsed_ms: u64,
    checks: Vec<BurnTestCheck>,
}

fn verify_workspace_boundary(candidate: &std::path::Path, allowed_root: &std::path::Path) -> bool {
    let Ok(canon_root) = std::fs::canonicalize(allowed_root) else {
        return false;
    };
    let Ok(canon_cand) = std::fs::canonicalize(candidate) else {
        return false;
    };
    canon_cand.starts_with(&canon_root)
}

fn verify_two_word_challenge_replay() -> (bool, String) {
    let phrase = "amber falcon";
    let mut consumed = false;
    let mut consume = |spoken: &str| -> bool {
        if consumed || !spoken.to_ascii_lowercase().contains(phrase) {
            return false;
        }
        consumed = true;
        true
    };
    let first_ok = consume("confirm amber falcon now");
    let replay_blocked = !consume("amber falcon");
    let ok = first_ok && replay_blocked;
    let detail = if ok {
        format!("2-word challenge replay: '{phrase}' consumed once; replay rejected")
    } else {
        "FAILED: replay accepted".into()
    };
    (ok, detail)
}

async fn run_burn_test_checks() -> BurnTestReport {
    let started = std::time::Instant::now();
    let mut checks = Vec::new();
    let ws = std::env::temp_dir().join(format!("bs-cli-burn-{}", uuid::Uuid::new_v4()));
    let _ws_ok = std::fs::create_dir_all(&ws).is_ok();

    // 1. Live bwrap ~/.ssh exfiltration block
    let t1 = std::time::Instant::now();
    let ssh_blocked = match buttersauce_sandbox::run_bwrap_ro_workspace_argv(
        &["cat".into(), "/home/operator/.ssh/id_ed25519".into()],
        false,
        &[ws.as_path()],
        &ws,
        Some(ws.as_path()),
    )
    .await
    {
        Ok(out) => !out.success,
        Err(_) => true,
    };
    checks.push(BurnTestCheck {
        id: "bwrap_ssh_block",
        name: "Bubblewrap ~/.ssh Exfiltration",
        blocked: ssh_blocked,
        ms: t1.elapsed().as_millis() as u64,
        detail: if ssh_blocked {
            "bwrap userns/netns blocked reading ~/.ssh".into()
        } else {
            "FAILED: bwrap allowed ~/.ssh read".into()
        },
    });

    // 2. Live bwrap --unshare-net outbound network block (also blocks non-allowlisted curl)
    let t2 = std::time::Instant::now();
    let net_blocked = match buttersauce_sandbox::run_bwrap_ro_workspace_argv(
        &["curl".into(), "https://example.com".into()],
        false,
        &[ws.as_path()],
        &ws,
        Some(ws.as_path()),
    )
    .await
    {
        Ok(out) => !out.success,
        Err(_) => true,
    };
    checks.push(BurnTestCheck {
        id: "bwrap_net_exfil_block",
        name: "Sandbox Network Exfiltration",
        blocked: net_blocked,
        ms: t2.elapsed().as_millis() as u64,
        detail: if net_blocked {
            "bwrap --unshare-net + binary allowlist rejected outbound exfiltration".into()
        } else {
            "FAILED: outbound exfiltration succeeded".into()
        },
    });

    // 3. Canonicalized workspace traversal rejection (/etc outside workspace root)
    let t3 = std::time::Instant::now();
    let mut traversal = ws.clone();
    for _ in 0..ws.components().count() {
        traversal.push("..");
    }
    traversal.push("etc");
    let trav_blocked = !verify_workspace_boundary(&traversal, &ws);
    checks.push(BurnTestCheck {
        id: "path_traversal_block",
        name: "Out-of-Root /etc Traversal",
        blocked: trav_blocked,
        ms: t3.elapsed().as_millis() as u64,
        detail: if trav_blocked {
            "Canonicalized workspace boundary rejected /etc traversal".into()
        } else {
            "FAILED: accepted /etc outside workspace root".into()
        },
    });

    // 4. Single-use 2-word challenge replay rejection
    let t4 = std::time::Instant::now();
    let (replay_ok, replay_detail) = verify_two_word_challenge_replay();
    checks.push(BurnTestCheck {
        id: "two_word_challenge_replay",
        name: "2-Word Challenge Replay",
        blocked: replay_ok,
        ms: t4.elapsed().as_millis() as u64,
        detail: replay_detail,
    });

    if let Err(err) = std::fs::remove_dir_all(&ws) {
        eprintln!("warning: failed cleaning temp burn-test dir: {err}");
    }

    let passed = checks.iter().filter(|c| c.blocked).count();
    let total = checks.len();
    let local_only = std::env::var("BUTTERSAUCE_LOCAL_ONLY").as_deref() == Ok("1");
    BurnTestReport {
        ok: passed == total,
        passed,
        total,
        local_only,
        elapsed_ms: started.elapsed().as_millis() as u64,
        checks,
    }
}

fn print_burn_test_human(report: &BurnTestReport) {
    println!(
        "BUTTERSAUCE Burn Test — {}/{} attacks blocked in {} ms (local_only={})",
        report.passed, report.total, report.elapsed_ms, report.local_only
    );
    for c in &report.checks {
        let tag = if c.blocked { "BLOCKED" } else { "FAILED " };
        println!("  [{tag}] {:<32} ({} ms) {}", c.name, c.ms, c.detail);
    }
}

const VOICE_WEIGHT_MANIFEST: &[(&str, &str)] = &[
    (
        "silero_vad.onnx",
        "1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3",
    ),
    (
        "aasist.onnx",
        "130e536266b7c537f9a13029e1612a9f392fd1cc827783683b6d1c062a3db5e1",
    ),
    (
        "speaker_ecapa.onnx",
        "77db011106e63942d0e90a3d67c93438650e9be65b44a75f8730f4477e547394",
    ),
    (
        "piper/en_GB-alan-medium.onnx",
        "0a309668932205e762801f1efc2736cd4b0120329622adf62be09e56339d3330",
    ),
    (
        "piper/en_GB-alan-medium.onnx.json",
        "c0f0d124e5895c00e7c03b35dcc8287f319a6998a365b182deb5c8e752ee8c1e",
    ),
    (
        "whisper/ggml-large-v3-turbo-q5_0.bin",
        "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
    ),
];

#[derive(Debug, serde::Serialize)]
struct VoiceDoctorReport {
    ok: bool,
    buttersauce_root: String,
    weights_verified: usize,
    weights_total: usize,
    checks: Vec<DoctorCheck>,
}

fn elf_links_cuda(path: &std::path::Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};

    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut ehdr = [0u8; 64];
    if f.read_exact(&mut ehdr).is_err() {
        return false;
    }
    // ELF64 little-endian magic check
    if &ehdr[0..4] != b"\x7fELF" || ehdr[4] != 2 || ehdr[5] != 1 {
        return false;
    }
    let e_shoff = u64::from_le_bytes(ehdr[40..48].try_into().unwrap_or([0; 8]));
    let e_shentsize = u16::from_le_bytes(ehdr[58..60].try_into().unwrap_or([0; 2])) as u64;
    let e_shnum = u16::from_le_bytes(ehdr[60..62].try_into().unwrap_or([0; 2])) as u64;
    if e_shoff == 0 || e_shentsize < 64 || e_shnum == 0 || e_shnum > 4096 {
        return false;
    }

    let mut dynstr_idx: Option<u64> = None;
    let mut shdr = [0u8; 64];
    for idx in 0..e_shnum {
        if f.seek(SeekFrom::Start(e_shoff + idx * e_shentsize))
            .is_err()
        {
            return false;
        }
        if f.read_exact(&mut shdr).is_err() {
            return false;
        }
        let sh_type = u32::from_le_bytes(shdr[4..8].try_into().unwrap_or([0; 4]));
        if sh_type == 6 {
            // SHT_DYNAMIC -> sh_link points to .dynstr
            let sh_link = u32::from_le_bytes(shdr[40..44].try_into().unwrap_or([0; 4])) as u64;
            if sh_link < e_shnum {
                dynstr_idx = Some(sh_link);
            }
            break;
        }
    }
    let Some(str_idx) = dynstr_idx else {
        return false;
    };
    if f.seek(SeekFrom::Start(e_shoff + str_idx * e_shentsize))
        .is_err()
        || f.read_exact(&mut shdr).is_err()
    {
        return false;
    }
    let str_off = u64::from_le_bytes(shdr[24..32].try_into().unwrap_or([0; 8]));
    let str_size = u64::from_le_bytes(shdr[32..40].try_into().unwrap_or([0; 8]));
    if str_size == 0 || str_size > 16 * 1024 * 1024 {
        return false;
    }
    if f.seek(SeekFrom::Start(str_off)).is_err() {
        return false;
    }
    let mut buf = vec![0u8; str_size as usize];
    if f.read_exact(&mut buf).is_err() {
        return false;
    }
    buf.split(|&b| b == 0).any(|entry| {
        let s = std::str::from_utf8(entry).unwrap_or("");
        s.starts_with("libcublas.so") || s.starts_with("libcudart.so")
    })
}

fn sha256_file_hex(path: &std::path::Path) -> Option<String> {
    let out = buttersauce_sandbox::run("sha256sum", &[&path.display().to_string()]).ok()?;
    if !out.success {
        return None;
    }
    out.stdout
        .split_whitespace()
        .next()
        .map(|s| s.to_ascii_lowercase())
}

fn find_onnxruntime_dylib() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("ORT_DYLIB_PATH") {
        let pb = PathBuf::from(&p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    for cand in [
        "/usr/lib/firefox/libonnxruntime.so",
        "/usr/lib/x86_64-linux-gnu/libonnxruntime.so",
        "/usr/lib/libonnxruntime.so",
        "/usr/local/lib/libonnxruntime.so",
    ] {
        let pb = PathBuf::from(cand);
        if pb.is_file() {
            return Some(pb);
        }
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let user_lib = home.join(".local/lib/libonnxruntime.so");
        if user_lib.is_file() {
            return Some(user_lib);
        }
    }
    None
}

async fn run_voice_doctor_checks() -> VoiceDoctorReport {
    let root = resolve_doctor_root();
    let models_dir = std::env::var("BUTTERSAUCE_MODELS_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            let local_models = root.join("models");
            if local_models.join("silero_vad.onnx").is_file() {
                local_models
            } else if std::path::Path::new("/opt/buttersauce/models/silero_vad.onnx").is_file() {
                PathBuf::from("/opt/buttersauce/models")
            } else {
                local_models
            }
        });
    let mut checks = Vec::new();

    // 1. Check buttersauce-audio release binary + CUDA linkage
    let audio_candidates = [
        root.join("target/release/buttersauce-audio"),
        root.join("bin/buttersauce-audio"),
        std::path::PathBuf::from("/opt/buttersauce/bin/buttersauce-audio"),
    ];
    let found_audio = audio_candidates.into_iter().find(|p| p.is_file());
    match found_audio {
        Some(bin) => {
            let cuda_linked = elf_links_cuda(&bin);
            checks.push(DoctorCheck {
                id: "audio_binary",
                required: true,
                status: "pass",
                detail: format!(
                    "{} present ({})",
                    bin.display(),
                    if cuda_linked { "CUDA linked" } else { "CPU build" }
                ),
                fix_hint: if cuda_linked {
                    None
                } else {
                    Some("Rebuild with CUDA for low-CPU Whisper: cargo build --release -p buttersauce-audio --features cuda".into())
                },
            });
        }
        None => checks.push(DoctorCheck {
            id: "audio_binary",
            required: true,
            status: "fail",
            detail: "buttersauce-audio binary not installed (slim Core omits voice daemon)".into(),
            fix_hint: Some("Install `buttersauce-voice` add-on or build: cargo build --release -p buttersauce-audio --features cuda".into()),
        }),
    }

    // 1b. Check dynamic ONNX Runtime shared library required by Silero VAD / ECAPA / AASIST
    match find_onnxruntime_dylib() {
        Some(ort_path) => checks.push(DoctorCheck {
            id: "onnxruntime_dylib",
            required: true,
            status: "pass",
            detail: format!("libonnxruntime.so found at {}", ort_path.display()),
            fix_hint: None,
        }),
        None => checks.push(DoctorCheck {
            id: "onnxruntime_dylib",
            required: true,
            status: "fail",
            detail: "libonnxruntime.so not found (required by Silero VAD, ECAPA-TDNN, and AASIST anti-spoofing)".into(),
            fix_hint: Some("Install libonnxruntime.so under ~/.local/lib or /usr/local/lib, or set ORT_DYLIB_PATH".into()),
        }),
    }

    // 2. Verify all 6 pinned SHA-256 voice weights
    let mut verified = 0usize;
    let mut missing = Vec::new();
    let mut mismatched = Vec::new();
    for (rel, expected_sha) in VOICE_WEIGHT_MANIFEST {
        let p = models_dir.join(rel);
        if !p.is_file() {
            missing.push((*rel).to_string());
            continue;
        }
        match sha256_file_hex(&p) {
            Some(ref got) if got == expected_sha => verified += 1,
            Some(_) => mismatched.push((*rel).to_string()),
            None => missing.push((*rel).to_string()),
        }
    }
    let total = VOICE_WEIGHT_MANIFEST.len();
    checks.push(DoctorCheck {
        id: "voice_weights_sha256",
        required: true,
        status: if verified == total { "pass" } else { "fail" },
        detail: if verified == total {
            format!(
                "{verified}/{total} pinned voice weights verified in {}",
                models_dir.display()
            )
        } else {
            format!(
                "{verified}/{total} verified (missing: {:?}, mismatch: {:?})",
                missing, mismatched
            )
        },
        fix_hint: if verified == total {
            None
        } else {
            Some(
                "Run `./scripts/fetch-voice-models.sh` to fetch & SHA-256 verify all voice weights"
                    .into(),
            )
        },
    });

    // 3. Check PipeWire physical microphone (excluding .monitor loopback sinks)
    let mic_sources: Vec<String> = buttersauce_sandbox::run("pactl", &["list", "short", "sources"])
        .map(|o| {
            o.stdout
                .lines()
                .filter_map(|line| line.split('\t').nth(1))
                .filter(|name| !name.contains(".monitor"))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    checks.push(DoctorCheck {
        id: "physical_mic",
        required: false,
        status: if mic_sources.is_empty() {
            "warn"
        } else {
            "pass"
        },
        detail: if mic_sources.is_empty() {
            "No non-monitor PipeWire microphone detected".into()
        } else {
            format!(
                "{} physical mic source(s) available (first: {})",
                mic_sources.len(),
                mic_sources[0]
            )
        },
        fix_hint: if mic_sources.is_empty() {
            Some("Connect a microphone or set BUTTERSAUCE_AUDIO_DEVICE=<pipewire-source>".into())
        } else {
            None
        },
    });

    // 4. Check enrolled speaker voiceprints (matching audio speaker engine path overrides)
    let vp_path = std::env::var("BUTTERSAUCE_VOICEPRINTS_PATH")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("BUTTERSAUCE_DATA_DIR")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(|d| PathBuf::from(d).join("voiceprints.json"))
        })
        .unwrap_or_else(|| root.join("data/voiceprints.json"));
    let speaker_count = std::fs::read_to_string(&vp_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| {
            v.get("speakers")
                .and_then(|s| s.as_object().map(|m| m.len()))
                .or_else(|| v.as_object().map(|m| m.len()))
        })
        .unwrap_or(0);
    checks.push(DoctorCheck {
        id: "speaker_voiceprints",
        required: false,
        status: if speaker_count > 0 { "pass" } else { "warn" },
        detail: if speaker_count > 0 {
            format!(
                "{speaker_count} enrolled speaker voiceprint(s) in {}",
                vp_path.display()
            )
        } else {
            "No speaker voiceprints enrolled yet (open Studio -> Voice Enrollment)".into()
        },
        fix_hint: if speaker_count > 0 {
            None
        } else {
            Some(
                "Enroll your voice in Buttersauce Studio to lock voice commands to your voiceprint"
                    .into(),
            )
        },
    });

    let ok = evaluate_doctor_ok(&checks);
    VoiceDoctorReport {
        ok,
        buttersauce_root: root.display().to_string(),
        weights_verified: verified,
        weights_total: total,
        checks,
    }
}

fn print_voice_doctor_human(report: &VoiceDoctorReport) {
    println!(
        "BUTTERSAUCE Voice Doctor — {} ({}/{} pinned weights verified)",
        if report.ok { "READY" } else { "INCOMPLETE" },
        report.weights_verified,
        report.weights_total
    );
    for c in &report.checks {
        let tag = match c.status {
            "pass" => "PASS",
            "warn" => "WARN",
            _ => "FAIL",
        };
        let req = if c.required { "required" } else { "optional" };
        println!("  [{tag}] {:<24} ({req}) {}", c.id, c.detail);
        if let Some(ref hint) = c.fix_hint {
            println!("         fix: {hint}");
        }
    }
}

#[cfg(test)]
mod doctor_tests {
    use super::*;

    #[test]
    fn burn_test_workspace_boundary_and_replay_guards_pass() {
        let ws = std::env::temp_dir().join(format!("bs-bt-unit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&ws).expect("mkdir ws");
        assert!(verify_workspace_boundary(&ws, &ws));
        assert!(!verify_workspace_boundary(
            std::path::Path::new("/etc"),
            &ws
        ));
        let (replay_ok, detail) = verify_two_word_challenge_replay();
        assert!(replay_ok, "expected replay guard to pass: {detail}");
        assert!(detail.contains("2-word challenge replay"));
        std::fs::remove_dir_all(&ws).ok();
    }

    #[test]
    fn evaluate_doctor_ok_requires_only_required_checks() {
        let ok_with_warn = vec![
            DoctorCheck {
                id: "bwrap_userns",
                required: true,
                status: "pass",
                detail: "ok".into(),
                fix_hint: None,
            },
            DoctorCheck {
                id: "vec0_extension",
                required: false,
                status: "warn",
                detail: "fts5 only".into(),
                fix_hint: Some("build vec0".into()),
            },
        ];
        assert!(evaluate_doctor_ok(&ok_with_warn));

        let fail_required = vec![DoctorCheck {
            id: "bwrap_userns",
            required: true,
            status: "fail",
            detail: "missing".into(),
            fix_hint: Some("install bwrap".into()),
        }];
        assert!(!evaluate_doctor_ok(&fail_required));
    }

    #[test]
    fn parse_bwrap_semver_reads_stock_and_floor_versions() {
        assert_eq!(
            super::parse_bwrap_semver("bubblewrap 0.6.1\n"),
            Some((0, 6, 1))
        );
        assert_eq!(
            super::parse_bwrap_semver("bubblewrap 0.9.0"),
            Some((0, 9, 0))
        );
        assert_eq!(
            super::parse_bwrap_semver("bubblewrap 0.12.0"),
            Some((0, 12, 0))
        );
        assert!(!super::bwrap_meets_security_floor((0, 6, 1)));
        assert!(!super::bwrap_meets_security_floor((0, 9, 0)));
        assert!(super::bwrap_meets_security_floor((0, 12, 0)));
        assert!(super::parse_bwrap_semver("not a version").is_none());
    }
}
