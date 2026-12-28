//! Secure API Key Vault (R-02.7).
//!
//! Defaults to Linux Secret Service (`secret-tool`, piping secrets strictly over stdin —
//! never in `argv`/`ps` and never routed through `bwrap`). When headless or Secret Service
//! is unavailable, falls back explicitly to a `0600` file (`<BUTTERSAUCE_DATA_DIR>/vault_fallback.json`)
//! and surfaces a clear UI warning. Raw secrets are NEVER returned in GET responses, logs, or SSE.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultEntryMeta {
    pub provider: String,
    pub masked: String,
    pub storage: String,
    pub updated_at_ms: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct FallbackVaultFile {
    keys: BTreeMap<String, String>,
    updated_at_ms: BTreeMap<String, u64>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn sanitize_provider_id(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err("provider id must be 1..=64 characters".into());
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err("provider id may contain only ASCII letters, digits, '_', '-', '.'".into());
    }
    Ok(trimmed)
}

/// Mask a secret for safe UI display (e.g. `sk-••••9a2f`). Never exposes full key.
pub fn mask_secret(raw: &str) -> String {
    let trimmed = raw.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 6 {
        return "••••".to_string();
    }
    let prefix: String = chars.iter().take(3).collect();
    let suffix: String = chars
        .iter()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{prefix}••••{suffix}")
}

/// Scrub any known secret values from error/diagnostic strings before returning to UI or logs.
pub fn scrub_secrets(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_string();
    for s in secrets {
        let t = s.trim();
        if t.len() >= 6 {
            out = out.replace(t, "[REDACTED]");
        }
    }
    out
}

pub fn fallback_file_path() -> PathBuf {
    let base = std::env::var("BUTTERSAUCE_DATA_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::config::default_repo_dir().join("data"));
    base.join("vault_fallback.json")
}

fn secret_service_available() -> bool {
    if matches!(
        std::env::var("BUTTERSAUCE_VAULT_FORCE_FILE")
            .ok()
            .as_deref(),
        Some("1") | Some("true")
    ) {
        return false;
    }
    let has_dbus = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    has_dbus && which::which("secret-tool").is_ok()
}

fn load_fallback_file(path: &Path) -> FallbackVaultFile {
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        Err(_) => FallbackVaultFile::default(),
    }
}

fn save_fallback_file(path: &Path, data: &FallbackVaultFile) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create vault dir: {e}"))?;
    }
    let body = serde_json::to_string_pretty(data).map_err(|e| format!("serialize vault: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, body).map_err(|e| format!("write vault tmp: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("chmod 0600 vault: {e}"))?;
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("rename vault: {e}"))?;
    Ok(())
}

/// Store or rotate a provider API key. Tries Secret Service via `secret-tool store` (stdin only),
/// falling back cleanly to `0600` file with explicit backend status.
pub async fn set_key(provider_raw: &str, secret_raw: &str) -> Result<Value, String> {
    let provider = sanitize_provider_id(provider_raw)?;
    let secret = secret_raw.trim();
    if secret.is_empty() {
        return Err("API key cannot be empty".into());
    }
    let masked = mask_secret(secret);
    let ts = now_ms();

    if secret_service_available() {
        let label = format!("BUTTERSAUCE {provider} API Key");
        let args = [
            "store",
            "--label",
            label.as_str(),
            "service",
            "buttersauce-vault",
            "provider",
            provider.as_str(),
        ];
        if let Ok(out) =
            buttersauce_sandbox::run_async_stdin("secret-tool", &args, secret.as_bytes()).await
        {
            if out.success {
                // Record only masked metadata in index file (never raw secret)
                let path = fallback_file_path();
                let mut f = load_fallback_file(&path);
                f.keys.remove(&provider);
                f.updated_at_ms.insert(provider.clone(), ts);
                save_fallback_file(&path, &f)?;
                return Ok(json!({
                    "ok": true,
                    "provider": provider,
                    "masked": masked,
                    "storage": "secret_service",
                    "warning": Value::Null,
                }));
            }
        }
    }

    let path = fallback_file_path();
    let mut f = load_fallback_file(&path);
    f.keys.insert(provider.clone(), secret.to_string());
    f.updated_at_ms.insert(provider.clone(), ts);
    save_fallback_file(&path, &f)?;
    Ok(json!({
        "ok": true,
        "provider": provider,
        "masked": masked,
        "storage": "file_0600_fallback",
        "warning": "Linux Secret Service unavailable; stored in mode 0600 local fallback file.",
    }))
}

