use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub(super) fn sandbox_desk_roots() -> Vec<PathBuf> {
    let home = crate::config::default_home_dir();
    let repo = crate::config::default_repo_dir();
    let prof = crate::profile::load_profile();
    let user = std::env::var("USER").unwrap_or_else(|_| "operator".into());
    let mut roots = vec![
        home.clone(),
        repo,
        home.join("Desktop"),
        home.join("Documents"),
        PathBuf::from(format!("/media/{user}")),
        PathBuf::from(format!("/run/media/{user}")),
        PathBuf::from("/mnt"),
    ];
    for ws in prof.workspaces {
        let p = PathBuf::from(ws.trim());
        if !ws.trim().is_empty() && !roots.contains(&p) {
            roots.push(p);
        }
    }
    roots.retain(|p| p.exists());
    let coder = coder_scratch_dir();
    if coder.exists() && !roots.contains(&coder) {
        roots.push(coder);
    }
    roots
}

pub(super) fn coder_scratch_dir() -> PathBuf {
    PathBuf::from("/tmp/buttersauce-coder-test")
}

fn ensure_coder_scratch() -> PathBuf {
    let dir = coder_scratch_dir();
    if let Err(err) = std::fs::create_dir_all(&dir) {
        tracing::warn!(path = %dir.display(), %err, "failed creating coder scratch dir");
    }
    dir
}

fn allowed_read_roots() -> Vec<PathBuf> {
    let mut roots = sandbox_desk_roots();
    roots.extend(usb_media_roots());
    roots
}

fn expand_home_prefix(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    let home = crate::config::default_home_dir();
    if trimmed.is_empty() || trimmed == "~" {
        return home;
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return home.join(rest);
    }
    let p = PathBuf::from(trimmed);
    if p.is_absolute() {
        p
    } else {
        default_sandbox_cwd().join(p)
    }
}

pub(super) fn fs_list_op(raw_path: &str, depth: u8, limit: usize) -> Value {
    let roots = allowed_read_roots();
    let target = expand_home_prefix(raw_path);
    let canon = match std::fs::canonicalize(&target) {
        Ok(p) => p,
        Err(e) => {
            return json!({
                "ok": false,
                "error": format!("cannot access {}: {e}", target.display())
            });
        }
    };
    if !roots.iter().any(|r| canon.starts_with(r)) || is_forbidden_secret_path(&canon) {
        return json!({
            "ok": false,
            "error": format!("path outside permitted read roots or protected: {}", canon.display())
        });
    }
    let max_depth = depth.clamp(1, 3);
    let cap = limit.clamp(1, 150);
    let mut entries = Vec::new();
    collect_fs_entries(&canon, 1, max_depth, cap, &mut entries);
    json!({
        "ok": true,
        "path": canon.display().to_string(),
        "count": entries.len(),
        "entries": entries,
    })
}

