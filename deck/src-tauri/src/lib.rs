//! BUTTERSAUCE Deck — glass multi-window command surface (Tauri 2).
//! Each capability can be projected into a detachable OS window.
//! Hive hydrate+SSE: 127.0.0.1:7855 `/recent` then `/sse` (Bearer BUTTERSAUCE_BUS_SECRET).
//! Spatial HUD: `hud_manager` also subscribes to UiDirective on buttersauce.sock.
//! Legacy desk-voice SSE :8765 kept as optional fan-out for camera/stream.

mod hive_sse;
mod hud_manager;
mod spatial_registry;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, PhysicalSize,
    WebviewUrl, WebviewWindowBuilder,
};

const DEFAULT_HIVE_HTTP: &str = "http://127.0.0.1:7855";

pub(crate) fn parse_hive_http_base(
    raw: Option<&str>,
    allow_remote: bool,
) -> Result<String, String> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(DEFAULT_HIVE_HTTP.to_string());
    };
    if val.chars().any(char::is_whitespace) || val.chars().any(char::is_control) {
        return Err(format!("invalid BUTTERSAUCE_HIVE_HTTP `{val}`: contains whitespace/control chars"));
    }
    let rest = val
        .strip_prefix("http://")
        .or_else(|| val.strip_prefix("https://"))
        .ok_or_else(|| format!("invalid BUTTERSAUCE_HIVE_HTTP `{val}`: scheme must be http:// or https://"))?;
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(format!("invalid BUTTERSAUCE_HIVE_HTTP `{val}`: malformed authority"));
    }
    let host = if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6, port_part)) = after_open.split_once(']') else {
            return Err(format!("invalid BUTTERSAUCE_HIVE_HTTP `{val}`: unclosed IPv6 bracket"));
        };
        if !port_part.is_empty() {
            let port_str = port_part
                .strip_prefix(':')
                .ok_or_else(|| format!("invalid BUTTERSAUCE_HIVE_HTTP `{val}`: invalid IPv6 port"))?;
            if port_str.parse::<u16>().is_err() {
                return Err(format!("invalid BUTTERSAUCE_HIVE_HTTP `{val}`: invalid port `{port_str}`"));
            }
        }
        format!("[{ipv6}]")
    } else {
        match authority.rsplit_once(':') {
            Some((h, port_str)) => {
                if port_str.parse::<u16>().is_err() {
                    return Err(format!("invalid BUTTERSAUCE_HIVE_HTTP `{val}`: invalid port `{port_str}`"));
                }
                h.to_string()
            }
            None => authority.to_string(),
        }
    };
    let host_lower = host.to_ascii_lowercase();
    let is_loopback = matches!(host_lower.as_str(), "127.0.0.1" | "localhost" | "[::1]");
    if !is_loopback && !allow_remote {
        return Err(format!(
            "invalid BUTTERSAUCE_HIVE_HTTP `{val}`: non-loopback host `{host}` rejected (set BUTTERSAUCE_HIVE_ALLOW_REMOTE=1 to override)"
        ));
    }
    Ok(val.trim_end_matches('/').to_string())
}

pub(crate) fn hive_http_base() -> Result<String, String> {
    let raw = std::env::var_os("BUTTERSAUCE_HIVE_HTTP")
        .and_then(|v| v.into_string().map(Some).unwrap_or(None));
    let allow_remote = std::env::var_os("BUTTERSAUCE_HIVE_ALLOW_REMOTE").as_deref()
        == Some(std::ffi::OsStr::new("1"));
    parse_hive_http_base(raw.as_deref(), allow_remote)
}
static PANE_SEQ: AtomicU64 = AtomicU64::new(1);
static DOCK_GEOM_READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Serialize)]
struct SpawnResult {
    ok: bool,
    label: String,
    error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DockGeometry {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

pub(crate) fn emit_logged(app: &AppHandle, event: &str, payload: Value) {
    if let Err(err) = app.emit(event, payload) {
        eprintln!("[deck] emit `{event}` failed: {err}");
    }
}

pub(crate) fn emit_to_logged(app: &AppHandle, target: &str, event: &str, payload: Value) {
    if let Err(err) = app.emit_to(target, event, payload) {
        eprintln!("[deck] emit_to `{target}`/`{event}` failed: {err}");
    }
}

pub(crate) fn run_on_main_logged<F>(app: &AppHandle, label: &str, f: F)
where
    F: FnOnce() + Send + 'static,
{
    if let Err(err) = app.run_on_main_thread(f) {
        eprintln!("[deck] run_on_main_thread({label}) failed: {err}");
    }
}

pub(crate) fn focus_window_logged(win: &tauri::WebviewWindow) {
    if let Err(err) = win.unminimize() {
        eprintln!("[deck] unminimize `{}` failed: {err}", win.label());
    }
    if let Err(err) = win.show() {
        eprintln!("[deck] show `{}` failed: {err}", win.label());
    }
    if let Err(err) = win.set_focus() {
        eprintln!("[deck] set_focus `{}` failed: {err}", win.label());
    }
}

fn dock_geometry_path() -> PathBuf {
    if let Some(cfg) = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
    {
        return cfg.join("buttersauce/dock_geometry.json");
    }
    if let Some(home) = home_dir() {
        return home.join(".config/buttersauce/dock_geometry.json");
    }
    std::env::temp_dir().join("buttersauce_dock_geometry.json")
}

fn load_dock_geometry() -> Option<DockGeometry> {
    let raw = match fs::read_to_string(dock_geometry_path()) {
        Ok(s) => s,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
        Err(err) => {
            eprintln!("[deck] read dock_geometry failed: {err}");
            return None;
        }
    };
    let g: DockGeometry = match serde_json::from_str(&raw) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("[deck] parse dock_geometry failed: {err}");
            return None;
        }
    };
    if g.width >= 980 && g.height >= 140 && g.y >= 24 {
        Some(g)
    } else {
        None
    }
}

fn save_dock_geometry(win: &tauri::WebviewWindow) {
    if !DOCK_GEOM_READY.load(Ordering::Relaxed) {
        return;
    }
    if win.is_minimized().unwrap_or(false)
        || win.is_maximized().unwrap_or(false)
        || !win.is_visible().unwrap_or(true)
    {
        return;
    }
    let (Ok(pos), Ok(size)) = (win.outer_position(), win.inner_size()) else {
        return;
    };
    if size.width < 980 || size.height < 100 {
        return;
    }
    let path = dock_geometry_path();
    if let Some(parent) = path.parent() {
        if let Err(err) = fs::create_dir_all(parent) {
            eprintln!("[deck] create dock_geometry dir failed: {err}");
            return;
        }
    }
    let g = DockGeometry {
        x: pos.x,
        y: pos.y.max(32),
        width: size.width,
        height: size.height,
    };
    match serde_json::to_string_pretty(&g) {
        Ok(json_str) => {
            if let Err(err) = fs::write(&path, json_str) {
                eprintln!("[deck] write dock_geometry `{}` failed: {err}", path.display());
            }
        }
        Err(err) => {
            eprintln!("[deck] serialize dock_geometry failed: {err}");
        }
    }
}

fn apply_initial_dock_geometry(app: &AppHandle) {
    let Some(win) = app.get_webview_window("main") else {
        return;
    };
    if let Some(g) = load_dock_geometry() {
        if let Err(err) = win.set_size(PhysicalSize::new(g.width, g.height)) {
            eprintln!("[deck] set initial dock size failed: {err}");
        }
        if let Err(err) = win.set_position(PhysicalPosition::new(g.x, g.y.max(32))) {
            eprintln!("[deck] set initial dock position failed: {err}");
        }
    } else {
        let cur = match win.current_monitor() {
            Ok(m) => m,
            Err(err) => {
                eprintln!("[deck] current_monitor failed: {err}");
                None
            }
        };
        let mon = cur.or_else(|| match win.primary_monitor() {
            Ok(m) => m,
            Err(err) => {
                eprintln!("[deck] primary_monitor failed: {err}");
                None
            }
        });
        if let Some(m) = mon {
            let scale = m.scale_factor().max(1.0);
            let msize = m.size();
            let mpos = m.position();
            let logical_w = (msize.width as f64) / scale;
            let logical_h = (msize.height as f64) / scale;
            let target_w = (logical_w - 60.0).clamp(960.0, 1440.0);
            let target_h = (logical_h - 80.0).clamp(640.0, 900.0);
            let x = (mpos.x as f64 / scale) + ((logical_w - target_w).max(0.0) / 2.0);
            let y = (mpos.y as f64 / scale) + ((logical_h - target_h).max(0.0) / 2.0);
            if let Err(err) = win.set_size(LogicalSize::new(target_w, target_h)) {
                eprintln!("[deck] set default workspace size failed: {err}");
            }
            if let Err(err) = win.set_position(LogicalPosition::new(x, y)) {
                eprintln!("[deck] set default workspace position failed: {err}");
            }
        } else if let Err(err) = win.set_size(LogicalSize::new(1440.0, 900.0)) {
            eprintln!("[deck] set fallback workspace size failed: {err}");
        }
    }
    if let Err(err) = win.show() {
        eprintln!("[deck] show initial workspace failed: {err}");
    }
    if let Err(err) = win.set_always_on_top(false) {
        eprintln!("[deck] set_always_on_top(false) initial workspace failed: {err}");
    }
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(1500));
        DOCK_GEOM_READY.store(true, Ordering::Relaxed);
    });
}

fn next_pane_label(kind: &str) -> String {
    let seq = PANE_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{kind}-{seq}")
}

fn http_agent(read_timeout_secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(2))
        .timeout_write(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(read_timeout_secs))
        .build()
}

fn parse_bus_secret_from_env(raw: &str) -> Option<String> {
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("BUTTERSAUCE_BUS_SECRET=") {
            let v = rest.trim().trim_matches('"').trim_matches('\'').to_string();
            if !v.is_empty() {
                return Some(v);
            }
        }
    }
    None
}

