//! Deterministic multi-window HUD state machine.
//! Role-keyed DashMap registry: OpenModule for an existing role updates+focuses — never duplicates.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{
    AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HudRole {
    CommandDock,
    GeoMap,
    SkyHub,
    CodeDiff,
    VisionCam,
    Research,
    LabBench,
    LifeOps,
    MemoryGraph,
    Activity,
    /// Sentinel for unknown labels during hide/cleanup only — never spawned.
    Transient,
}

impl HudRole {
    fn from_spatial(r: crate::spatial_registry::WindowRole) -> Self {
        match r {
            crate::spatial_registry::WindowRole::CommandDock => Self::CommandDock,
            crate::spatial_registry::WindowRole::GeoMap => Self::GeoMap,
            crate::spatial_registry::WindowRole::SkyHub => Self::SkyHub,
            crate::spatial_registry::WindowRole::CodeDiff => Self::CodeDiff,
            crate::spatial_registry::WindowRole::VisionCam => Self::VisionCam,
            crate::spatial_registry::WindowRole::Research => Self::Research,
            crate::spatial_registry::WindowRole::LabBench => Self::LabBench,
            crate::spatial_registry::WindowRole::LifeOps => Self::LifeOps,
            crate::spatial_registry::WindowRole::MemoryGraph => Self::MemoryGraph,
            crate::spatial_registry::WindowRole::Activity => Self::Activity,
        }
    }

    /// Strict allowlist only. Unknown ids are `None` — never Transient Tools.
    fn try_from_window_id(id: &str) -> Option<Self> {
        crate::spatial_registry::WindowRole::from_window_id(id).map(Self::from_spatial)
    }

    fn from_window_id(id: &str) -> Self {
        Self::try_from_window_id(id).unwrap_or(Self::Transient)
    }

    fn canonical_id(self) -> &'static str {
        match self {
            Self::CommandDock => "main",
            Self::GeoMap => "geo_map",
            Self::SkyHub => "sky_hub",
            Self::CodeDiff => "code_diff",
            Self::VisionCam => "vision_cam",
            Self::Research => "research",
            Self::LabBench => "lab_bench",
            Self::LifeOps => "life_ops",
            Self::MemoryGraph => "memory_graph",
            Self::Activity => "activity",
            Self::Transient => "hud-transient",
        }
    }

    fn default_route(self) -> &'static str {
        match self {
            Self::CommandDock => "index.html",
            Self::GeoMap => "map.html",
            Self::SkyHub => "sky.html",
            Self::CodeDiff => "diff.html",
            Self::VisionCam => "camera.html",
            Self::Research => "research.html",
            Self::LabBench => "lab.html",
            Self::LifeOps => "life.html",
            Self::MemoryGraph => "memory.html",
            Self::Activity => "activity.html",
            Self::Transient => "activity.html",
        }
    }

    fn is_spatial_pane(self) -> bool {
        !matches!(self, Self::CommandDock)
    }
}

#[derive(Debug, Clone)]
struct WindowState {
    window_id: String,
    opened_at: Instant,
    ttl: Option<Duration>,
}

struct Registry {
    by_role: HashMap<HudRole, WindowState>,
    by_id: HashMap<String, HudRole>,
}

impl Registry {
    fn new() -> Self {
        Self {
            by_role: HashMap::new(),
            by_id: HashMap::new(),
        }
    }
}

fn registry() -> &'static Mutex<Registry> {
    static REG: OnceLock<Mutex<Registry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(Registry::new()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudSlot {
    CenterMap,
    TopRightTelemetry,
    BottomDiffDrawer,
    LeftResearch,
    FullBleed,
}

impl HudSlot {
    pub fn parse(s: &str) -> Self {
        match s {
            "TopRightTelemetry" => Self::TopRightTelemetry,
            "BottomDiffDrawer" => Self::BottomDiffDrawer,
            "LeftResearch" => Self::LeftResearch,
            "FullBleed" => Self::FullBleed,
            _ => Self::CenterMap,
        }
    }
}

pub fn default_sock() -> PathBuf {
    std::env::var_os("BUTTERSAUCE_SOCK")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| crate::home_dir().map(|h| h.join("buttersauce/run/buttersauce.sock")))
        .unwrap_or_else(|| PathBuf::from("run/buttersauce.sock"))
}

