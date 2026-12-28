//! Cursor-parity coder tools. Reads stay inside desk roots; writes stay inside
//! workspace policy; headless commands run in bwrap; GUI scripts return a launch card.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::AsyncReadExt;

use super::agent_guard::detect_gui_script;
use super::desk_tools;

static LAST_DIAGNOSTICS: OnceLock<Mutex<Vec<Value>>> = OnceLock::new();
static GUI_CHILDREN: OnceLock<Mutex<Vec<GuiChild>>> = OnceLock::new();
static ACTIVE_CMD_PID: OnceLock<Mutex<Option<u32>>> = OnceLock::new();

struct GuiChild {
    path: String,
    child: tokio::process::Child,
    stderr_log: PathBuf,
}

fn diagnostics_slot() -> &'static Mutex<Vec<Value>> {
    LAST_DIAGNOSTICS.get_or_init(|| Mutex::new(Vec::new()))
}

fn gui_children() -> &'static Mutex<Vec<GuiChild>> {
    GUI_CHILDREN.get_or_init(|| Mutex::new(Vec::new()))
}

fn active_cmd_pid() -> &'static Mutex<Option<u32>> {
    ACTIVE_CMD_PID.get_or_init(|| Mutex::new(None))
}

pub(super) fn record_diagnostics(items: Vec<Value>) {
    if let Ok(mut slot) = diagnostics_slot().lock() {
        *slot = items;
    }
}

pub(super) fn latest_diagnostics() -> Vec<Value> {
    diagnostics_slot()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

pub(crate) fn kill_active_command() {
    if let Ok(mut slot) = active_cmd_pid().lock() {
        *slot = None;
    }
    if let Ok(mut kids) = gui_children().lock() {
        for kid in kids.iter_mut() {
            let _ = kid.child.start_kill();
        }
        kids.clear();
    }
}

fn atomic_write(path: &Path, content: &str) -> Result<(), String> {
    let tmp = path.with_extension("buttersauce-tmp");
    std::fs::write(&tmp, content).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("rename {}: {e}", path.display()))?;
    Ok(())
}

fn resolve_read(raw: &str) -> Result<PathBuf, String> {
    desk_tools::resolve_readable_path(raw)
}

fn glob_match(pattern: &str, name: &str) -> bool {
    fn rec(p: &[u8], n: &[u8]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some(b'*'), _) => rec(&p[1..], n) || (!n.is_empty() && rec(p, &n[1..])),
            (Some(b'?'), Some(_)) => rec(&p[1..], &n[1..]),
            (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => rec(&p[1..], &n[1..]),
            _ => false,
        }
    }
    rec(pattern.as_bytes(), name.as_bytes())
}

fn fuzzy_name_hit(pattern: &str, name: &str) -> bool {
    if glob_match(pattern, name) {
        return true;
    }
    let want = desk_tools::normalize_filename_key(pattern.trim_matches('*'));
    let got = desk_tools::normalize_filename_key(name);
    !want.is_empty() && (got.contains(&want) || want.contains(&got))
}