pub(crate) fn hive_secret() -> Option<String> {
    if let Some(s) = std::env::var_os("BUTTERSAUCE_BUS_SECRET")
        .and_then(|v| v.into_string().map(|s| s.trim().to_string()).map(Some).unwrap_or(None))
        .filter(|s| !s.is_empty())
    {
        return Some(s);
    }
    let home = home_dir()?;
    for rel in [".config/buttersauce/buttersauce.env", "buttersauce/.env"] {
        let path = home.join(rel);
        match std::fs::read_to_string(&path) {
            Ok(raw) => {
                if let Some(secret) = parse_bus_secret_from_env(&raw) {
                    return Some(secret);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                eprintln!("[deck] read env `{}` failed: {err}", path.display());
            }
        }
    }
    None
}

fn hive_bearer() -> Option<String> {
    hive_secret().map(|secret| format!("Bearer {secret}"))
}

fn format_ureq_error(err: ureq::Error) -> String {
    match err {
        ureq::Error::Status(code, resp) => match resp.into_string() {
            Ok(body) => {
                if let Ok(val) = serde_json::from_str::<Value>(&body) {
                    if let Some(msg) = val
                        .get("error")
                        .or_else(|| val.get("message"))
                        .and_then(|v| v.as_str())
                    {
                        return format!("HTTP {code}: {msg}");
                    }
                }
                if body.trim().is_empty() {
                    format!("HTTP {code}")
                } else {
                    format!("HTTP {code}: {}", body.trim())
                }
            }
            Err(io_err) => format!("HTTP {code} (body unreadable: {io_err})"),
        },
        other => other.to_string(),
    }
}

fn core_get(path: &str, read_timeout_secs: u64) -> Result<Value, String> {
    let base = hive_http_base()?;
    let url = format!("{base}{path}");
    let mut req = http_agent(read_timeout_secs).get(&url);
    if let Some(auth) = hive_bearer() {
        req = req.set("Authorization", &auth);
    }
    let resp = req.call().map_err(format_ureq_error)?;
    resp.into_json().map_err(|e| e.to_string())
}

fn core_post(path: &str, body: &Value, read_timeout_secs: u64) -> Result<Value, String> {
    let base = hive_http_base()?;
    let url = format!("{base}{path}");
    let mut req = http_agent(read_timeout_secs).post(&url);
    if let Some(auth) = hive_bearer() {
        req = req.set("Authorization", &auth);
    }
    let resp = req.send_json(body).map_err(format_ureq_error)?;
    resp.into_json().map_err(|e| e.to_string())
}

fn core_post_allow_statuses(
    path: &str,
    body: &Value,
    read_timeout_secs: u64,
    allowed_statuses: &[u16],
) -> Result<Value, String> {
    let base = hive_http_base()?;
    let url = format!("{base}{path}");
    let mut req = http_agent(read_timeout_secs).post(&url);
    if let Some(auth) = hive_bearer() {
        req = req.set("Authorization", &auth);
    }
    match req.send_json(body) {
        Ok(resp) => resp.into_json().map_err(|e| e.to_string()),
        Err(ureq::Error::Status(code, resp)) if allowed_statuses.contains(&code) => {
            resp.into_json().map_err(|e| e.to_string())
        }
        Err(other) => Err(format_ureq_error(other)),
    }
}

fn core_post_allow_status(
    path: &str,
    body: &Value,
    read_timeout_secs: u64,
    allowed_status: u16,
) -> Result<Value, String> {
    core_post_allow_statuses(path, body, read_timeout_secs, &[allowed_status])
}

fn core_delete(path: &str, read_timeout_secs: u64) -> Result<Value, String> {
    let base = hive_http_base()?;
    let url = format!("{base}{path}");
    let mut req = http_agent(read_timeout_secs).delete(&url);
    if let Some(auth) = hive_bearer() {
        req = req.set("Authorization", &auth);
    }
    let resp = req.call().map_err(format_ureq_error)?;
    resp.into_json().map_err(|e| e.to_string())
}

fn logs_dir() -> PathBuf {
    let Some(home) = home_dir() else {
        return PathBuf::from("run");
    };
    // Prefer buttersauce-audio live logs; fall back to desk-voice only if present historically.
    let buttersauce = home.join("buttersauce/run");
    if buttersauce.exists() {
        buttersauce
    } else {
        home.join("desk-voice/logs")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SseLine {
    KeepAlive,
    Dispatch,
    Event(String),
    Data(String),
    Other,
}

/// SSE comment lines (`:` keep-alive) must not reset event/data buffers.
fn classify_sse_line(line: &str) -> SseLine {
    if line.is_empty() {
        return SseLine::Dispatch;
    }
    if line.starts_with(':') {
        return SseLine::KeepAlive;
    }
    if let Some(rest) = line.strip_prefix("event:") {
        return SseLine::Event(rest.trim().to_string());
    }
    if let Some(rest) = line.strip_prefix("data:") {
        return SseLine::Data(rest.trim_start().to_string());
    }
    SseLine::Other
}

fn sse_backoff_ms(fail_streak: u32) -> u64 {
    let shift = fail_streak.min(4);
    (250u64 << shift).min(4_000)
}

fn focus_window(win: &tauri::WebviewWindow) {
    focus_window_logged(win);
}

fn focus_kind(app: &AppHandle, kind: &str) -> Option<String> {
    let prefix = format!("{kind}-");
    for (label, win) in app.webview_windows() {
        let hit = if kind == "main" {
            label == "main"
        } else {
            label.starts_with(&prefix)
        };
        if hit {
            focus_window(&win);
            return Some(label);
        }
    }
    None
}

fn spawn_pane(app: &AppHandle, kind: &str, title: &str, path: &str, w: f64, h: f64) -> SpawnResult {
    if let Some(label) = focus_kind(app, kind) {
        return SpawnResult {
            ok: true,
            label,
            error: None,
        };
    }

    let label = next_pane_label(kind);
    match WebviewWindowBuilder::new(app, &label, WebviewUrl::App(path.into()))
        .title(title)
        .inner_size(w, h)
        .transparent(false)
        .decorations(false)
        .resizable(true)
        .closable(true)
        .build()
    {
        Ok(_) => SpawnResult {
            ok: true,
            label,
            error: None,
        },
        Err(e) => SpawnResult {
            ok: false,
            label,
            error: Some(e.to_string()),
        },
    }
}

/// Hard exit — real destroy only on process quit (warm panes are normally hidden).
#[tauri::command]
fn quit_deck(app: AppHandle) -> Result<(), String> {
    let app2 = app.clone();
    app.run_on_main_thread(move || {
        for (label, win) in app2.webview_windows() {
            if label != "main" {
                if let Err(err) = win.close() {
                    eprintln!("[deck] close `{label}` during quit failed: {err}");
                }
            }
        }
        app2.exit(0);
    })
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn open_sky(app: AppHandle) -> SpawnResult {
    spawn_pane(&app, "sky", "BUTTERSAUCE · Sky", "sky.html", 1280.0, 800.0)
}

#[tauri::command]
fn open_camera(app: AppHandle) -> SpawnResult {
    spawn_pane(
        &app,
        "camera",
        "BUTTERSAUCE · Camera",
        "camera.html",
        1280.0,
        800.0,
    )
}

#[tauri::command]
fn open_research(app: AppHandle) -> SpawnResult {
    match hud_manager::hud_open_role(app, "research".into()) {
        Ok(label) => SpawnResult {
            ok: true,
            label,
            error: None,
        },
        Err(error) => SpawnResult {
            ok: false,
            label: "research".into(),
            error: Some(error),
        },
    }
}

#[tauri::command]
fn open_activity(app: AppHandle) -> SpawnResult {
    match hud_manager::hud_open_role(app, "activity".into()) {
        Ok(label) => SpawnResult {
            ok: true,
            label,
            error: None,
        },
        Err(error) => SpawnResult {
            ok: false,
            label: "activity".into(),
            error: Some(error),
        },
    }
}

#[tauri::command]
fn focus_main(app: AppHandle) -> SpawnResult {
    if let Some(win) = app.get_webview_window("main") {
        focus_window(&win);
        return SpawnResult {
            ok: true,
            label: "main".into(),
            error: None,
        };
    }
    SpawnResult {
        ok: false,
        label: "main".into(),
        error: Some("main window missing".into()),
    }
}

#[tauri::command]
async fn buttersauce_control(
    action: String,
    args: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let body = json!({
            "action": action,
            "args": args.unwrap_or(json!({}))
        });
        core_post("/api/control", &body, 30)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn buttersauce_state() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/state", 5))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn audio_devices() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/audio/devices", 5))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn audio_pin(
    sink: Option<String>,
    source: Option<String>,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let body = json!({ "sink": sink, "source": source });
        core_post("/api/audio/pin", &body, 8)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Live dock telemetry — thin Hive Mind bridge (no local CLI spawn).
#[tauri::command]
async fn dock_telemetry() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let t = core_get("/api/hive/telemetry", 3)?;
        let gpu = t.get("gpu");
        let mem_free = gpu
            .and_then(|g| g.get("mem_free_mb"))
            .and_then(|v| v.as_u64());
        let mem_used = gpu
            .and_then(|g| g.get("mem_used_mb"))
            .and_then(|v| v.as_u64());
        let mem_total = gpu
            .and_then(|g| g.get("mem_total_mb"))
            .and_then(|v| v.as_u64());
        let util = gpu.and_then(|g| g.get("util")).and_then(|v| v.as_u64());
        let label = match (mem_free, mem_used, mem_total, util) {
            (Some(f), Some(u), Some(tot), Some(pct)) => {
                format!("GPU {pct}% · {f}/{tot} MiB ({u} used)")
            }
            _ => "—".into(),
        };
        let sock = hud_manager::default_sock();
        let peers = t.get("tailscale_peers");
        let iphone = if peers
            .and_then(|p| p.get("iphone_online"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            "up"
        } else if peers
            .and_then(|p| p.get("ok"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            "idle"
        } else {
            "offline"
        };
        let voice_mode = t
            .pointer("/voice/mode")
            .or_else(|| t.pointer("/voice/floor"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        Ok(json!({
            "gpu": label,
            "gpu_util": util,
            "gpu_free_mib": mem_free,
            "gpu_used_mib": mem_used,
            "gpu_total_mib": mem_total,
            "worktrees": t.get("worktrees").cloned().unwrap_or(json!(0)),
            "iphone": iphone,
            "bus_ok": t.get("bus_ok").and_then(|v| v.as_bool()).unwrap_or(sock.exists()),
            "sse_ok": true,
            "voice": voice_mode,
            "local_only": is_local_only_env() || t.get("local_only").and_then(|v| v.as_bool()).unwrap_or(false),
            "local_model_status": t.get("local_model_status").cloned().unwrap_or(json!(null)),
            "autonomy": t.get("autonomy").cloned().unwrap_or(json!(null)),
            "screen_session": t.get("screen_session").cloned().unwrap_or(json!(null)),
            "sock": sock.display().to_string(),
            "hive": t,
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Linux/GTK: always-on-top undecorated windows often ignore JS minimize.
/// Drop AOT, then minimize to the taskbar — do NOT hide (hide is dismiss/close).
#[tauri::command]
fn dock_minimize(app: AppHandle) -> Result<(), String> {
    let win = app
        .get_webview_window("main")
        .ok_or_else(|| "main window missing".to_string())?;
    eprintln!("[dock] dock_minimize invoked");
    emit_logged(&app, "silent-feed", json!({ "line": "dock_minimize invoked" }));
    app.run_on_main_thread(move || {
        if let Err(err) = win.set_always_on_top(false) {
            eprintln!("[dock] set_always_on_top(false) failed: {err}");
        }
        if let Err(err) = win.minimize() {
            eprintln!("[dock] minimize() failed: {err}");
        }
        eprintln!("[dock] minimize() called on main");
    })
    .map_err(|e| e.to_string())
}

/// Warm-hide the CommandDock (× / Esc). Process stays alive; use dock_restore to bring back.
#[tauri::command]
fn dock_hide(app: AppHandle) -> Result<(), String> {
    let win = app
        .get_webview_window("main")
        .ok_or_else(|| "main window missing".to_string())?;
    app.run_on_main_thread(move || {
        if let Err(err) = win.set_always_on_top(false) {
            eprintln!("[dock] set_always_on_top(false) on hide failed: {err}");
        }
        if let Err(err) = win.hide() {
            eprintln!("[dock] hide() failed: {err}");
        }
    })
    .map_err(|e| e.to_string())
}

/// Toggle maximize / restore on CommandDock so operator can expand and read/copy full logs.
#[tauri::command]
fn dock_toggle_maximize(app: AppHandle) -> Result<bool, String> {
    static MANUAL_MAXIMIZED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    let win = app
        .get_webview_window("main")
        .ok_or_else(|| "main window missing".to_string())?;
    let cur_max = win.is_maximized().unwrap_or(false) || MANUAL_MAXIMIZED.load(Ordering::Relaxed);
    let next_max = !cur_max;
    MANUAL_MAXIMIZED.store(next_max, Ordering::Relaxed);
    app.run_on_main_thread(move || {
        if next_max {
            if let Err(err) = win.set_always_on_top(false) {
                eprintln!("[dock] set_always_on_top(false) on maximize failed: {err}");
            }
            if let Err(err) = win.maximize() {
                eprintln!("[dock] maximize() failed: {err}");
            }
            if !win.is_maximized().unwrap_or(false) {
                let cur = match win.current_monitor() {
                    Ok(m) => m,
                    Err(err) => {
                        eprintln!("[dock] current_monitor failed: {err}");
                        None
                    }
                };
                let mon = cur.or_else(|| match win.primary_monitor() {
                    Ok(m) => m,
                    Err(err) => {
                        eprintln!("[dock] primary_monitor failed: {err}");
                        None
                    }
                });
                if let Some(m) = mon {
                    let scale = m.scale_factor().max(1.0);
                    let w = ((m.size().width as f64) / scale - 24.0).max(900.0);
                    let h = ((m.size().height as f64) / scale - 64.0).max(520.0);
                    let x = (m.position().x as f64 / scale) + 12.0;
                    let y = (m.position().y as f64 / scale) + 32.0;
                    if let Err(err) = win.set_size(LogicalSize::new(w, h)) {
                        eprintln!("[dock] fallback maximize set_size failed: {err}");
                    }
                    if let Err(err) = win.set_position(LogicalPosition::new(x, y)) {
                        eprintln!("[dock] fallback maximize set_position failed: {err}");
                    }
                }
            }
        } else {
            if let Err(err) = win.unmaximize() {
                eprintln!("[dock] unmaximize() failed: {err}");
            }
            if let Some(g) = load_dock_geometry() {
                if let Err(err) = win.set_size(PhysicalSize::new(g.width, g.height)) {
                    eprintln!("[dock] restore set_size failed: {err}");
                }
                if let Err(err) = win.set_position(PhysicalPosition::new(g.x, g.y.max(32))) {
                    eprintln!("[dock] restore set_position failed: {err}");
                }
            } else if let Err(err) = win.set_size(LogicalSize::new(1440.0, 900.0)) {
                eprintln!("[dock] restore default size failed: {err}");
            }
        }
    })
    .map_err(|e| e.to_string())?;
    Ok(next_max)
}

fn parse_ui_profile_from_toml(raw: &str) -> (Option<String>, Vec<String>) {
    let mut in_ui = false;
    let mut profile: Option<String> = None;
    let mut modules: Vec<String> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_ui = trimmed.eq_ignore_ascii_case("[ui]");
            continue;
        }
        if !in_ui {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            if key == "profile" {
                let cleaned = val.trim_matches('"').trim_matches('\'').to_ascii_lowercase();
                if cleaned == "core" || cleaned == "full" {
                    profile = Some(cleaned);
                }
            } else if key == "modules" && val.starts_with('[') && val.ends_with(']') {
                for item in val[1..val.len() - 1].split(',') {
                    let m = item.trim().trim_matches('"').trim_matches('\'').to_string();
                    if !m.is_empty() {
                        modules.push(m);
                    }
                }
            }
        }
    }
    (profile, modules)
}

#[tauri::command]
fn workspace_profile() -> serde_json::Value {
    let env_profile = std::env::var("BUTTERSAUCE_PROFILE")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s == "core" || s == "full");

    let mut cfg_candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("BUTTERSAUCE_CONFIG") {
        if !p.trim().is_empty() {
            cfg_candidates.push(std::path::PathBuf::from(p.trim()));
        }
    }
    if let Ok(r) = std::env::var("BUTTERSAUCE_ROOT") {
        if !r.trim().is_empty() {
            cfg_candidates.push(std::path::PathBuf::from(r.trim()).join("buttersauce.toml"));
        }
    }
    cfg_candidates.push(std::path::PathBuf::from("buttersauce.toml"));
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().skip(1).take(6) {
            cfg_candidates.push(anc.join("buttersauce.toml"));
        }
    }
    if let Some(h) = home_dir() {
        cfg_candidates.push(h.join("buttersauce/buttersauce.toml"));
        cfg_candidates.push(h.join(".config/buttersauce/buttersauce.toml"));
    }
    let cfg_path = cfg_candidates
        .into_iter()
        .find(|p| p.is_file())
        .unwrap_or_else(|| std::path::PathBuf::from("buttersauce.toml"));

    let (toml_profile, toml_modules) = std::fs::read_to_string(&cfg_path)
        .map(|raw| parse_ui_profile_from_toml(&raw))
        .unwrap_or((None, Vec::new()));

    let profile = env_profile
        .or(toml_profile)
        .unwrap_or_else(|| "core".to_string());

    let all_modules = ["sky_hub", "geo_map", "vision_cam", "life_ops", "lab_bench"];
    let enabled_modules: Vec<String> = if profile == "full" {
        all_modules.iter().map(|s| (*s).to_string()).collect()
    } else {
        all_modules
            .iter()
            .filter(|m| {
                spatial_registry::WindowRole::parse(m)
                    .map(|r| r.is_enabled_in_profile(&profile, &toml_modules))
                    .unwrap_or(false)
            })
            .map(|s| (*s).to_string())
            .collect()
    };

    serde_json::json!({
        "profile": profile,
        "enabled_modules": enabled_modules,
    })
}

#[tauri::command]
async fn hive_autonomy_get() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/hive/autonomy", 4))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_autonomy_set_mode(mode: String) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post(
            "/api/hive/autonomy",
            &json!({ "action": "set_mode", "mode": mode }),
            5,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_autonomy_proposal_action(
    action: String,
    proposal_id: Option<String>,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post(
            "/api/hive/autonomy",
            &json!({ "action": action, "proposal_id": proposal_id }),
            5,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_autonomy_evaluate(
    topic: String,
    title: String,
    offer: String,
    confidence: f64,
    source: Option<String>,
    call_active: Option<bool>,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post(
            "/api/hive/autonomy",
            &json!({
                "action": "evaluate",
                "topic": topic,
                "title": title,
                "offer": offer,
                "confidence": confidence,
                "source": source.unwrap_or_else(|| "ambient_transcript".into()),
                "call_active": call_active,
            }),
            5,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_settings_keys_get() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/hive/settings/keys", 5))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_settings_keys_post(payload: serde_json::Value) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/settings/keys", &payload, 8)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_settings_vault_broker_get() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/hive/settings/vault-broker", 15))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_settings_vault_broker_drill() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        core_post_allow_statuses("/api/hive/settings/vault-broker/drill", &json!({}), 50, &[404, 502])
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_settings_models_get() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/hive/settings/models", 5))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_settings_models_post(
    payload: serde_json::Value,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/settings/models", &payload, 8)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_settings_models_discover(
    payload: serde_json::Value,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/settings/models/discover", &payload, 15)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_settings_mcp_get() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/hive/settings/mcp", 5))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_settings_mcp_post(payload: serde_json::Value) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/settings/mcp", &payload, 8)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_settings_mcp_probe(payload: serde_json::Value) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/settings/mcp/probe", &payload, 15)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_doctor_get() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/hive/doctor", 8))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_settings_workstation_get() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/hive/settings/workstation", 5))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_settings_workstation_post(
    payload: serde_json::Value,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/settings/workstation", &payload, 8)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_domotics_config_get() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/hive/domotics/config", 5))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_domotics_config_post(
    payload: serde_json::Value,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/domotics/config", &payload, 8)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_domotics_ha_states(
    payload: serde_json::Value,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/domotics/ha/states", &payload, 15)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_domotics_ha_service(
    payload: serde_json::Value,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post_allow_status("/api/hive/domotics/ha/service", &payload, 15, 409)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_domotics_mqtt_probe(
    payload: serde_json::Value,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/domotics/mqtt/probe", &payload, 15)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_manuals_list(category: Option<String>) -> Result<serde_json::Value, String> {
    let path = match category.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(cat) => format!("/api/hive/manuals?category={}", urlencoding_lite(cat)),
        None => "/api/hive/manuals".to_string(),
    };
    tauri::async_runtime::spawn_blocking(move || core_get(&path, 8))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_manuals_import(
    payload: serde_json::Value,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/manuals/import", &payload, 90)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_manuals_search(
    payload: serde_json::Value,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/manuals/search", &payload, 15)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_manuals_delete(manual_id: String) -> Result<serde_json::Value, String> {
    let clean = manual_id.trim().to_string();
    if clean.is_empty() {
        return Err("manual_id required".into());
    }
    let path = format!("/api/hive/manuals/{}", urlencoding_lite(&clean));
    tauri::async_runtime::spawn_blocking(move || core_delete(&path, 8))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn hive_missions_list() -> Result<serde_json::Value, String> {
    core_get("/api/hive/missions?limit=25", 4)
}

#[tauri::command]
fn hive_mission_create(goal: String, approval_required: bool) -> Result<serde_json::Value, String> {
    core_post(
        "/api/hive/missions",
        &json!({ "goal": goal, "approval_required": approval_required }),
        5,
    )
}

#[tauri::command]
fn hive_mission_action(mission_id: String, action: String) -> Result<serde_json::Value, String> {
    let path = match action.trim().to_ascii_lowercase().as_str() {
        "approve" => "/api/hive/missions/approve",
        "cancel" => "/api/hive/missions/cancel",
        other => return Err(format!("unknown mission action `{other}`")),
    };
    core_post(path, &json!({ "mission_id": mission_id }), 4)
}

fn mcp_status_path(refresh: bool) -> &'static str {
    if refresh {
        "/api/hive/mcp?refresh=true"
    } else {
        "/api/hive/mcp"
    }
}

#[tauri::command]
fn hive_mcp_status(refresh: bool) -> Result<serde_json::Value, String> {
    core_get(mcp_status_path(refresh), 8)
}

#[tauri::command]
async fn hive_turn_log(limit: usize) -> Result<serde_json::Value, String> {
    let clamped = limit.clamp(1, 200);
    tauri::async_runtime::spawn_blocking(move || {
        core_get(&format!("/api/hive/turn-log?limit={clamped}"), 5)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_turn_detail(turn_id: String) -> Result<serde_json::Value, String> {
    let tid = turn_id.trim().to_string();
    if tid.is_empty() {
        return Err("turn_id required".into());
    }
    let encoded = urlencoding_lite(&tid);
    tauri::async_runtime::spawn_blocking(move || {
        core_get(&format!("/api/hive/turn-log/{encoded}"), 5)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Probe camera via Hive Mind pane action (no local CLI spawn).
#[tauri::command]
fn camera_probe() -> Result<serde_json::Value, String> {
    core_post(
        "/api/hive/pane/action",
        &json!({ "action": "camera_probe", "args": {} }),
        3,
    )
}

/// Restore CommandDock from minimized / hidden; re-apply always-on-top.
#[tauri::command]
fn dock_restore(app: AppHandle) -> Result<(), String> {
    let win = app
        .get_webview_window("main")
        .ok_or_else(|| "main window missing".to_string())?;
    app.run_on_main_thread(move || {
        focus_window_logged(&win);
        if let Err(err) = win.set_always_on_top(true) {
            eprintln!("[dock] set_always_on_top(true) on restore failed: {err}");
        }
    })
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn lab_list_ports() -> Result<serde_json::Value, String> {
    let mut ports = Vec::new();
    let rd = std::fs::read_dir("/dev").map_err(|e| e.to_string())?;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with("ttyUSB") || name.starts_with("ttyACM") || name.starts_with("rfcomm") {
            ports.push(format!("/dev/{name}"));
        }
    }
    ports.sort();
    Ok(json!({ "ok": true, "ports": ports }))
}

#[tauri::command]
fn life_ctl(kind: String, wait: String) -> Result<serde_json::Value, String> {
    core_post(
        "/api/hive/pane/action",
        &json!({ "action": "life", "args": { "kind": kind, "wait": wait } }),
        25,
    )
}

#[tauri::command]
async fn hive_pane_action(
    action: String,
    args: serde_json::Value,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post(
            "/api/hive/pane/action",
            &json!({ "action": action, "args": args }),
            30,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn memory_search(query: String, limit: Option<u32>) -> Result<serde_json::Value, String> {
    let q = urlencoding_lite(&query);
    let lim = limit.unwrap_or(150).clamp(1, 200);
    tauri::async_runtime::spawn_blocking(move || {
        core_get(&format!("/api/hive/memory/search?q={q}&limit={lim}"), 8)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn resolve_research_privacy_config(
    local_only: bool,
    has_gemini_key: bool,
    has_openrouter_key: bool,
) -> serde_json::Value {
    let mut providers: Vec<&'static str> = Vec::new();
    if !local_only {
        if has_gemini_key {
            providers.push("Gemini Search");
        }
        if has_openrouter_key {
            providers.push("Perplexity Sonar");
        }
        providers.push("DuckDuckGo");
        providers.push("Wikipedia");
    }
    json!({
        "ok": true,
        "local_only": local_only,
        "mode": if local_only { "local_only" } else { "network_allowed" },
        "configured_providers": providers,
    })
}

#[tauri::command]
fn research_privacy_config() -> serde_json::Value {
    let local_only = is_local_only_env();
    let has_gemini = ["GEMINI_API_KEY", "GOOGLE_API_KEY"].iter().any(|k| {
        std::env::var(k)
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
    });
    let has_openrouter = std::env::var("OPENROUTER_API_KEY")
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    resolve_research_privacy_config(local_only, has_gemini, has_openrouter)
}

fn validate_external_http_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("URL is empty".into());
    }
    if trimmed.chars().any(char::is_whitespace) || trimmed.chars().any(char::is_control) {
        return Err("URL contains whitespace or control characters".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = if lower.starts_with("https://") {
        &trimmed[8..]
    } else if lower.starts_with("http://") {
        &trimmed[7..]
    } else {
        return Err("only http:// and https:// URLs are permitted".into());
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err("URL has missing or unsafe authority".into());
    }
    Ok(trimmed.to_string())
}

#[tauri::command]
fn research_open_url(app: AppHandle, url: String) -> Result<serde_json::Value, String> {
    use tauri_plugin_opener::OpenerExt;
    let safe = validate_external_http_url(&url)?;
    app.opener()
        .open_url(&safe, None::<&str>)
        .map_err(|e| format!("failed to open URL: {e}"))?;
    Ok(json!({ "ok": true, "url": safe }))
}

#[tauri::command]
fn memory_stats() -> Result<serde_json::Value, String> {
    core_get("/api/hive/memory/stats", 6)
}

#[tauri::command]
fn graph_recent(limit: Option<u32>) -> Result<serde_json::Value, String> {
    let lim = limit.unwrap_or(160).clamp(1, 250);
    core_get(&format!("/api/hive/graph/recent?limit={lim}"), 8)
}

/// Glass cannot Bearer-auth fetch from the webview — bridge /location via Hive Mind.
#[tauri::command]
fn hive_location() -> Result<serde_json::Value, String> {
    core_get("/location", 3)
}

#[tauri::command]
fn hive_geo_last() -> Result<serde_json::Value, String> {
    core_get("/api/hive/geo/last", 4)
}

fn is_local_only_env() -> bool {
    std::env::var("BUTTERSAUCE_LOCAL_ONLY")
        .ok()
        .map(|v| {
            let trimmed = v.trim();
            trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
        })
        .unwrap_or(false)
}

fn parse_loopback_tile_template(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if val.chars().any(char::is_whitespace) || val.chars().any(char::is_control) {
        return Err("invalid BUTTERSAUCE_GEO_TILE_URL: whitespace or control chars".into());
    }
    let is_loopback = val.starts_with("http://127.0.0.1:")
        || val.starts_with("http://localhost:")
        || val.starts_with("http://[::1]:");
    if !is_loopback {
        return Err(
            "invalid BUTTERSAUCE_GEO_TILE_URL: only loopback http://127.0.0.1|localhost|[::1]:<port> allowed"
                .into(),
        );
    }
    if !val.contains("{z}") || !val.contains("{x}") || !val.contains("{y}") {
        return Err("invalid BUTTERSAUCE_GEO_TILE_URL: must contain {z}, {x}, and {y}".into());
    }
    Ok(Some(val.to_string()))
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

type TileCacheMap = std::collections::HashMap<(u32, u32, u32), String>;

fn geo_tile_cache() -> &'static std::sync::Mutex<TileCacheMap> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<TileCacheMap>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(TileCacheMap::new()))
}

fn resolve_geo_tile_config(
    local_only: bool,
    tile_url_env: Option<&str>,
    dark_tiles_env: Option<&str>,
) -> serde_json::Value {
    match parse_loopback_tile_template(tile_url_env) {
        Ok(Some(_)) => {
            let dark_tiles = dark_tiles_env
                .map(|v| !(v.trim() == "0" || v.trim().eq_ignore_ascii_case("false")))
                .unwrap_or(true);
            json!({
                "ok": true,
                "local_only": local_only,
                "tile_mode": "local_tile_server",
                "provider_label": "LOCAL TILES",
                "attribution": "Local Tile Cache (OSM Schema)",
                "dark_tiles": dark_tiles,
            })
        }
        Ok(None) if local_only => json!({
            "ok": true,
            "local_only": true,
            "tile_mode": "local_only",
            "provider_label": "LOCAL ONLY",
            "attribution": null,
            "dark_tiles": true,
        }),
        Ok(None) => json!({
            "ok": true,
            "local_only": false,
            "tile_mode": "osm",
            "provider_label": "OSM",
            "attribution": "© OpenStreetMap contributors",
            "dark_tiles": false,
        }),
        Err(err) => json!({
            "ok": false,
            "local_only": local_only,
            "tile_mode": "local_only",
            "provider_label": "LOCAL ONLY",
            "attribution": null,
            "dark_tiles": true,
            "error": err,
        }),
    }
}

#[tauri::command]
fn geo_tile_config() -> serde_json::Value {
    let tile_env = std::env::var("BUTTERSAUCE_GEO_TILE_URL").ok();
    let dark_env = std::env::var("BUTTERSAUCE_GEO_TILE_DARK").ok();
    resolve_geo_tile_config(
        is_local_only_env(),
        tile_env.as_deref(),
        dark_env.as_deref(),
    )
}

#[tauri::command]
async fn geo_fetch_tile(
    z: u32,
    x: u32,
    y: u32,
    bypass_cache: Option<bool>,
) -> Result<serde_json::Value, String> {
    if z > 19 {
        return Err(format!("tile zoom {z} out of range (0..=19)"));
    }
    let max_coord = 1u32 << z;
    if x >= max_coord || y >= max_coord {
        return Err(format!("tile coord ({z}/{x}/{y}) out of bounds"));
    }
    let skip_cache = bypass_cache.unwrap_or(false);
    let local_only = is_local_only_env();
    let tile_template =
        parse_loopback_tile_template(std::env::var("BUTTERSAUCE_GEO_TILE_URL").ok().as_deref())?;

    if skip_cache {
        if let Ok(mut guard) = geo_tile_cache().lock() {
            guard.clear();
        }
    } else if let Ok(guard) = geo_tile_cache().lock() {
        if let Some(cached) = guard.get(&(z, x, y)) {
            let (provider, attribution) = if tile_template.is_some() {
                ("LOCAL TILES", "Local Tile Cache (OSM Schema)")
            } else {
                ("OSM", "© OpenStreetMap contributors")
            };
            return Ok(json!({
                "ok": true,
                "data_url": cached,
                "provider": provider,
                "attribution": attribution,
                "cached": true,
            }));
        }
    }

    let (url, provider, attribution) = match tile_template {
        Some(tpl) => (
            tpl.replace("{z}", &z.to_string())
                .replace("{x}", &x.to_string())
                .replace("{y}", &y.to_string()),
            "LOCAL TILES",
            "Local Tile Cache (OSM Schema)",
        ),
        None if local_only => {
            return Err("local_only mode: external tile requests disabled".into());
        }
        None => (
            format!("https://tile.openstreetmap.org/{z}/{x}/{y}.png"),
            "OSM",
            "© OpenStreetMap contributors",
        ),
    };

    tauri::async_runtime::spawn_blocking(move || {
        use std::io::Read;
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(2))
            .timeout_read(Duration::from_secs(4))
            .build();
        let resp = agent
            .get(&url)
            .set("User-Agent", "BUTTERSAUCE-Deck/0.1 (local-desktop)")
            .call()
            .map_err(|e| format!("tile fetch failed: {e}"))?;
        let content_type = resp
            .header("Content-Type")
            .unwrap_or("image/png")
            .split(';')
            .next()
            .unwrap_or("image/png")
            .trim()
            .to_string();
        if !content_type.starts_with("image/") {
            return Err(format!("unexpected tile content-type `{content_type}`"));
        }
        let mut buf = Vec::with_capacity(16_384);
        resp.into_reader()
            .take(512 * 1024)
            .read_to_end(&mut buf)
            .map_err(|e| format!("tile read failed: {e}"))?;
        if buf.is_empty() {
            return Err("empty tile response".into());
        }
        let data_url = format!("data:{content_type};base64,{}", encode_base64(&buf));
        if let Ok(mut guard) = geo_tile_cache().lock() {
            if guard.len() >= 256 {
                guard.clear();
            }
            guard.insert((z, x, y), data_url.clone());
        }
        Ok(json!({
            "ok": true,
            "data_url": data_url,
            "provider": provider,
            "attribution": attribution,
            "cached": false,
        }))
    })
    .await
    .map_err(|e| format!("tile task failed: {e}"))?
}

#[tauri::command]
async fn geo_route_osrm(
    from_lat: f64,
    from_lon: f64,
    to_lat: f64,
    to_lon: f64,
) -> Result<serde_json::Value, String> {
    if !from_lat.is_finite()
        || !from_lon.is_finite()
        || !to_lat.is_finite()
        || !to_lon.is_finite()
    {
        return Err("non-finite coordinates for OSRM route".into());
    }
    if is_local_only_env() {
        return Ok(json!({
            "ok": false,
            "local_only": true,
            "error": "local_only mode: external OSRM routing disabled",
        }));
    }
    let url = format!(
        "https://router.project-osrm.org/route/v1/driving/{from_lon:.6},{from_lat:.6};{to_lon:.6},{to_lat:.6}?overview=full&geometries=geojson"
    );
    tauri::async_runtime::spawn_blocking(move || {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(2))
            .timeout_read(Duration::from_secs(4))
            .build();
        let resp = agent
            .get(&url)
            .set("User-Agent", "BUTTERSAUCE-Deck/0.1 (local-desktop)")
            .call()
            .map_err(|e| format!("OSRM route unavailable: {e}"))?;
        let data = resp
            .into_json::<serde_json::Value>()
            .map_err(|e| format!("OSRM json decode failed: {e}"))?;
        let Some(route) = data.pointer("/routes/0") else {
            return Ok(json!({ "ok": false, "error": "no route returned" }));
        };
        let coords: Vec<[f64; 2]> = route
            .pointer("/geometry/coordinates")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|pt| {
                        let lon = pt.get(0)?.as_f64()?;
                        let lat = pt.get(1)?.as_f64()?;
                        if lat.is_finite() && lon.is_finite() {
                            Some([lat, lon])
                        } else {
                            None
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(json!({
            "ok": !coords.is_empty(),
            "coords": coords,
            "distance_m": route.get("distance").and_then(|v| v.as_f64()),
            "duration_s": route.get("duration").and_then(|v| v.as_f64()),
        }))
    })
    .await
    .map_err(|e| format!("OSRM task failed: {e}"))?
}

const DEFAULT_CAMERA_HTTP: &str = "http://127.0.0.1:8765";

fn parse_camera_http_base(raw: Option<&str>) -> Result<String, String> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(DEFAULT_CAMERA_HTTP.to_string());
    };
    parse_hive_http_base(Some(val), false)
        .map_err(|e| e.replace("BUTTERSAUCE_HIVE_HTTP", "BUTTERSAUCE_CAMERA_HTTP"))
}

fn camera_http_base() -> Result<String, String> {
    let raw = std::env::var_os("BUTTERSAUCE_CAMERA_HTTP")
        .and_then(|v| v.into_string().map(Some).unwrap_or(None));
    parse_camera_http_base(raw.as_deref())
}

fn build_camera_stream_url_for_base(base: &str, secret: Option<&str>) -> String {
    let clean = base.trim_end_matches('/');
    match secret.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => format!(
            "{clean}/stream/camera.mjpeg?token={}",
            urlencoding_lite(raw)
        ),
        None => format!("{clean}/stream/camera.mjpeg"),
    }
}

#[tauri::command]
fn camera_stream_url() -> Result<String, String> {
    let base = camera_http_base()?;
    let trimmed = base.trim_end_matches('/');
    // Mint a short-lived scoped camera stream token via Bearer auth (avoiding long-lived secret in DOM URL).
    if let Some(auth) = hive_bearer() {
        let token_url = format!("{trimmed}/stream/token");
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(1))
            .timeout_read(Duration::from_secs(2))
            .build();
        if let Ok(resp) = agent
            .post(&token_url)
            .set("Authorization", &auth)
            .send_json(json!({}))
        {
            if let Ok(val) = resp.into_json::<Value>() {
                if let Some(tok) = val.get("token").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    return Ok(format!("{trimmed}/stream/camera.mjpeg?token={}", urlencoding_lite(tok)));
                }
            }
        }
    }
    Ok(build_camera_stream_url_for_base(
        &base,
        hive_secret().as_deref(),
    ))
}

#[tauri::command]
async fn hive_vision_screen_stream_url(
    fps: Option<u64>,
    window_id: Option<u32>,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let base = hive_http_base()?;
        let res = core_post("/api/hive/vision/stream-token", &json!({ "scope": "screen" }), 5)?;
        let tok = res
            .get("token")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing screen stream token".to_string())?;
        let fps_clamped = fps.unwrap_or(4).clamp(1, 10);
        let mut url = format!(
            "{}/api/hive/screen/stream.mjpeg?token={}&fps={fps_clamped}",
            base.trim_end_matches('/'),
            urlencoding_lite(tok)
        );
        if let Some(wid) = window_id {
            url.push_str(&format!("&window_id={wid}"));
        }
        Ok(json!({
            "ok": true,
            "url": url,
            "expires_in_secs": res.get("expires_in_secs").and_then(Value::as_u64).unwrap_or(120),
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_vision_screen_stats() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/hive/vision/screen/stats", 4))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_vision_screen_stop() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_post("/api/hive/vision/screen/stop", &json!({}), 4))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_vision_windows_list() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/hive/vision/windows", 5))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_vision_windows_allow(
    payload: serde_json::Value,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/vision/windows/allow", &payload, 6)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_vision_timeline_get() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/hive/vision/timeline", 5))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_vision_watch_set(enabled: bool) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/vision/watch", &json!({ "enabled": enabled }), 5)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_vision_presence_pending() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/hive/vision/presence/pending", 4))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_vision_presence_respond(decision: String) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post_allow_status(
            "/api/hive/vision/presence/respond",
            &json!({ "decision": decision }),
            8,
            409,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_workspace_files(
    q: Option<String>,
    limit: Option<usize>,
) -> Result<serde_json::Value, String> {
    let mut path = format!("/api/hive/workspace/files?limit={}", limit.unwrap_or(40).clamp(1, 120));
    if let Some(query) = q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        path.push_str(&format!("&q={}", urlencoding_lite(query)));
    }
    tauri::async_runtime::spawn_blocking(move || core_get(&path, 5))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_sentinel_status() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/hive/sentinel/status", 5))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_sentinel_cargo_check(
    payload: serde_json::Value,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/sentinel/cargo-check", &payload, 120)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_skills_list() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/hive/skills", 6))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_skills_upsert(payload: serde_json::Value) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || core_post("/api/hive/skills", &payload, 8))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_skills_delete(name: String) -> Result<serde_json::Value, String> {
    let clean = name.trim().to_string();
    if clean.is_empty() {
        return Err("skill name required".into());
    }
    let path = format!("/api/hive/skills/{}", urlencoding_lite(&clean));
    tauri::async_runtime::spawn_blocking(move || core_delete(&path, 6))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_skills_run(name: String, input: String) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/skills/run", &json!({ "name": name, "input": input }), 120)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_skills_distill(turn_id: String) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/skills/distill", &json!({ "turn_id": turn_id }), 8)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_skills_export() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/hive/skills/export", 6))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_skills_import(payload: serde_json::Value) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || core_post("/api/hive/skills/import", &payload, 8))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_voice_settings_post(payload: serde_json::Value) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/voice/settings", &payload, 6)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_voice_scan_folder(folder: String) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/voice/scan-folder", &json!({ "folder": folder, "limit": 50 }), 15)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_voice_test_verify(wav_b64: String) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/hive/voice/test-verify", &json!({ "wav_b64": wav_b64 }), 15)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_voice_status() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(|| core_get("/api/hive/voice/status", 5))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_calibration_prompts(
    distance: Option<String>,
    tv: Option<String>,
) -> Result<serde_json::Value, String> {
    let d = distance.unwrap_or_else(|| "desk".into());
    let t = tv.unwrap_or_else(|| "off".into());
    let path = format!(
        "/api/voice/calibration/prompts?distance={}&tv={}",
        urlencoding_lite(&d),
        urlencoding_lite(&t)
    );
    tauri::async_runtime::spawn_blocking(move || core_get(&path, 5))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_calibration_mute(muted: bool) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/voice/calibration/mute", &json!({ "muted": muted }), 4)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn hive_calibration_save(payload: serde_json::Value) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        core_post("/api/voice/calibration/save", &payload, 15)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Authenticated streaming Ask relay: connects to `POST /api/hive/ask/stream` with Bearer auth
/// and emits live `buttersauce-ask-stream` events (`stage`, `token`, `done`, `error`) into the webview.
#[tauri::command]
async fn hive_ask_stream(
    app: AppHandle,
    text: String,
    files: Option<Vec<String>>,
    inline_files: Option<Vec<serde_json::Value>>,
    folders: Option<Vec<String>>,
    attach_errors: Option<bool>,
) -> Result<serde_json::Value, String> {
    let attached = files.unwrap_or_default();
    let inline_attached = inline_files.unwrap_or_default();
    let attached_folders = folders.unwrap_or_default();
    let want_errors = attach_errors.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || {
        let base = hive_http_base()?;
        let url = format!("{base}/api/hive/ask/stream");
        let mut req = http_agent(180).post(&url);
        if let Some(auth) = hive_bearer() {
            req = req.set("Authorization", &auth);
        }
        let resp = req
            .send_json(json!({
                "text": text,
                "files": attached,
                "inline_files": inline_attached,
                "folders": attached_folders,
                "attach_errors": want_errors
            }))
            .map_err(format_ureq_error)?;
        let reader = std::io::BufReader::new(resp.into_reader());
        let mut cur_event = String::from("message");
        let mut cur_data = String::new();
        let mut final_payload = json!({ "ok": true });
        for line in std::io::BufRead::lines(reader) {
            let line = line.map_err(|e| format!("ask stream read: {e}"))?;
            if line.is_empty() {
                if !cur_data.is_empty() {
                    let parsed: Value = serde_json::from_str(&cur_data)
                        .unwrap_or_else(|_| json!({ "raw": cur_data }));
                    let ev_obj = json!({ "event": cur_event, "data": parsed });
                    if let Err(err) = app.emit("buttersauce-ask-stream", &ev_obj) {
                        eprintln!("[deck] emit buttersauce-ask-stream failed: {err}");
                    }
                    if cur_event == "done" {
                        final_payload = parsed;
                    }
                    cur_data.clear();
                }
                cur_event = String::from("message");
                continue;
            }
            if let Some(rest) = line.strip_prefix("event:") {
                cur_event = rest.trim().to_string();
            } else if let Some(rest) = line.strip_prefix("data:") {
                if !cur_data.is_empty() {
                    cur_data.push('\n');
                }
                cur_data.push_str(rest.trim_start());
            }
        }
        Ok(final_payload)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn camera_info() -> Result<serde_json::Value, String> {
    let base = camera_http_base()?;
    let url = format!("{}/stream/camera.info", base.trim_end_matches('/'));
    let auth = hive_bearer();
    tauri::async_runtime::spawn_blocking(move || {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(2))
            .timeout_read(Duration::from_secs(3))
            .build();
        let mut req = agent.get(&url);
        if let Some(auth_val) = auth {
            req = req.set("Authorization", &auth_val);
        }
        let resp = req.call().map_err(|e| format!("camera_info failed: {e}"))?;
        resp.into_json::<serde_json::Value>()
            .map_err(|e| format!("camera_info json: {e}"))
    })
    .await
    .map_err(|e| format!("camera_info task failed: {e}"))?
}

#[tauri::command]
async fn camera_frame_snapshot() -> Result<serde_json::Value, String> {
    let base = camera_http_base()?;
    let url = format!("{}/stream/camera.jpg", base.trim_end_matches('/'));
    let auth = hive_bearer();
    tauri::async_runtime::spawn_blocking(move || {
        use std::io::Read;
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(2))
            .timeout_read(Duration::from_secs(3))
            .build();
        let mut req = agent.get(&url);
        if let Some(auth_val) = auth {
            req = req.set("Authorization", &auth_val);
        }
        let resp = req
            .call()
            .map_err(|e| format!("camera_frame_snapshot failed: {e}"))?;
        let content_type = resp
            .header("Content-Type")
            .unwrap_or("image/jpeg")
            .split(';')
            .next()
            .unwrap_or("image/jpeg")
            .trim()
            .to_string();
        if !content_type.starts_with("image/") {
            return Err(format!("unexpected frame content-type `{content_type}`"));
        }
        let seq = resp
            .header("X-Frame-Seq")
            .and_then(|v| v.parse::<u64>().ok());
        let age_ms = resp
            .header("X-Frame-Age-Ms")
            .and_then(|v| v.parse::<u64>().ok());
        let motion_pct = resp
            .header("X-Motion-Pct")
            .and_then(|v| v.parse::<f64>().ok());
        let motion_region = resp.header("X-Motion-Region").map(str::to_string);
        let mut buf = Vec::with_capacity(65_536);
        resp.into_reader()
            .take(4 * 1024 * 1024)
            .read_to_end(&mut buf)
            .map_err(|e| format!("frame read failed: {e}"))?;
        if buf.is_empty() {
            return Err("empty camera frame response".into());
        }
        let data_url = format!("data:{content_type};base64,{}", encode_base64(&buf));
        Ok(json!({
            "ok": true,
            "data_url": data_url,
            "bytes": buf.len(),
            "seq": seq,
            "age_ms": age_ms,
            "motion_pct": motion_pct,
            "motion_region": motion_region,
        }))
    })
    .await
    .map_err(|e| format!("camera_frame_snapshot task failed: {e}"))?
}

fn resolve_vision_privacy_config(
    local_only: bool,
    camera_base: &str,
    cloud_provider_env: Option<&str>,
    local_model_env: Option<&str>,
    has_cloud_key: bool,
) -> serde_json::Value {
    let provider = cloud_provider_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("nim")
        .to_ascii_lowercase();
    let local_model = local_model_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("qwen2.5vl:3b");
    // Loopback CSP (`http://127.0.0.1:*`) supports live MJPEG on all loopback ports;
    // snapshot transport is strictly an explicit fallback on MJPEG stream error.
    let use_snapshot_transport = false;
    json!({
        "ok": true,
        "local_only": local_only,
        "cloud_provider": provider,
        "cloud_keys_configured": !local_only && has_cloud_key,
        "local_vision_model": local_model,
        "camera_base": camera_base,
        "use_snapshot_transport": use_snapshot_transport,
    })
}

#[tauri::command]
fn vision_privacy_config() -> serde_json::Value {
    let local_only = is_local_only_env();
    let camera_base = camera_http_base().unwrap_or_else(|_| DEFAULT_CAMERA_HTTP.to_string());
    let cloud_provider = std::env::var("BUTTERSAUCE_CLOUD_VISION_PROVIDER").ok();
    let local_model = std::env::var("BUTTERSAUCE_LOCAL_VISION_MODEL").ok();
    let has_cloud_key = [
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "OPENROUTER_API_KEY",
        "NVIDIA_NIM_API_KEY",
        "NVIDIA_API_KEY",
    ]
    .iter()
    .any(|k| {
        std::env::var(k)
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
    });
    resolve_vision_privacy_config(
        local_only,
        &camera_base,
        cloud_provider.as_deref(),
        local_model.as_deref(),
        has_cloud_key,
    )
}

#[tauri::command]
fn worktree_action(
    action: String,
    repo: Option<String>,
    run_check: Option<bool>,
) -> Result<serde_json::Value, String> {
    let kind = match action.as_str() {
        "approve_merge" => "worktree_approve",
        "reject_clean" => "worktree_reject",
        other => other,
    };
    let mut args = serde_json::Map::new();
    if let Some(r) = repo {
        let trimmed = r.trim();
        if !trimmed.is_empty() {
            args.insert("repo".into(), json!(trimmed));
        }
    }
    if let Some(check) = run_check {
        args.insert("run_check".into(), json!(check));
    }
    core_post(
        "/api/hive/pane/action",
        &json!({ "action": kind, "args": args }),
        25,
    )
}

fn urlencoding_lite(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn dispatch_sse(app: &AppHandle, event: &str, data: &str) {
    if data.is_empty() {
        return;
    }
    let payload: Value = serde_json::from_str(data).unwrap_or_else(|_| json!({ "raw": data }));
    let envelope = json!({
        "event": event,
        "data": payload,
    });
    emit_logged(app, "buttersauce-core", envelope);
}

/// Optional camera/stream fan-out on :8765 — never owns hive connection status.
/// Hive Mind live path is `hive_sse` (`/recent` + `/sse` on :7855). The old
/// `/api/events` route does not exist on buttersauce-hive and was spamming
/// `buttersauce-core-status { connected: false }` over a healthy hive SSE link.
fn camera_sse_bridge_loop(app: AppHandle) {
    let enabled = std::env::var("BUTTERSAUCE_CAMERA_SSE")
        .ok()
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if !enabled {
        return;
    }
    let base = std::env::var("BUTTERSAUCE_CAMERA_SSE_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:8765/sse".into());
    let mut fail_streak: u32 = 0;
    loop {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(3))
            .timeout_read(Duration::from_secs(120))
            .build();
        match agent.get(&base).call() {
            Ok(resp) => {
                fail_streak = 0;
                let reader = BufReader::new(resp.into_reader());
                let mut event = String::from("message");
                let mut data = String::new();
                for line in reader.lines() {
                    let Ok(line) = line else {
                        break;
                    };
                    match classify_sse_line(&line) {
                        SseLine::KeepAlive | SseLine::Other => {}
                        SseLine::Event(name) => event = name,
                        SseLine::Data(chunk) => {
                            if !data.is_empty() {
                                data.push('\n');
                            }
                            data.push_str(&chunk);
                        }
                        SseLine::Dispatch => {
                            dispatch_sse(&app, &event, &data);
                            event = String::from("message");
                            data.clear();
                        }
                    }
                }
            }
            Err(err) => {
                eprintln!("[deck] camera_sse connect failed: {err}");
                let wait = sse_backoff_ms(fail_streak);
                fail_streak = fail_streak.saturating_add(1);
                std::thread::sleep(Duration::from_millis(wait));
                continue;
            }
        }
        let wait = sse_backoff_ms(fail_streak);
        fail_streak = fail_streak.saturating_add(1);
        std::thread::sleep(Duration::from_millis(wait));
    }
}

fn read_json_file(path: &PathBuf) -> Option<Value> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Local listen/voice JSON → `buttersauce-voice` (no HTTP poll from the webview).
fn voice_bridge_loop(app: AppHandle) {
    let dir = logs_dir();
    let voice_path = dir.join("voice-live.json");
    let listen_path = dir.join("listen-live.json");
    let mut last = String::new();
    loop {
        let mut payload = json!({});
        if let Some(v) = read_json_file(&voice_path) {
            if let Some(obj) = v.as_object() {
                for (k, val) in obj {
                    payload[k] = val.clone();
                }
            }
        }
        if let Some(v) = read_json_file(&listen_path) {
            if let Some(obj) = v.as_object() {
                for (k, val) in obj {
                    payload[k] = val.clone();
                }
            }
        }
        let ser = payload.to_string();
        if ser != last && ser != "{}" {
            last = ser;
            emit_logged(&app, "buttersauce-voice", payload);
        }
        std::thread::sleep(Duration::from_millis(80));
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                focus_window_logged(&w);
            }
        }))
        .setup(|app| {
            let handle = app.handle().clone();
            apply_initial_dock_geometry(&handle);
            // System tray — restore dock (minimize/unminimize proof path).
            {
                use tauri::menu::{Menu, MenuItem};
                use tauri::tray::TrayIconBuilder;
                let show = MenuItem::with_id(app, "show", "Show BUTTERSAUCE Dock", true, None::<&str>)?;
                let quit = MenuItem::with_id(app, "quit", "Quit Deck", true, None::<&str>)?;
                let menu = Menu::with_items(app, &[&show, &quit])?;
                let tray_handle = handle.clone();
                let _tray = TrayIconBuilder::new()
                    .icon(app.default_window_icon().cloned().ok_or("no tray icon")?)
                    .menu(&menu)
                    .tooltip("BUTTERSAUCE Deck")
                    .on_menu_event(move |app, event| match event.id.as_ref() {
                        "show" => {
                            if let Err(err) = dock_restore(app.clone()) {
                                eprintln!("[deck] tray restore failed: {err}");
                            }
                            emit_logged(
                                app,
                                "silent-feed",
                                json!({ "line": "tray restore dock" }),
                            );
                        }
                        "quit" => {
                            app.exit(0);
                        }
                        _ => {}
                    })
                    .on_tray_icon_event(move |_tray, event| {
                        if let tauri::tray::TrayIconEvent::Click {
                            button: tauri::tray::MouseButton::Left,
                            button_state: tauri::tray::MouseButtonState::Up,
                            ..
                        } = event
                        {
                            if let Err(err) = dock_restore(tray_handle.clone()) {
                                eprintln!("[deck] tray click restore failed: {err}");
                            }
                            emit_logged(
                                &tray_handle,
                                "silent-feed",
                                json!({ "line": "tray click restore" }),
                            );
                        }
                    })
                    .build(app)?;
            }
            // Hotkey Ctrl+Shift+Space → restore / focus dock.
            {
                use tauri_plugin_global_shortcut::{
                    Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState,
                };
                let sc = Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::Space);
                let hot_handle = handle.clone();
                let sc_match = sc;
                app.handle().plugin(
                    tauri_plugin_global_shortcut::Builder::new()
                        .with_handler(move |_app, shortcut, event| {
                            if event.state == ShortcutState::Pressed && *shortcut == sc_match {
                                if let Err(err) = dock_restore(hot_handle.clone()) {
                                    eprintln!("[deck] hotkey restore failed: {err}");
                                }
                                emit_logged(
                                    &hot_handle,
                                    "silent-feed",
                                    json!({ "line": "hotkey Ctrl+Shift+Space restore" }),
                                );
                            }
                        })
                        .build(),
                )?;
                app.global_shortcut().register(sc)?;
            }
            std::thread::Builder::new()
                .name("buttersauce-camera-sse".into())
                .spawn({
                    let h = handle.clone();
                    move || camera_sse_bridge_loop(h)
                })
                .map_err(|e| e.to_string())?;
            std::thread::Builder::new()
                .name("buttersauce-voice".into())
                .spawn({
                    let h = handle.clone();
                    move || voice_bridge_loop(h)
                })
                .map_err(|e| e.to_string())?;
            hud_manager::spawn_bus_thread(handle.clone())?;
            hive_sse::spawn_hive_sse_thread(handle.clone())?;
            // Live proof: BUTTERSAUCE_HUD_PROOF_MINIMIZE=1 → minimize then restore (journal proof).
            if std::env::var_os("BUTTERSAUCE_HUD_PROOF_MINIMIZE").as_deref()
                == Some(std::ffi::OsStr::new("1"))
            {
                let app = handle.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(1200));
                    eprintln!("[hud-proof] minimize sequence start");
                    if let Err(err) = dock_minimize(app.clone()) {
                        eprintln!("[hud-proof] dock_minimize failed: {err}");
                    }
                    std::thread::sleep(Duration::from_millis(1500));
                    eprintln!("[hud-proof] restore after minimize");
                    if let Err(err) = dock_restore(app.clone()) {
                        eprintln!("[hud-proof] dock_restore failed: {err}");
                    }
                });
            }
            // Live proof: BUTTERSAUCE_HUD_PROOF_OPEN=geo_map (or comma list) opens after dock is up.
            if let Some(roles) = std::env::var_os("BUTTERSAUCE_HUD_PROOF_OPEN")
                .and_then(|v| v.into_string().map(|s| s.trim().to_string()).map(Some).unwrap_or(None))
            {
                if !roles.is_empty() {
                    let app = handle.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(900));
                        for role in roles.split(',') {
                            let role = role.trim();
                            if role.is_empty() {
                                continue;
                            }
                            let app2 = app.clone();
                            let role = role.to_string();
                            run_on_main_logged(&app2.clone(), "hud_proof_open", move || {
                                match hud_manager::hud_open_role(app2.clone(), role.clone()) {
                                    Ok(id) => {
                                        eprintln!("[hud-proof] opened {role} -> {id} (Interactive Ready — no static pack)");
                                        emit_logged(
                                            &app2,
                                            "silent-feed",
                                            json!({ "line": format!("proof opened {role} → {id}") }),
                                        );
                                    }
                                    Err(e) => eprintln!("[hud-proof] open {role} failed: {e}"),
                                }
                            });
                            std::thread::sleep(Duration::from_millis(400));
                        }
                    });
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) = event {
                    if let Some(w) = window.app_handle().get_webview_window("main") {
                        save_dock_geometry(&w);
                    }
                }
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let label = window.label().to_string();
                // Never destroy from × — hide for warm reuse (kills GdkWindow race).
                // Main dock hide must NOT process::exit — systemd Restart was
                // resurrecting the HUD every time the user closed it.
                api.prevent_close();
                if label == "main" {
                    let app = window.app_handle().clone();
                    let app_close = app.clone();
                    run_on_main_logged(&app, "close_requested_main", move || {
                        if let Some(w) = app_close.get_webview_window("main") {
                            if let Err(err) = w.set_always_on_top(false) {
                                eprintln!("[deck] close set_always_on_top(false) failed: {err}");
                            }
                            if let Err(err) = w.hide() {
                                eprintln!("[deck] close hide main failed: {err}");
                            }
                        }
                        // Also hide every spatial pane so close feels like "dismiss HUD".
                        if let Err(err) = hud_manager::hud_close_extras(app_close.clone()) {
                            eprintln!("[deck] close hud_close_extras failed: {err}");
                        }
                    });
                } else {
                    hud_manager::hide_on_close_requested(window.app_handle(), &label);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            open_sky,
            open_camera,
            open_research,
            open_activity,
            focus_main,
            buttersauce_control,
            buttersauce_state,
            audio_devices,
            audio_pin,
            quit_deck,
            dock_telemetry,
            dock_minimize,
            dock_hide,
            dock_restore,
            dock_toggle_maximize,
            hive_missions_list,
            hive_mission_create,
            hive_mission_action,
            hive_mcp_status,
            hive_turn_log,
            hive_turn_detail,
            camera_probe,
            camera_stream_url,
            camera_info,
            camera_frame_snapshot,
            vision_privacy_config,
            hive_vision_screen_stream_url,
            hive_vision_screen_stats,
            hive_vision_screen_stop,
            hive_vision_windows_list,
            hive_vision_windows_allow,
            hive_vision_timeline_get,
            hive_vision_watch_set,
            hive_vision_presence_pending,
            hive_vision_presence_respond,
            hive_workspace_files,
            hive_sentinel_status,
            hive_sentinel_cargo_check,
            hive_skills_list,
            hive_skills_upsert,
            hive_skills_delete,
            hive_skills_run,
            hive_skills_distill,
            hive_skills_export,
            hive_skills_import,
            hive_voice_status,
            hive_voice_settings_post,
            hive_voice_scan_folder,
            hive_voice_test_verify,
            hive_calibration_prompts,
            hive_calibration_mute,
            hive_calibration_save,
            hive_ask_stream,
            research_privacy_config,
            research_open_url,
            lab_list_ports,
            life_ctl,
            memory_search,
            memory_stats,
            hive_pane_action,
            graph_recent,
            hive_location,
            hive_geo_last,
            geo_tile_config,
            geo_fetch_tile,
            geo_route_osrm,
            worktree_action,
            workspace_profile,
            hive_autonomy_get,
            hive_autonomy_set_mode,
            hive_autonomy_proposal_action,
            hive_autonomy_evaluate,
            hive_settings_keys_get,
            hive_settings_keys_post,
            hive_settings_vault_broker_get,
            hive_settings_vault_broker_drill,
            hive_settings_models_get,
            hive_settings_models_post,
            hive_settings_models_discover,
            hive_settings_mcp_get,
            hive_settings_mcp_post,
            hive_settings_mcp_probe,
            hive_settings_workstation_get,
            hive_settings_workstation_post,
            hive_domotics_config_get,
            hive_domotics_config_post,
            hive_domotics_ha_states,
            hive_domotics_ha_service,
            hive_domotics_mqtt_probe,
            hive_manuals_list,
            hive_manuals_import,
            hive_manuals_search,
            hive_manuals_delete,
            hive_doctor_get,
            hud_manager::hud_open,
            hud_manager::hud_open_role,
            hud_manager::hud_close_extras,
            hud_manager::hud_set_pinned,
            hud_manager::hud_registry_snapshot,
            hud_manager::hud_close,
            hud_manager::hud_close_all,
            hud_manager::hud_push_iphone,
            hud_manager::hud_clipboard_text
        ])
        .run(tauri::generate_context!())
        .unwrap_or_else(|e| {
            eprintln!("BUTTERSAUCE Deck failed to start: {e}");
            std::process::exit(1);
        });
}