fn require_intent() -> bool {
    match std::env::var("BUTTERSAUCE_HUD_REQUIRE_INTENT") {
        Ok(v) => {
            let v = v.trim().to_ascii_lowercase();
            !(v == "0" || v == "false" || v == "off" || v == "no")
        }
        Err(_) => true,
    }
}

fn monitor_origin_size(app: &AppHandle) -> (PhysicalPosition<i32>, PhysicalSize<u32>) {
    let monitors = match app.available_monitors() {
        Ok(list) => list,
        Err(err) => {
            eprintln!("[hud_manager] available_monitors failed: {err}");
            Vec::new()
        }
    };
    let primary = match app.primary_monitor() {
        Ok(m) => m,
        Err(err) => {
            eprintln!("[hud_manager] primary_monitor failed: {err}");
            None
        }
    };
    let mon = monitors
        .iter()
        .find(|m| {
            primary
                .as_ref()
                .map(|p| m.name() != p.name())
                .unwrap_or(false)
        })
        .cloned()
        .or(primary)
        .or_else(|| monitors.first().cloned());
    match mon {
        Some(m) => (*m.position(), *m.size()),
        None => (PhysicalPosition::new(0, 0), PhysicalSize::new(1920, 1080)),
    }
}

fn slot_to_zone(slot: HudSlot) -> crate::spatial_registry::SlotZone {
    use crate::spatial_registry::SlotZone;
    match slot {
        HudSlot::CenterMap => SlotZone::Center,
        HudSlot::TopRightTelemetry => SlotZone::TopRight,
        HudSlot::BottomDiffDrawer => SlotZone::Bottom,
        HudSlot::LeftResearch => SlotZone::Left,
        HudSlot::FullBleed => SlotZone::Center,
    }
}

fn slot_geometry(
    app: &AppHandle,
    slot: HudSlot,
) -> (PhysicalPosition<i32>, PhysicalSize<u32>, f64, f64) {
    let (origin, size) = monitor_origin_size(app);
    let zone = slot_to_zone(slot);
    let (x, y, ww, hh) = crate::spatial_registry::zone_geometry(
        origin.x,
        origin.y,
        size.width as f64,
        size.height as f64,
        zone,
    );
    (
        PhysicalPosition::new(x, y),
        PhysicalSize::new(ww as u32, hh as u32),
        ww,
        hh,
    )
}

fn role_zone_geometry(
    app: &AppHandle,
    role: crate::spatial_registry::WindowRole,
) -> (
    crate::spatial_registry::SlotZone,
    PhysicalPosition<i32>,
    f64,
    f64,
) {
    let zone = role.default_zone();
    let (origin, size) = monitor_origin_size(app);
    let (x, y, ww, hh) = crate::spatial_registry::zone_geometry(
        origin.x,
        origin.y,
        size.width as f64,
        size.height as f64,
        zone,
    );
    // Cap pane size to role default so large monitors do not inflate tiles into each other.
    let (dw, dh) = role.default_size();
    if matches!(
        role,
        crate::spatial_registry::WindowRole::MemoryGraph
            | crate::spatial_registry::WindowRole::SkyHub
            | crate::spatial_registry::WindowRole::GeoMap
            | crate::spatial_registry::WindowRole::VisionCam
            | crate::spatial_registry::WindowRole::Activity
            | crate::spatial_registry::WindowRole::LifeOps
            | crate::spatial_registry::WindowRole::Research
            | crate::spatial_registry::WindowRole::CodeDiff
            | crate::spatial_registry::WindowRole::LabBench
    ) {
        const DOCK_H: f64 = 116.0;
        let usable_h = (size.height as f64 - DOCK_H).max(480.0);
        let ww = dw.min((size.width as f64 - 40.0).max(640.0));
        let hh = dh.min((usable_h - 24.0).max(460.0));
        let cx = origin.x + ((size.width as f64 - ww) / 2.0).max(0.0) as i32;
        let cy = origin.y + DOCK_H as i32 + 12;
        return (zone, PhysicalPosition::new(cx, cy), ww, hh);
    }
    let ww = ww.min(dw);
    let hh = hh.min(dh);
    (zone, PhysicalPosition::new(x, y), ww, hh)
}

fn focus_window(win: &tauri::WebviewWindow) {
    crate::focus_window_logged(win);
}

