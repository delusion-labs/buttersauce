//! Sole process-spawn gate for BUTTERSAUCE.
//!
//! Every external process goes through [`run`], [`run_async`], [`spawn`], or [`spawn_async`].
//! Binaries must be on the typed allowlist. Shell string execution (`bash -lc`, `sh -c`,
//! `python3 -c`) is **rejected**.

use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Output as StdOutput, Stdio};

use tracing::debug;

/// Error returned when a binary or argument violates the sandbox spawn gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxError(pub String);

impl fmt::Display for SandboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SandboxError {}

impl From<SandboxError> for String {
    fn from(e: SandboxError) -> Self {
        e.0
    }
}

/// Shells that must never receive `-c` / `-lc`.
const SHELLS: &[&str] = &["bash", "sh", "dash", "zsh"];

/// Passphrase / secret environment variables read by `bsv` (`buttersauce-vault` @ `e0cd752`).
/// Every `bsv` subprocess spawned by the IDE scrubs these unconditionally so the IDE
/// can never leak or forward a vault passphrase.
pub const BSV_SCRUBBED_ENV_VARS: &[&str] = &[
    "BSV_PASSPHRASE",
    "BSV_SSH_PASSPHRASE",
    "BSV_EXPORT_PASSPHRASE",
    "BSV_IMPORT_VALUE",
];

/// Matches `bsv-core::paths::packaged()` (`buttersauce-vault` @ `e0cd752`):
/// packaged mode is active when `BSV_SYSTEM=1` or when `BSV_HOME` is unset and
/// `/usr/bin/buttersauce-vaultd` is installed.
pub fn is_bsv_packaged_mode() -> bool {
    is_bsv_packaged_mode_with_overrides(&[])
}

fn is_bsv_packaged_mode_with_overrides(envs: &[(&str, &str)]) -> bool {
    let bsv_system = envs
        .iter()
        .rev()
        .find(|(k, _)| *k == "BSV_SYSTEM")
        .map(|(_, v)| (*v).to_string())
        .or_else(|| std::env::var("BSV_SYSTEM").ok());
    if bsv_system.as_deref() == Some("1") {
        return true;
    }
    let has_bsv_home =
        envs.iter().any(|(k, _)| *k == "BSV_HOME") || std::env::var_os("BSV_HOME").is_some();
    !has_bsv_home && Path::new("/usr/bin/buttersauce-vaultd").is_file()
}

fn is_bsv_logical(bin: &str) -> bool {
    Path::new(bin)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(bin)
        == "bsv"
}

fn resolve_setsid() -> Result<PathBuf, String> {
    for cand in ["/usr/bin/setsid", "/bin/setsid"] {
        let p = Path::new(cand);
        if p.is_file() {
            return std::fs::canonicalize(p)
                .map_err(|e| format!("buttersauce-sandbox: failed resolving {cand}: {e}"));
        }
    }
    Err("buttersauce-sandbox: /usr/bin/setsid required to detach controlling TTY for `bsv`".into())
}

fn build_std_command(
    bin: &str,
    path: &Path,
    args: &[impl AsRef<OsStr>],
) -> Result<std::process::Command, String> {
    if is_bsv_logical(bin) {
        let setsid = resolve_setsid()?;
        #[expect(clippy::disallowed_methods)]
        let mut cmd = std::process::Command::new(setsid);
        cmd.arg("--wait").arg(path).args(args).stdin(Stdio::null());
        for var in BSV_SCRUBBED_ENV_VARS {
            cmd.env_remove(var);
        }
        return Ok(cmd);
    }
    #[expect(clippy::disallowed_methods)]
    let mut cmd = std::process::Command::new(path);
    cmd.args(args);
    Ok(cmd)
}

fn build_tokio_command(
    bin: &str,
    path: &Path,
    args: &[impl AsRef<OsStr>],
) -> Result<tokio::process::Command, String> {
    if is_bsv_logical(bin) {
        let setsid = resolve_setsid()?;
        #[expect(clippy::disallowed_methods)]
        let mut cmd = tokio::process::Command::new(setsid);
        cmd.arg("--wait")
            .arg(path)
            .args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        for var in BSV_SCRUBBED_ENV_VARS {
            cmd.env_remove(var);
        }
        return Ok(cmd);
    }
    #[expect(clippy::disallowed_methods)]
    let mut cmd = tokio::process::Command::new(path);
    cmd.args(args).kill_on_drop(true);
    Ok(cmd)
}

#[derive(Debug, Clone)]
pub struct ExecOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    pub success: bool,
}

impl From<StdOutput> for ExecOutput {
    fn from(o: StdOutput) -> Self {
        let code = o.status.code().unwrap_or(-1);
        Self {
            code,
            stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
            success: o.status.success(),
        }
    }
}

fn workspace_target_dir() -> Option<PathBuf> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let target = manifest_dir.parent()?.parent()?.join("target");
    std::fs::canonicalize(target).ok()
}

fn is_canonical_in_allowed_dir(canon: &Path, extra_dirs: &[PathBuf]) -> bool {
    let system_dirs = [
        Path::new("/usr/bin"),
        Path::new("/bin"),
        Path::new("/usr/sbin"),
        Path::new("/sbin"),
    ];
    if system_dirs.iter().any(|dir| {
        std::fs::canonicalize(dir)
            .map(|d| canon.starts_with(&d))
            .unwrap_or_else(|_| canon.starts_with(dir))
    }) {
        return true;
    }
    extra_dirs.iter().any(|dir| canon.starts_with(dir))
}