#[cfg(test)]
mod tests {
    use super::{
        build_camera_stream_url_for_base, classify_sse_line, encode_base64, mcp_status_path,
        next_pane_label, parse_bus_secret_from_env, parse_camera_http_base, parse_hive_http_base,
        parse_loopback_tile_template, resolve_geo_tile_config, resolve_research_privacy_config,
        resolve_vision_privacy_config, sse_backoff_ms, validate_external_http_url, SseLine,
        DEFAULT_CAMERA_HTTP,
    };

    #[test]
    fn research_privacy_and_url_validation_enforce_local_only_and_http_schemes() {
        let lo = resolve_research_privacy_config(true, true, true);
        assert_eq!(lo["local_only"], true);
        assert_eq!(lo["mode"], "local_only");
        assert_eq!(lo["configured_providers"].as_array().map(Vec::len), Some(0));

        let net = resolve_research_privacy_config(false, true, false);
        assert_eq!(net["local_only"], false);
        assert_eq!(net["mode"], "network_allowed");
        assert!(net["configured_providers"]
            .as_array()
            .is_some_and(|a| a.len() == 3));

        assert_eq!(
            validate_external_http_url("https://docs.rs/rusqlite/latest/rusqlite/"),
            Ok("https://docs.rs/rusqlite/latest/rusqlite/".to_string())
        );
        assert_eq!(
            validate_external_http_url("http://127.0.0.1:8080/article"),
            Ok("http://127.0.0.1:8080/article".to_string())
        );
        assert!(validate_external_http_url("javascript:alert(1)").is_err());
        assert!(validate_external_http_url("file:///etc/passwd").is_err());
        assert!(validate_external_http_url("data:text/html,hi").is_err());
        assert!(validate_external_http_url("https://user:pass@evil.example/x").is_err());
        assert!(validate_external_http_url("https://example.com/a b").is_err());
        assert!(validate_external_http_url("   ").is_err());
    }