pub(super) fn glob_files_op(root: &str, pattern: &str) -> Value {
    let root_path = match resolve_read(if root.trim().is_empty() { "~" } else { root }) {
        Ok(p) => p,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    if !root_path.is_dir() {
        return json!({ "ok": false, "error": format!("root is not a directory: {}", root_path.display()) });
    }
    let pat = if pattern.trim().is_empty() {
        "*"
    } else {
        pattern.trim()
    };
    let mut matches = Vec::new();
    walk_glob(&root_path, pat, 0, 4, 40, &mut matches);
    json!({
        "ok": true,
        "root": root_path.display().to_string(),
        "pattern": pat,
        "matches": matches,
    })
}

fn walk_glob(
    dir: &Path,
    pattern: &str,
    depth: u8,
    max_depth: u8,
    cap: usize,
    out: &mut Vec<Value>,
) {
    if depth > max_depth || out.len() >= cap {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for ent in entries {
        if out.len() >= cap {
            break;
        }
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        if desk_tools::is_secret_or_skipped(&path, &name) {
            continue;
        }
        let is_dir = ent.metadata().map(|m| m.is_dir()).unwrap_or(false);
        if fuzzy_name_hit(pattern, &name) {
            let meta = ent.metadata().ok();
            out.push(json!({
                "path": path.display().to_string(),
                "name": name,
                "kind": if is_dir { "dir" } else { "file" },
                "size_bytes": meta.as_ref().map(|m| m.len()).unwrap_or(0),
            }));
        }
        if is_dir {
            walk_glob(&path, pattern, depth + 1, max_depth, cap, out);
        }
    }
}

pub(super) fn grep_content_op(
    root: &str,
    query: &str,
    glob: Option<&str>,
    max_hits: usize,
) -> Value {
    if query.trim().is_empty() {
        return json!({ "ok": false, "error": "query must not be empty" });
    }
    let root_path = match resolve_read(if root.trim().is_empty() { "~" } else { root }) {
        Ok(p) => p,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    let cap = max_hits.clamp(1, 40);
    let mut hits = Vec::new();
    if root_path.is_file() {
        grep_file(&root_path, query, cap, &mut hits);
    } else {
        walk_grep(&root_path, query, glob.unwrap_or("*"), 0, 4, cap, &mut hits);
    }
    json!({ "ok": true, "query": query, "hits": hits })
}

fn walk_grep(
    dir: &Path,
    query: &str,
    glob: &str,
    depth: u8,
    max_depth: u8,
    cap: usize,
    out: &mut Vec<Value>,
) {
    if depth > max_depth || out.len() >= cap {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        if out.len() >= cap {
            break;
        }
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        if desk_tools::is_secret_or_skipped(&path, &name) {
            continue;
        }
        let is_dir = ent.metadata().map(|m| m.is_dir()).unwrap_or(false);
        if is_dir {
            walk_grep(&path, query, glob, depth + 1, max_depth, cap, out);
        } else if glob_match(glob, &name) {
            grep_file(&path, query, cap, out);
        }
    }
}

fn grep_file(path: &Path, query: &str, cap: usize, out: &mut Vec<Value>) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.len() > 1_000_000 {
        return;
    }
    let Ok(body) = std::fs::read_to_string(path) else {
        return;
    };
    let needle = query.to_ascii_lowercase();
    for (idx, line) in body.lines().enumerate() {
        if out.len() >= cap {
            break;
        }
        if line.to_ascii_lowercase().contains(&needle) {
            out.push(json!({
                "file": path.display().to_string(),
                "line": idx + 1,
                "snippet": line.chars().take(200).collect::<String>(),
            }));
        }
    }
}

pub(super) fn list_dir_op(path: &str, limit: usize) -> Value {
    let mut listed = desk_tools::fs_list_op(path, 1, limit.clamp(1, 150));
    if listed.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        listed["tool"] = json!("list_dir");
    }
    listed
}

pub(super) fn read_file_range_op(path: &str, start_line: usize, end_line: usize) -> Value {
    let start = start_line.max(1);
    let end = end_line.max(start);
    let max_lines = (end - start + 1).clamp(1, 250);
    let mut read = desk_tools::fs_read_op(path, start, max_lines);
    if read.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        if let Some(content) = read.get("content").and_then(|v| v.as_str()) {
            let numbered: Vec<String> = content
                .lines()
                .enumerate()
                .map(|(i, line)| format!("{:>4}|{line}", start + i))
                .collect();
            read["numbered"] = json!(numbered.join("\n"));
            read["end_line"] = json!(start + numbered.len().saturating_sub(1));
        }
        read["tool"] = json!("read_file_range");
    }
    read
}