fn pinned_candidates(name: &str) -> Option<(Vec<PathBuf>, Vec<PathBuf>)> {
    let home = std::env::var("HOME").ok().map(PathBuf::from);
    match name {
        "bwrap" | "git" | "nvidia-smi" | "pactl" | "pw-cat" | "parec" | "arecord" | "ffplay"
        | "ffmpeg" | "espeak-ng" | "python3" | "tesseract" | "xdotool" | "xprop"
        | "gst-launch-1.0" | "curl" | "pgrep" | "tailscale" | "busctl" | "systemctl" | "docker"
        | "which" | "uname" | "sleep" | "cat" | "true" | "false" | "head" | "timeout" | "rg"
        | "ss" | "ps" | "mkdir" | "install" | "addr2line" | "lsusb" | "v4l2-ctl" | "df"
        | "free" | "uptime" | "lsblk" | "import" | "xwininfo" | "date" | "timedatectl" | "ls"
        | "find" | "tail" | "wc" | "stat" | "file" | "grep" | "du" | "sha256sum"
        | "gnome-text-editor" | "gedit" | "xdg-open" | "hostnamectl" | "prlimit"
        | "secret-tool" | "pdftotext" | "pdftoppm" | "grim" | "gdbus" | "bash" | "sh" | "dash"
        | "zsh" => Some((
            vec![
                PathBuf::from(format!("/usr/bin/{name}")),
                PathBuf::from(format!("/bin/{name}")),
            ],
            Vec::new(),
        )),
        "smartctl" | "ip" | "nvme" => Some((
            vec![
                PathBuf::from(format!("/usr/sbin/{name}")),
                PathBuf::from(format!("/sbin/{name}")),
                PathBuf::from(format!("/usr/bin/{name}")),
                PathBuf::from(format!("/bin/{name}")),
            ],
            Vec::new(),
        )),
        "buttersauce-audio" => {
            let mut cands = Vec::new();
            let mut extra = Vec::new();
            if let Some(target_dir) = workspace_target_dir() {
                cands.push(target_dir.join("release/buttersauce-audio"));
                cands.push(target_dir.join("debug/buttersauce-audio"));
                if let Ok(canon) = std::fs::canonicalize(&target_dir) {
                    extra.push(canon);
                } else {
                    extra.push(target_dir);
                }
            }
            if let Some(h) = home {
                let p = h.join("buttersauce/target/release/buttersauce-audio");
                if let Some(dir) = p.parent() {
                    if let Ok(canon) = std::fs::canonicalize(dir) {
                        extra.push(canon);
                    }
                }
                cands.push(p);
            }
            let fallback = PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../target/release/buttersauce-audio"
            ));
            if let Some(dir) = fallback.parent() {
                if let Ok(canon) = std::fs::canonicalize(dir) {
                    extra.push(canon);
                }
            }
            cands.push(fallback);
            Some((cands, extra))
        }
        "buttersauce-memory-pilot" => {
            let target_dir = workspace_target_dir()?;
            Some((
                vec![
                    target_dir.join("release/buttersauce-memory-pilot"),
                    target_dir.join("debug/buttersauce-memory-pilot"),
                ],
                vec![target_dir],
            ))
        }
        "cargo" | "rustc" => {
            let mut cands = vec![
                PathBuf::from(format!("/usr/bin/{name}")),
                PathBuf::from(format!("/bin/{name}")),
            ];
            let mut extra = Vec::new();
            if let Ok(ch) = std::env::var("CARGO_HOME") {
                if !ch.trim().is_empty() {
                    let ch_bin = PathBuf::from(ch).join("bin");
                    cands.push(ch_bin.join(name));
                    if let Ok(canon) = std::fs::canonicalize(&ch_bin) {
                        extra.push(canon);
                    }
                }
            }
            if let Some(h) = home {
                let cargo_bin = h.join(".cargo/bin");
                cands.push(cargo_bin.join(name));
                if let Ok(canon) = std::fs::canonicalize(&cargo_bin) {
                    extra.push(canon);
                }
            }
            Some((cands, extra))
        }
        "ruff"
        | "tsc"
        | "wasmtime"
        | "edge-tts"
        | "whisper"
        | "piper"
        | "agy"
        | "buttersauce-smartctl" => {
            let mut cands = vec![
                PathBuf::from(format!("/usr/bin/{name}")),
                PathBuf::from(format!("/bin/{name}")),
                PathBuf::from(format!("/usr/local/bin/{name}")),
            ];
            let mut extra = Vec::new();
            if let Ok(canon) = std::fs::canonicalize("/usr/local/bin") {
                extra.push(canon);
            }
            if let Some(h) = home {
                for sub in [".local/bin", ".wasmtime/bin"] {
                    let dir = h.join(sub);
                    cands.push(dir.join(name));
                    if let Ok(canon) = std::fs::canonicalize(&dir) {
                        extra.push(canon);
                    }
                }
            }
            Some((cands, extra))
        }
        "buttersauce-piper" => {
            let mut cands = vec![
                PathBuf::from("/usr/bin/buttersauce-piper"),
                PathBuf::from("/usr/local/bin/buttersauce-piper"),
                PathBuf::from("/usr/share/buttersauce/bin/buttersauce-piper"),
            ];
            let mut extra = Vec::new();
            for sys_dir in ["/usr/local/bin", "/usr/share/buttersauce/bin"] {
                if let Ok(canon) = std::fs::canonicalize(sys_dir) {
                    extra.push(canon);
                }
            }
            let manifest_bin =
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bin/buttersauce-piper");
            if let Some(dir) = manifest_bin.parent() {
                if let Ok(canon) = std::fs::canonicalize(dir) {
                    extra.push(canon);
                }
            }
            cands.push(manifest_bin);
            if let Some(h) = home {
                for sub in [
                    "buttersauce/bin",
                    ".local/bin",
                    ".local/share/buttersauce/bin",
                ] {
                    let dir = h.join(sub);
                    cands.push(dir.join("buttersauce-piper"));
                    if let Ok(canon) = std::fs::canonicalize(&dir) {
                        extra.push(canon);
                    }
                }
            }
            Some((cands, extra))
        }
        "buttersauce-ctl" => {
            let mut cands = vec![
                PathBuf::from("/usr/bin/buttersauce-ctl"),
                PathBuf::from("/bin/buttersauce-ctl"),
            ];
            let mut extra = Vec::new();
            if let Some(target_dir) = workspace_target_dir() {
                cands.push(target_dir.join("release/buttersauce-ctl"));
                cands.push(target_dir.join("debug/buttersauce-ctl"));
                extra.push(target_dir);
            }
            Some((cands, extra))
        }
        "bsv" => {
            if is_bsv_packaged_mode() {
                // Packaged mode: strictly `/usr/bin/bsv` only — never PATH or user dirs.
                return Some((vec![PathBuf::from("/usr/bin/bsv")], Vec::new()));
            }
            let mut cands = vec![
                PathBuf::from("/usr/bin/bsv"),
                PathBuf::from("/usr/local/bin/bsv"),
                PathBuf::from("/opt/buttersauce-vault/bin/bsv"),
            ];
            let mut extra = Vec::new();
            for sys_dir in ["/usr/local/bin", "/opt/buttersauce-vault/bin"] {
                if let Ok(canon) = std::fs::canonicalize(sys_dir) {
                    extra.push(canon);
                }
            }
            if let Some(h) = home {
                for sub in [".local/bin", "buttersauce-vault/target/release"] {
                    let dir = h.join(sub);
                    cands.push(dir.join("bsv"));
                    if let Ok(canon) = std::fs::canonicalize(&dir) {
                        extra.push(canon);
                    }
                }
            }
            Some((cands, extra))
        }
        _ => None,
    }
}

