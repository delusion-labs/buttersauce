//! Deterministic singleton spatial registry — DashMap<WindowRole, RoleState>.
//! OpenModule for an existing role updates + focuses; never duplicates.
//! Slot acquisition is atomic via DashMap::entry so concurrent SSE cannot double-spawn.

use dashmap::mapref::entry::Entry;
use dashmap::DashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Core v1 panes + extensible LabBench / LifeOps / MemoryGraph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowRole {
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
}

/// Screen tile zone — panes keep assigned (x,y) so they do not stack on Dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotZone {
    DockTop,
    Center,
    Bottom,
    Left,
    TopRight,
}

impl SlotZone {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DockTop => "dock_top",
            Self::Center => "center",
            Self::Bottom => "bottom",
            Self::Left => "left",
            Self::TopRight => "top_right",
        }
    }
}

#[derive(Debug, Clone)]
pub enum SlotAction {
    Created(RoleState),
    UpdatedExisting(RoleState),
}

impl WindowRole {
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase().replace('-', "_");
        match s.as_str() {
            "command_dock" | "main" | "dock" | "anchor" => Some(Self::CommandDock),
            "geo_map" | "geomap" | "map" | "geo_radar" | "hud_map" => Some(Self::GeoMap),
            "sky_hub" | "skyhub" | "sky" | "hud_sky" | "sky_view" => Some(Self::SkyHub),
            "code_diff" | "codediff" | "diff" | "worktree" | "hud_diff" => Some(Self::CodeDiff),
            "vision_cam" | "visioncam" | "camera" | "look" | "cam" | "hud_camera" | "brio" => {
                Some(Self::VisionCam)
            }
            "research" | "library" | "shelf" | "hud_research" => Some(Self::Research),
            "lab_bench" | "labbench" | "lab" | "serial" | "hud_lab" => Some(Self::LabBench),
            "life_ops" | "lifeops" | "home" | "auto" | "obd" | "hud_life" => Some(Self::LifeOps),
            "memory_graph" | "memorygraph" | "memory" | "graph" | "hud_memory" => {
                Some(Self::MemoryGraph)
            }
            "activity" | "activity_feed" | "hud_activity" | "turns" | "audit" => {
                Some(Self::Activity)
            }
            _ => None,
        }
    }

    /// Resolve a window id/role string. Returns `None` for unknown/malformed ids
    /// (never silently hijacks GeoMap).
    pub fn from_window_id(id: &str) -> Option<Self> {
        if let Some(r) = Self::parse(id) {
            return Some(r);
        }
        let id = id.to_ascii_lowercase();
        if id.contains("sky") {
            Some(Self::SkyHub)
        } else if id.contains("map") || id.contains("geo") {
            Some(Self::GeoMap)
        } else if id.contains("diff") || id.contains("merge") || id.contains("worktree") {
            Some(Self::CodeDiff)
        } else if id.contains("cam")
            || id.contains("look")
            || id.contains("vision")
            || id.contains("brio")
        {
            Some(Self::VisionCam)
        } else if id.contains("research") || id.contains("shelf") || id.contains("library") {
            Some(Self::Research)
        } else if id.contains("lab") || id.contains("serial") || id.contains("crash") {
            Some(Self::LabBench)
        } else if id.contains("life") || id.contains("home") || id.contains("auto") {
            Some(Self::LifeOps)
        } else if id.contains("memory") || id.contains("graph") {
            Some(Self::MemoryGraph)
        } else if id.contains("activity") || id.contains("audit") {
            Some(Self::Activity)
        } else if id == "main" || id.contains("dock") || id.contains("command") {
            Some(Self::CommandDock)
        } else {
            eprintln!("[spatial_registry] unknown window id `{id}` — refusing GeoMap fallback");
            None
        }
    }

    pub fn label(self) -> &'static str {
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
        }
    }

    pub fn route(self) -> &'static str {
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
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::CommandDock => "BUTTERSAUCE",
            Self::GeoMap => "BUTTERSAUCE · Geo Map",
            Self::SkyHub => "BUTTERSAUCE · Sky Hub",
            Self::CodeDiff => "BUTTERSAUCE · Code Diff",
            Self::VisionCam => "BUTTERSAUCE · Vision",
            Self::Research => "BUTTERSAUCE · Research",
            Self::LabBench => "BUTTERSAUCE · Lab Bench",
            Self::LifeOps => "BUTTERSAUCE · Life Ops",
            Self::MemoryGraph => "BUTTERSAUCE · Memory Graph",
            Self::Activity => "BUTTERSAUCE · Activity",
        }
    }

    pub fn default_size(self) -> (f64, f64) {
        match self {
            Self::CommandDock => (1440.0, 900.0),
            Self::GeoMap => (1280.0, 800.0),
            Self::SkyHub => (1280.0, 800.0),
            Self::CodeDiff => (1280.0, 800.0),
            Self::VisionCam => (1280.0, 800.0),
            Self::Research => (1280.0, 800.0),
            Self::LabBench => (1280.0, 800.0),
            Self::LifeOps => (1280.0, 800.0),
            Self::MemoryGraph => (1280.0, 800.0),
            Self::Activity => (1280.0, 800.0),
        }
    }

    pub fn is_core(self) -> bool {
        matches!(
            self,
            Self::CommandDock
                | Self::Activity
                | Self::MemoryGraph
                | Self::CodeDiff
                | Self::Research
                | Self::VisionCam
        )
    }

    pub fn is_enabled_in_profile(self, profile: &str, explicit_modules: &[String]) -> bool {
        if self.is_core() || profile.eq_ignore_ascii_case("full") {
            return true;
        }
        let lbl = self.label();
        explicit_modules
            .iter()
            .any(|m| m.trim().eq_ignore_ascii_case(lbl))
    }

    pub fn default_zone(self) -> SlotZone {
        match self {
            Self::CommandDock => SlotZone::DockTop,
            Self::GeoMap => SlotZone::Center,
            Self::SkyHub => SlotZone::Center,
            Self::CodeDiff => SlotZone::Center,
            Self::VisionCam => SlotZone::Center,
            Self::Research => SlotZone::Center,
            Self::LabBench => SlotZone::Center,
            Self::LifeOps => SlotZone::Center,
            Self::MemoryGraph => SlotZone::Center,
            Self::Activity => SlotZone::Center,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RoleState {
    pub label: String,
    pub opened_at: Instant,
    pub ttl: Option<Duration>,
    pub pinned: bool,
    pub slot_zone: SlotZone,
    pub x: i32,
    pub y: i32,
}

pub struct SpatialRegistry {
    roles: DashMap<WindowRole, RoleState>,
}

impl SpatialRegistry {
    pub fn global() -> &'static SpatialRegistry {
        static REG: OnceLock<SpatialRegistry> = OnceLock::new();
        REG.get_or_init(|| SpatialRegistry {
            roles: DashMap::new(),
        })
    }

    pub fn get(&self, role: WindowRole) -> Option<RoleState> {
        self.roles.get(&role).map(|e| e.clone())
    }

    /// Atomic create-or-update. Concurrent SSE OpenModule for the same role
    /// cannot both observe Vacant and spawn two Tauri windows.
    pub fn acquire_slot(
        &self,
        role: WindowRole,
        label: impl Into<String>,
        ttl: Option<Duration>,
        zone: SlotZone,
        x: i32,
        y: i32,
    ) -> SlotAction {
        let label = label.into();
        match self.roles.entry(role) {
            Entry::Occupied(mut e) => {
                let st = e.get_mut();
                st.opened_at = Instant::now();
                if ttl.is_some() {
                    st.ttl = ttl;
                }
                st.slot_zone = zone;
                st.x = x;
                st.y = y;
                SlotAction::UpdatedExisting(st.clone())
            }
            Entry::Vacant(e) => {
                let state = RoleState {
                    label,
                    opened_at: Instant::now(),
                    ttl,
                    pinned: false,
                    slot_zone: zone,
                    x,
                    y,
                };
                e.insert(state.clone());
                SlotAction::Created(state)
            }
        }
    }

    pub fn insert(&self, role: WindowRole, state: RoleState) {
        self.roles.insert(role, state);
    }

    pub fn remove(&self, role: WindowRole) {
        self.roles.remove(&role);
    }

    pub fn remove_label(&self, label: &str) {
        self.roles.retain(|_, v| v.label != label);
    }

    pub fn refresh_ttl(&self, role: WindowRole, ttl: Option<Duration>) {
        if let Some(mut e) = self.roles.get_mut(&role) {
            e.opened_at = Instant::now();
            if ttl.is_some() {
                e.ttl = ttl;
            }
        }
    }

    pub fn set_geometry(&self, role: WindowRole, zone: SlotZone, x: i32, y: i32) {
        if let Some(mut e) = self.roles.get_mut(&role) {
            e.slot_zone = zone;
            e.x = x;
            e.y = y;
        }
    }

    pub fn set_pinned(&self, role: WindowRole, pinned: bool) {
        if let Some(mut e) = self.roles.get_mut(&role) {
            e.pinned = pinned;
            if pinned {
                e.ttl = None;
            }
        }
    }

    pub fn all_labels_except_dock(&self) -> Vec<String> {
        self.roles
            .iter()
            .filter(|e| *e.key() != WindowRole::CommandDock)
            .map(|e| e.value().label.clone())
            .collect()
    }
}

/// Compute physical origin + logical size for a role zone on the primary (or secondary) monitor.
/// Leaves a top strip clear for CommandDock so panes never cover it.
pub fn zone_geometry(
    origin_x: i32,
    origin_y: i32,
    mon_w: f64,
    mon_h: f64,
    zone: SlotZone,
) -> (i32, i32, f64, f64) {
    const DOCK_H: f64 = 116.0;
    let usable_y = origin_y as f64 + DOCK_H;
    let usable_h = (mon_h - DOCK_H).max(240.0);
    match zone {
        SlotZone::DockTop => (
            origin_x + (mon_w * 0.08) as i32,
            origin_y + 8,
            mon_w * 0.84,
            DOCK_H - 8.0,
        ),
        SlotZone::Center => (
            origin_x + (mon_w * 0.22) as i32,
            (usable_y + usable_h * 0.10) as i32,
            mon_w * 0.56,
            usable_h * 0.52,
        ),
        SlotZone::Bottom => (
            origin_x + (mon_w * 0.22) as i32,
            (usable_y + usable_h * 0.64) as i32,
            mon_w * 0.56,
            usable_h * 0.32,
        ),
        SlotZone::Left => (
            origin_x + (mon_w * 0.01) as i32,
            (usable_y + usable_h * 0.08) as i32,
            mon_w * 0.20,
            usable_h * 0.84,
        ),
        SlotZone::TopRight => (
            origin_x + (mon_w * 0.79) as i32,
            (usable_y + usable_h * 0.02) as i32,
            mon_w * 0.20,
            usable_h * 0.36,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_id_is_none_not_geomap() {
        assert!(WindowRole::from_window_id("totally-unknown-xyz").is_none());
        assert!(WindowRole::from_window_id("tools").is_none());
        assert!(WindowRole::from_window_id("hud-transient").is_none());
        assert!(WindowRole::from_window_id("Transient Tools").is_none());
        assert_eq!(
            WindowRole::from_window_id("geo_map"),
            Some(WindowRole::GeoMap)
        );
        assert_eq!(
            WindowRole::from_window_id("sky_hub"),
            Some(WindowRole::SkyHub)
        );
        assert_eq!(
            WindowRole::from_window_id("vision_cam"),
            Some(WindowRole::VisionCam)
        );
        assert_eq!(
            WindowRole::from_window_id("research"),
            Some(WindowRole::Research)
        );
        assert_eq!(
            WindowRole::from_window_id("lab_bench"),
            Some(WindowRole::LabBench)
        );
        assert_eq!(
            WindowRole::from_window_id("life_ops"),
            Some(WindowRole::LifeOps)
        );
        assert_eq!(
            WindowRole::from_window_id("memory_graph"),
            Some(WindowRole::MemoryGraph)
        );
    }

    #[test]
    fn acquire_slot_is_singleton() {
        let reg = SpatialRegistry {
            roles: DashMap::new(),
        };
        let a = reg.acquire_slot(
            WindowRole::GeoMap,
            "geo_map",
            None,
            SlotZone::Center,
            10,
            20,
        );
        assert!(matches!(a, SlotAction::Created(_)));
        let b = reg.acquire_slot(
            WindowRole::GeoMap,
            "geo_map_dup",
            Some(Duration::from_secs(1)),
            SlotZone::Center,
            30,
            40,
        );
        match b {
            SlotAction::UpdatedExisting(st) => {
                assert_eq!(st.label, "geo_map");
                assert_eq!(st.x, 30);
                assert_eq!(st.y, 40);
            }
            SlotAction::Created(_) => panic!("expected update"),
        }
        assert_eq!(reg.roles.len(), 1);
    }
}