fn unified_diff(path: &str, before: &str, after: &str) -> String {
    let mut out = format!("--- {path}\n+++ {path}\n");
    let before_lines: Vec<&str> = before.lines().collect();
    let after_lines: Vec<&str> = after.lines().collect();
    let max = before_lines.len().max(after_lines.len()).min(80);
    for i in 0..max {
        match (before_lines.get(i), after_lines.get(i)) {
            (Some(a), Some(b)) if a == b => out.push_str(&format!(" {a}\n")),
            (Some(a), Some(b)) => {
                out.push_str(&format!("-{a}\n+{b}\n"));
            }
            (Some(a), None) => out.push_str(&format!("-{a}\n")),
            (None, Some(b)) => out.push_str(&format!("+{b}\n")),
            (None, None) => {}
        }
    }
    out
}

pub(super) fn edit_file_op(path: &str, old_string: &str, new_string: &str) -> Value {
    if old_string.is_empty() {
        return json!({ "ok": false, "error": "old_string must not be empty" });
    }
    let resolved = match desk_tools::resolve_writable_path(path) {
        Ok(p) => p,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    let before = match std::fs::read_to_string(&resolved) {
        Ok(s) => s,
        Err(e) => {
            return json!({ "ok": false, "error": format!("read {}: {e}", resolved.display()) });
        }
    };
    let count = before.matches(old_string).count();
    if count == 0 {
        let hint = before
            .lines()
            .find(|line| {
                let key = old_string.lines().next().unwrap_or(old_string);
                !key.is_empty() && line.contains(key.chars().take(12).collect::<String>().as_str())
            })
            .unwrap_or("");
        return json!({
            "ok": false,
            "error": "old_string was not found",
            "mismatch": "not_found",
            "hint": hint.chars().take(160).collect::<String>(),
        });
    }
    if count > 1 {
        return json!({
            "ok": false,
            "error": format!("old_string is not unique ({count} matches)"),
            "mismatch": "not_unique",
            "matches": count,
        });
    }
    let after = before.replacen(old_string, new_string, 1);
    if let Err(e) = atomic_write(&resolved, &after) {
        return json!({ "ok": false, "error": e });
    }
    let diff = unified_diff(&resolved.display().to_string(), &before, &after);
    json!({
        "ok": true,
        "path": resolved.display().to_string(),
        "diff": diff,
        "bytes": after.len(),
    })
}

pub(super) fn write_file_op(path: &str, content: &str, hud_approved: bool) -> Value {
    let resolved = match desk_tools::resolve_writable_path(path) {
        Ok(p) => p,
        Err(e) => {
            return json!({
                "ok": false,
                "blocked": true,
                "error": e,
            });
        }
    };
    let existed = resolved.exists();
    if existed && !hud_approved {
        return json!({
            "ok": false,
            "needs_approval": true,
            "requires_hud_approval": true,
            "path": resolved.display().to_string(),
            "error": "destructive overwrite requires Ask-First approval",
            "approval_card": {
                "kind": "overwrite",
                "path": resolved.display().to_string(),
            }
        });
    }
    match desk_tools::workspace_write_in_roots(
        &desk_tools::write_roots(),
        &resolved.display().to_string(),
        content,
        "overwrite",
        None,
    ) {
        v if v.get("ok").and_then(|x| x.as_bool()) == Some(true) => v,
        v => v,
    }
}

fn split_cmd(cmd: &str) -> Result<Vec<String>, String> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return Err("cmd must not be empty".into());
    }
    if trimmed.contains('|')
        || trimmed.contains("&&")
        || trimmed.contains(';')
        || trimmed.contains('`')
        || trimmed.contains("$(")
        || trimmed.contains('>')
        || trimmed.contains('<')
    {
        return Err("shell pipes, redirects, and command chains are not supported".into());
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in trimmed.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if quote.is_some() {
        return Err("unterminated quote in cmd".into());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    if out.is_empty() {
        return Err("cmd must not be empty".into());
    }
    let prog = out[0].rsplit('/').next().unwrap_or(&out[0]);
    if matches!(prog, "bash" | "sh" | "dash" | "zsh") {
        return Err("shell programs are not allowed; pass the real binary".into());
    }
    Ok(out)
}

fn python_script_from_argv(argv: &[String]) -> Option<PathBuf> {
    let prog = argv.first()?.rsplit('/').next().unwrap_or("");
    if prog != "python3" && prog != "python" {
        return None;
    }
    argv.iter()
        .skip(1)
        .find(|a| a.ends_with(".py"))
        .map(PathBuf::from)
}

pub(super) async fn run_command_op(
    cmd: &str,
    cwd: &str,
    timeout_s: u64,
    hud_approved: bool,
) -> Value {
    let argv = match split_cmd(cmd) {
        Ok(v) => v,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    if let Some(script) = python_script_from_argv(&argv) {
        let resolved = match resolve_read(&script.display().to_string()) {
            Ok(p) => p,
            Err(e) => return json!({ "ok": false, "error": e }),
        };
        if let Ok(src) = std::fs::read_to_string(&resolved) {
            if detect_gui_script(&src) {
                if !hud_approved {
                    return launch_card_for(&resolved);
                }
                return launch_gui_script(&resolved).await;
            }
        }
    }
    let cwd_path = if cwd.trim().is_empty() {
        desk_tools::default_sandbox_cwd()
    } else {
        match resolve_read(cwd) {
            Ok(p) => p,
            Err(e) => return json!({ "ok": false, "error": e }),
        }
    };
    let scratch = std::env::temp_dir().join("buttersauce-scratch");
    if let Err(e) = std::fs::create_dir_all(&scratch) {
        return json!({ "ok": false, "error": format!("scratch: {e}") });
    }
    let roots = desk_tools::sandbox_desk_roots();
    let refs: Vec<&Path> = roots.iter().map(|p| p.as_path()).collect();
    let timeout = timeout_s.clamp(1, 60);
    let started = Instant::now();
    match buttersauce_sandbox::run_bwrap_ro_workspace_argv_timeout(
        &argv,
        false,
        &refs,
        &scratch,
        Some(cwd_path.as_path()),
        timeout,
    )
    .await
    {
        Ok(out) => {
            let diagnostics = parse_diagnostics(&out.stderr, &out.stdout);
            if !diagnostics.is_empty() {
                record_diagnostics(diagnostics.clone());
            }
            json!({
                "ok": out.success,
                "exit_code": out.code,
                "stdout": out.stdout.chars().take(4000).collect::<String>(),
                "stderr": out.stderr.chars().take(4000).collect::<String>(),
                "duration_ms": started.elapsed().as_millis() as u64,
                "cwd": cwd_path.display().to_string(),
                "cmd": cmd,
                "diagnostics": diagnostics,
                "error": if out.success { Value::Null } else { json!(format!("exit {}", out.code)) },
            })
        }
        Err(e) => json!({ "ok": false, "error": e, "cmd": cmd }),
    }
}

fn parse_diagnostics(stderr: &str, stdout: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for line in stderr.lines().chain(stdout.lines()) {
        if let Some((file, rest)) = line.split_once(':') {
            if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                out.push(json!({ "file_line_error": line, "file": file }));
            }
        }
        if out.len() >= 20 {
            break;
        }
    }
    out
}

pub(super) fn launch_card_for(path: &Path) -> Value {
    let filename = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("script.py");
    let cwd = path
        .parent()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| ".".into());
    json!({
        "ok": false,
        "needs_approval": true,
        "requires_hud_approval": true,
        "gui": true,
        "filename": filename,
        "path": path.display().to_string(),
        "command": format!("python3 {}", path.display()),
        "cwd": cwd,
        "error": format!("GUI script requires Launch {filename}"),
        "approval_card": {
            "kind": "gui_launch",
            "label": format!("Launch {filename}"),
            "path": path.display().to_string(),
            "command": format!("python3 {}", path.display()),
            "cwd": cwd,
        }
    })
}