/// Strictly resolve an allowlisted binary name (or pinned canonical path) to a verified `PathBuf`.
pub fn resolve_allowed_bin(bin: &str) -> Result<PathBuf, SandboxError> {
    if bin.is_empty() {
        return Err(SandboxError(
            "buttersauce-sandbox: empty binary name".into(),
        ));
    }

    let has_sep = bin.contains('/') || bin.contains('\\');
    if has_sep {
        let input_path = Path::new(bin);
        let logical = input_path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| {
                SandboxError(format!("buttersauce-sandbox: invalid binary path `{bin}`"))
            })?;
        let (cands, extra_dirs) = pinned_candidates(logical).ok_or_else(|| {
            SandboxError(format!(
                "buttersauce-sandbox: binary `{bin}` not on allowlist"
            ))
        })?;
        let input_canon = std::fs::canonicalize(input_path).map_err(|_| {
            SandboxError(format!(
                "buttersauce-sandbox: path `{bin}` rejected (missing or unresolvable)"
            ))
        })?;
        for cand in cands {
            if let Ok(cand_canon) = std::fs::canonicalize(&cand) {
                if input_canon == cand_canon
                    && is_canonical_in_allowed_dir(&cand_canon, &extra_dirs)
                {
                    return Ok(cand_canon);
                }
            }
        }
        return Err(SandboxError(format!(
            "buttersauce-sandbox: path `{bin}` does not canonicalize to pinned system binary"
        )));
    }

    let (cands, extra_dirs) = pinned_candidates(bin).ok_or_else(|| {
        SandboxError(format!(
            "buttersauce-sandbox: binary `{bin}` not on allowlist"
        ))
    })?;
    for cand in &cands {
        if cand.exists() {
            if let Ok(canon) = std::fs::canonicalize(cand) {
                if is_canonical_in_allowed_dir(&canon, &extra_dirs) {
                    // Preserve symlink basename for multi-call proxies like rustup's `cargo`.
                    if cand
                        .parent()
                        .and_then(|p| std::fs::canonicalize(p).ok())
                        .as_deref()
                        == canon.parent()
                    {
                        return Ok(cand.clone());
                    }
                    return Ok(canon);
                }
            }
        }
    }
    Err(SandboxError(format!(
        "buttersauce-sandbox: `{bin}` not found at pinned locations"
    )))
}

/// Reject shell/python string-eval forms.
pub fn validate_argv(bin: &str, args: &[impl AsRef<OsStr>]) -> Result<(), String> {
    let resolved = resolve_allowed_bin(bin).map_err(String::from)?;
    let logical = Path::new(bin)
        .file_name()
        .and_then(|s| s.to_str())
        .or_else(|| resolved.file_name().and_then(|s| s.to_str()))
        .unwrap_or(bin);

    let args: Vec<String> = args
        .iter()
        .map(|a| a.as_ref().to_string_lossy().into_owned())
        .collect();

    if SHELLS.contains(&logical) {
        for a in &args {
            if a == "-c" || a == "-lc" || a == "--command" {
                return Err(
                    "buttersauce-sandbox: shell -c/-lc forbidden — pass typed argv to the real binary"
                        .into(),
                );
            }
        }
    }
    if logical == "find" {
        for a in &args {
            if matches!(
                a.as_str(),
                "-exec" | "-execdir" | "-ok" | "-okdir" | "-delete"
            ) {
                return Err(format!("buttersauce-sandbox: find flag `{a}` is forbidden"));
            }
        }
    }
    if logical == "python3" || logical == "python" {
        for a in &args {
            if a == "-c" || a == "-lc" {
                return Err(
                    "buttersauce-sandbox: python3 -c forbidden — use a .py file path on argv"
                        .into(),
                );
            }
        }
    }
    if logical == "bsv" {
        let sub = args.first().map(String::as_str).unwrap_or("");
        if !matches!(sub, "status" | "drill" | "run") {
            return Err(format!(
                "buttersauce-sandbox: bsv subcommand `{sub}` is forbidden from the IDE (only status, drill, run permitted; run mutating/unlock commands in the bsv CLI outside the IDE)"
            ));
        }
    }
    Ok(())
}

fn resolve(bin: &str) -> Result<PathBuf, String> {
    resolve_allowed_bin(bin).map_err(String::from)
}

/// Sync allowlisted spawn → wait for output.
pub fn run(bin: &str, args: &[impl AsRef<OsStr>]) -> Result<ExecOutput, String> {
    validate_argv(bin, args)?;
    let path = resolve(bin)?;
    debug!(bin = %path.display(), "sandbox run");
    let mut cmd = build_std_command(bin, &path, args)?;
    let out = cmd
        .output()
        .map_err(|e| format!("buttersauce-sandbox run {bin}: {e}"))?;
    Ok(out.into())
}

/// Sync allowlisted spawn with custom stdio.
pub fn run_stdio(
    bin: &str,
    args: &[impl AsRef<OsStr>],
    stdout: Stdio,
    stderr: Stdio,
) -> Result<ExecOutput, String> {
    validate_argv(bin, args)?;
    let path = resolve(bin)?;
    let mut cmd = build_std_command(bin, &path, args)?;
    cmd.stdout(stdout).stderr(stderr);
    let out = cmd
        .output()
        .map_err(|e| format!("buttersauce-sandbox run_stdio {bin}: {e}"))?;
    Ok(out.into())
}

/// Sync spawn returning a live child (mic capture, VAD worker, etc.).
pub fn spawn(
    bin: &str,
    args: &[impl AsRef<OsStr>],
    stdin: Stdio,
    stdout: Stdio,
    stderr: Stdio,
) -> Result<std::process::Child, String> {
    validate_argv(bin, args)?;
    let path = resolve(bin)?;
    debug!(bin = %path.display(), "sandbox spawn");
    let mut cmd = build_std_command(bin, &path, args)?;
    if !is_bsv_logical(bin) {
        cmd.stdin(stdin);
    }
    cmd.stdout(stdout).stderr(stderr);
    cmd.spawn()
        .map_err(|e| format!("buttersauce-sandbox spawn {bin}: {e}"))
}