    #[test]
    fn camera_http_base_and_privacy_config_enforce_loopback_and_local_only() {
        assert_eq!(
            parse_camera_http_base(None),
            Ok("http://127.0.0.1:8765".to_string())
        );
        assert_eq!(
            parse_camera_http_base(Some("http://127.0.0.1:18765/")),
            Ok("http://127.0.0.1:18765".to_string())
        );
        assert!(parse_camera_http_base(Some("https://evil.example:8765")).is_err());

        let lo = resolve_vision_privacy_config(true, "http://127.0.0.1:8765", None, None, true);
        assert_eq!(lo["local_only"], true);
        assert_eq!(lo["cloud_keys_configured"], false);
        assert_eq!(lo["use_snapshot_transport"], false);

        let snap = resolve_vision_privacy_config(false, "http://127.0.0.1:18765", Some("gemini"), None, true);
        assert_eq!(snap["use_snapshot_transport"], false);
        assert_eq!(snap["cloud_provider"], "gemini");
        assert_eq!(snap["cloud_keys_configured"], true);
    }

    #[test]
    fn geo_tile_config_honors_local_only_and_loopback_override() {
        let lo = resolve_geo_tile_config(true, None, None);
        assert_eq!(lo["tile_mode"], "local_only");
        assert_eq!(lo["local_only"], true);
        assert!(lo["attribution"].is_null());

        let osm = resolve_geo_tile_config(false, None, None);
        assert_eq!(osm["tile_mode"], "osm");
        assert_eq!(osm["provider_label"], "OSM");
        assert_eq!(osm["attribution"], "© OpenStreetMap contributors");

        let local = resolve_geo_tile_config(
            true,
            Some("http://127.0.0.1:17879/tiles/{z}/{x}/{y}.png"),
            None,
        );
        assert_eq!(local["tile_mode"], "local_tile_server");
        assert_eq!(local["provider_label"], "LOCAL TILES");
        assert_eq!(local["dark_tiles"], true);

        assert!(parse_loopback_tile_template(Some("https://evil.example/{z}/{x}/{y}.png")).is_err());
        assert!(parse_loopback_tile_template(Some("http://127.0.0.1:8080/no-placeholders")).is_err());
    }