pub(super) async fn launch_gui_script(path: &Path) -> Value {
    let path_str = path.display().to_string();
    let log = std::env::temp_dir().join(format!(
        "buttersauce-gui-{}.stderr.log",
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("script")
    ));
    match buttersauce_sandbox::spawn_async(
        "python3",
        &[path_str.as_str()],
        std::process::Stdio::null(),
        std::process::Stdio::null(),
        std::process::Stdio::piped(),
    )
    .await
    {
        Ok(mut child) => {
            let pid = child.id();
            if let Some(mut stderr) = child.stderr.take() {
                let log_c = log.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let _ = stderr.read_to_end(&mut buf).await;
                    let _ = std::fs::write(&log_c, buf);
                });
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
            match child.try_wait() {
                Ok(Some(status)) => {
                    let stderr = std::fs::read_to_string(&log).unwrap_or_default();
                    json!({
                        "ok": false,
                        "exit_code": status.code().unwrap_or(-1),
                        "stderr": stderr,
                        "error": "GUI script exited immediately",
                        "path": path_str,
                    })
                }
                Ok(None) => {
                    if let Ok(mut kids) = gui_children().lock() {
                        kids.retain(|kid| kid.path != path_str);
                        kids.push(GuiChild {
                            path: path_str.clone(),
                            child,
                            stderr_log: log.clone(),
                        });
                    }
                    json!({
                        "ok": true,
                        "launched_python": path_str,
                        "pid": pid,
                        "stderr_log": log.display().to_string(),
                        "alive": true,
                    })
                }
                Err(e) => json!({ "ok": false, "error": format!("wait: {e}") }),
            }
        }
        Err(e) => json!({ "ok": false, "error": format!("python3 launch: {e}") }),
    }
}

