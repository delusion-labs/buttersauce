use std::path::PathBuf;

use clap::Parser;
use reliability_eval::{manifest_evidence_root, read_manifest, verify_manifest};

#[derive(Debug, Parser)]
#[command(about = "Verify a sealed reliability-evaluation evidence manifest")]
struct Args {
    #[arg(long)]
    manifest: PathBuf,
    #[arg(long)]
    sha256: String,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let bytes = read_manifest(&args.manifest)?;
    let evidence_root = manifest_evidence_root(&args.manifest);
    let verified = verify_manifest(&bytes, &args.sha256, &evidence_root)?;
    println!(
        "verified run={} sha256={} artifacts={} claims={}",
        verified.manifest.run_id,
        verified.manifest_sha256,
        verified.verified_artifacts.len(),
        verified.manifest.claims.len()
    );
    Ok(())
}