fn collect_fs_entries(dir: &Path, cur_depth: u8, max_depth: u8, cap: usize, out: &mut Vec<Value>) {
    if cur_depth > max_depth || out.len() >= cap {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut list: Vec<_> = rd.flatten().collect();
    list.sort_by_key(|e| e.file_name());
    for ent in list {
        if out.len() >= cap {
            break;
        }
        let name = ent.file_name().to_string_lossy().to_string();
        let path = ent.path();
        if is_forbidden_secret_path(&path)
            || matches!(name.as_str(), ".git" | "node_modules" | "target" | ".venv")
        {
            continue;
        }
        let meta = ent.metadata().ok();
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let mtime_epoch = meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        out.push(json!({
            "path": path.display().to_string(),
            "name": name,
            "kind": if is_dir { "dir" } else { "file" },
            "size_bytes": size,
            "mtime_epoch": mtime_epoch,
        }));
        if is_dir && cur_depth < max_depth {
            collect_fs_entries(&path, cur_depth + 1, max_depth, cap, out);
        }
    }
}

pub(super) fn fs_read_op(raw_path: &str, start_line: usize, max_lines: usize) -> Value {
    let roots = allowed_read_roots();
    let target = expand_home_prefix(raw_path);
    let canon = match std::fs::canonicalize(&target) {
        Ok(p) => p,
        Err(e) => match fuzzy_resolve_in_parent(&target, &roots) {
            Some(matched) => matched,
            None => {
                return json!({
                    "ok": false,
                    "error": format!("cannot read {}: {e}", target.display())
                });
            }
        },
    };
    if !roots.iter().any(|r| canon.starts_with(r)) || is_forbidden_secret_path(&canon) {
        return json!({
            "ok": false,
            "error": format!("path outside permitted read roots or protected: {}", canon.display())
        });
    }
    let body = match std::fs::read_to_string(&canon) {
        Ok(s) => s,
        Err(e) => {
            return json!({
                "ok": false,
                "error": format!("read {}: {e}", canon.display())
            });
        }
    };
    let start = start_line.saturating_sub(1);
    let limit = max_lines.clamp(1, 250);
    let total_lines = body.lines().count();
    let slice: Vec<&str> = body.lines().skip(start).take(limit).collect();
    json!({
        "ok": true,
        "path": canon.display().to_string(),
        "total_lines": total_lines,
        "start_line": start + 1,
        "content": slice.join("\n"),
    })
}

pub(super) fn fs_recent_op(raw_path: &str, limit: usize) -> Value {
    let prof = crate::profile::load_profile();
    let roots_to_scan: Vec<PathBuf> = if raw_path.trim().is_empty() {
        prof.workspaces
            .iter()
            .map(|w| PathBuf::from(w.trim()))
            .filter(|p| p.is_dir())
            .collect()
    } else {
        let p = expand_home_prefix(raw_path);
        match std::fs::canonicalize(&p) {
            Ok(c)
                if allowed_read_roots().iter().any(|r| c.starts_with(r))
                    && !is_forbidden_secret_path(&c) =>
            {
                vec![c]
            }
            Ok(c) => {
                return json!({
                    "ok": false,
                    "error": format!("path outside permitted read roots: {}", c.display())
                });
            }
            Err(e) => {
                return json!({
                    "ok": false,
                    "error": format!("cannot access {}: {e}", p.display())
                });
            }
        }
    };
    let mut hits: Vec<(u64, String, String, u64)> = Vec::new();
    for root in &roots_to_scan {
        collect_recent_files(root, root, 0, 5, &mut hits);
    }
    hits.sort_by_key(|a| std::cmp::Reverse(a.0));
    hits.truncate(limit.clamp(1, 30));
    let items: Vec<Value> = hits
        .into_iter()
        .map(|(mtime, ws, path, size)| {
            json!({
                "workspace": ws,
                "path": path,
                "size_bytes": size,
                "mtime_epoch": mtime,
            })
        })
        .collect();
    json!({
        "ok": true,
        "workspaces_scanned": roots_to_scan.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "most_recent": items,
    })
}

fn collect_recent_files(
    root: &Path,
    dir: &Path,
    depth: u8,
    max_depth: u8,
    out: &mut Vec<(u64, String, String, u64)>,
) {
    if depth > max_depth || out.len() >= 2_500 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        let path = ent.path();
        if is_forbidden_secret_path(&path)
            || matches!(
                name.as_str(),
                ".git" | "node_modules" | "target" | ".venv" | "dist" | "build"
            )
        {
            continue;
        }
        let Ok(meta) = ent.metadata() else {
            continue;
        };
        if meta.is_dir() {
            collect_recent_files(root, &path, depth + 1, max_depth, out);
        } else if meta.is_file() {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            out.push((
                mtime,
                root.display().to_string(),
                path.display().to_string(),
                meta.len(),
            ));
        }
    }
}

pub(super) fn default_sandbox_cwd() -> PathBuf {
    crate::config::default_repo_dir()
}