    #[test]
    fn base64_encoder_matches_rfc4648_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn hive_http_base_honors_override_default_and_rejects_invalid_or_remote_urls() {
        assert_eq!(
            parse_hive_http_base(None, false),
            Ok("http://127.0.0.1:7855".to_string())
        );
        assert_eq!(
            parse_hive_http_base(Some("  "), false),
            Ok("http://127.0.0.1:7855".to_string())
        );
        assert_eq!(
            parse_hive_http_base(Some("http://127.0.0.1:17855/"), false),
            Ok("http://127.0.0.1:17855".to_string())
        );
        assert_eq!(
            parse_hive_http_base(Some("http://localhost:17855"), false),
            Ok("http://localhost:17855".to_string())
        );
        assert_eq!(
            parse_hive_http_base(Some("http://[::1]:17855"), false),
            Ok("http://[::1]:17855".to_string())
        );
        assert!(parse_hive_http_base(Some("ftp://127.0.0.1:7855"), false).is_err());
        assert!(parse_hive_http_base(Some("not-a-url"), false).is_err());
        assert!(parse_hive_http_base(Some("http://127.0.0.1:notaport"), false).is_err());
        assert!(parse_hive_http_base(Some("http://example.com:7855"), false).is_err());
        assert_eq!(
            parse_hive_http_base(Some("https://example.com:7855/"), true),
            Ok("https://example.com:7855".to_string())
        );
    }