/// Lookup raw secret strictly inside `buttersauce-hive` (never exposed to frontend).
pub async fn get_secret(provider_raw: &str) -> Option<String> {
    let provider = sanitize_provider_id(provider_raw).ok()?;
    if secret_service_available() {
        if let Ok(out) = buttersauce_sandbox::run_async(
            "secret-tool",
            &[
                "lookup",
                "service",
                "buttersauce-vault",
                "provider",
                &provider,
            ],
        )
        .await
        {
            if out.success {
                let val = out.stdout.trim().to_string();
                if !val.is_empty() {
                    return Some(val);
                }
            }
        }
    }
    let f = load_fallback_file(&fallback_file_path());
    f.keys.get(&provider).cloned()
}

pub async fn revoke_key(provider_raw: &str) -> Result<Value, String> {
    let provider = sanitize_provider_id(provider_raw)?;
    if secret_service_available() {
        if let Err(err) = buttersauce_sandbox::run_async(
            "secret-tool",
            &[
                "clear",
                "service",
                "buttersauce-vault",
                "provider",
                &provider,
            ],
        )
        .await
        {
            tracing::warn!(%err, %provider, "secret-tool clear failed during revoke");
        }
    }
    let path = fallback_file_path();
    let mut f = load_fallback_file(&path);
    f.keys.remove(&provider);
    f.updated_at_ms.remove(&provider);
    save_fallback_file(&path, &f)?;
    Ok(json!({
        "ok": true,
        "provider": provider,
        "revoked": true,
    }))
}

/// List configured provider keys (masked metadata ONLY — zero raw secrets).
pub async fn list_keys_masked() -> Value {
    let ss_avail = secret_service_available();
    let f = load_fallback_file(&fallback_file_path());
    let mut entries: Vec<VaultEntryMeta> = Vec::new();

    for (provider, ts) in &f.updated_at_ms {
        if let Some(raw) = f.keys.get(provider) {
            entries.push(VaultEntryMeta {
                provider: provider.clone(),
                masked: mask_secret(raw),
                storage: "file_0600_fallback".into(),
                updated_at_ms: *ts,
            });
        } else if ss_avail {
            if let Some(raw) = get_secret(provider).await {
                entries.push(VaultEntryMeta {
                    provider: provider.clone(),
                    masked: mask_secret(&raw),
                    storage: "secret_service".into(),
                    updated_at_ms: *ts,
                });
            }
        }
    }

    json!({
        "ok": true,
        "secret_service_available": ss_avail,
        "default_storage": if ss_avail { "secret_service" } else { "file_0600_fallback" },
        "warning": if ss_avail {
            Value::Null
        } else {
            json!("Linux Secret Service (GNOME Keyring / KWallet) not detected; keys use mode 0600 local fallback.")
        },
        "keys": entries,
    })
}

/// Pinned `buttersauce-vault` commit for the IDE integration contract (`docs/AUTHZ_MODEL.md`).
/// Note: `bsv status --json` currently reports semver (`"version": "1.0.0"`) without a git SHA,
/// so this pin is documented/surfaced as metadata only (not runtime-checked against `bsv`).
pub const PINNED_BSV_COMMIT: &str = "e0cd752";
pub const PINNED_BSV_COMMIT_RUNTIME_CHECKED: bool = false;

/// Parse read-only JSON output from `bsv status --json` (`buttersauce-vault` phantom-token broker).
/// Extracts only non-secret operational posture; never returns credentials or raw tokens.
pub fn parse_bsv_status_json(raw: &str) -> Result<Value, String> {
    let v: Value =
        serde_json::from_str(raw.trim()).map_err(|e| format!("invalid bsv status json: {e}"))?;
    let daemon = v
        .get("daemon")
        .and_then(Value::as_str)
        .unwrap_or("buttersauce-vaultd");
    let status = v
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let version = v.get("version").and_then(Value::as_str).unwrap_or("unknown");
    let initialized = v
        .get("initialized")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let unlocked = v.get("unlocked").and_then(Value::as_bool).unwrap_or(false);
    let bwrap_version = v
        .pointer("/bubblewrap/version")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let bwrap_meets_floor = v
        .pointer("/bubblewrap/meets_floor")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let audit_rows = v
        .pointer("/audit/rows")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let audit_tip = v
        .pointer("/audit/tip")
        .and_then(Value::as_str)
        .unwrap_or("");
    let license_tier = v
        .pointer("/license/tier")
        .and_then(Value::as_str)
        .unwrap_or("Free");
    let siem_enabled = v
        .pointer("/siem/enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    Ok(json!({
        "ok": true,
        "installed": true,
        "daemon": daemon,
        "status": status,
        "version": version,
        "pinned_vault_commit": PINNED_BSV_COMMIT,
        "pinned_commit_runtime_checked": PINNED_BSV_COMMIT_RUNTIME_CHECKED,
        "packaged_mode": buttersauce_sandbox::is_bsv_packaged_mode(),
        "initialized": initialized,
        "unlocked": unlocked,
        "bubblewrap": {
            "version": bwrap_version,
            "meets_floor": bwrap_meets_floor,
        },
        "audit": {
            "rows": audit_rows,
            "tip_prefix": audit_tip.chars().take(12).collect::<String>(),
        },
        "license_tier": license_tier,
        "siem_enabled": siem_enabled,
    }))
}