pub(super) fn usb_media_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let user = std::env::var("USER").unwrap_or_else(|_| "operator".into());
    for base in [
        format!("/media/{user}"),
        format!("/run/media/{user}"),
        "/media".to_string(),
        "/mnt".to_string(),
    ] {
        let bp = Path::new(&base);
        if let Ok(rd) = std::fs::read_dir(bp) {
            for ent in rd.flatten() {
                let p = ent.path();
                if !p.is_dir() {
                    continue;
                }
                let name = ent.file_name().to_string_lossy().to_string();
                if matches!(name.as_str(), "root" | "temp_home" | "windows-equivalence") {
                    continue;
                }
                if let Ok(canon) = std::fs::canonicalize(&p) {
                    if !roots.contains(&canon) {
                        roots.push(canon);
                    }
                }
            }
        }
    }
    roots
}

fn collect_usb_files(dir: &Path, depth: u8, out: &mut Vec<Value>) {
    if depth > 4 || out.len() >= 120 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        if out.len() >= 120 {
            break;
        }
        let name = ent.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name.eq_ignore_ascii_case("System Volume Information") {
            continue;
        }
        let path = ent.path();
        if path.is_dir() {
            collect_usb_files(&path, depth + 1, out);
        } else if path.is_file() {
            let size = ent.metadata().map(|m| m.len()).unwrap_or(0);
            out.push(json!({
                "path": path.display().to_string(),
                "name": name,
                "size_bytes": size,
            }));
        }
    }
}

pub(super) fn usb_media_op(action: &str, target_path: &str) -> Value {
    let roots = usb_media_roots();
    if roots.is_empty() {
        return json!({
            "ok": false,
            "error": "No removable/USB volumes found under /media, /run/media, or /mnt",
            "roots": []
        });
    }
    let mut files = Vec::new();
    for root in &roots {
        collect_usb_files(root, 0, &mut files);
    }
    let want_read = action.eq_ignore_ascii_case("read") || !target_path.trim().is_empty();
    if !want_read {
        return json!({
            "ok": true,
            "mounts": roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
            "files": files,
        });
    }
    let needle = target_path.trim();
    let needle_low = needle.to_ascii_lowercase();
    let candidate = Path::new(needle);
    let resolved = if candidate.is_absolute() && candidate.exists() {
        std::fs::canonicalize(candidate).ok()
    } else {
        files.iter().find_map(|f| {
            let p_str = f.get("path")?.as_str()?;
            let name_str = f.get("name")?.as_str()?;
            if name_str.eq_ignore_ascii_case(needle)
                || p_str.to_ascii_lowercase().contains(&needle_low)
            {
                std::fs::canonicalize(p_str).ok()
            } else {
                None
            }
        })
    };
    let Some(canon) = resolved else {
        return json!({
            "ok": false,
            "error": format!("No matching USB file for '{needle}'"),
            "available_files": files,
        });
    };
    if !roots.iter().any(|r| canon.starts_with(r)) {
        return json!({
            "ok": false,
            "error": "Rejected: path resolves outside mounted external media roots"
        });
    }
    match std::fs::read(&canon) {
        Ok(bytes) => {
            let content = String::from_utf8_lossy(&bytes)
                .chars()
                .take(12_000)
                .collect::<String>();
            json!({
                "ok": true,
                "path": canon.display().to_string(),
                "size_bytes": bytes.len(),
                "content": content,
            })
        }
        Err(e) => json!({ "ok": false, "error": format!("read {}: {e}", canon.display()) }),
    }
}

pub(super) fn save_notepad_note(raw_title: &str, content: &str) -> Result<PathBuf, String> {
    let dir = crate::config::default_home_dir().join("Documents/buttersauce-notes");
    save_notepad_note_to(&dir, raw_title, content)
}

pub(super) fn save_notepad_note_to(
    dir: &Path,
    raw_title: &str,
    content: &str,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("create_dir_all {}: {e}", dir.display()))?;
    let mut slug: String = raw_title
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    while slug.contains("__") {
        slug = slug.replace("__", "_");
    }
    let slug = slug.trim_matches('_');
    let base = if slug.is_empty() { "note" } else { slug };
    let ts = jiff::Zoned::now().strftime("%Y%m%d_%H%M%S");
    let path = dir.join(format!("{base}_{ts}.txt"));
    std::fs::write(&path, content).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path)
}