    #[test]
    fn mcp_status_path_uses_boolean_query_value() {
        assert_eq!(mcp_status_path(true), "/api/hive/mcp?refresh=true");
        assert_eq!(mcp_status_path(false), "/api/hive/mcp");
    }

    #[test]
    fn camera_stream_url_uses_raw_secret_without_bearer_prefix() {
        let with_secret = build_camera_stream_url_for_base(DEFAULT_CAMERA_HTTP, Some("s3cr3t+tok"));
        assert_eq!(
            with_secret,
            "http://127.0.0.1:8765/stream/camera.mjpeg?token=s3cr3t%2Btok"
        );
        assert!(!with_secret.contains("Bearer"));
        assert_eq!(
            build_camera_stream_url_for_base(DEFAULT_CAMERA_HTTP, None),
            "http://127.0.0.1:8765/stream/camera.mjpeg"
        );
        assert_eq!(
            build_camera_stream_url_for_base(DEFAULT_CAMERA_HTTP, Some("   ")),
            "http://127.0.0.1:8765/stream/camera.mjpeg"
        );
    }

    #[test]
    fn parse_bus_secret_skips_comments_and_strips_quotes() {
        let raw = "# BUTTERSAUCE_BUS_SECRET=commented\nFOO=bar\nBUTTERSAUCE_BUS_SECRET=\"real_token_123\"\n";
        assert_eq!(
            parse_bus_secret_from_env(raw),
            Some("real_token_123".to_string())
        );
        assert_eq!(parse_bus_secret_from_env("BUTTERSAUCE_BUS_SECRET=\n"), None);
    }