fn update_window_chrome(
    win: &tauri::WebviewWindow,
    title: &str,
    pos: PhysicalPosition<i32>,
    ww: f64,
    hh: f64,
) {
    if let Err(err) = win.set_title(title) {
        eprintln!("[hud_manager] set_title failed for `{}`: {err}", win.label());
    }
    if let Err(err) = win.set_position(tauri::Position::Physical(pos)) {
        eprintln!(
            "[hud_manager] set_position failed for `{}`: {err}",
            win.label()
        );
    }
    if let Err(err) = win.set_size(tauri::Size::Logical(tauri::LogicalSize::new(ww, hh))) {
        eprintln!("[hud_manager] set_size failed for `{}`: {err}", win.label());
    }
}

pub fn apply_directive(app: &AppHandle, directive: &Value) -> Result<String, String> {
    let op = directive
        .get("op")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "UiDirective missing op".to_string())?;
    match op {
        "OpenModule" => open_module(app, directive, false),
        "UpdateModule" => update_module(app, directive),
        "CloseModule" => close_module(app, directive),
        "FocusModule" => focus_module(app, directive),
        "CloseExtras" | "CloseTransient" | "CloseAllTransient" => close_extras(app),
        "DockTelemetry" => {
            crate::emit_logged(app, "dock-telemetry", directive.clone());
            Ok("dock_telemetry".into())
        }
        other => Err(format!("unknown UiDirective op {other}")),
    }
}

fn reject_unknown(app: &AppHandle, raw_id: &str) -> Result<String, String> {
    let line = format!("rejected unknown window_id `{raw_id}` (no Transient Tools)");
    eprintln!("[hud_manager] {line}");
    crate::emit_logged(app, "silent-feed", json!({ "line": line.clone() }));
    crate::emit_logged(
        app,
        "hud-choreography",
        json!({
            "ok": false,
            "action": "reject",
            "window_id": raw_id,
            "reason": "unknown_window_id",
        }),
    );
    Err(line)
}