fn allowed_write_roots() -> Vec<PathBuf> {
    let mut roots = vec![
        crate::config::default_repo_dir(),
        crate::config::default_home_dir().join("Documents/buttersauce-notes"),
    ];
    for ws in crate::profile::load_profile().workspaces {
        let p = PathBuf::from(ws.trim());
        if !ws.trim().is_empty() && !roots.contains(&p) {
            roots.push(p);
        }
    }
    let coder = ensure_coder_scratch();
    if !roots.contains(&coder) {
        roots.push(coder);
    }
    roots
        .into_iter()
        .filter_map(|p| {
            if p.exists() {
                std::fs::canonicalize(&p).ok()
            } else {
                None
            }
        })
        .collect()
}

pub(super) fn write_roots() -> Vec<PathBuf> {
    allowed_write_roots()
}

pub(super) fn is_secret_or_skipped(path: &Path, name: &str) -> bool {
    is_forbidden_secret_path(path) || matches!(name, ".git" | "node_modules" | "target" | ".venv")
}

pub(super) fn resolve_readable_path(raw: &str) -> Result<PathBuf, String> {
    let roots = allowed_read_roots();
    let target = expand_home_prefix(raw);
    match std::fs::canonicalize(&target) {
        Ok(canon) => {
            if roots.iter().any(|r| canon.starts_with(r)) && !is_forbidden_secret_path(&canon) {
                Ok(canon)
            } else {
                Err(format!(
                    "path outside permitted read roots or protected: {}",
                    canon.display()
                ))
            }
        }
        Err(e) => fuzzy_resolve_in_parent(&target, &roots)
            .ok_or_else(|| format!("cannot access {}: {e}", target.display())),
    }
}

pub(super) fn resolve_writable_path(raw: &str) -> Result<PathBuf, String> {
    let roots = allowed_write_roots();
    let expanded = expand_tilde_and_shortcut(raw);
    resolve_under_allowed_roots(&expanded, &roots)
}

fn resolve_under_allowed_roots(raw_path: &str, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("path must not be empty".into());
    }
    let p = PathBuf::from(trimmed);
    let abs = if p.is_absolute() {
        p
    } else {
        crate::config::default_repo_dir().join(p)
    };
    let mut normalized = PathBuf::new();
    for comp in abs.components() {
        match comp {
            std::path::Component::ParentDir => {
                if !normalized.pop() {
                    return Err("path traversal outside workspace is not allowed".into());
                }
            }
            std::path::Component::CurDir => {}
            other => normalized.push(other.as_os_str()),
        }
    }
    let canon_check = if normalized.exists() {
        std::fs::canonicalize(&normalized).map_err(|e| format!("canonicalize: {e}"))?
    } else {
        let mut cur = normalized.as_path();
        let mut tail = Vec::new();
        while !cur.exists() {
            if let Some(name) = cur.file_name() {
                tail.push(name.to_os_string());
            }
            cur = match cur.parent() {
                Some(parent) => parent,
                None => return Err("cannot resolve workspace parent directory".into()),
            };
        }
        let mut base =
            std::fs::canonicalize(cur).map_err(|e| format!("canonicalize parent: {e}"))?;
        for seg in tail.into_iter().rev() {
            base.push(seg);
        }
        base
    };
    if !roots.iter().any(|r| canon_check.starts_with(r)) {
        return Err(format!(
            "rejected path outside configured workspaces: {}",
            canon_check.display()
        ));
    }
    Ok(canon_check)
}

fn is_forbidden_secret_path(path: &Path) -> bool {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    fname == ".env"
        || fname.starts_with(".env.")
        || lower.contains("/.git/")
        || lower.ends_with("/.git")
        || lower.contains("/.ssh/")
        || lower.ends_with("/.ssh")
        || lower.contains("/.gnupg/")
        || lower.ends_with("/.gnupg")
        || fname == "id_rsa"
        || fname == "id_ed25519"
        || fname == "buttersauce.env"
}