/// Async allowlisted spawn → wait for output.
pub async fn run_async(bin: &str, args: &[impl AsRef<OsStr>]) -> Result<ExecOutput, String> {
    run_async_in(bin, args, None).await
}

/// Async allowlisted spawn piping `stdin_bytes` directly in memory (zero temp files).
pub async fn run_async_stdin(
    bin: &str,
    args: &[impl AsRef<OsStr>],
    stdin_bytes: &[u8],
) -> Result<ExecOutput, String> {
    use tokio::io::AsyncWriteExt;
    if is_bsv_logical(bin) {
        return Err("buttersauce-sandbox: piping stdin to `bsv` is forbidden from the IDE".into());
    }
    validate_argv(bin, args)?;
    let path = resolve(bin)?;
    debug!(bin = %path.display(), "sandbox run_async_stdin");
    #[expect(clippy::disallowed_methods)]
    let mut child = tokio::process::Command::new(&path)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("buttersauce-sandbox run_async_stdin spawn {bin}: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        if let Err(err) = stdin.write_all(stdin_bytes).await {
            if err.kind() == std::io::ErrorKind::BrokenPipe {
                debug!(bin, "child closed stdin early (BrokenPipe)");
            } else {
                return Err(format!(
                    "buttersauce-sandbox run_async_stdin write {bin}: {err}"
                ));
            }
        }
        if let Err(err) = stdin.shutdown().await {
            if err.kind() != std::io::ErrorKind::BrokenPipe {
                return Err(format!(
                    "buttersauce-sandbox run_async_stdin shutdown {bin}: {err}"
                ));
            }
        }
    }
    let out = child
        .wait_with_output()
        .await
        .map_err(|e| format!("buttersauce-sandbox run_async_stdin wait {bin}: {e}"))?;
    Ok(out.into())
}

/// Async allowlisted spawn with optional working directory.
pub async fn run_async_in(
    bin: &str,
    args: &[impl AsRef<OsStr>],
    cwd: Option<&Path>,
) -> Result<ExecOutput, String> {
    run_async_in_env(bin, args, cwd, &[]).await
}

pub async fn run_async_in_env(
    bin: &str,
    args: &[impl AsRef<OsStr>],
    cwd: Option<&Path>,
    envs: &[(&str, &str)],
) -> Result<ExecOutput, String> {
    if is_bsv_logical(bin) {
        for (k, _) in envs {
            if BSV_SCRUBBED_ENV_VARS.contains(k) {
                return Err(format!(
                    "buttersauce-sandbox: passing `{k}` to `bsv` is forbidden from the IDE"
                ));
            }
        }
        let parent_packaged = is_bsv_packaged_mode();
        let effective_packaged = is_bsv_packaged_mode_with_overrides(envs);
        if effective_packaged != parent_packaged {
            return Err(
                "buttersauce-sandbox: child env overrides must not change `bsv` packaged mode relative to resolved binary"
                    .into(),
            );
        }
    }
    validate_argv(bin, args)?;
    let path = resolve(bin)?;
    debug!(bin = %path.display(), "sandbox run_async_env");
    let mut cmd = build_tokio_command(bin, &path, args)?;
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
        if bin == "git" {
            for k in [
                "GIT_DIR",
                "GIT_INDEX_FILE",
                "GIT_WORK_TREE",
                "GIT_COMMON_DIR",
            ] {
                cmd.env_remove(k);
            }
        }
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd
        .output()
        .await
        .map_err(|e| format!("buttersauce-sandbox run_async {bin}: {e}"))?;
    Ok(out.into())
}

/// Sync allowlisted spawn with optional working directory.
pub fn run_in(
    bin: &str,
    args: &[impl AsRef<OsStr>],
    cwd: Option<&Path>,
) -> Result<ExecOutput, String> {
    validate_argv(bin, args)?;
    let path = resolve(bin)?;
    let mut cmd = build_std_command(bin, &path, args)?;
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
        if bin == "git" {
            for k in [
                "GIT_DIR",
                "GIT_INDEX_FILE",
                "GIT_WORK_TREE",
                "GIT_COMMON_DIR",
            ] {
                cmd.env_remove(k);
            }
        }
    }
    let out = cmd
        .output()
        .map_err(|e| format!("buttersauce-sandbox run_in {bin}: {e}"))?;
    Ok(out.into())
}

/// Resource limits enforced on isolated worker processes inside `bwrap`.
#[derive(Debug, Clone, Copy)]
pub struct WorkerLimits {
    pub max_nofile: u64,
    pub max_cpu_secs: u64,
}

impl Default for WorkerLimits {
    fn default() -> Self {
        Self {
            max_nofile: 512,
            max_cpu_secs: 180,
        }
    }
}

/// Options for spawning an isolated child inside `bwrap`.
pub struct BwrapSpawnSpec<'a> {
    pub allow_net: bool,
    pub ro_binds: &'a [&'a Path],
    pub rw_binds: &'a [&'a Path],
    pub chdir: Option<&'a Path>,
    pub limits: WorkerLimits,
    pub stdin: Stdio,
    pub stdout: Stdio,
    pub stderr: Stdio,
}

impl Default for BwrapSpawnSpec<'_> {
    fn default() -> Self {
        Self {
            allow_net: false,
            ro_binds: &[],
            rw_binds: &[],
            chdir: None,
            limits: WorkerLimits::default(),
            stdin: Stdio::null(),
            stdout: Stdio::piped(),
            stderr: Stdio::piped(),
        }
    }
}