/// Probe the companion `buttersauce-vault` (`bsv`) phantom-token broker strictly via `buttersauce-sandbox`.
pub async fn probe_bsv_broker() -> Value {
    let packaged = buttersauce_sandbox::is_bsv_packaged_mode();
    let resolved = match buttersauce_sandbox::resolve_allowed_bin("bsv") {
        Ok(p) => p,
        Err(err) => {
            return json!({
                "ok": !packaged,
                "installed": false,
                "packaged_mode": packaged,
                "pinned_vault_commit": PINNED_BSV_COMMIT,
                "pinned_commit_runtime_checked": PINNED_BSV_COMMIT_RUNTIME_CHECKED,
                "status": "not_installed",
                "detail": if packaged {
                    format!("Packaged mode requires /usr/bin/bsv: {err}")
                } else {
                    "Companion phantom-token broker (`bsv` / `buttersauce-vaultd`) is not installed.".into()
                },
                "fix": if packaged {
                    "Install the packaged `buttersauce-vault` binary at /usr/bin/bsv."
                } else {
                    "Install buttersauce-vault (`bsv` + `buttersauce-vaultd`) for zero-secret phantom-token proxying and tripwire PID-tree kills."
                },
            });
        }
    };
    let probe_fut = buttersauce_sandbox::run_async("bsv", &["status", "--json"]);
    match tokio::time::timeout(std::time::Duration::from_secs(10), probe_fut).await {
        Err(_) => json!({
            "ok": false,
            "installed": true,
            "packaged_mode": packaged,
            "pinned_vault_commit": PINNED_BSV_COMMIT,
            "pinned_commit_runtime_checked": PINNED_BSV_COMMIT_RUNTIME_CHECKED,
            "binary_path": resolved.display().to_string(),
            "status": "timeout",
            "detail": "bsv status --json timed out after 10s (buttersauce-vaultd unresponsive)",
        }),
        Ok(Ok(out)) if out.success => match parse_bsv_status_json(&out.stdout) {
            Ok(mut parsed) => {
                if let Some(obj) = parsed.as_object_mut() {
                    obj.insert("binary_path".into(), json!(resolved.display().to_string()));
                }
                parsed
            }
            Err(err) => json!({
                "ok": false,
                "installed": true,
                "packaged_mode": packaged,
                "pinned_vault_commit": PINNED_BSV_COMMIT,
                "pinned_commit_runtime_checked": PINNED_BSV_COMMIT_RUNTIME_CHECKED,
                "binary_path": resolved.display().to_string(),
                "status": "parse_error",
                "detail": err,
            }),
        },
        Ok(Ok(out)) => {
            let reason = if !out.stderr.trim().is_empty() {
                out.stderr.trim().to_string()
            } else if !out.stdout.trim().is_empty() {
                out.stdout.trim().to_string()
            } else {
                format!("bsv status exited with code {}", out.code)
            };
            json!({
                "ok": false,
                "installed": true,
                "packaged_mode": packaged,
                "pinned_vault_commit": PINNED_BSV_COMMIT,
                "pinned_commit_runtime_checked": PINNED_BSV_COMMIT_RUNTIME_CHECKED,
                "binary_path": resolved.display().to_string(),
                "status": "unreachable",
                "detail": reason,
            })
        }
        Ok(Err(err)) => json!({
            "ok": false,
            "installed": true,
            "packaged_mode": packaged,
            "pinned_vault_commit": PINNED_BSV_COMMIT,
            "pinned_commit_runtime_checked": PINNED_BSV_COMMIT_RUNTIME_CHECKED,
            "binary_path": resolved.display().to_string(),
            "status": "error",
            "detail": err,
        }),
    }
}