pub(super) fn workspace_write_in_roots(
    roots: &[PathBuf],
    raw_path: &str,
    content: &str,
    mode: &str,
    search: Option<&str>,
) -> Value {
    let resolved = match resolve_under_allowed_roots(raw_path, roots) {
        Ok(p) => p,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    if is_forbidden_secret_path(&resolved) {
        return json!({
            "ok": false,
            "error": "rejected protected credential/git path"
        });
    }
    if let Some(parent) = resolved.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            return json!({ "ok": false, "error": format!("mkdir {}: {e}", parent.display()) });
        }
    }
    let clean_mode = mode.trim().to_ascii_lowercase();
    let final_body = match clean_mode.as_str() {
        "append" => {
            let existing = match std::fs::read_to_string(&resolved) {
                Ok(s) => s,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(e) => return json!({ "ok": false, "error": format!("read for append: {e}") }),
            };
            format!("{existing}{content}")
        }
        "replace" => {
            let Some(needle) = search.filter(|s| !s.is_empty()) else {
                return json!({
                    "ok": false,
                    "error": "mode='replace' requires a non-empty 'search' string"
                });
            };
            let existing = match std::fs::read_to_string(&resolved) {
                Ok(s) => s,
                Err(e) => return json!({ "ok": false, "error": format!("read for replace: {e}") }),
            };
            if !existing.contains(needle) {
                return json!({
                    "ok": false,
                    "error": "exact 'search' snippet was not found in target file"
                });
            }
            existing.replacen(needle, content, 1)
        }
        _ => content.to_string(),
    };
    if let Err(e) = std::fs::write(&resolved, &final_body) {
        return json!({ "ok": false, "error": format!("write {}: {e}", resolved.display()) });
    }
    json!({
        "ok": true,
        "path": resolved.display().to_string(),
        "bytes": final_body.len(),
        "mode": if clean_mode.is_empty() { "overwrite" } else { clean_mode.as_str() },
    })
}

pub(super) fn workspace_write_op(
    raw_path: &str,
    content: &str,
    mode: &str,
    search: Option<&str>,
) -> Value {
    let roots = allowed_write_roots();
    workspace_write_in_roots(&roots, raw_path, content, mode, search)
}

fn safe_user_desktop_roots() -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        let h = std::path::PathBuf::from(home.trim());
        if h.is_dir() {
            for sub in [
                "Desktop",
                "Downloads",
                "Documents",
                "Pictures",
                "Music",
                "Videos",
            ] {
                let p = h.join(sub);
                if p.exists() {
                    out.push(p);
                }
            }
        }
    }
    out
}

fn expand_tilde_and_shortcut(raw: &str) -> String {
    let trimmed = raw.trim();
    let Ok(home) = std::env::var("HOME") else {
        return trimmed.to_string();
    };
    let home = home.trim().trim_end_matches('/');
    if trimmed == "~" {
        return home.to_string();
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return format!("{home}/{rest}");
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "desktop" => format!("{home}/Desktop"),
        "downloads" => format!("{home}/Downloads"),
        "documents" => format!("{home}/Documents"),
        "pictures" | "photos" => format!("{home}/Pictures"),
        "music" => format!("{home}/Music"),
        "videos" => format!("{home}/Videos"),
        _ => trimmed.to_string(),
    }
}

pub(super) fn normalize_filename_key(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// When an exact path inside an allowed root does not exist, search its existing parent
/// directory for a unique normalized filename match (ignoring case, `_`, `-`, spaces,
/// and optional extension when omitted). Strictly stays inside `roots`.
pub(super) fn fuzzy_resolve_in_parent(missing: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    let parent = missing.parent()?;
    if !parent.is_dir() {
        return None;
    }
    let canon_parent = std::fs::canonicalize(parent).ok()?;
    if !roots.iter().any(|r| canon_parent.starts_with(r)) || is_forbidden_secret_path(&canon_parent)
    {
        return None;
    }
    let want_name = missing.file_name()?.to_str()?;
    let want_full = normalize_filename_key(want_name);
    let want_stem = missing
        .file_stem()
        .and_then(|s| s.to_str())
        .map(normalize_filename_key)
        .unwrap_or_default();
    let want_ext = missing
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());
    if want_full.is_empty() {
        return None;
    }
    let entries: Vec<PathBuf> = std::fs::read_dir(&canon_parent)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| !is_forbidden_secret_path(p))
        .collect();

    let full_hits: Vec<PathBuf> = entries
        .iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(normalize_filename_key)
                .is_some_and(|k| k == want_full)
        })
        .cloned()
        .collect();
    if full_hits.len() == 1 {
        return full_hits.into_iter().next();
    }

    if !want_stem.is_empty() {
        let stem_hits: Vec<PathBuf> = entries
            .iter()
            .filter(|p| {
                let ext_ok = match &want_ext {
                    Some(we) => p
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case(we)),
                    None => true,
                };
                ext_ok
                    && p.file_stem()
                        .and_then(|s| s.to_str())
                        .map(normalize_filename_key)
                        .is_some_and(|k| k == want_stem)
            })
            .cloned()
            .collect();
        if stem_hits.len() == 1 {
            return stem_hits.into_iter().next();
        }
    }
    None
}

