//! Persistent operator profile (`data/profile.json`) + secure XDG env settings.
//! Keeps personal identity, city, workspaces, and onboarding state configurable
//! per installation instead of compiled into binary constants.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperatorProfile {
    pub operator_name: String,
    pub city: String,
    pub languages: Vec<String>,
    pub workspaces: Vec<String>,
    pub local_only: bool,
    pub onboarded: bool,
    #[serde(default)]
    pub language_lock: Option<String>,
}

impl Default for OperatorProfile {
    fn default() -> Self {
        let user = std::env::var("USER")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Operator".into());
        let repo = crate::config::default_repo_dir().display().to_string();
        let home = crate::config::default_home_dir();
        let mut ws = vec![repo];
        for extra in ["Desktop", "Documents"] {
            let p = home.join(extra);
            if p.exists() {
                ws.push(p.display().to_string());
            }
        }
        Self {
            operator_name: user,
            city: std::env::var("BUTTERSAUCE_OPERATOR_CITY")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "Local Workstation".into()),
            languages: vec!["English".into()],
            workspaces: ws,
            local_only: std::env::var("BUTTERSAUCE_LOCAL_ONLY").as_deref() == Ok("1"),
            onboarded: false,
            language_lock: None,
        }
    }
}

pub fn profile_path() -> PathBuf {
    crate::config::default_repo_dir().join("data/profile.json")
}

pub fn load_profile() -> OperatorProfile {
    let p = profile_path();
    std::fs::read_to_string(&p)
        .ok()
        .and_then(|raw| serde_json::from_str::<OperatorProfile>(&raw).ok())
        .unwrap_or_default()
}

pub fn save_profile(profile: &OperatorProfile) -> Result<(), String> {
    let p = profile_path();
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create_dir_all: {e}"))?;
    }
    let tmp = p.with_extension(format!("json.tmp.{}", std::process::id()));
    let body = serde_json::to_string_pretty(profile).map_err(|e| format!("serialize: {e}"))?;
    std::fs::write(&tmp, body).map_err(|e| format!("write: {e}"))?;
    std::fs::rename(&tmp, &p).map_err(|e| format!("rename: {e}"))?;
    Ok(())
}

pub fn xdg_env_path() -> PathBuf {
    let home = crate::config::default_home_dir();
    let xdg_cfg = home.join(".config/buttersauce/env");
    if xdg_cfg.exists() || !crate::config::default_repo_dir().join(".env").exists() {
        xdg_cfg
    } else {
        crate::config::default_repo_dir().join(".env")
    }
}

/// Persist non-empty API keys / BUTTERSAUCE_LOCAL_ONLY into `~/.config/buttersauce/env` (or `.env`) atomically
/// and apply into the current process environment immediately.
pub fn save_env_keys(updates: &[(&str, &str)]) -> Result<PathBuf, String> {
    const ALLOWED_KEYS: &[&str] = &[
        "BUTTERSAUCE_LOCAL_ONLY",
        "NVIDIA_API_KEY",
        "GROQ_API_KEY",
        "GEMINI_API_KEY",
        "OPENROUTER_API_KEY",
        "BUTTERSAUCE_OPERATOR_CITY",
    ];
    let path = xdg_env_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = existing.lines().map(str::to_string).collect();

    for &(k, v) in updates {
        if !ALLOWED_KEYS.contains(&k) {
            continue;
        }
        let clean_v = v.trim().replace(['\n', '\r'], "");
        if clean_v.is_empty() && k != "BUTTERSAUCE_LOCAL_ONLY" {
            continue;
        }
        std::env::set_var(k, &clean_v);
        let prefix = format!("{k}=");
        if let Some(slot) = lines
            .iter_mut()
            .find(|l| l.trim_start().starts_with(&prefix))
        {
            *slot = format!("{k}={clean_v}");
        } else {
            lines.push(format!("{k}={clean_v}"));
        }
    }

    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let content = format!("{}\n", lines.join("\n").trim_end());
    std::fs::write(&tmp, content).map_err(|e| format!("write env tmp: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("chmod 0600 env tmp: {e}"))?;
    }
    std::fs::rename(&tmp, &path).map_err(|e| format!("rename env: {e}"))?;
    Ok(path)
}