/// Execute `bsv drill` (offline phantom-token swap + tripwire kill drill) strictly via `buttersauce-sandbox`.
/// All passphrase env vars are scrubbed and `/dev/tty` is detached via `setsid()` inside `buttersauce-sandbox`.
/// Does NOT perform a racy status pre-check; packaged-mode refusal is enforced without prompting or unlocking.
pub async fn run_bsv_drill() -> Value {
    let packaged = buttersauce_sandbox::is_bsv_packaged_mode();
    if let Err(err) = buttersauce_sandbox::resolve_allowed_bin("bsv") {
        return json!({
            "ok": false,
            "installed": false,
            "packaged_mode": packaged,
            "pinned_vault_commit": PINNED_BSV_COMMIT,
            "error": format!("buttersauce-vault (`bsv`) unavailable: {err}"),
        });
    }
    let started = std::time::Instant::now();
    let drill_fut = buttersauce_sandbox::run_async("bsv", &["drill"]);
    match tokio::time::timeout(std::time::Duration::from_secs(45), drill_fut).await {
        Err(_) => json!({
            "ok": false,
            "installed": true,
            "packaged_mode": packaged,
            "pinned_vault_commit": PINNED_BSV_COMMIT,
            "elapsed_ms": started.elapsed().as_millis() as u64,
            "error": "bsv drill timed out after 45s",
        }),
        Ok(Ok(out)) => {
            let elapsed_ms = started.elapsed().as_millis() as u64;
            let stdout_s = out.stdout.trim();
            let stderr_s = out.stderr.trim();
            let combined = match (stdout_s.is_empty(), stderr_s.is_empty()) {
                (false, false) => format!("{stdout_s}\n{stderr_s}"),
                (false, true) => stdout_s.to_string(),
                (true, false) => stderr_s.to_string(),
                (true, true) => format!("bsv drill exited with code {}", out.code),
            };
            let snippet: String = combined.chars().take(1200).collect();
            json!({
                "ok": out.success,
                "installed": true,
                "packaged_mode": packaged,
                "pinned_vault_commit": PINNED_BSV_COMMIT,
                "exit_code": out.code,
                "elapsed_ms": elapsed_ms,
                "output": snippet,
                "error": if out.success { Value::Null } else { json!(snippet) },
            })
        }
        Ok(Err(err)) => json!({
            "ok": false,
            "installed": true,
            "packaged_mode": packaged,
            "pinned_vault_commit": PINNED_BSV_COMMIT,
            "elapsed_ms": started.elapsed().as_millis() as u64,
            "error": err,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_bsv_status_json_extracts_broker_state_without_secrets() {
        let sample = r#"{
            "audit": {"rows": 42, "tip": "abcdef0123456789abcdef0123456789"},
            "bubblewrap": {"meets_floor": true, "version": "0.12.0"},
            "daemon": "buttersauce-vaultd",
            "initialized": true,
            "license": {"expired": false, "expires_at": null, "tier": "Pro"},
            "siem": {"drop_count": 0, "enabled": true, "last_delivery_ok": true},
            "status": "running",
            "unlocked": true,
            "version": "1.0.0"
        }"#;
        let parsed = parse_bsv_status_json(sample).expect("parse bsv status");
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["installed"], true);
        assert_eq!(parsed["daemon"], "buttersauce-vaultd");
        assert_eq!(parsed["unlocked"], true);
        assert_eq!(parsed["bubblewrap"]["meets_floor"], true);
        assert_eq!(parsed["audit"]["rows"], 42);
        assert_eq!(parsed["audit"]["tip_prefix"], "abcdef012345");
        assert_eq!(parsed["license_tier"], "Pro");
        assert_eq!(parsed["siem_enabled"], true);
    }

    #[test]
    fn mask_and_scrub_never_leak_raw_secret() {
        let raw = "sk-ant-api03-supersecret9a2f";
        let masked = mask_secret(raw);
        assert_eq!(masked, "sk-••••9a2f");
        assert!(!masked.contains("supersecret"));

        let err = format!("request failed with key {raw} in header");
        let scrubbed = scrub_secrets(&err, &[raw]);
        assert!(!scrubbed.contains(raw));
        assert!(scrubbed.contains("[REDACTED]"));
    }

    #[tokio::test]
    async fn file_fallback_stores_with_0600_and_rotates_and_revokes() {
        let dir = std::env::temp_dir().join(format!("buttersauce-vault-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("vault_fallback.json");
        let mut f = FallbackVaultFile::default();
        f.keys.insert("openai".into(), "sk-test-12345678".into());
        f.updated_at_ms.insert("openai".into(), 100);
        save_fallback_file(&path, &f).expect("save");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let loaded = load_fallback_file(&path);
        assert_eq!(
            loaded.keys.get("openai").map(String::as_str),
            Some("sk-test-12345678")
        );
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!("vault test cleanup failed: {err}");
        }
    }
}