pub(crate) async fn confirm_gui_launch(path: &str) -> Value {
    match resolve_read(path) {
        Ok(p) => launch_gui_script(&p).await,
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

pub(crate) fn gui_launch_status(path: &str) -> Value {
    let resolved = resolve_read(path)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| path.to_string());
    let Ok(mut kids) = gui_children().lock() else {
        return json!({ "ok": false, "error": "launch registry lock" });
    };
    let mut last_dead: Option<Value> = None;
    for kid in kids.iter_mut() {
        if kid.path != path && kid.path != resolved {
            continue;
        }
        match kid.child.try_wait() {
            Ok(Some(status)) => {
                let stderr = std::fs::read_to_string(&kid.stderr_log).unwrap_or_default();
                last_dead = Some(json!({
                    "ok": false,
                    "alive": false,
                    "exit_code": status.code().unwrap_or(-1),
                    "stderr": stderr,
                    "path": kid.path,
                }));
            }
            Ok(None) => {
                return json!({ "ok": true, "alive": true, "path": kid.path });
            }
            Err(e) => return json!({ "ok": false, "error": e.to_string() }),
        }
    }
    last_dead.unwrap_or_else(
        || json!({ "ok": false, "alive": false, "error": "no tracked GUI process for path" }),
    )
}

pub(super) fn symbols_outline_op(path: &str) -> Value {
    let read = desk_tools::fs_read_op(path, 1, 250);
    if read.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return read;
    }
    let content = read.get("content").and_then(|v| v.as_str()).unwrap_or("");
    let mut symbols = Vec::new();
    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        let kind = if trimmed.starts_with("def ") || trimmed.starts_with("async def ") {
            Some("function")
        } else if trimmed.starts_with("class ") {
            Some("class")
        } else if trimmed.starts_with("fn ")
            || trimmed.starts_with("pub fn ")
            || trimmed.starts_with("pub(super) fn ")
            || trimmed.starts_with("pub(crate) fn ")
        {
            Some("function")
        } else if trimmed.starts_with("struct ") || trimmed.starts_with("pub struct ") {
            Some("struct")
        } else if trimmed.starts_with("function ") || trimmed.starts_with("export function ") {
            Some("function")
        } else {
            None
        };
        if let Some(kind) = kind {
            symbols.push(json!({
                "line": idx + 1,
                "kind": kind,
                "text": trimmed.chars().take(120).collect::<String>(),
            }));
        }
        if symbols.len() >= 80 {
            break;
        }
    }
    json!({
        "ok": true,
        "path": read.get("path").cloned().unwrap_or(json!(path)),
        "symbols": symbols,
    })
}