fn open_module(app: &AppHandle, d: &Value, from_click: bool) -> Result<String, String> {
    // Frozen buttersauce-events uses window_id; contract also names `role` — read-only alias.
    let raw_id = d
        .get("window_id")
        .or_else(|| d.get("role"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| "window_id (or role) required".to_string())?
        .to_string();
    // Strict WindowRole allowlist — never spawn generic Transient Tools panes.
    let role = match HudRole::try_from_window_id(&raw_id) {
        Some(r) => r,
        None => return reject_unknown(app, &raw_id),
    };
    let window_id = role.canonical_id().to_string();

    let user_initiated = from_click
        || d.get("user_initiated")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

    if require_intent() && !user_initiated {
        crate::emit_logged(
            app,
            "hud-choreography",
            json!({
                "ok": false,
                "suppressed": true,
                "reason": "not_user_initiated",
                "window_id": window_id,
                "role": format!("{role:?}"),
            }),
        );
        return Ok(format!("suppressed:{window_id}"));
    }

    let route = d
        .get("route")
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| role.default_route());
    let title = d
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("BUTTERSAUCE · HUD");
    let slot = HudSlot::parse(
        d.get("monitor_slot")
            .and_then(|v| v.as_str())
            .unwrap_or("CenterMap"),
    );
    let always_on_top = d
        .get("always_on_top")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let payload = d.get("payload").cloned().unwrap_or(json!({}));
    // dismiss_ms is frozen schema; ttl_secs is a read-only contract alias (secs → ms).
    let dismiss_ms = d.get("dismiss_ms").and_then(|v| v.as_u64()).or_else(|| {
        d.get("ttl_secs")
            .and_then(|v| v.as_u64())
            .map(|s| s.saturating_mul(1000))
    });
    let ttl = dismiss_ms.map(Duration::from_millis);

    // Prefer role-default tile zone (avoids Dock overlap); fall back to directive slot.
    let (zone, pos, ww, hh) = if let Some(sr) = to_spatial(role) {
        let (z, p, w, h) = role_zone_geometry(app, sr);
        (z, p, w, h)
    } else {
        let (p, _, w, h) = slot_geometry(app, slot);
        (slot_to_zone(slot), p, w, h)
    };

    // Atomic DashMap entry for WindowRole singletons — Created vs UpdatedExisting.
    if let Some(sr) = to_spatial(role) {
        use crate::spatial_registry::{SlotAction, SpatialRegistry};
        let action =
            SpatialRegistry::global().acquire_slot(sr, window_id.clone(), ttl, zone, pos.x, pos.y);
        match action {
            SlotAction::UpdatedExisting(st) => {
                SpatialRegistry::global().refresh_ttl(sr, ttl);
                SpatialRegistry::global().set_geometry(sr, zone, pos.x, pos.y);
                if let Some(existing) = app.get_webview_window(&st.label) {
                    update_window_chrome(&existing, title, PhysicalPosition::new(pos.x, pos.y), ww, hh);
                    focus_window(&existing);
                    crate::emit_to_logged(app, &st.label, "hud-update", payload.clone());
                    sync_local_registry(&st.label, role, ttl);
                    crate::emit_logged(
                        app,
                        "hud-choreography",
                        json!({
                            "ok": true,
                            "action": "update_focus",
                            "window_id": st.label,
                            "role": format!("{role:?}"),
                            "slot_zone": zone.as_str(),
                            "x": pos.x,
                            "y": pos.y,
                            "duplicate_prevented": true,
                        }),
                    );
                    return Ok(st.label);
                }
                // Stale DashMap entry (Tauri window gone) — drop and create below.
                SpatialRegistry::global().remove(sr);
            }
            SlotAction::Created(st) => {
                // Slot reserved atomically — spawn uses st.label / geometry below.
                debug_assert_eq!(st.label, window_id);
            }
        }
    } else {
        match registry().lock() {
            Ok(mut reg) => {
                // Non-spatial (Transient/Diagnostics/…): keep Mutex map singleton.
                if let Some(st) = reg.by_role.get(&role).cloned() {
                    if let Some(existing) = app.get_webview_window(&st.window_id) {
                        update_window_chrome(&existing, title, pos, ww, hh);
                        focus_window(&existing);
                        crate::emit_to_logged(app, &st.window_id, "hud-update", payload.clone());
                        if let Some(ms) = dismiss_ms {
                            if let Some(s) = reg.by_role.get_mut(&role) {
                                s.ttl = Some(Duration::from_millis(ms));
                                s.opened_at = Instant::now();
                            }
                        }
                        return Ok(st.window_id);
                    }
                    reg.by_id.remove(&st.window_id);
                    reg.by_role.remove(&role);
                }
            }
            Err(err) => {
                eprintln!("[hud_manager] registry lock poisoned in open_module: {err}");
            }
        }
    }

    // Reclaim if Tauri already has the canonical label (restart / race).
    if let Some(existing) = app.get_webview_window(&window_id) {
        update_window_chrome(&existing, title, pos, ww, hh);
        focus_window(&existing);
        crate::emit_to_logged(app, &window_id, "hud-update", payload.clone());
        register_window(&window_id, role, dismiss_ms, zone, pos.x, pos.y);
        crate::emit_logged(
            app,
            "hud-choreography",
            json!({
                "ok": true,
                "action": "update_focus_existing_label",
                "window_id": window_id,
                "role": format!("{role:?}"),
                "slot_zone": zone.as_str(),
                "duplicate_prevented": true,
            }),
        );
        return Ok(window_id);
    }

    // Ensure spatial slot reserved before spawn (Created path already did; stale path needs re-claim).
    if let Some(sr) = to_spatial(role) {
        use crate::spatial_registry::{SlotAction, SpatialRegistry};
        if matches!(
            SpatialRegistry::global().acquire_slot(sr, window_id.clone(), ttl, zone, pos.x, pos.y),
            SlotAction::UpdatedExisting(_)
        ) {
            // Another concurrent SSE won the create race — focus theirs.
            if let Some(existing) = app.get_webview_window(&window_id) {
                focus_window(&existing);
                crate::emit_to_logged(app, &window_id, "hud-update", payload);
                return Ok(window_id);
            }
        }
    }

    let route_path = if route.starts_with('/') {
        route.trim_start_matches('/').to_string()
    } else {
        route.to_string()
    };

    let builder = WebviewWindowBuilder::new(app, &window_id, WebviewUrl::App(route_path.into()))
        .title(title)
        .inner_size(ww, hh)
        .position(pos.x as f64, pos.y as f64)
        .transparent(false)
        // Custom pane/dock chrome only — OS titlebar doubles controls and steals height.
        .decorations(false)
        .always_on_top(always_on_top)
        .resizable(role != HudRole::CommandDock)
        .closable(true)
        .skip_taskbar(false);

    let win = match builder.build() {
        Ok(w) => w,
        Err(e) => {
            if let Some(sr) = to_spatial(role) {
                crate::spatial_registry::SpatialRegistry::global().remove(sr);
            }
            return Err(e.to_string());
        }
    };
    focus_window(&win);
    register_window(&window_id, role, dismiss_ms, zone, pos.x, pos.y);

    let app2 = app.clone();
    let wid = window_id.clone();
    let pay = payload.clone();
    std::thread::spawn(move || {
        for delay_ms in [400_u64, 900] {
            std::thread::sleep(Duration::from_millis(delay_ms));
            crate::emit_to_logged(&app2, &wid, "hud-update", pay.clone());
        }
    });

    crate::emit_logged(
        app,
        "hud-choreography",
        json!({
            "ok": true,
            "action": "spawn",
            "window_id": window_id,
            "role": format!("{role:?}"),
            "slot_zone": zone.as_str(),
            "x": pos.x,
            "y": pos.y,
            "duplicate_prevented": false,
        }),
    );
    Ok(window_id)
}