pub(super) async fn desktop_open_op(target: &str) -> Value {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return json!({ "ok": false, "error": "desktop_open requires a URL or folder/workspace path" });
    }
    let resolved_target = if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        trimmed.to_string()
    } else if trimmed.contains("://") {
        return json!({
            "ok": false,
            "error": "only http(s) URLs or configured workspace/user folders may be opened"
        });
    } else {
        let expanded = expand_tilde_and_shortcut(trimmed);
        let lower_exp = expanded.to_ascii_lowercase();
        for forbidden in [
            "/.ssh",
            "/.gnupg",
            "/.aws",
            "/.config/buttersauce",
            "/.config/aiden",
        ] {
            if lower_exp.contains(forbidden) {
                return json!({ "ok": false, "error": format!("refused opening sensitive path: {expanded}") });
            }
        }
        let mut roots = allowed_write_roots();
        roots.extend(usb_media_roots());
        roots.extend(safe_user_desktop_roots());
        match resolve_under_allowed_roots(&expanded, &roots) {
            Ok(p) if p.exists() => p.display().to_string(),
            Ok(p) => match fuzzy_resolve_in_parent(&p, &roots) {
                Some(matched) => matched.display().to_string(),
                None => {
                    return json!({
                        "ok": false,
                        "error": format!("target does not exist: {}", p.display())
                    })
                }
            },
            Err(e) => return json!({ "ok": false, "error": e }),
        }
    };
    if resolved_target.ends_with(".py") {
        let path = PathBuf::from(&resolved_target);
        let src = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) => {
                tracing::warn!(path = %path.display(), %err, "could not read python script for GUI detection");
                String::new()
            }
        };
        if super::agent_guard::detect_gui_script(&src) {
            return super::coder_tools::launch_card_for(&path);
        }
        let cwd = path
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| ".".into());
        return super::coder_tools::run_command_op(
            &format!("python3 {}", path.display()),
            &cwd,
            20,
            true,
        )
        .await;
    }
    match buttersauce_sandbox::spawn_async(
        "xdg-open",
        &[resolved_target.as_str()],
        std::process::Stdio::null(),
        std::process::Stdio::null(),
        std::process::Stdio::null(),
    )
    .await
    {
        Ok(_child) => json!({ "ok": true, "opened": resolved_target }),
        Err(e) => json!({ "ok": false, "error": format!("xdg-open: {e}") }),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        fuzzy_resolve_in_parent, save_notepad_note_to, usb_media_op, workspace_write_in_roots,
    };

    #[test]
    fn fuzzy_resolve_matches_normalized_filename_inside_allowed_root() {
        let dir = std::env::temp_dir().join(format!("buttersauce-fuzzy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let real_file = dir.join("mini_game.py");
        std::fs::write(&real_file, "print('hi')\n").expect("write");
        let canon_dir = std::fs::canonicalize(&dir).expect("canon dir");
        let canon_file = std::fs::canonicalize(&real_file).expect("canon file");

        assert_eq!(
            fuzzy_resolve_in_parent(
                &canon_dir.join("minigame.py"),
                std::slice::from_ref(&canon_dir)
            ),
            Some(canon_file.clone())
        );
        assert_eq!(
            fuzzy_resolve_in_parent(
                &canon_dir.join("minigame"),
                std::slice::from_ref(&canon_dir)
            ),
            Some(canon_file.clone())
        );
        assert_eq!(
            fuzzy_resolve_in_parent(
                &canon_dir.join("Mini-Game.py"),
                std::slice::from_ref(&canon_dir)
            ),
            Some(canon_file)
        );
        // Outside allowed root -> refused
        assert_eq!(
            fuzzy_resolve_in_parent(
                &canon_dir.join("minigame.py"),
                &[std::path::PathBuf::from("/nonexistent-root")]
            ),
            None
        );

        // Ambiguous collision -> returns None instead of guessing
        std::fs::write(dir.join("mini-game.py"), "print('dup')\n").expect("write dup");
        assert_eq!(
            fuzzy_resolve_in_parent(&canon_dir.join("minigame.py"), &[canon_dir]),
            None
        );
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup temp fuzzy dir failed: {err}");
        }
    }

    #[test]
    fn notepad_write_saves_utf8_cyrillic_safely() {
        let dir =
            std::env::temp_dir().join(format!("buttersauce-notes-test-{}", uuid::Uuid::new_v4()));
        let p = save_notepad_note_to(
            &dir,
            "Poem for partner!!/..",
            "Любовь и звёзды над Беневенто.",
        )
        .expect("notepad save");
        assert!(p.exists());
        let txt = std::fs::read_to_string(&p).expect("read note");
        assert!(txt.contains("Беневенто"));
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup temp notes dir failed: {err}");
        }
    }

    #[test]
    fn usb_media_op_rejects_traversal_outside_mounts() {
        let res = usb_media_op("read", "/etc/passwd");
        assert_eq!(res.get("ok").and_then(|v| v.as_bool()), Some(false));
    }

    #[test]
    fn workspace_write_enforces_root_and_protects_secrets() {
        let dir =
            std::env::temp_dir().join(format!("buttersauce-ws-write-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let canon = std::fs::canonicalize(&dir).unwrap();
        let ok = workspace_write_in_roots(
            std::slice::from_ref(&canon),
            &canon.join("hello.txt").display().to_string(),
            "hello world",
            "overwrite",
            None,
        );
        assert_eq!(ok.get("ok").and_then(|v| v.as_bool()), Some(true));
        let rep = workspace_write_in_roots(
            std::slice::from_ref(&canon),
            &canon.join("hello.txt").display().to_string(),
            "buttersauce",
            "replace",
            Some("world"),
        );
        assert_eq!(rep.get("ok").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(
            std::fs::read_to_string(canon.join("hello.txt")).unwrap(),
            "hello buttersauce"
        );
        let denied = workspace_write_in_roots(
            std::slice::from_ref(&canon),
            "/etc/hosts",
            "x",
            "overwrite",
            None,
        );
        assert_eq!(denied.get("ok").and_then(|v| v.as_bool()), Some(false));
        let denied_env = workspace_write_in_roots(
            std::slice::from_ref(&canon),
            &canon.join(".env").display().to_string(),
            "SECRET=1",
            "overwrite",
            None,
        );
        assert_eq!(denied_env.get("ok").and_then(|v| v.as_bool()), Some(false));

        // Appending to a binary/non-UTF-8 file must fail explicitly instead of truncating it
        let bin_path = canon.join("raw.bin");
        if let Err(err) = std::fs::write(&bin_path, [0xffu8, 0xfe, 0x00, 0x80]) {
            panic!("failed writing binary fixture: {err}");
        }
        let bad_append = workspace_write_in_roots(
            std::slice::from_ref(&canon),
            &bin_path.display().to_string(),
            "tail",
            "append",
            None,
        );
        assert_eq!(bad_append.get("ok").and_then(|v| v.as_bool()), Some(false));
        assert!(
            bad_append
                .get("error")
                .and_then(|v| v.as_str())
                .is_some_and(|e| e.contains("read for append")),
            "expected read for append error, got {bad_append}"
        );
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup temp ws-write dir failed: {err}");
        }
    }
}