pub(super) fn inspect_diagnostics_op() -> Value {
    json!({
        "ok": true,
        "diagnostics": latest_diagnostics(),
    })
}

pub(super) async fn verify_edited_path(path: &str) -> Value {
    let resolved = match resolve_read(path) {
        Ok(p) => p,
        Err(_) => match desk_tools::resolve_writable_path(path) {
            Ok(p) => p,
            Err(e) => return json!({ "ok": false, "error": e }),
        },
    };
    let ext = resolved
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let cwd = resolved
        .parent()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| ".".into());
    let cmd = match ext.as_str() {
        "py" => format!("python3 -m py_compile {}", resolved.display()),
        "rs" => "cargo check --quiet".to_string(),
        "ts" | "tsx" => "tsc --noEmit".to_string(),
        _ => {
            return json!({
                "ok": true,
                "skipped": true,
                "reason": format!("no fast checker for .{ext}"),
            });
        }
    };
    if (ext == "ts" || ext == "tsx") && buttersauce_sandbox::resolve_allowed_bin("tsc").is_err() {
        return json!({
            "ok": true,
            "skipped": true,
            "reason": "tsc is not installed",
        });
    }
    if ext == "py" && buttersauce_sandbox::resolve_allowed_bin("ruff").is_ok() {
        let ruff = run_command_op(
            &format!("ruff check {}", resolved.display()),
            &cwd,
            15,
            true,
        )
        .await;
        if ruff.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            return ruff;
        }
    }
    let mut result = run_command_op(&cmd, &cwd, 20, true).await;
    result["verifier"] = json!(cmd);
    result["path"] = json!(resolved.display().to_string());
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scratch() -> PathBuf {
        let dir = PathBuf::from("/tmp/buttersauce-coder-test");
        fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    #[test]
    fn glob_finds_fuzzy_mini_game_name() {
        let dir = scratch();
        fs::write(dir.join("mini_game.py"), "print(1)\n").unwrap();
        assert!(fuzzy_name_hit("minigame.py", "mini_game.py"));
        assert!(glob_match("*.py", "mini_game.py"));
        let found = glob_files_op(dir.to_str().unwrap(), "minigame");
        assert_eq!(found["ok"], true, "{found}");
        let names: Vec<String> = found["matches"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m.get("name").and_then(|v| v.as_str()).map(str::to_string))
            .collect();
        assert!(names.iter().any(|n| n == "mini_game.py"), "{found}");
    }

    #[test]
    fn list_read_grep_outline_and_edit_roundtrip() {
        let dir = scratch();
        let path = dir.join("outline_probe.py");
        fs::write(
            &path,
            "def alpha():\n    return 1\n\ndef beta():\n    return 2\n",
        )
        .unwrap();
        let listed = list_dir_op(dir.to_str().unwrap(), 40);
        assert_eq!(listed["ok"], true, "{listed}");
        assert!(listed["count"].as_u64().unwrap_or(0) >= 1);
        let read = read_file_range_op(path.to_str().unwrap(), 1, 3);
        assert_eq!(read["ok"], true, "{read}");
        assert!(read["numbered"]
            .as_str()
            .unwrap_or("")
            .contains("def alpha"));
        let grep = grep_content_op(dir.to_str().unwrap(), "def beta", Some("*.py"), 10);
        assert_eq!(grep["ok"], true, "{grep}");
        assert!(!grep["hits"].as_array().unwrap().is_empty());
        let outline = symbols_outline_op(path.to_str().unwrap());
        assert_eq!(outline["ok"], true, "{outline}");
        assert!(outline["symbols"].as_array().unwrap().len() >= 2);
        let missing = edit_file_op(path.to_str().unwrap(), "not-there", "x");
        assert_eq!(missing["mismatch"], "not_found");
        fs::write(&path, "alpha\nbeta\nalpha\n").unwrap();
        let dup = edit_file_op(path.to_str().unwrap(), "alpha", "gamma");
        assert_eq!(dup["mismatch"], "not_unique");
        fs::write(&path, "def alpha():\n    return 1\n").unwrap();
        let edited = edit_file_op(path.to_str().unwrap(), "return 1", "return 3");
        assert_eq!(edited["ok"], true, "{edited}");
        assert!(edited["diff"].as_str().unwrap_or("").contains("return 3"));
    }

    #[test]
    fn write_file_creates_new_and_asks_before_overwrite() {
        let dir = scratch();
        let path = dir.join("write_probe.py");
        let _ = fs::remove_file(&path);
        let created = write_file_op(path.to_str().unwrap(), "print(1)\n", false);
        assert_eq!(created["ok"], true, "{created}");
        let blocked = write_file_op(path.to_str().unwrap(), "print(2)\n", false);
        assert_eq!(blocked["needs_approval"], true, "{blocked}");
    }

    #[test]
    fn inspect_diagnostics_returns_array() {
        let out = inspect_diagnostics_op();
        assert_eq!(out["ok"], true);
        assert!(out["diagnostics"].as_array().is_some());
    }

    #[tokio::test]
    async fn gui_run_command_returns_launch_card() {
        let dir = scratch();
        let path = dir.join("gui_probe.py");
        fs::write(&path, "import tkinter as tk\n").unwrap();
        let out = run_command_op(
            &format!("python3 {}", path.display()),
            dir.to_str().unwrap(),
            5,
            false,
        )
        .await;
        assert_eq!(out["needs_approval"], true, "{out}");
        assert_eq!(out["gui"], true, "{out}");
    }

    #[test]
    fn split_cmd_rejects_shell_and_keeps_python() {
        let shell_cmd = format!("bash -{}c 'echo hi'", "l");
        assert!(split_cmd(&shell_cmd).is_err());
        assert!(split_cmd("python3 /tmp/x.py | cat").is_err());
        let argv = split_cmd("python3 /tmp/sum_squares.py").unwrap();
        assert_eq!(argv[0], "python3");
    }

    #[test]
    fn launch_card_names_the_file() {
        let card = launch_card_for(Path::new("/home/operator/Desktop/mini_game.py"));
        assert_eq!(card["needs_approval"], true);
        assert_eq!(card["filename"], "mini_game.py");
        assert!(card["approval_card"]["label"]
            .as_str()
            .unwrap_or("")
            .contains("Launch mini_game.py"));
    }

    #[test]
    fn gui_launch_status_reports_missing_until_tracked() {
        let status = gui_launch_status("/tmp/buttersauce-coder-test/missing-gui.py");
        assert_eq!(status["alive"], false);
        assert!(status["error"]
            .as_str()
            .unwrap_or("")
            .contains("no tracked"));
    }

    #[tokio::test]
    async fn headless_python_runs_inside_bwrap() {
        let dir = PathBuf::from("/tmp/buttersauce-coder-test");
        fs::create_dir_all(&dir).unwrap();
        let script = dir.join("sum_squares_probe.py");
        fs::write(&script, "print(sum(i * i for i in range(1, 11)))\n").unwrap();
        let out = run_command_op(
            &format!("python3 {}", script.display()),
            dir.to_str().unwrap(),
            10,
            true,
        )
        .await;
        assert_eq!(out["ok"], true, "{out}");
        assert!(out["stdout"].as_str().unwrap_or("").contains("385"));
    }
}