    #[test]
    fn pane_labels_are_unique_and_prefixed() {
        let a = next_pane_label("sky");
        let b = next_pane_label("sky");
        assert!(a.starts_with("sky-"));
        assert!(b.starts_with("sky-"));
        assert_ne!(a, b);
    }

    #[test]
    fn sse_keeps_alive_comments_are_ignored() {
        assert_eq!(classify_sse_line(":"), SseLine::KeepAlive);
        assert_eq!(classify_sse_line(": keep-alive"), SseLine::KeepAlive);
        assert_eq!(classify_sse_line(""), SseLine::Dispatch);
        assert_eq!(
            classify_sse_line("event: state"),
            SseLine::Event("state".into())
        );
        assert_eq!(
            classify_sse_line("data: {\"ok\":true}"),
            SseLine::Data("{\"ok\":true}".into())
        );
    }

    #[test]
    fn sse_backoff_is_exponential_and_capped() {
        assert_eq!(sse_backoff_ms(0), 250);
        assert_eq!(sse_backoff_ms(1), 500);
        assert_eq!(sse_backoff_ms(2), 1000);
        assert_eq!(sse_backoff_ms(3), 2000);
        assert_eq!(sse_backoff_ms(4), 4000);
        assert_eq!(sse_backoff_ms(20), 4000);
    }
}