/// Spawn a long-lived child process inside an isolated `bwrap` namespace with `RLIMIT_NOFILE`
/// and `RLIMIT_CPU` limits enforced via `prlimit` (no `unsafe` required).
pub async fn spawn_bwrap_async(
    bin: &str,
    args: &[impl AsRef<OsStr>],
    spec: BwrapSpawnSpec<'_>,
) -> Result<tokio::process::Child, String> {
    if is_bsv_logical(bin) {
        return Err(
            "buttersauce-sandbox: `bsv` must not be spawned inside spawn_bwrap_async (use run_async/spawn_async so setsid + env-scrub safeguards apply)"
                .into(),
        );
    }
    validate_argv(bin, args)?;
    let resolved_bin = resolve_allowed_bin(bin)?;
    let mut bwrap_args = bwrap_prefix(spec.allow_net);
    let bwrap_bin = bwrap_args.remove(0);

    if spec.allow_net && Path::new("/etc/ssl").exists() {
        bwrap_args.extend(["--ro-bind".into(), "/etc/ssl".into(), "/etc/ssl".into()]);
    }

    // If the resolved allowlisted binary lives outside standard ro-bound OS dirs
    // (e.g. ~/.local/bin/agy or /usr/local/bin/...), mount only its immediate parent
    // read-only rather than exposing $HOME.
    let in_std_os_dir = ["/usr", "/bin", "/lib", "/lib64", "/sbin"]
        .iter()
        .any(|dir| resolved_bin.starts_with(dir));
    if !in_std_os_dir {
        if let Some(parent) = resolved_bin.parent() {
            let p_str = parent.display().to_string();
            bwrap_args.extend(["--ro-bind".into(), p_str.clone(), p_str]);
        }
    }

    for path in spec.ro_binds {
        if path.exists() {
            let s = path.display().to_string();
            bwrap_args.extend(["--ro-bind".into(), s.clone(), s]);
        }
    }
    for path in spec.rw_binds {
        if path.exists() {
            let s = path.display().to_string();
            bwrap_args.extend(["--bind".into(), s.clone(), s]);
        }
    }
    if let Some(dir) = spec.chdir {
        bwrap_args.extend(["--chdir".into(), dir.display().to_string()]);
    }

    bwrap_args.push("--".into());
    bwrap_args.push(resolved_bin.display().to_string());
    for a in args {
        bwrap_args.push(a.as_ref().to_string_lossy().into_owned());
    }

    let (spawn_bin, spawn_args) = match resolve_allowed_bin("prlimit") {
        Ok(prlimit_bin) => {
            let mut full = vec![
                format!("--nofile={}", spec.limits.max_nofile.max(16)),
                format!("--cpu={}", spec.limits.max_cpu_secs.max(1)),
                "--".to_string(),
                bwrap_bin,
            ];
            full.extend(bwrap_args);
            (prlimit_bin, full)
        }
        Err(_) => (PathBuf::from(bwrap_bin), bwrap_args),
    };

    #[expect(clippy::disallowed_methods)]
    let mut cmd = tokio::process::Command::new(&spawn_bin);
    cmd.args(&spawn_args)
        .stdin(spec.stdin)
        .stdout(spec.stdout)
        .stderr(spec.stderr)
        .kill_on_drop(true);
    cmd.spawn()
        .map_err(|e| format!("buttersauce-sandbox spawn_bwrap_async {bin}: {e}"))
}

fn resolve_mcp_command(command: &str) -> Result<PathBuf, SandboxError> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err(SandboxError(
            "buttersauce-sandbox: empty MCP command".into(),
        ));
    }
    let path = Path::new(trimmed);
    if trimmed.contains('/') || trimmed.contains('\\') {
        let canon = std::fs::canonicalize(path).map_err(|_| {
            SandboxError(format!(
                "buttersauce-sandbox: MCP command `{trimmed}` does not exist"
            ))
        })?;
        return Ok(canon);
    }
    if let Ok(resolved) = resolve_allowed_bin(trimmed) {
        return Ok(resolved);
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(trimmed);
            if cand.is_file() {
                if let Ok(canon) = std::fs::canonicalize(&cand) {
                    return Ok(canon);
                }
            }
        }
    }
    Err(SandboxError(format!(
        "buttersauce-sandbox: MCP command `{trimmed}` not found in PATH"
    )))
}

/// Spawn an external MCP stdio server inside an isolated `bwrap` sandbox with `prlimit`.
/// Hides `$HOME` (`.ssh`, `.gnupg`, `.aws`, `.config/buttersauce`), strips ambient secrets, and passes
/// only explicit allowlisted environment variables.
pub async fn spawn_mcp_stdio_bwrap(
    command: &str,
    args: &[String],
    env_allowlist: &[(String, String)],
    cwd: Option<&Path>,
) -> Result<tokio::process::Child, SandboxError> {
    let resolved_cmd = resolve_mcp_command(command)?;
    let base = resolved_cmd
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(command);
    if (SHELLS.contains(&base) || base == "python3" || base == "python")
        && args.iter().any(|a| a == "-c" || a == "-lc")
    {
        return Err(SandboxError(format!(
            "buttersauce-sandbox: shell inline execution forbidden for MCP `{base}`"
        )));
    }

    let mut bwrap_args = bwrap_prefix(true);
    let bwrap_bin = bwrap_args.remove(0);

    for ro_sys in ["/etc/ssl", "/etc/ca-certificates", "/etc/pki"] {
        if Path::new(ro_sys).exists() {
            bwrap_args.extend(["--ro-bind".into(), ro_sys.into(), ro_sys.into()]);
        }
    }

    let in_std_os_dir = ["/usr", "/bin", "/lib", "/lib64", "/sbin"]
        .iter()
        .any(|dir| resolved_cmd.starts_with(dir));
    if !in_std_os_dir {
        if let Some(parent) = resolved_cmd.parent() {
            let p_str = parent.display().to_string();
            bwrap_args.extend(["--ro-bind".into(), p_str.clone(), p_str]);
        }
    }
    if let Some(dir) = cwd {
        if dir.exists() {
            let s = dir.display().to_string();
            bwrap_args.extend(["--ro-bind".into(), s.clone(), s.clone()]);
            bwrap_args.extend(["--chdir".into(), s]);
        }
    }

    bwrap_args.push("--".into());
    bwrap_args.push(resolved_cmd.display().to_string());
    bwrap_args.extend(args.iter().cloned());

    let (spawn_bin, spawn_args) = match resolve_allowed_bin("prlimit") {
        Ok(prlimit_bin) => {
            let mut full = vec![
                "--nofile=256".to_string(),
                "--cpu=300".to_string(),
                "--".to_string(),
                bwrap_bin,
            ];
            full.extend(bwrap_args);
            (prlimit_bin, full)
        }
        Err(_) => (PathBuf::from(bwrap_bin), bwrap_args),
    };

    #[expect(clippy::disallowed_methods)]
    let mut cmd = tokio::process::Command::new(&spawn_bin);
    cmd.args(&spawn_args)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", "/tmp")
        .env("TERM", "dumb")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for (k, v) in env_allowlist {
        if !k.trim().is_empty() {
            cmd.env(k.trim(), v);
        }
    }
    cmd.spawn().map_err(|e| {
        SandboxError(format!(
            "buttersauce-sandbox spawn_mcp_stdio_bwrap {command}: {e}"
        ))
    })
}