fn to_spatial(role: HudRole) -> Option<crate::spatial_registry::WindowRole> {
    match role {
        HudRole::CommandDock => Some(crate::spatial_registry::WindowRole::CommandDock),
        HudRole::GeoMap => Some(crate::spatial_registry::WindowRole::GeoMap),
        HudRole::SkyHub => Some(crate::spatial_registry::WindowRole::SkyHub),
        HudRole::CodeDiff => Some(crate::spatial_registry::WindowRole::CodeDiff),
        HudRole::VisionCam => Some(crate::spatial_registry::WindowRole::VisionCam),
        HudRole::Research => Some(crate::spatial_registry::WindowRole::Research),
        HudRole::LabBench => Some(crate::spatial_registry::WindowRole::LabBench),
        HudRole::LifeOps => Some(crate::spatial_registry::WindowRole::LifeOps),
        HudRole::MemoryGraph => Some(crate::spatial_registry::WindowRole::MemoryGraph),
        HudRole::Activity => Some(crate::spatial_registry::WindowRole::Activity),
        _ => None,
    }
}

fn sync_local_registry(window_id: &str, role: HudRole, ttl: Option<Duration>) {
    if let Ok(mut reg) = registry().lock() {
        reg.by_role.insert(
            role,
            WindowState {
                window_id: window_id.to_string(),
                opened_at: Instant::now(),
                ttl,
            },
        );
        reg.by_id.insert(window_id.to_string(), role);
    }
}

fn register_window(
    window_id: &str,
    role: HudRole,
    dismiss_ms: Option<u64>,
    zone: crate::spatial_registry::SlotZone,
    x: i32,
    y: i32,
) {
    let ttl = dismiss_ms.map(Duration::from_millis);
    sync_local_registry(window_id, role, ttl);
    if let Some(sr) = to_spatial(role) {
        // Keep DashMap in sync (acquire may already hold the slot).
        crate::spatial_registry::SpatialRegistry::global().insert(
            sr,
            crate::spatial_registry::RoleState {
                label: window_id.to_string(),
                opened_at: Instant::now(),
                ttl,
                pinned: false,
                slot_zone: zone,
                x,
                y,
            },
        );
    }
}

/// Hide (warm-reuse) a pane on the GTK main thread — never sync destroy from async TTL/SSE.
fn hide_pane_sync(app: &AppHandle, window_id: &str, role: HudRole, action: &str) {
    if role == HudRole::VisionCam {
        crate::emit_to_logged(
            app,
            window_id,
            "hud-update",
            json!({ "live": false, "close": true }),
        );
    }
    if let Some(w) = app.get_webview_window(window_id) {
        if let Err(err) = w.hide() {
            eprintln!("[hud_manager] hide window `{window_id}` failed: {err}");
        }
    }
    match registry().lock() {
        Ok(mut reg) => {
            reg.by_role.remove(&role);
            reg.by_id.remove(window_id);
        }
        Err(err) => {
            eprintln!("[hud_manager] registry lock poisoned in hide_pane_sync: {err}");
        }
    }
    if let Some(sr) = to_spatial(role) {
        crate::spatial_registry::SpatialRegistry::global().remove(sr);
    } else {
        crate::spatial_registry::SpatialRegistry::global().remove_label(window_id);
    }
    crate::emit_logged(
        app,
        "hud-choreography",
        json!({
            "ok": true,
            "action": action,
            "window_id": window_id,
            "role": format!("{role:?}"),
            "warm_hidden": true,
        }),
    );
}

