use std::path::Path;

fn resolve_git_short_sha() -> String {
    let git_dir = Path::new("../../.git");
    let Ok(head) = std::fs::read_to_string(git_dir.join("HEAD")) else {
        return "unknown".to_string();
    };
    let head = head.trim();
    let full = if let Some(ref_path) = head.strip_prefix("ref: ") {
        std::fs::read_to_string(git_dir.join(ref_path.trim()))
            .ok()
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    } else {
        head.to_string()
    };
    if full.len() >= 7 {
        full[..7].to_string()
    } else {
        "unknown".to_string()
    }
}

fn main() {
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    println!("cargo:rerun-if-changed=../../.git/refs/heads");
    let sha = resolve_git_short_sha();
    println!("cargo:rustc-env=BUTTERSAUCE_BUILD_SHA={sha}");
}

