//! BUTTERSAUCE hive supervisor — Rust canon control plane (Phase B + S-tier layers).
//! Owns the blackboard socket. Workers and deck subscribe here.
//! Python desk-voice stays on mic until buttersauce-audio barge-in is proven — do not stop it from here.

mod agenda;
mod auto_obd;
mod autonomy;
mod brain;
mod bridge;
mod cancel;
mod config;
mod context;
mod critic;
mod dev_fleet;
mod directedness;
mod domotics;
mod engine;
mod face_id;
mod frame_firewall;
mod geo;
mod gpu_guard;
mod hive;
mod hive_api;
mod home_twin;
mod ide_api;
mod lab_bench;
mod ledger;
mod llm;
mod llm_api;
mod llm_deterministic;
mod llm_bus;
mod location;
mod manuals;
mod mcp;
mod memory;
mod input_sink;
mod mission;
mod mobile;
mod omniscience;
mod phone_link;
mod planner;
mod profile;
mod researcher;
mod sandbox;
mod screen_session;
mod screen_source;
mod screen_stream;
mod semantic_bus;
mod sentinel;
mod serial_io;
mod settings_api;
mod skills;
mod sky;
mod supervisor;
mod telemetry;
mod triggers;
mod turn_log;
mod vault;
mod vision;
mod worker;
mod worktree;
use buttersauce_hive::world;

use std::path::PathBuf;
use std::sync::Arc;

use buttersauce_blackboard::Blackboard;
use clap::Parser;
use supervisor::Supervisor;
use tracing::{info, Level};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "buttersauce-hive",
    about = "BUTTERSAUCE Rust hive-mind supervisor (Phase B)"
)]
struct Args {
    /// Unix socket path for the blackboard
    #[arg(long, env = "BUTTERSAUCE_SOCK")]
    sock: Option<PathBuf>,

    /// Emit boot status after listen
    #[arg(long, default_value_t = true)]
    boot_event: bool,

    /// Health heartbeat interval (seconds)
    #[arg(long, default_value_t = 15)]
    health_secs: u64,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Italy desk — never inherit a wrong host Europe/London.
    if std::env::var_os("TZ").is_none() {
        std::env::set_var("TZ", "Europe/Rome");
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_max_level(Level::INFO)
        .init();

    let args = Args::parse();
    let sock = args.sock.unwrap_or_else(Blackboard::default_sock);
    if let Err(err) = screen_session::set_on(false) {
        tracing::warn!(%err, "session forced off at hive start");
    }
    screen_session::spawn_heartbeat();
    tokio::spawn(async move {
        frame_firewall::warmup_local_vision().await;
    });

    info!(
        sock = %sock.display(),
        "BUTTERSAUCE hive online (Rust blackboard + OODA + SSE + VisionCam + VoiceFX)"
    );

    let bb = Arc::new(Blackboard::new(sock));
    let bb_serve = Arc::clone(&bb);
    let mut sup = Supervisor::new(Arc::clone(&bb));
    sup.health_every = std::time::Duration::from_secs(args.health_secs);
    let sup = Arc::new(sup);

    if args.boot_event {
        let s = Arc::clone(&sup);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            s.boot().await;
        });
    }

    let loops = {
        let s = Arc::clone(&sup);
        tokio::spawn(async move { s.run_loops().await })
    };

    tokio::select! {
        res = bb_serve.serve() => {
            loops.abort();
            res?;
        }
        _ = tokio::signal::ctrl_c() => {
            info!("shutdown signal");
            loops.abort();
        }
    }

    Ok(())
}