fn update_module(app: &AppHandle, d: &Value) -> Result<String, String> {
    let window_id = d
        .get("window_id")
        .or_else(|| d.get("role"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| "window_id (or role) required".to_string())?
        .to_string();
    let role = HudRole::from_window_id(&window_id);
    let id = match registry().lock() {
        Ok(reg) => reg
            .by_role
            .get(&role)
            .map(|s| s.window_id.clone())
            .unwrap_or(window_id),
        Err(err) => {
            eprintln!("[hud_manager] registry lock poisoned in update_module: {err}");
            window_id
        }
    };
    let payload = d.get("payload").cloned().unwrap_or(json!({}));
    if let Some(win) = app.get_webview_window(&id) {
        focus_window(&win);
    }
    crate::emit_to_logged(app, &id, "hud-update", payload);
    Ok(id)
}

fn close_module(app: &AppHandle, d: &Value) -> Result<String, String> {
    let window_id = d
        .get("window_id")
        .or_else(|| d.get("role"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| "window_id (or role) required".to_string())?
        .to_string();
    let role = HudRole::from_window_id(&window_id);
    let canon = role.canonical_id().to_string();
    hide_pane_sync(app, &window_id, role, "close");
    if canon != window_id {
        hide_pane_sync(app, &canon, role, "close");
    }
    Ok(window_id)
}

fn focus_module(app: &AppHandle, d: &Value) -> Result<String, String> {
    let window_id = d
        .get("window_id")
        .or_else(|| d.get("role"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| "window_id (or role) required".to_string())?
        .to_string();
    if let Some(win) = app.get_webview_window(&window_id) {
        focus_window(&win);
        Ok(window_id)
    } else {
        Err(format!("window {window_id} not found"))
    }
}

/// Hide every spatial HUD pane (warm reuse); keep Command Dock.
pub fn close_extras(app: &AppHandle) -> Result<String, String> {
    let mut closed: Vec<String> = Vec::new();
    let labels: Vec<String> = app.webview_windows().keys().cloned().collect();
    for label in labels {
        if label == "main" {
            continue;
        }
        let role = HudRole::from_window_id(&label);
        if role.is_spatial_pane() {
            hide_pane_sync(app, &label, role, "close_extras");
            closed.push(label);
        }
    }
    match registry().lock() {
        Ok(mut reg) => {
            reg.by_role.clear();
            reg.by_id.clear();
        }
        Err(err) => {
            eprintln!("[hud_manager] registry lock poisoned in close_extras: {err}");
        }
    }
    for label in crate::spatial_registry::SpatialRegistry::global().all_labels_except_dock() {
        crate::spatial_registry::SpatialRegistry::global().remove_label(&label);
    }
    crate::emit_logged(
        app,
        "hud-choreography",
        json!({
            "ok": true,
            "action": "close_extras",
            "closed": closed,
            "count": closed.len(),
            "warm_hidden": true,
        }),
    );
    Ok(format!("closed:{}", closed.len()))
}

pub fn bus_loop(app: AppHandle) {
    let sock = default_sock();
    let mut fail: u32 = 0;
    loop {
        match UnixStream::connect(&sock) {
            Ok(stream) => {
                fail = 0;
                crate::emit_logged(
                    &app,
                    "buttersauce-bus-status",
                    json!({ "connected": true, "sock": sock.display().to_string() }),
                );
                if let Err(e) = session(&app, stream) {
                    crate::emit_logged(
                        &app,
                        "buttersauce-bus-status",
                        json!({ "connected": false, "error": e }),
                    );
                }
            }
            Err(e) => {
                crate::emit_logged(
                    &app,
                    "buttersauce-bus-status",
                    json!({
                        "connected": false,
                        "error": e.to_string(),
                        "sock": sock.display().to_string(),
                    }),
                );
                let wait = (250u64 << fail.min(4)).min(4_000);
                fail = fail.saturating_add(1);
                std::thread::sleep(Duration::from_millis(wait));
            }
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

fn session(app: &AppHandle, stream: UnixStream) -> Result<(), String> {
    if let Err(err) = stream.set_read_timeout(Some(Duration::from_secs(120))) {
        eprintln!("[hud_manager] bus stream set_read_timeout failed: {err}");
    }
    let mut writer = stream.try_clone().map_err(|e| e.to_string())?;
    let reader = BufReader::new(stream);
    // Auth if secret present
    if let Some(secret) = crate::hive_secret() {
        let encoded_secret =
            serde_json::to_string(&secret).map_err(|e| format!("encode bus secret: {e}"))?;
        writeln!(writer, r#"{{"op":"auth","secret":{encoded_secret}}}"#)
            .map_err(|e| format!("bus auth write: {e}"))?;
        writer
            .flush()
            .map_err(|e| format!("bus auth flush: {e}"))?;
    }
    writeln!(writer, r#"{{"op":"sub","role":"deck"}}"#)
        .map_err(|e| format!("bus sub write: {e}"))?;
    writer
        .flush()
        .map_err(|e| format!("bus sub flush: {e}"))?;

    for line in reader.lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(err) => {
                eprintln!("[hud_manager] ignoring malformed bus frame: {err}");
                continue;
            }
        };
        let op = msg.get("op").and_then(|v| v.as_str()).unwrap_or("");
        if op != "event" {
            continue;
        }
        let event = match msg.get("event") {
            Some(e) => e,
            None => continue,
        };
        let ety = event.get("type").and_then(|v| v.as_str()).unwrap_or("");

        // Voice "close extra windows" arrives as Publish
        if ety == "Publish" {
            let kind = event.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            if kind == "hud_close_extras" || kind == "close_extra_windows" || kind == "hud_cleanup"
            {
                let app2 = app.clone();
                crate::run_on_main_logged(app, "bus_close_extras", move || {
                    if let Err(err) = close_extras(&app2) {
                        eprintln!("[hud_manager] close_extras failed: {err}");
                    }
                });
                continue;
            }
            if kind == "ui_directive" {
                if let Some(d) = event.get("payload") {
                    let app2 = app.clone();
                    let d2 = d.clone();
                    crate::run_on_main_logged(app, "bus_publish_directive", move || {
                        if let Err(err) = apply_directive(&app2, &d2) {
                            eprintln!("[hud_manager] publish ui_directive failed: {err}");
                        }
                    });
                }
            }
            continue;
        }
        if ety != "UiDirective" {
            continue;
        }
        let directive = match event.get("directive") {
            Some(d) => d.clone(),
            None => continue,
        };
        let app2 = app.clone();
        crate::run_on_main_logged(app, "bus_ui_directive", move || {
            match apply_directive(&app2, &directive) {
                Ok(id) => {
                    crate::emit_logged(
                        &app2,
                        "hud-choreography",
                        json!({ "ok": true, "window_id": id, "directive": directive }),
                    );
                }
                Err(e) => {
                    crate::emit_logged(
                        &app2,
                        "hud-choreography",
                        json!({ "ok": false, "error": e, "directive": directive }),
                    );
                }
            }
        });
    }
    Ok(())
}

#[tauri::command]
pub fn hud_open(
    app: AppHandle,
    window_id: String,
    route: String,
    title: String,
    slot: Option<String>,
    payload: Option<Value>,
) -> Result<String, String> {
    let d = json!({
        "op": "OpenModule",
        "window_id": window_id,
        "route": route,
        "title": title,
        "monitor_slot": slot.unwrap_or_else(|| "CenterMap".into()),
        "payload": payload.unwrap_or(json!({})),
        "always_on_top": false,
        "user_initiated": true,
    });
    open_module(&app, &d, true)
}

/// Dock click path — open by WindowRole singleton.
#[tauri::command]
pub fn hud_open_role(app: AppHandle, role: String) -> Result<String, String> {
    let spatial = crate::spatial_registry::WindowRole::from_window_id(&role)
        .ok_or_else(|| format!("unknown WindowRole `{role}` (no GeoMap fallback)"))?;
    let hud = HudRole::from_spatial(spatial);
    let d = json!({
        "op": "OpenModule",
        "window_id": spatial.label(),
        "route": spatial.route(),
        "title": spatial.title(),
        "monitor_slot": match hud {
            HudRole::GeoMap => "CenterMap",
            HudRole::CodeDiff => "BottomDiffDrawer",
            HudRole::VisionCam => "CenterMap",
            HudRole::Research => "LeftResearch",
            HudRole::LabBench => "LeftResearch",
            HudRole::LifeOps => "TopRightTelemetry",
            HudRole::MemoryGraph => "TopRightTelemetry",
            _ => "CenterMap",
        },
        "payload": {},
        "always_on_top": false,
        "user_initiated": true,
    });
    open_module(&app, &d, true)
}

#[tauri::command]
pub fn hud_close_extras(app: AppHandle) -> Result<usize, String> {
    hud_close_all(app)
}

#[tauri::command]
pub fn hud_set_pinned(window_id: String, pinned: bool) -> Result<(), String> {
    let role = HudRole::from_window_id(&window_id);
    if let Ok(mut reg) = registry().lock() {
        if let Some(st) = reg.by_role.get_mut(&role) {
            if pinned {
                st.ttl = None;
            }
        }
    }
    if let Some(spatial) = crate::spatial_registry::WindowRole::from_window_id(&window_id) {
        crate::spatial_registry::SpatialRegistry::global().set_pinned(spatial, pinned);
    } else {
        eprintln!(
            "[hud_manager] hud_set_pinned: unknown window id `{window_id}` — skip spatial pin"
        );
    }
    Ok(())
}

#[tauri::command]
pub fn hud_close(app: AppHandle, window_id: String) -> Result<String, String> {
    apply_directive(
        &app,
        &json!({ "op": "CloseModule", "window_id": window_id }),
    )
}

#[tauri::command]
pub fn hud_close_all(app: AppHandle) -> Result<usize, String> {
    let r = close_extras(&app)?;
    Ok(r.strip_prefix("closed:")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0))
}

#[tauri::command]
pub fn hud_registry_snapshot() -> Value {
    let Ok(reg) = registry().lock() else {
        return json!({"ok": false});
    };
    let roles: Vec<_> = reg
        .by_role
        .iter()
        .map(|(role, st)| {
            let spatial = to_spatial(*role).and_then(|sr| {
                crate::spatial_registry::SpatialRegistry::global()
                    .get(sr)
                    .map(|s| {
                        json!({
                            "label": s.label,
                            "pinned": s.pinned,
                            "ttl_ms": s.ttl.map(|t| t.as_millis() as u64),
                            "slot_zone": s.slot_zone.as_str(),
                            "x": s.x,
                            "y": s.y,
                        })
                    })
            });
            json!({
                "role": format!("{role:?}"),
                "window_id": st.window_id,
                "age_ms": st.opened_at.elapsed().as_millis() as u64,
                "ttl_ms": st.ttl.map(|t| t.as_millis() as u64),
                "spatial": spatial,
            })
        })
        .collect();
    json!({ "ok": true, "windows": roles, "count": roles.len() })
}

#[tauri::command]
pub fn hud_push_iphone(payload: Value) -> Result<Value, String> {
    let url = std::env::var("BUTTERSAUCE_IPHONE_WEBHOOK_URL").map_err(|_| {
        "BUTTERSAUCE_IPHONE_WEBHOOK_URL not set (ntfy topic or Shortcut webhook)".to_string()
    })?;
    let waze = payload
        .pointer("/lead/deep_links/waze")
        .or_else(|| payload.pointer("/deep_links/waze"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let title = payload
        .pointer("/lead/name")
        .and_then(|v| v.as_str())
        .unwrap_or("BUTTERSAUCE route");
    let body = format!("{title}\n{waze}");
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(3))
        .timeout_read(Duration::from_secs(5))
        .build();
    agent
        .post(&url)
        .set("Title", "BUTTERSAUCE · Navigate")
        .set("Click", waze)
        .set("Priority", "high")
        .set("Tags", "car,buttersauce")
        .send_string(&body)
        .map_err(|e| e.to_string())?;
    Ok(json!({ "ok": true, "pushed": true }))
}

#[tauri::command]
pub fn hud_clipboard_text(text: String) -> Result<(), String> {
    // Native clipboard only — glass never spawns wl-copy/xclip.
    let mut clip = arboard::Clipboard::new().map_err(|e| format!("clipboard EngineError: {e}"))?;
    clip.set_text(text)
        .map_err(|e| format!("clipboard set EngineError: {e}"))
}

/// Native × / Esc path: prevent Gdk destroy, hide webview, clear registries.
pub fn hide_on_close_requested(app: &AppHandle, window_id: &str) {
    let role = HudRole::from_window_id(window_id);
    hide_pane_sync(app, window_id, role, "native_hide");
}

pub fn spawn_bus_thread(app: AppHandle) -> Result<(), String> {
    std::thread::Builder::new()
        .name("buttersauce-hud-bus".into())
        .spawn(move || bus_loop(app))
        .map(|_| ())
        .map_err(|e| format!("spawn buttersauce-hud-bus failed: {e}"))
}