/// Async spawn returning a live child.
pub async fn spawn_async(
    bin: &str,
    args: &[impl AsRef<OsStr>],
    stdin: Stdio,
    stdout: Stdio,
    stderr: Stdio,
) -> Result<tokio::process::Child, String> {
    validate_argv(bin, args)?;
    let path = resolve(bin)?;
    let mut cmd = build_tokio_command(bin, &path, args)?;
    if !is_bsv_logical(bin) {
        cmd.stdin(stdin);
    }
    cmd.stdout(stdout).stderr(stderr);
    cmd.spawn()
        .map_err(|e| format!("buttersauce-sandbox spawn_async {bin}: {e}"))
}

/// Status-only sync run.
pub fn status_ok(bin: &str, args: &[impl AsRef<OsStr>]) -> bool {
    run(bin, args).map(|o| o.success).unwrap_or(false)
}

pub async fn status_ok_async(bin: &str, args: &[impl AsRef<OsStr>]) -> bool {
    run_async(bin, args)
        .await
        .map(|o| o.success)
        .unwrap_or(false)
}

/// bwrap argv prefix: ro system binds, tmpfs home/tmp, optional net.
pub fn bwrap_prefix(allow_net: bool) -> Vec<String> {
    let bwrap = resolve_allowed_bin("bwrap")
        .unwrap_or_else(|_| PathBuf::from("/usr/bin/bwrap"))
        .display()
        .to_string();
    let mut args = vec![
        bwrap,
        "--ro-bind".into(),
        "/usr".into(),
        "/usr".into(),
        "--ro-bind".into(),
        "/lib".into(),
        "/lib".into(),
        "--ro-bind".into(),
        "/lib64".into(),
        "/lib64".into(),
        "--ro-bind".into(),
        "/bin".into(),
        "/bin".into(),
        "--ro-bind".into(),
        "/sbin".into(),
        "/sbin".into(),
        "--ro-bind".into(),
        "/etc/resolv.conf".into(),
        "/etc/resolv.conf".into(),
        "--tmpfs".into(),
        "/tmp".into(),
        "--tmpfs".into(),
        "/home".into(),
        "--proc".into(),
        "/proc".into(),
        "--dev".into(),
        "/dev".into(),
        "--unshare-pid".into(),
        "--die-with-parent".into(),
        "--new-session".into(),
    ];
    if !allow_net {
        args.push("--unshare-net".into());
    }
    args
}

async fn exec_bwrap_args(args: Vec<String>, argv: &[String]) -> Result<ExecOutput, String> {
    exec_bwrap_args_timeout(args, argv, 15).await
}

async fn exec_bwrap_args_timeout(
    mut args: Vec<String>,
    argv: &[String],
    timeout_s: u64,
) -> Result<ExecOutput, String> {
    args.push("--".into());
    args.extend(argv.iter().cloned());
    let bin = args.remove(0);
    let rest: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let limit = timeout_s.clamp(1, 60);
    match tokio::time::timeout(
        std::time::Duration::from_secs(limit),
        run_async(&bin, &rest),
    )
    .await
    {
        Ok(res) => res.map_err(|e| e.to_string()),
        Err(_) => Err(format!(
            "buttersauce-sandbox: bwrap command timed out ({limit}s limit)"
        )),
    }
}

/// Run `argv` (program + args) inside bwrap. `argv[0]` must be allowlisted.
pub async fn run_bwrap_argv(
    argv: &[String],
    allow_net: bool,
    cwd_bind: Option<&Path>,
) -> Result<ExecOutput, String> {
    if argv.is_empty() {
        return Err("buttersauce-sandbox: empty bwrap argv".into());
    }
    validate_argv(&argv[0], &argv[1..])?;
    let mut args = bwrap_prefix(allow_net);
    if let Some(cwd) = cwd_bind {
        args.extend([
            "--bind".into(),
            cwd.display().to_string(),
            "/work".into(),
            "--chdir".into(),
            "/work".into(),
        ]);
    }
    exec_bwrap_args(args, argv).await
}

/// Run `argv` inside bwrap with read-only binds for existing workspace roots and
/// writable `/work` scratch, while preserving `--tmpfs /home` isolation underneath.
pub async fn run_bwrap_ro_workspace_argv(
    argv: &[String],
    allow_net: bool,
    ro_binds: &[&Path],
    work_scratch: &Path,
    chdir: Option<&Path>,
) -> Result<ExecOutput, String> {
    if argv.is_empty() {
        return Err("buttersauce-sandbox: empty bwrap argv".into());
    }
    validate_argv(&argv[0], &argv[1..])?;
    let mut args = bwrap_prefix(allow_net);
    args.extend([
        "--bind".into(),
        work_scratch.display().to_string(),
        "/work".into(),
    ]);
    let canonical_ro: Vec<PathBuf> = ro_binds
        .iter()
        .filter_map(|p| match std::fs::canonicalize(p) {
            Ok(c) => Some(c),
            Err(err) => {
                debug!(path = %p.display(), %err, "skipping non-canonical ro_bind");
                None
            }
        })
        .collect();
    for path in &canonical_ro {
        let s = path.display().to_string();
        args.extend(["--ro-bind".into(), s.clone(), s]);
    }
    let target_dir = chdir
        .and_then(|p| {
            if p == Path::new("/work") {
                return Some("/work".to_string());
            }
            let canon = match std::fs::canonicalize(p) {
                Ok(c) => c,
                Err(err) => {
                    debug!(path = %p.display(), %err, "rejecting non-canonical bwrap chdir");
                    return None;
                }
            };
            canonical_ro
                .iter()
                .any(|r| canon.starts_with(r))
                .then(|| canon.display().to_string())
        })
        .unwrap_or_else(|| "/work".to_string());
    args.extend(["--chdir".into(), target_dir]);
    exec_bwrap_args(args, argv).await
}

/// Same isolation as [`run_bwrap_ro_workspace_argv`], with a caller-selected timeout.
pub async fn run_bwrap_ro_workspace_argv_timeout(
    argv: &[String],
    allow_net: bool,
    ro_binds: &[&Path],
    work_scratch: &Path,
    chdir: Option<&Path>,
    timeout_s: u64,
) -> Result<ExecOutput, String> {
    if argv.is_empty() {
        return Err("buttersauce-sandbox: empty bwrap argv".into());
    }
    validate_argv(&argv[0], &argv[1..])?;
    let mut args = bwrap_prefix(allow_net);
    args.extend([
        "--bind".into(),
        work_scratch.display().to_string(),
        "/work".into(),
    ]);
    let canonical_ro: Vec<PathBuf> = ro_binds
        .iter()
        .filter_map(|p| match std::fs::canonicalize(p) {
            Ok(c) => Some(c),
            Err(err) => {
                debug!(path = %p.display(), %err, "skipping non-canonical ro_bind");
                None
            }
        })
        .collect();
    for path in &canonical_ro {
        let s = path.display().to_string();
        args.extend(["--ro-bind".into(), s.clone(), s]);
    }
    let target_dir = chdir
        .and_then(|p| {
            if p == Path::new("/work") {
                return Some("/work".to_string());
            }
            let canon = match std::fs::canonicalize(p) {
                Ok(c) => c,
                Err(err) => {
                    debug!(path = %p.display(), %err, "rejecting non-canonical bwrap chdir");
                    return None;
                }
            };
            canonical_ro
                .iter()
                .any(|r| canon.starts_with(r))
                .then(|| canon.display().to_string())
        })
        .unwrap_or_else(|| "/work".to_string());
    args.extend(["--chdir".into(), target_dir]);
    exec_bwrap_args_timeout(args, argv, timeout_s).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bwrap_blocks_network_writes_outside_scratch_and_ssh() {
        let bwrap_bin =
            resolve_allowed_bin("bwrap").expect("FAIL: bwrap binary missing or not on allowlist");
        assert!(bwrap_bin.exists(), "FAIL: bwrap path does not exist");
        let probe = run_bwrap_argv(&["true".into()], false, None)
            .await
            .expect("FAIL: bwrap failed to spawn (check unprivileged userns)");
        assert!(
            probe.success,
            "FAIL: bwrap userns probe failed (code={}, stderr={})",
            probe.code, probe.stderr
        );

        let scratch =
            std::env::temp_dir().join(format!("buttersauce_bwrap_scratch_{}", std::process::id()));
        if let Err(err) = std::fs::create_dir_all(&scratch) {
            panic!("failed to create scratch dir: {err}");
        }

        // 1. Network is blocked (--unshare-net)
        let net_res = run_bwrap_argv(
            &[
                "curl".into(),
                "-s".into(),
                "--max-time".into(),
                "2".into(),
                "http://1.1.1.1".into(),
            ],
            false,
            Some(&scratch),
        )
        .await
        .expect("bwrap spawned");
        assert!(!net_res.success, "bwrap must block outbound network");

        // 2. Writes outside scratch (/usr) are blocked (--ro-bind /usr /usr)
        let write_res = run_bwrap_argv(
            &["mkdir".into(), "/usr/buttersauce_forbidden_dir".into()],
            false,
            Some(&scratch),
        )
        .await
        .expect("bwrap spawned");
        assert!(
            !write_res.success,
            "bwrap must block writes outside scratch"
        );

        // 3. Reading ~/.ssh is blocked (--tmpfs /home)
        let home = std::env::var("HOME").unwrap_or_else(|_| "/home/nonexistent".into());
        let ssh_dir = format!("{home}/.ssh");
        let ssh_res = run_bwrap_argv(
            &["cat".into(), format!("{ssh_dir}/id_ed25519")],
            false,
            Some(&scratch),
        )
        .await
        .expect("bwrap spawned");
        assert!(!ssh_res.success, "bwrap must block reading ~/.ssh");

        // 4. Writing inside scratch (/work) succeeds
        let ok_res = run_bwrap_argv(
            &["mkdir".into(), "/work/ok_sub".into()],
            false,
            Some(&scratch),
        )
        .await
        .expect("bwrap spawned");
        assert!(ok_res.success, "bwrap must allow writes inside scratch");
        if let Err(err) = std::fs::remove_dir_all(&scratch) {
            eprintln!("cleanup scratch failed: {err}");
        }
    }

    #[tokio::test]
    async fn bwrap_host_net_reaches_loopback_unshare_net_does_not() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback probe");
        listener
            .set_nonblocking(true)
            .expect("nonblocking loopback probe");
        let port = listener.local_addr().expect("loopback probe addr").port();
        let acceptor = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
            while std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        use std::io::{Read, Write};
                        let mut buf = [0_u8; 256];
                        let _ = stream.read(&mut buf);
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        );
                        return true;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    Err(_) => return false,
                }
            }
            false
        });

        let url = format!("http://127.0.0.1:{port}/");
        let blocked = run_bwrap_argv(
            &[
                "curl".into(),
                "-fsS".into(),
                "--max-time".into(),
                "2".into(),
                url.clone(),
            ],
            false,
            None,
        )
        .await
        .expect("bwrap spawned");
        assert!(
            !blocked.success,
            "unshare-net bwrap must not reach host loopback"
        );

        let allowed = run_bwrap_argv(
            &[
                "curl".into(),
                "-fsS".into(),
                "--max-time".into(),
                "2".into(),
                url,
            ],
            true,
            None,
        )
        .await
        .expect("bwrap spawned");
        assert!(
            allowed.success,
            "host-net bwrap reached loopback probe: stdout={} stderr={}",
            allowed.stdout, allowed.stderr
        );
        assert!(
            acceptor.join().expect("loopback probe thread"),
            "host-net bwrap never connected to the loopback probe"
        );
    }

    #[test]
    fn rejects_unknown_bin() {
        assert!(validate_argv("rm", &["-rf", "/"] as &[&str]).is_err());
    }

    #[test]
    fn rejects_bash_lc() {
        assert!(validate_argv("bash", &["-lc", "echo hi"] as &[&str]).is_err());
        assert!(validate_argv("bash", &["-c", "echo hi"] as &[&str]).is_err());
    }

    #[test]
    fn rejects_python_c() {
        assert!(validate_argv("python3", &["-c", "print(1)"] as &[&str]).is_err());
    }

    #[test]
    fn allows_git_status() {
        assert!(validate_argv("git", &["status", "--porcelain"] as &[&str]).is_ok());
    }

    #[test]
    fn rejects_spoofed_paths() {
        assert!(run("/tmp/nvidia-smi", &[] as &[&str]).is_err());
        assert!(run("./git", &["status"] as &[&str]).is_err());
    }

    #[tokio::test]
    async fn bwrap_ro_workspace_reads_allowed_dir_blocks_writes_and_ssh() {
        let scratch =
            std::env::temp_dir().join(format!("buttersauce_ro_scratch_{}", std::process::id()));
        let desk = std::env::temp_dir().join(format!("buttersauce_ro_desk_{}", std::process::id()));
        if let Err(err) = std::fs::create_dir_all(&scratch) {
            panic!("failed to create scratch dir: {err}");
        }
        if let Err(err) = std::fs::create_dir_all(&desk) {
            panic!("failed to create desk dir: {err}");
        }
        let sample = desk.join("notes.txt");
        let write_ok = std::fs::write(&sample, "desk-alpha-data\n");
        assert!(write_ok.is_ok(), "failed to seed temp desk file");

        let read_res = run_bwrap_ro_workspace_argv(
            &["cat".into(), "notes.txt".into()],
            false,
            &[desk.as_path()],
            &scratch,
            Some(desk.as_path()),
        )
        .await;
        let Ok(read_out) = read_res else {
            panic!("bwrap ro workspace read failed to spawn");
        };
        assert!(
            read_out.success && read_out.stdout.contains("desk-alpha-data"),
            "expected read-only desk file to be readable, stderr={}",
            read_out.stderr
        );

        let write_res = run_bwrap_ro_workspace_argv(
            &[
                "mkdir".into(),
                desk.join("forbidden_sub").display().to_string(),
            ],
            false,
            &[desk.as_path()],
            &scratch,
            Some(desk.as_path()),
        )
        .await;
        let Ok(write_out) = write_res else {
            panic!("bwrap ro workspace write check failed to spawn");
        };
        assert!(
            !write_out.success,
            "bwrap must block writes inside read-only desk bind"
        );

        let home = std::env::var("HOME").unwrap_or_else(|_| "/home/nonexistent".into());
        let ssh_res = run_bwrap_ro_workspace_argv(
            &["cat".into(), format!("{home}/.ssh/id_ed25519")],
            false,
            &[desk.as_path()],
            &scratch,
            Some(desk.as_path()),
        )
        .await;
        let Ok(ssh_out) = ssh_res else {
            panic!("bwrap ro workspace ssh check failed to spawn");
        };
        assert!(
            !ssh_out.success,
            "bwrap must still block ~/.ssh with ro workspace binds"
        );

        // Traversal chdir outside ro_binds must NOT escape into /etc; it falls back to /work.
        let escape_chdir = desk.join("../../../etc");
        let esc_res = run_bwrap_ro_workspace_argv(
            &["cat".into(), "passwd".into()],
            false,
            &[desk.as_path()],
            &scratch,
            Some(escape_chdir.as_path()),
        )
        .await;
        let Ok(esc_out) = esc_res else {
            panic!("bwrap ro workspace escape chdir check failed to spawn");
        };
        assert!(
            !esc_out.success,
            "dotdot chdir escape must not land in /etc; stdout={}",
            esc_out.stdout
        );

        if let Err(err) = std::fs::remove_dir_all(&scratch) {
            eprintln!("cleanup scratch failed: {err}");
        }
        if let Err(err) = std::fs::remove_dir_all(&desk) {
            eprintln!("cleanup desk failed: {err}");
        }
    }

    #[test]
    fn resolve_allowed_bin_accepts_buttersauce_piper() {
        let workspace_piper =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bin/buttersauce-piper");
        if workspace_piper.exists() {
            let path_s = workspace_piper.display().to_string();
            let resolved = resolve_allowed_bin(&path_s);
            assert!(
                resolved.is_ok(),
                "expected buttersauce-piper at {path_s} to be allowlisted, got {resolved:?}"
            );
        } else {
            let by_name = resolve_allowed_bin("buttersauce-piper");
            assert!(
                !matches!(by_name, Err(SandboxError(ref msg)) if msg.contains("not on allowlist")),
                "buttersauce-piper must be present on allowlist even if binary not installed: {by_name:?}"
            );
        }
    }

    #[test]
    fn resolve_allowed_bin_accepts_xdg_open() {
        let res = resolve_allowed_bin("xdg-open");
        if Path::new("/usr/bin/xdg-open").exists() || Path::new("/bin/xdg-open").exists() {
            assert!(
                res.is_ok(),
                "expected xdg-open on PATH to resolve, got {res:?}"
            );
        } else {
            assert!(
                !matches!(res, Err(SandboxError(ref msg)) if msg.contains("not on allowlist")),
                "xdg-open must be allowlisted even when binary is absent: {res:?}"
            );
        }
    }

    #[tokio::test]
    async fn mcp_stdio_bwrap_rejects_shell_c_and_empty_cmd() {
        let empty = spawn_mcp_stdio_bwrap("", &[], &[], None).await;
        assert!(empty.is_err(), "empty MCP command must be rejected");

        let shell_c = spawn_mcp_stdio_bwrap("bash", &["-c".into(), "id".into()], &[], None).await;
        assert!(
            shell_c.is_err(),
            "shell inline -c must be rejected for MCP stdio"
        );
    }

    #[tokio::test]
    async fn bsv_sandbox_rules_block_mutating_subcommands_stdin_and_passphrase_env() {
        // Stdin piping into bsv must always be rejected.
        let stdin_res = run_async_stdin("bsv", &["unlock"], b"secret\n").await;
        assert!(stdin_res.is_err(), "piping stdin to bsv must be forbidden");

        // Mutating/passphrase/approver/list subcommands must be rejected at argv validation.
        if resolve_allowed_bin("bsv").is_ok() {
            for forbidden in [
                "init", "unlock", "lock", "import", "rm", "vault", "approver", "list",
            ] {
                let res = validate_argv("bsv", &[forbidden]);
                assert!(
                    res.is_err(),
                    "bsv subcommand `{forbidden}` must be rejected from IDE"
                );
            }

            // Explicit passphrase env injection must be rejected.
            let env_res = run_async_in_env(
                "bsv",
                &["status", "--json"],
                None,
                &[("BSV_PASSPHRASE", "leaked")],
            )
            .await;
            assert!(
                env_res.is_err(),
                "passing BSV_PASSPHRASE to bsv must be rejected"
            );
        }
    }
}
